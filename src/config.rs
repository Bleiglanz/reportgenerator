//! Application configuration loader.
//!
//! Parses `application.toml` into a typed [`AppConfig`]. Future additions
//! (env-var overrides, layered file lookup, `reports.toml`, `smtp.toml`)
//! plug in here.

use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use secrecy::Secret;
use serde::Deserialize;

/// Top-level application configuration parsed from `application.toml`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfig {
    /// HTTP server settings.
    pub server: ServerConfig,
    /// Configured database connections, keyed by logical name.
    #[serde(default)]
    pub databases: HashMap<String, DatabaseConfig>,
}

/// HTTP server settings.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    /// Address to bind the HTTP listener to (e.g. `127.0.0.1:8080`).
    pub bind: SocketAddr,
}

/// A single named database connection.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct DatabaseConfig {
    /// Driver identifier — controls which `sqlx` backend is used.
    pub driver: Driver,
    /// Connection URL. Wrapped in [`Secret`] because it usually carries credentials.
    pub url: Secret<String>,
    /// Upper bound on simultaneous connections held by the pool.
    #[serde(default = "default_max_connections")]
    pub max_connections: u32,
    /// How long to wait when acquiring a connection from the pool, in seconds.
    #[serde(default = "default_acquire_timeout_secs")]
    pub acquire_timeout_secs: u64,
}

/// Database driver kind. The supported set is closed: `postgres`, `sqlite`,
/// `mssql`. Anything else fails at config-load time via `deny_unknown_fields`
/// on this enum's representation.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Driver {
    /// `PostgreSQL` via `sqlx`.
    Postgres,
    /// `SQLite` via `sqlx`.
    Sqlite,
    /// Microsoft SQL Server via `tiberius` + `bb8-tiberius`.
    Mssql,
}

impl Driver {
    /// Returns the lowercase driver identifier suitable for display and logging.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Sqlite => "sqlite",
            Self::Mssql => "mssql",
        }
    }
}

const fn default_max_connections() -> u32 {
    8
}

const fn default_acquire_timeout_secs() -> u64 {
    5
}

/// Errors that can occur while loading application configuration.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// I/O error while reading the configuration file.
    #[error("failed to read config file {path}")]
    Read {
        /// Path that was being read.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// TOML parse / shape error.
    #[error("failed to parse config file {path}")]
    Parse {
        /// Path that was being parsed.
        path: PathBuf,
        /// Underlying TOML deserialization error.
        #[source]
        source: toml::de::Error,
    },
}

impl AppConfig {
    /// Loads an [`AppConfig`] from the TOML file at `path`.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Read`] if the file cannot be read.
    /// Returns [`ConfigError::Parse`] if the TOML is malformed or does not
    /// match the expected shape.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        let text = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        toml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.to_path_buf(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{AppConfig, Driver};
    use secrecy::ExposeSecret;

    #[test]
    fn driver_as_str_round_trip() {
        assert_eq!(Driver::Postgres.as_str(), "postgres");
        assert_eq!(Driver::Sqlite.as_str(), "sqlite");
        assert_eq!(Driver::Mssql.as_str(), "mssql");
    }

    #[test]
    fn rejects_unsupported_driver() {
        let src = r#"
            [server]
            bind = "127.0.0.1:8080"

            [databases.x]
            driver = "mysql"
            url = "mysql://x"
        "#;
        let err = toml::from_str::<AppConfig>(src).expect_err("must reject mysql");
        assert!(err.to_string().contains("mysql"), "got: {err}");
    }

    #[test]
    fn parses_minimal_config() {
        let src = r#"
            [server]
            bind = "127.0.0.1:8080"
        "#;
        let cfg: AppConfig = toml::from_str(src).expect("parses");
        assert_eq!(cfg.server.bind.port(), 8080);
        assert!(cfg.databases.is_empty());
    }

    #[test]
    fn parses_databases_with_defaults() {
        let src = r#"
            [server]
            bind = "127.0.0.1:8080"

            [databases.local]
            driver = "sqlite"
            url = "sqlite::memory:"
        "#;
        let cfg: AppConfig = toml::from_str(src).expect("parses");
        let local = &cfg.databases["local"];
        assert_eq!(local.driver, Driver::Sqlite);
        assert_eq!(local.url.expose_secret(), "sqlite::memory:");
        assert_eq!(local.max_connections, 8);
        assert_eq!(local.acquire_timeout_secs, 5);
    }

    #[test]
    fn rejects_unknown_fields() {
        let src = r#"
            [server]
            bind = "127.0.0.1:8080"
            extra = "nope"
        "#;
        let err = toml::from_str::<AppConfig>(src).expect_err("must reject");
        assert!(err.to_string().contains("extra"), "got: {err}");
    }
}
