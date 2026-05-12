//! Database pool registry and ping/health checks.
//!
//! Three backends sit behind one [`PoolRegistry`]:
//! - `PostgreSQL` and `SQLite` via `sqlx` (lazy [`sqlx::AnyPool`]).
//! - Microsoft SQL Server via `bb8_tiberius` (`tiberius` has no built-in pool;
//!   `bb8` provides one).
//!
//! Pools are constructed lazily — the registry builds even when targets are
//! unreachable, and reachability is reported per request by
//! [`PoolRegistry::ping_all`].

use std::collections::HashMap;
use std::time::Duration;

use bb8::Pool;
use bb8_tiberius::ConnectionManager;
use secrecy::ExposeSecret;
use sqlx::any::{install_default_drivers, AnyPoolOptions};
use sqlx::AnyPool;
use tiberius::{AuthMethod, Config};
use tracing::{instrument, warn};

use crate::config::{DatabaseConfig, Driver};

const DEFAULT_MSSQL_PORT: u16 = 1433;

/// Pool registry — owns one lazy connection pool per configured database.
#[derive(Debug)]
pub struct PoolRegistry {
    entries: HashMap<String, PoolEntry>,
}

#[derive(Debug)]
struct PoolEntry {
    driver: Driver,
    backend: Backend,
}

#[derive(Debug)]
enum Backend {
    Sqlx(AnyPool),
    Mssql(Pool<ConnectionManager>),
}

/// Snapshot of a single pool's current reachability.
#[derive(Debug, Clone)]
pub struct PoolStatus {
    /// The pool's identifier — the string key from `[databases.<id>]`. This is
    /// what report queries reference via `database = "<id>"`.
    pub id: String,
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
    /// `sqlx` rejected the pool configuration (e.g. malformed URL).
    #[error("failed to build sqlx pool `{name}`")]
    SqlxPoolBuild {
        /// Logical pool name.
        name: String,
        /// Underlying `sqlx` error.
        #[source]
        source: sqlx::Error,
    },
    /// `bb8_tiberius` rejected the connection-manager configuration.
    #[error("failed to build mssql pool `{name}`")]
    MssqlPoolBuild {
        /// Logical pool name.
        name: String,
        /// Underlying `bb8_tiberius` error.
        #[source]
        source: bb8_tiberius::Error,
    },
    /// The configured URL for an `MSSQL` database could not be parsed.
    #[error("invalid mssql URL for `{name}`")]
    InvalidMssqlUrl {
        /// Logical pool name.
        name: String,
        /// Underlying URL-parse error.
        #[source]
        source: url::ParseError,
    },
    /// An `MSSQL` URL is missing a required component.
    #[error("mssql URL for `{name}` is missing a host component")]
    MssqlUrlMissingHost {
        /// Logical pool name.
        name: String,
    },
}

impl PoolRegistry {
    /// Builds a registry of lazy pools, one per database in `databases`.
    ///
    /// Pools are constructed without contacting the targets, so this function
    /// returns even when databases are unreachable; reachability is reported
    /// by [`Self::ping_all`] at request time.
    ///
    /// # Errors
    ///
    /// Returns [`DbError::SqlxPoolBuild`] if `sqlx` rejects a `Postgres` or
    /// `SQLite` pool configuration.
    /// Returns [`DbError::MssqlPoolBuild`] if `tiberius` rejects an `MSSQL`
    /// connection manager.
    /// Returns [`DbError::InvalidMssqlUrl`] or [`DbError::MssqlUrlMissingHost`]
    /// when an `mssql://` URL is malformed.
    pub fn build(databases: &HashMap<String, DatabaseConfig>) -> Result<Self, DbError> {
        install_default_drivers();
        let mut entries = HashMap::with_capacity(databases.len());
        for (name, cfg) in databases {
            let backend = match cfg.driver {
                Driver::Postgres | Driver::Sqlite => build_sqlx(name, cfg)?,
                Driver::Mssql => build_mssql(name, cfg)?,
            };
            entries.insert(
                name.clone(),
                PoolEntry {
                    driver: cfg.driver,
                    backend,
                },
            );
        }
        Ok(Self { entries })
    }

    /// Pings every configured pool and returns one [`PoolStatus`] per entry,
    /// sorted by id for stable rendering.
    #[instrument(skip(self))]
    pub async fn ping_all(&self) -> Vec<PoolStatus> {
        let mut out = Vec::with_capacity(self.entries.len());
        for (id, entry) in &self.entries {
            out.push(ping(id, entry).await);
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }
}

fn build_sqlx(name: &str, cfg: &DatabaseConfig) -> Result<Backend, DbError> {
    let pool = AnyPoolOptions::new()
        .max_connections(cfg.max_connections)
        .acquire_timeout(Duration::from_secs(cfg.acquire_timeout_secs))
        .connect_lazy(cfg.url.expose_secret())
        .map_err(|source| DbError::SqlxPoolBuild {
            name: name.to_owned(),
            source,
        })?;
    Ok(Backend::Sqlx(pool))
}

fn build_mssql(name: &str, cfg: &DatabaseConfig) -> Result<Backend, DbError> {
    let tib_cfg = parse_mssql_url(name, cfg.url.expose_secret())?;
    let manager = ConnectionManager::build(tib_cfg).map_err(|source| DbError::MssqlPoolBuild {
        name: name.to_owned(),
        source,
    })?;
    let pool = Pool::builder()
        .max_size(cfg.max_connections)
        .connection_timeout(Duration::from_secs(cfg.acquire_timeout_secs))
        .build_unchecked(manager);
    Ok(Backend::Mssql(pool))
}

fn parse_mssql_url(name: &str, raw: &str) -> Result<Config, DbError> {
    let parsed = url::Url::parse(raw).map_err(|source| DbError::InvalidMssqlUrl {
        name: name.to_owned(),
        source,
    })?;
    let host = parsed
        .host_str()
        .ok_or_else(|| DbError::MssqlUrlMissingHost {
            name: name.to_owned(),
        })?;
    let mut config = Config::new();
    config.host(host);
    config.port(parsed.port().unwrap_or(DEFAULT_MSSQL_PORT));
    let database = parsed.path().trim_start_matches('/');
    if !database.is_empty() {
        config.database(database);
    }
    if !parsed.username().is_empty() {
        config.authentication(AuthMethod::sql_server(
            parsed.username(),
            parsed.password().unwrap_or(""),
        ));
    }
    // SECURITY: MVP default trusts the server certificate so dev instances with
    // self-signed certs are reachable out of the box. Flip this when per-database
    // TLS configuration lands.
    config.trust_cert();
    Ok(config)
}

#[instrument(skip(entry))]
async fn ping(id: &str, entry: &PoolEntry) -> PoolStatus {
    let result = match &entry.backend {
        Backend::Sqlx(pool) => ping_sqlx(pool).await,
        Backend::Mssql(pool) => ping_mssql(pool).await,
    };
    match result {
        Ok(()) => PoolStatus {
            id: id.to_owned(),
            driver: entry.driver,
            online: true,
            error: None,
        },
        Err(err) => {
            warn!(id, driver = entry.driver.as_str(), error = %err, "database ping failed");
            PoolStatus {
                id: id.to_owned(),
                driver: entry.driver,
                online: false,
                error: Some(err),
            }
        }
    }
}

async fn ping_sqlx(pool: &AnyPool) -> Result<(), String> {
    sqlx::query("SELECT 1")
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

async fn ping_mssql(pool: &Pool<ConnectionManager>) -> Result<(), String> {
    let mut conn = pool.get().await.map_err(|e| e.to_string())?;
    let stream = conn
        .simple_query("SELECT 1")
        .await
        .map_err(|e| e.to_string())?;
    stream
        .into_first_result()
        .await
        .map(|_rows| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::{parse_mssql_url, PoolRegistry};
    use crate::config::{DatabaseConfig, Driver};
    use secrecy::Secret;
    use std::collections::HashMap;

    #[test]
    fn builds_empty_registry() {
        let dbs = HashMap::new();
        let _registry = PoolRegistry::build(&dbs).expect("empty registry builds");
    }

    // Requires a tokio runtime because `bb8::Pool` spawns a background reaper
    // task on construction, even with `build_unchecked`.
    #[tokio::test]
    async fn builds_mssql_pool_lazily() {
        let mut dbs = HashMap::new();
        dbs.insert(
            "erp".to_owned(),
            DatabaseConfig {
                driver: Driver::Mssql,
                url: Secret::new("mssql://sa:secret@127.0.0.1:1433/erp".to_owned()),
                max_connections: 2,
                acquire_timeout_secs: 1,
            },
        );
        let _registry = PoolRegistry::build(&dbs).expect("mssql pool builds lazily");
    }

    #[test]
    fn parse_mssql_url_extracts_components() {
        let cfg = parse_mssql_url("erp", "mssql://sa:hunter2@db.intern:1433/warehouse")
            .expect("valid URL");
        let dbg = format!("{cfg:?}");
        // The Debug output for tiberius::Config includes the host, port and database.
        assert!(dbg.contains("db.intern"), "host missing from {dbg}");
        assert!(dbg.contains("1433"), "port missing from {dbg}");
        assert!(dbg.contains("warehouse"), "database missing from {dbg}");
    }

    #[test]
    fn parse_mssql_url_rejects_garbage() {
        let err = parse_mssql_url("x", "not a url").expect_err("garbage URL must fail");
        assert!(matches!(err, super::DbError::InvalidMssqlUrl { .. },));
    }

    #[test]
    fn parse_mssql_url_requires_host() {
        let err = parse_mssql_url("x", "mssql:///nohost").expect_err("missing host must fail");
        assert!(matches!(err, super::DbError::MssqlUrlMissingHost { .. },));
    }
}
