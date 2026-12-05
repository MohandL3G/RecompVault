//! Binary entrypoint for `recompvault-api`.

use std::net::SocketAddr;
use std::sync::Arc;

use recompvault_api::config::Config;
use recompvault_api::db::PgStore;
use recompvault_api::routes::build_router;
use recompvault_api::s3::S3Client;
use recompvault_api::AppState;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("recompvault_api=info,tower_http=info")),
        )
        .init();

    let config = Config::from_env().map_err(|e| format!("configuration error: {e}"))?;

    tracing::info!("connecting to PostgreSQL and running migrations");
    let store = PgStore::connect_and_migrate(&config.database_url).await?;

    let s3 = match &config.s3 {
        Some(s3_cfg) => {
            let client = S3Client::new(s3_cfg)?;
            tracing::info!(
                endpoint = %s3_cfg.endpoint,
                bucket = %s3_cfg.bucket,
                region = %s3_cfg.region,
                "verifying RustFS S3 bucket"
            );
            client.ensure_bucket().await?;
            Some(client)
        }
        None => {
            tracing::warn!("S3_ACCESS_KEY / S3_SECRET_KEY not configured; save upload/download routes disabled");
            None
        }
    };

    let addr: SocketAddr = format!("{}:{}", config.host, config.port).parse()?;
    let state = AppState::new(config, Arc::new(store), s3);
    let router = build_router(state);

    let listener = TcpListener::bind(addr).await?;
    tracing::info!(%addr, version = env!("CARGO_PKG_VERSION"), "RecompVault API listening");
    axum::serve(listener, router).await?;
    Ok(())
}
