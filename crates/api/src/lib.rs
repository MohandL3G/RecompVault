//! `recompvault-api`: Axum REST API, PostgreSQL 18 index, RustFS S3 client, and web portal.

pub mod auth;
pub mod config;
pub mod db;
pub mod error;
pub mod routes;
pub mod s3;

use std::sync::Arc;

use config::Config;
use db::VaultStore;
use s3::S3Client;

/// Shared application state injected into Axum handlers.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub store: Arc<dyn VaultStore>,
    pub s3: Option<S3Client>,
}

impl AppState {
    /// Builds an [`AppState`] from its components.
    pub fn new(config: Config, store: Arc<dyn VaultStore>, s3: Option<S3Client>) -> Self {
        Self {
            config: Arc::new(config),
            store,
            s3,
        }
    }
}
