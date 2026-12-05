use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use recompvault_core::models::{PlaytimePushRequest, UserProfile};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::error::DesktopError;
use crate::library::LibraryStore;

pub const DEFAULT_API_URL: &str = "https://recompapi.mohandl3g.ly";
pub const CONFIG_FILENAME: &str = "config.json";
pub const LIBRARY_FILENAME: &str = "library.json";
pub const BACKUPS_DIRNAME: &str = ".backups";
pub const MAX_LOCAL_BACKUPS_PER_GAME: usize = 10;

/// Persisted desktop configuration (`config.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_api_url")]
    pub api_url: String,
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub user: Option<UserProfile>,
    #[serde(default = "generate_device_id")]
    pub device_id: String,
    #[serde(default = "default_device_name")]
    pub device_name: String,
    #[serde(default)]
    pub pending_playtime: Vec<PlaytimePushRequest>,
}

fn default_api_url() -> String {
    DEFAULT_API_URL.to_string()
}

fn default_true() -> bool {
    true
}

fn generate_device_id() -> String {
    Uuid::new_v4().to_string()
}

pub fn default_device_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("recompvault-{}", std::env::consts::OS))
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            api_url: default_api_url(),
            close_to_tray: true,
            token: None,
            user: None,
            device_id: generate_device_id(),
            device_name: default_device_name(),
            pending_playtime: Vec::new(),
        }
    }
}

impl AppConfig {
    /// Normalizes `api_url` by trimming whitespace and trailing slashes.
    pub fn normalized_api_url(&self) -> String {
        let trimmed = self.api_url.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            DEFAULT_API_URL.to_string()
        } else {
            trimmed.to_string()
        }
    }

    pub fn is_authenticated(&self) -> bool {
        self.token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
    }
}

/// Active child process tracking metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunningGameInfo {
    pub slug: String,
    pub pid: Option<u32>,
    pub started_at: u64,
}

/// Shared Tauri managed state.
pub struct AppState {
    pub data_dir: PathBuf,
    pub config: Mutex<AppConfig>,
    pub library: Mutex<LibraryStore>,
    pub running_games: Mutex<HashMap<String, RunningGameInfo>>,
    pub http: reqwest::Client,
}

impl AppState {
    /// Initializes desktop state from the resolved data directory (or creates defaults).
    pub fn load_or_init() -> Result<Self, DesktopError> {
        let data_dir = resolve_app_data_dir();
        Self::load_from_dir(data_dir)
    }

    /// Initializes desktop state from an explicit directory (also used by unit tests).
    pub fn load_from_dir(data_dir: PathBuf) -> Result<Self, DesktopError> {
        fs::create_dir_all(&data_dir)?;

        let config_path = data_dir.join(CONFIG_FILENAME);
        let mut config: AppConfig = load_json_or_default(&config_path)?;
        if config.device_id.trim().is_empty() {
            config.device_id = generate_device_id();
        }
        if config.device_name.trim().is_empty() {
            config.device_name = default_device_name();
        }
        if config.api_url.trim().is_empty() {
            config.api_url = default_api_url();
        }
        if !config_path.exists() {
            write_json_atomic(&config_path, &config)?;
        }

        let library_path = data_dir.join(LIBRARY_FILENAME);
        let library: LibraryStore = load_json_or_default(&library_path)?;
        if !library_path.exists() {
            write_json_atomic(&library_path, &library)?;
        }

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent("RecompVault-Desktop/0.0.1")
            .build()?;

        Ok(Self {
            data_dir,
            config: Mutex::new(config),
            library: Mutex::new(library),
            running_games: Mutex::new(HashMap::new()),
            http,
        })
    }

    pub fn config_path(&self) -> PathBuf {
        self.data_dir.join(CONFIG_FILENAME)
    }

    pub fn library_path(&self) -> PathBuf {
        self.data_dir.join(LIBRARY_FILENAME)
    }

    pub fn backup_root(&self) -> PathBuf {
        self.data_dir.join(BACKUPS_DIRNAME)
    }

    pub fn save_config(&self, config: &AppConfig) -> Result<(), DesktopError> {
        write_json_atomic(&self.config_path(), config)
    }

    pub fn save_library(&self, library: &LibraryStore) -> Result<(), DesktopError> {
        write_json_atomic(&self.library_path(), library)
    }
}

/// Resolves the RecompVault application data directory (`$XDG_DATA_HOME/RecompVault` or `%APPDATA%/RecompVault`).
pub fn resolve_app_data_dir() -> PathBuf {
    if let Some(override_dir) = std::env::var_os("RECOMPVAULT_DATA_DIR") {
        let p = PathBuf::from(override_dir);
        if !p.as_os_str().is_empty() {
            return p;
        }
    }

    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        let p = PathBuf::from(xdg);
        if !p.as_os_str().is_empty() {
            return p.join("RecompVault");
        }
    }

    if let Some(data_dir) = dirs::data_dir() {
        return data_dir.join("RecompVault");
    }

    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".local")
        .join("share")
        .join("RecompVault")
}

/// Loads JSON from `path`, preserving corrupted files as `.corrupted.<ts>` instead of silently losing evidence.
pub fn load_json_or_default<T: DeserializeOwned + Default>(path: &Path) -> Result<T, DesktopError> {
    if !path.exists() {
        return Ok(T::default());
    }

    let raw = fs::read_to_string(path)?;
    if raw.trim().is_empty() {
        return Ok(T::default());
    }

    match serde_json::from_str::<T>(&raw) {
        Ok(val) => Ok(val),
        Err(err) => {
            let corrupt_name = format!(
                "{}.corrupted.{}",
                path.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("state.json"),
                unix_epoch_secs()
            );
            let backup_path = path.with_file_name(corrupt_name);
            let _ = fs::copy(path, &backup_path);
            Err(DesktopError::Json(err))
        }
    }
}

/// Atomically writes JSON to `path` via a temporary sibling file and rename.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), DesktopError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("data"),
        Uuid::new_v4()
    );
    let tmp_path = path.with_file_name(tmp_name);
    let bytes = serde_json::to_vec_pretty(value)?;
    fs::write(&tmp_path, bytes)?;
    fs::rename(&tmp_path, path)?;
    Ok(())
}

pub fn unix_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
