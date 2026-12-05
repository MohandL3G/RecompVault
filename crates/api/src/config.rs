//! Environment-driven configuration for `recompvault-api`.

use std::env;

/// Object storage configuration for RustFS / S3-compatible backends.
#[derive(Debug, Clone)]
pub struct S3Config {
    pub endpoint: String,
    pub bucket: String,
    pub region: String,
    pub access_key: String,
    pub secret_key: String,
}

/// Runtime configuration loaded from environment variables.
#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub database_url: String,
    pub jwt_secret: String,
    pub jwt_ttl_seconds: u64,
    pub allow_registration: bool,
    pub max_upload_bytes: usize,
    pub s3: Option<S3Config>,
}

impl Config {
    /// Reads configuration from process environment variables.
    pub fn from_env() -> Result<Self, String> {
        let host = env::var("HOST").unwrap_or_else(|_| "0.0.0.0".to_string());
        let port = env::var("PORT")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.parse::<u16>())
            .transpose()
            .map_err(|e| format!("invalid PORT: {e}"))?
            .unwrap_or(5060);

        let database_url = env::var("DATABASE_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "DATABASE_URL must be set".to_string())?;

        let jwt_secret = env::var("JWT_SECRET")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "JWT_SECRET must be set".to_string())?;

        let jwt_ttl_seconds = env::var("JWT_TTL_SECONDS")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.parse::<u64>())
            .transpose()
            .map_err(|e| format!("invalid JWT_TTL_SECONDS: {e}"))?
            .unwrap_or(60 * 60 * 24 * 7);

        let allow_registration = env::var("ALLOW_REGISTRATION")
            .ok()
            .map(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false);

        let max_upload_bytes = env::var("MAX_UPLOAD_BYTES")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.parse::<usize>())
            .transpose()
            .map_err(|e| format!("invalid MAX_UPLOAD_BYTES: {e}"))?
            .unwrap_or(256 * 1024 * 1024);

        let s3_access_key = env::var("S3_ACCESS_KEY").unwrap_or_default();
        let s3_secret_key = env::var("S3_SECRET_KEY").unwrap_or_default();
        let s3 = if !s3_access_key.trim().is_empty() && !s3_secret_key.trim().is_empty() {
            Some(S3Config {
                endpoint: env::var("S3_ENDPOINT")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "http://192.168.0.100:9000".to_string()),
                bucket: env::var("S3_BUCKET")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "recompvault".to_string()),
                region: env::var("S3_REGION")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "us-east-1".to_string()),
                access_key: s3_access_key,
                secret_key: s3_secret_key,
            })
        } else {
            None
        };

        Ok(Self {
            host,
            port,
            database_url,
            jwt_secret,
            jwt_ttl_seconds,
            allow_registration,
            max_upload_bytes,
            s3,
        })
    }
}
