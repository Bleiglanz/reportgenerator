//! Database pool registry and ping/health checks.
//!
//! Builds lazy [`sqlx::AnyPool`]s from configured databases at startup, then
//! exposes [`PoolRegistry::ping_all`] which returns each pool's current
//! reachability. Lazy connect means the registry constructs even when
//! databases are offline — reachability is reported at request time.

use std::collections::HashMap;
use std::time::Duration;

use secrecy::ExposeSecret;
use sqlx::any::{install_default_drivers, AnyPoolOptions};
use sqlx::AnyPool;
use tracing::{instrument, warn};

use crate::config::{DatabaseConfig, Driver};

/// Pool registry — owns one lazy connection pool per configured database.
#[derive(Debug)]
pub struct PoolRegistry {
    entries: HashMap<String, PoolEntry>,
}

#[derive(Debug)]
struct PoolEntry {
    driver: Driver,
    pool: AnyPool,
}

/// Snapshot of a single pool's current reachability.
#[derive(Debug, Clone)]
pub struct PoolStatus {
    /// The pool's logical name (from `[databases.<name>]`).
    pub name: String,
    /// Configured driver.
    pub driver: Driver,
    /// `true` if the most recent ping succeeded.
    pub online: bool,
    /// Human-readable error from the last failed ping, if any.
    pub error: Option<String>,
}

/// Errors that can occur while constructing a [`PoolRegistry`].
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// The configured driver is recognised but not yet implemented in this build.
    #[error("driver `{driver}` is not yet supported")]
    UnsupportedDriver {
        /// Name of the driver as it appeared in the config.
        driver: &'static str,
    },
    /// `sqlx` rejected the pool configuration (e.g. malformed URL).
    #[error("failed to build pool `{name}`")]
    PoolBuild {
        /// Logical pool name.
        name: String,
        /// Underlying `sqlx` error.
        #[source]
        source: sqlx::Error,
    },
}

impl PoolRegistry {
    /// Builds a registry of lazy pools, one per database in `databases`.
    ///
    /// Pools are constructed with `connect_lazy`, so this function returns
    /// even when target databases are unreachable; reachability is reported
    /// by [`Self::ping_all`] at request time.
    ///
    /// # Errors
    ///
    /// Returns [`DbError::UnsupportedDriver`] for any database whose driver
    /// is not wired up in this build (currently: `mssql`).
    /// Returns [`DbError::PoolBuild`] if `sqlx` rejects a pool configuration.
    pub fn build(databases: &HashMap<String, DatabaseConfig>) -> Result<Self, DbError> {
        install_default_drivers();
        let mut entries = HashMap::with_capacity(databases.len());
        for (name, cfg) in databases {
            if matches!(cfg.driver, Driver::Mssql) {
                return Err(DbError::UnsupportedDriver {
                    driver: cfg.driver.as_str(),
                });
            }
            let pool = AnyPoolOptions::new()
                .max_connections(cfg.max_connections)
                .acquire_timeout(Duration::from_secs(cfg.acquire_timeout_secs))
                .connect_lazy(cfg.url.expose_secret())
                .map_err(|source| DbError::PoolBuild {
                    name: name.clone(),
                    source,
                })?;
            entries.insert(
                name.clone(),
                PoolEntry {
                    driver: cfg.driver,
                    pool,
                },
            );
        }
        Ok(Self { entries })
    }

    /// Pings every configured pool and returns one [`PoolStatus`] per entry,
    /// sorted by name for stable rendering.
    #[instrument(skip(self))]
    pub async fn ping_all(&self) -> Vec<PoolStatus> {
        let mut out = Vec::with_capacity(self.entries.len());
        for (name, entry) in &self.entries {
            out.push(ping(name, entry.driver, &entry.pool).await);
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

#[instrument(skip(pool))]
async fn ping(name: &str, driver: Driver, pool: &AnyPool) -> PoolStatus {
    match sqlx::query("SELECT 1").execute(pool).await {
        Ok(_) => PoolStatus {
            name: name.to_owned(),
            driver,
            online: true,
            error: None,
        },
        Err(err) => {
            warn!(name, driver = driver.as_str(), error = %err, "database ping failed");
            PoolStatus {
                name: name.to_owned(),
                driver,
                online: false,
                error: Some(err.to_string()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PoolRegistry;
    use crate::config::{DatabaseConfig, Driver};
    use secrecy::Secret;
    use std::collections::HashMap;

    #[test]
    fn rejects_mssql_driver() {
        let mut dbs = HashMap::new();
        dbs.insert(
            "erp".to_owned(),
            DatabaseConfig {
                driver: Driver::Mssql,
                url: Secret::new("mssql://x".to_owned()),
                max_connections: 1,
                acquire_timeout_secs: 1,
            },
        );
        let err = PoolRegistry::build(&dbs).expect_err("mssql must be rejected");
        assert!(err.to_string().contains("mssql"), "got: {err}");
    }

    #[test]
    fn builds_empty_registry() {
        let dbs = HashMap::new();
        let _registry = PoolRegistry::build(&dbs).expect("empty registry builds");
    }
}
