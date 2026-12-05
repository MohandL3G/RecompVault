use serde::Serialize;
use thiserror::Error;

/// Errors returned by RecompVault desktop backend operations and Tauri commands.
#[derive(Debug, Error)]
pub enum DesktopError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("HTTP request error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("save engine error: {0}")]
    Save(#[from] recompvault_core::saves::SaveError),

    #[error("manifest error: {0}")]
    Manifest(#[from] recompvault_core::manifest::ManifestError),

    #[error("API error ({status}): {message}")]
    Api { status: u16, message: String },

    #[error("not found: {0}")]
    NotFound(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("game `{0}` is already running")]
    AlreadyRunning(String),

    #[error("authentication required: {0}")]
    AuthRequired(String),
}

impl Serialize for DesktopError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}
