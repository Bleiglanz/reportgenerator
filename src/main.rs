//! Binary entrypoint.
//!
//! Loads `application.toml` (path overridable via the `REPORTGEN_CONFIG`
//! environment variable), builds the pool registry and `axum` router, and
//! serves until shut down. Per `spec.txt §3.1`, `anyhow::Result` is permitted
//! at the binary boundary; library code returns typed errors.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use reportgenerator::config::AppConfig;
use reportgenerator::db::PoolRegistry;
use reportgenerator::web::{router, AppState};
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

const DEFAULT_CONFIG_PATH: &str = "config/application.toml";
const CONFIG_ENV_VAR: &str = "REPORTGEN_CONFIG";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let config_path = std::env::var(CONFIG_ENV_VAR)
        .map_or_else(|_| PathBuf::from(DEFAULT_CONFIG_PATH), PathBuf::from);

    let config = AppConfig::load(&config_path)
        .with_context(|| format!("loading config from {}", config_path.display()))?;

    info!(
        config = %config_path.display(),
        bind = %config.server.bind,
        databases = config.databases.len(),
        "starting reportgenerator",
    );

    let pools = Arc::new(
        PoolRegistry::build(&config.databases).context("building database pool registry")?,
    );

    let app = router(AppState::new(pools));
    let listener = TcpListener::bind(config.server.bind)
        .await
        .with_context(|| format!("binding {}", config.server.bind))?;

    info!(addr = %config.server.bind, "listening");
    axum::serve(listener, app)
        .await
        .context("running HTTP server")?;
    Ok(())
}
