use std::fs;
use std::path::{Path, PathBuf};

use chrono::DateTime;
use recompvault_core::models::{
    ApiErrorResponse, AuthSessionResponse, ConflictDecision, DeviceInfo, HealthResponse,
    LoginRequest, PlaytimePushRequest, PlaytimePushResponse, RegisterDeviceRequest,
    RegisterRequest, SaveSnapshotInfo, SyncConflictInfo, SyncStatus, UserProfile,
};
use recompvault_core::saves::{
    backup_local_saves, compute_directory_content_hash, inspect_save_archive, pack_save_archive,
    pack_save_bytes, restore_save_archive_safely, SaveError,
};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::error::DesktopError;
use crate::library::{push_game_metadata_to_cloud, resolve_save_dir_for_game, LocalGame};
use crate::state::{unix_epoch_secs, AppConfig, AppState, MAX_LOCAL_BACKUPS_PER_GAME};

/// Server auth status returned by `GET /api/v1/auth/status`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthServerStatus {
    pub needs_setup: bool,
    pub allow_registration: bool,
}

/// Combined local account & settings state returned to the UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountSettingsView {
    pub api_url: String,
    pub close_to_tray: bool,
    pub device_id: String,
    pub device_name: String,
    pub authenticated: bool,
    pub user: Option<UserProfile>,
    pub pending_playtime_count: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateSettingsInput {
    pub api_url: String,
    pub close_to_tray: bool,
    pub device_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiCheckResult {
    pub reachable: bool,
    pub health: Option<HealthResponse>,
    pub auth_status: Option<AuthServerStatus>,
    pub error: Option<String>,
}

/// Local backup zip metadata displayed in the Save Manager panel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalBackupInfo {
    pub id: String,
    pub file_name: String,
    pub path: String,
    pub size_bytes: u64,
    pub created_at: u64,
    pub created_utc: String,
    pub content_hash: Option<String>,
    pub file_count: Option<u32>,
}

fn format_utc_timestamp(epoch_secs: u64) -> String {
    let secs = i64::try_from(epoch_secs).unwrap_or(0);
    DateTime::from_timestamp(secs, 0)
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_else(|| epoch_secs.to_string())
}

/// Combined local backups + cloud snapshots listing for a game.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameSavesListing {
    pub slug: String,
    pub resolved_save_dir: Option<String>,
    pub local_hash: Option<String>,
    pub last_synced_hash: Option<String>,
    pub local_backups: Vec<LocalBackupInfo>,
    pub cloud_snapshots: Vec<SaveSnapshotInfo>,
    pub cloud_error: Option<String>,
}

/// Result of `prepare_launch` before spawning the game process.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrepareLaunchResult {
    pub ready: bool,
    pub sync_status: SyncStatus,
    pub conflict: Option<SyncConflictInfo>,
    pub backup_path: Option<String>,
    pub message: String,
}

/// Result of `sync_now` manual cloud synchronization.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncNowResult {
    pub sync_status: SyncStatus,
    pub conflict: Option<SyncConflictInfo>,
    pub snapshot: Option<SaveSnapshotInfo>,
    pub backup_path: Option<String>,
    pub message: String,
}

/// Pure conflict & sync decision state machine.
pub fn evaluate_sync_state(
    local_hash: Option<&str>,
    last_synced_hash: Option<&str>,
    cloud_snapshot: Option<&SaveSnapshotInfo>,
) -> SyncStatus {
    match (local_hash, cloud_snapshot) {
        (None, None) => SyncStatus::UpToDate,
        (Some(_), None) => SyncStatus::UploadNeeded,
        (None, Some(_)) => SyncStatus::DownloadNeeded,
        (Some(local), Some(cloud)) => {
            if local == cloud.content_hash {
                return SyncStatus::UpToDate;
            }
            match last_synced_hash {
                Some(synced) if synced == cloud.content_hash => SyncStatus::UploadNeeded,
                Some(synced) if synced == local => SyncStatus::DownloadNeeded,
                _ => SyncStatus::Conflict,
            }
        }
    }
}

/// Computes the deterministic save `content_hash` for a directory, returning `Ok(None)` when empty/missing.
pub fn compute_local_hash_optional(save_dir: &Path) -> Result<Option<String>, DesktopError> {
    match compute_directory_content_hash(save_dir) {
        Ok(hash) => Ok(Some(hash)),
        Err(SaveError::InvalidSourceDir(_)) | Err(SaveError::NoSaveFilesFound(_)) => Ok(None),
        Err(err) => Err(DesktopError::Save(err)),
    }
}

/// Lists local backup `.zip` files under `backup_root/<slug>/`, sorted newest first.
pub fn list_local_backups(backup_root: &Path, slug: &str) -> Result<Vec<LocalBackupInfo>, DesktopError> {
    let dir = backup_root.join(slug);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut items = Vec::new();
    for entry_res in fs::read_dir(&dir)? {
        let entry = entry_res?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_zip = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        if !is_zip {
            continue;
        }

        let file_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let meta = fs::metadata(&path)?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let inspected = inspect_save_archive(&path).ok();
        let created_at = inspected.as_ref().map(|m| m.created_at).unwrap_or(mtime);
        items.push(LocalBackupInfo {
            id: file_name.clone(),
            file_name,
            path: path.to_string_lossy().to_string(),
            size_bytes: meta.len(),
            created_at,
            created_utc: format_utc_timestamp(created_at),
            content_hash: inspected.as_ref().map(|m| m.content_hash.clone()),
            file_count: inspected.as_ref().map(|m| m.file_count),
        });
    }

    items.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b.file_name.cmp(&a.file_name))
    });
    Ok(items)
}

/// Prunes local backups for `slug`, keeping at most `keep` newest `.zip` archives.
pub fn prune_local_backups(backup_root: &Path, slug: &str, keep: usize) -> Result<usize, DesktopError> {
    let items = list_local_backups(backup_root, slug)?;
    let mut removed = 0usize;
    for old in items.into_iter().skip(keep) {
        let p = PathBuf::from(&old.path);
        if p.is_file() && fs::remove_file(&p).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Creates a local backup archive in `.backups/<slug>/` via `recompvault_core::saves::pack_save_archive`
/// and prunes older backups to keep the newest `MAX_LOCAL_BACKUPS_PER_GAME`.
pub fn create_local_backup_for_game(
    game: &LocalGame,
    backup_root: &Path,
) -> Result<Option<LocalBackupInfo>, DesktopError> {
    let Some(save_dir) = resolve_save_dir_for_game(game)? else {
        return Ok(None);
    };
    if !save_dir.is_dir() {
        return Ok(None);
    }

    let hash_opt = compute_local_hash_optional(&save_dir)?;
    let Some(hash) = hash_opt else {
        return Ok(None);
    };

    let short_hash: String = hash.chars().take(8).collect();
    let game_backup_dir = backup_root.join(&game.slug);
    fs::create_dir_all(&game_backup_dir)?;

    let ts = unix_epoch_secs();
    let base = format!("backup-{ts}-{short_hash}");
    let mut target = game_backup_dir.join(format!("{base}.zip"));
    let mut suffix = 1u32;
    while target.exists() {
        target = game_backup_dir.join(format!("{base}-{suffix}.zip"));
        suffix += 1;
    }

    let manifest = match pack_save_archive(
        &save_dir,
        &target,
        &game.slug,
        "local-backup",
        game.save_path_template.as_deref(),
    ) {
        Ok(m) => m,
        Err(SaveError::NoSaveFilesFound(_)) => return Ok(None),
        Err(err) => return Err(DesktopError::Save(err)),
    };

    let _ = prune_local_backups(backup_root, &game.slug, MAX_LOCAL_BACKUPS_PER_GAME);

    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let size_bytes = fs::metadata(&target).map(|m| m.len()).unwrap_or(0);

    Ok(Some(LocalBackupInfo {
        id: file_name.clone(),
        file_name,
        path: target.to_string_lossy().to_string(),
        size_bytes,
        created_at: manifest.created_at,
        created_utc: format_utc_timestamp(manifest.created_at),
        content_hash: Some(manifest.content_hash),
        file_count: Some(manifest.file_count),
    }))
}

async fn parse_api_error(resp: reqwest::Response) -> DesktopError {
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    if let Ok(parsed) = serde_json::from_str::<ApiErrorResponse>(&body) {
        return DesktopError::Api {
            status,
            message: parsed.error,
        };
    }
    DesktopError::Api {
        status,
        message: if body.is_empty() {
            format!("HTTP {status}")
        } else {
            body
        },
    }
}

pub async fn fetch_cloud_snapshots(
    config: &AppConfig,
    http: &reqwest::Client,
    slug: &str,
) -> Result<Vec<SaveSnapshotInfo>, DesktopError> {
    let token = config
        .token
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| DesktopError::AuthRequired("not signed in".to_string()))?;

    let url = format!("{}/api/v1/saves/{}", config.normalized_api_url(), slug);
    let resp = http.get(&url).bearer_auth(token).send().await?;
    if !resp.status().is_success() {
        return Err(parse_api_error(resp).await);
    }
    let list: Vec<SaveSnapshotInfo> = resp.json().await?;
    Ok(list)
}

pub async fn upload_game_save_to_cloud(
    config: &AppConfig,
    http: &reqwest::Client,
    game: &LocalGame,
    force: bool,
    notes: Option<&str>,
) -> Result<Option<(SaveSnapshotInfo, String)>, DesktopError> {
    let token = config
        .token
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| DesktopError::AuthRequired("not signed in".to_string()))?;

    let Some(save_dir) = resolve_save_dir_for_game(game)? else {
        return Ok(None);
    };
    if !save_dir.is_dir() {
        return Ok(None);
    }

    let (bytes, manifest) = match pack_save_bytes(
        &save_dir,
        &game.slug,
        &config.device_id,
        game.save_path_template.as_deref(),
    ) {
        Ok(res) => res,
        Err(SaveError::NoSaveFilesFound(_)) => return Ok(None),
        Err(err) => return Err(DesktopError::Save(err)),
    };

    // Ensure the game exists on the server before uploading saves.
    let _ = push_game_metadata_to_cloud(config, http, game).await;

    let url = format!("{}/api/v1/saves/{}", config.normalized_api_url(), game.slug);
    let mut req = http
        .put(&url)
        .bearer_auth(token)
        .header("Content-Type", "application/zip")
        .header("X-Device-Id", &config.device_id)
        .header("X-Content-Hash", &manifest.content_hash)
        .header("X-Force", if force { "true" } else { "false" });

    if let Some(base_id) = &game.last_synced_snapshot_id {
        req = req.header("X-Base-Snapshot-Id", base_id);
    }
    if let Some(note_str) = notes.filter(|s| !s.trim().is_empty()) {
        req = req.header("X-Notes", note_str);
    }

    let resp = req.body(bytes).send().await?;
    if !resp.status().is_success() {
        return Err(parse_api_error(resp).await);
    }

    let snapshot: SaveSnapshotInfo = resp.json().await?;
    Ok(Some((snapshot, manifest.content_hash)))
}

pub async fn download_and_restore_cloud_snapshot(
    config: &AppConfig,
    http: &reqwest::Client,
    game: &LocalGame,
    snapshot_id: &str,
    backup_root: &Path,
) -> Result<(Option<PathBuf>, String), DesktopError> {
    let token = config
        .token
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| DesktopError::AuthRequired("not signed in".to_string()))?;

    let save_dir = resolve_save_dir_for_game(game)?.ok_or_else(|| {
        DesktopError::InvalidInput("save path template is not configured for this game".to_string())
    })?;

    let url = format!(
        "{}/api/v1/saves/{}/{}",
        config.normalized_api_url(),
        game.slug,
        snapshot_id
    );
    let resp = http.get(&url).bearer_auth(token).send().await?;
    if !resp.status().is_success() {
        return Err(parse_api_error(resp).await);
    }
    let bytes = resp.bytes().await?;

    let tmp_zip = backup_root.join(format!(".download-{}-{}.zip", game.slug, unix_epoch_secs()));
    if let Some(parent) = tmp_zip.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&tmp_zip, &bytes)?;

    let restore_res =
        restore_save_archive_safely(&tmp_zip, &save_dir, backup_root, &game.slug);
    let _ = fs::remove_file(&tmp_zip);
    let restore = restore_res?;
    let _ = prune_local_backups(backup_root, &game.slug, MAX_LOCAL_BACKUPS_PER_GAME);

    let restored_hash = restore
        .manifest
        .map(|m| m.content_hash)
        .or_else(|| compute_local_hash_optional(&save_dir).ok().flatten())
        .unwrap_or_default();

    Ok((restore.backup_path, restored_hash))
}

/// Ensures the local device is registered on the server without creating duplicates on repeated logins.
pub async fn register_device_on_server(
    config: &AppConfig,
    http: &reqwest::Client,
) -> Result<Option<DeviceInfo>, DesktopError> {
    let Some(token) = config.token.as_deref().filter(|t| !t.trim().is_empty()) else {
        return Ok(None);
    };

    let url = format!("{}/api/v1/devices", config.normalized_api_url());
    if let Ok(list_resp) = http.get(&url).bearer_auth(token).send().await {
        if list_resp.status().is_success() {
            if let Ok(devices) = list_resp.json::<Vec<DeviceInfo>>().await {
                if let Some(existing) = devices.into_iter().find(|d| d.id == config.device_id) {
                    return Ok(Some(existing));
                }
            }
        }
    }

    let payload = RegisterDeviceRequest {
        name: config.device_name.clone(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
    };
    let resp = http.post(&url).bearer_auth(token).json(&payload).send().await?;
    if !resp.status().is_success() {
        return Err(parse_api_error(resp).await);
    }
    let info: DeviceInfo = resp.json().await?;
    Ok(Some(info))
}

/// Pushes playtime to `POST /api/v1/playtime`, queueing into `config.pending_playtime` if offline.
pub async fn push_playtime_or_queue(
    state: &AppState,
    req: PlaytimePushRequest,
) -> Result<Option<PlaytimePushResponse>, DesktopError> {
    let (token_opt, api_url, mut pending) = {
        let cfg = state.config.lock().await;
        (
            cfg.token.clone(),
            cfg.normalized_api_url(),
            cfg.pending_playtime.clone(),
        )
    };

    let Some(token) = token_opt.filter(|t| !t.trim().is_empty()) else {
        let mut cfg = state.config.lock().await;
        cfg.pending_playtime.push(req);
        state.save_config(&cfg)?;
        return Ok(None);
    };

    let url = format!("{api_url}/api/v1/playtime");

    // Attempt to flush any queued offline playtime items first.
    let mut still_pending = Vec::new();
    for item in pending.drain(..) {
        match state.http.post(&url).bearer_auth(&token).json(&item).send().await {
            Ok(resp) if resp.status().is_success() => {}
            _ => still_pending.push(item),
        }
    }

    let result = match state.http.post(&url).bearer_auth(&token).json(&req).send().await {
        Ok(resp) if resp.status().is_success() => {
            let parsed: PlaytimePushResponse = resp.json().await?;
            Ok(Some(parsed))
        }
        Ok(resp) => {
            still_pending.push(req);
            Err(parse_api_error(resp).await)
        }
        Err(err) => {
            still_pending.push(req);
            Err(DesktopError::Http(err))
        }
    };

    {
        let mut cfg = state.config.lock().await;
        cfg.pending_playtime = still_pending;
        let _ = state.save_config(&cfg);
    }

    result
}

/// Flushes queued offline playtime entries and syncs local game entries when signed in.
pub async fn flush_pending_sync(state: &AppState) {
    let (cfg_snapshot, games_snapshot) = {
        let cfg = state.config.lock().await.clone();
        let lib = state.library.lock().await.games.clone();
        (cfg, lib)
    };

    let Some(token) = cfg_snapshot
        .token
        .as_deref()
        .filter(|t| !t.trim().is_empty())
    else {
        return;
    };

    for g in &games_snapshot {
        let _ = push_game_metadata_to_cloud(&cfg_snapshot, &state.http, g).await;
    }

    if cfg_snapshot.pending_playtime.is_empty() {
        return;
    }

    let url = format!("{}/api/v1/playtime", cfg_snapshot.normalized_api_url());
    let mut remaining = Vec::new();
    for item in cfg_snapshot.pending_playtime {
        match state
            .http
            .post(&url)
            .bearer_auth(token)
            .json(&item)
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {}
            _ => remaining.push(item),
        }
    }

    let mut cfg = state.config.lock().await;
    cfg.pending_playtime = remaining;
    let _ = state.save_config(&cfg);
}

#[tauri::command]
pub async fn get_account_settings(
    state: State<'_, AppState>,
) -> Result<AccountSettingsView, DesktopError> {
    let cfg = state.config.lock().await;
    Ok(AccountSettingsView {
        api_url: cfg.normalized_api_url(),
        close_to_tray: cfg.close_to_tray,
        device_id: cfg.device_id.clone(),
        device_name: cfg.device_name.clone(),
        authenticated: cfg.is_authenticated(),
        user: cfg.user.clone(),
        pending_playtime_count: cfg.pending_playtime.len(),
    })
}

#[tauri::command]
pub async fn update_app_settings(
    input: UpdateSettingsInput,
    state: State<'_, AppState>,
) -> Result<AccountSettingsView, DesktopError> {
    let mut cfg = state.config.lock().await;
    let trimmed_url = input.api_url.trim().trim_end_matches('/');
    if !trimmed_url.is_empty() {
        cfg.api_url = trimmed_url.to_string();
    }
    cfg.close_to_tray = input.close_to_tray;
    let trimmed_device = input.device_name.trim();
    if !trimmed_device.is_empty() {
        cfg.device_name = trimmed_device.to_string();
    }
    state.save_config(&cfg)?;

    Ok(AccountSettingsView {
        api_url: cfg.normalized_api_url(),
        close_to_tray: cfg.close_to_tray,
        device_id: cfg.device_id.clone(),
        device_name: cfg.device_name.clone(),
        authenticated: cfg.is_authenticated(),
        user: cfg.user.clone(),
        pending_playtime_count: cfg.pending_playtime.len(),
    })
}

#[tauri::command]
pub async fn check_api_connection(
    api_url_override: Option<String>,
    state: State<'_, AppState>,
) -> Result<ApiCheckResult, DesktopError> {
    let base_url = match api_url_override {
        Some(u) if !u.trim().is_empty() => u.trim().trim_end_matches('/').to_string(),
        _ => state.config.lock().await.normalized_api_url(),
    };

    let health_url = format!("{base_url}/api/health");
    let health = match state.http.get(&health_url).send().await {
        Ok(resp) if resp.status().is_success() => resp.json::<HealthResponse>().await.ok(),
        Ok(resp) => {
            return Ok(ApiCheckResult {
                reachable: false,
                health: None,
                auth_status: None,
                error: Some(format!("Health check returned HTTP {}", resp.status().as_u16())),
            });
        }
        Err(err) => {
            return Ok(ApiCheckResult {
                reachable: false,
                health: None,
                auth_status: None,
                error: Some(err.to_string()),
            });
        }
    };

    let status_url = format!("{base_url}/api/v1/auth/status");
    let auth_status = match state.http.get(&status_url).send().await {
        Ok(resp) if resp.status().is_success() => resp.json::<AuthServerStatus>().await.ok(),
        _ => None,
    };

    Ok(ApiCheckResult {
        reachable: true,
        health,
        auth_status,
        error: None,
    })
}

#[tauri::command]
pub async fn auth_login(
    username: String,
    password: String,
    state: State<'_, AppState>,
) -> Result<AccountSettingsView, DesktopError> {
    let base_url = state.config.lock().await.normalized_api_url();
    let url = format!("{base_url}/api/v1/auth/login");
    let resp = state
        .http
        .post(&url)
        .json(&LoginRequest {
            username: username.trim().to_string(),
            password,
        })
        .send()
        .await?;

    if !resp.status().is_success() {
        return Err(parse_api_error(resp).await);
    }

    let session: AuthSessionResponse = resp.json().await?;
    let view = {
        let mut cfg = state.config.lock().await;
        cfg.token = Some(session.token);
        cfg.user = Some(session.user);
        state.save_config(&cfg)?;
        let cfg_clone = cfg.clone();
        drop(cfg);

        if let Ok(Some(dev)) = register_device_on_server(&cfg_clone, &state.http).await {
            let mut cfg_mut = state.config.lock().await;
            cfg_mut.device_id = dev.id;
            let _ = state.save_config(&cfg_mut);
        }

        let cfg_final = state.config.lock().await;
        AccountSettingsView {
            api_url: cfg_final.normalized_api_url(),
            close_to_tray: cfg_final.close_to_tray,
            device_id: cfg_final.device_id.clone(),
            device_name: cfg_final.device_name.clone(),
            authenticated: cfg_final.is_authenticated(),
            user: cfg_final.user.clone(),
            pending_playtime_count: cfg_final.pending_playtime.len(),
        }
    };

    flush_pending_sync(&state).await;
    Ok(view)
}

#[tauri::command]
pub async fn auth_register(
    username: String,
    password: String,
    invite_code: Option<String>,
    state: State<'_, AppState>,
) -> Result<AccountSettingsView, DesktopError> {
    let base_url = state.config.lock().await.normalized_api_url();
    let url = format!("{base_url}/api/v1/auth/register");
    let resp = state
        .http
        .post(&url)
        .json(&RegisterRequest {
            username: username.trim().to_string(),
            password,
            invite_code: invite_code.filter(|s| !s.trim().is_empty()),
        })
        .send()
        .await?;

    if !resp.status().is_success() {
        return Err(parse_api_error(resp).await);
    }

    let session: AuthSessionResponse = resp.json().await?;
    {
        let mut cfg = state.config.lock().await;
        cfg.token = Some(session.token);
        cfg.user = Some(session.user);
        state.save_config(&cfg)?;
    }

    let cfg_clone = state.config.lock().await.clone();
    if let Ok(Some(dev)) = register_device_on_server(&cfg_clone, &state.http).await {
        let mut cfg = state.config.lock().await;
        cfg.device_id = dev.id;
        let _ = state.save_config(&cfg);
    }

    flush_pending_sync(&state).await;

    let cfg = state.config.lock().await;
    Ok(AccountSettingsView {
        api_url: cfg.normalized_api_url(),
        close_to_tray: cfg.close_to_tray,
        device_id: cfg.device_id.clone(),
        device_name: cfg.device_name.clone(),
        authenticated: cfg.is_authenticated(),
        user: cfg.user.clone(),
        pending_playtime_count: cfg.pending_playtime.len(),
    })
}

#[tauri::command]
pub async fn auth_logout(state: State<'_, AppState>) -> Result<AccountSettingsView, DesktopError> {
    let mut cfg = state.config.lock().await;
    cfg.token = None;
    cfg.user = None;
    state.save_config(&cfg)?;

    Ok(AccountSettingsView {
        api_url: cfg.normalized_api_url(),
        close_to_tray: cfg.close_to_tray,
        device_id: cfg.device_id.clone(),
        device_name: cfg.device_name.clone(),
        authenticated: false,
        user: None,
        pending_playtime_count: cfg.pending_playtime.len(),
    })
}

#[tauri::command]
pub async fn list_game_saves(
    slug: String,
    state: State<'_, AppState>,
) -> Result<GameSavesListing, DesktopError> {
    let game = state
        .library
        .lock()
        .await
        .find(&slug)
        .cloned()
        .ok_or_else(|| DesktopError::NotFound(format!("game `{slug}` not found")))?;

    let resolved_save = resolve_save_dir_for_game(&game)?;
    let local_hash = match &resolved_save {
        Some(dir) => compute_local_hash_optional(dir)?,
        None => None,
    };

    let local_backups = list_local_backups(&state.backup_root(), &slug)?;

    let cfg = state.config.lock().await.clone();
    let (cloud_snapshots, cloud_error) = if cfg.is_authenticated() && game.cloud_sync_enabled {
        match fetch_cloud_snapshots(&cfg, &state.http, &slug).await {
            Ok(list) => (list, None),
            Err(err) => (Vec::new(), Some(err.to_string())),
        }
    } else {
        (Vec::new(), None)
    };

    Ok(GameSavesListing {
        slug,
        resolved_save_dir: resolved_save.map(|p| p.to_string_lossy().to_string()),
        local_hash,
        last_synced_hash: game.last_synced_hash,
        local_backups,
        cloud_snapshots,
        cloud_error,
    })
}

#[tauri::command]
pub async fn backup_now(
    slug: String,
    state: State<'_, AppState>,
) -> Result<LocalBackupInfo, DesktopError> {
    let game = state
        .library
        .lock()
        .await
        .find(&slug)
        .cloned()
        .ok_or_else(|| DesktopError::NotFound(format!("game `{slug}` not found")))?;

    create_local_backup_for_game(&game, &state.backup_root())?.ok_or_else(|| {
        DesktopError::InvalidInput("no save files found in the configured save folder".to_string())
    })
}

#[tauri::command]
pub async fn sync_now(
    slug: String,
    state: State<'_, AppState>,
) -> Result<SyncNowResult, DesktopError> {
    let cfg = state.config.lock().await.clone();
    if !cfg.is_authenticated() {
        return Err(DesktopError::AuthRequired(
            "Sign in to sync saves with RecompVault Cloud".to_string(),
        ));
    }

    let game = state
        .library
        .lock()
        .await
        .find(&slug)
        .cloned()
        .ok_or_else(|| DesktopError::NotFound(format!("game `{slug}` not found")))?;

    if !game.cloud_sync_enabled {
        return Err(DesktopError::InvalidInput(
            "Cloud sync is disabled for this game".to_string(),
        ));
    }

    let save_dir = resolve_save_dir_for_game(&game)?.ok_or_else(|| {
        DesktopError::InvalidInput("Save folder is not configured for this game".to_string())
    })?;

    let local_hash = compute_local_hash_optional(&save_dir)?;
    let cloud_list = fetch_cloud_snapshots(&cfg, &state.http, &slug).await?;
    let latest_cloud = cloud_list.first().cloned();

    let status = evaluate_sync_state(
        local_hash.as_deref(),
        game.last_synced_hash.as_deref(),
        latest_cloud.as_ref(),
    );

    match status {
        SyncStatus::UpToDate => Ok(SyncNowResult {
            sync_status: SyncStatus::UpToDate,
            conflict: None,
            snapshot: latest_cloud,
            backup_path: None,
            message: "Local and cloud saves are already in sync.".to_string(),
        }),
        SyncStatus::UploadNeeded => {
            let uploaded = upload_game_save_to_cloud(&cfg, &state.http, &game, false, Some("Manual sync"))
                .await?;
            if let Some((snap, hash)) = uploaded {
                let mut lib = state.library.lock().await;
                if let Some(g) = lib.find_mut(&slug) {
                    g.last_synced_hash = Some(hash);
                    g.last_synced_snapshot_id = Some(snap.snapshot_id.clone());
                    state.save_library(&lib)?;
                }
                Ok(SyncNowResult {
                    sync_status: SyncStatus::UpToDate,
                    conflict: None,
                    snapshot: Some(snap),
                    backup_path: None,
                    message: "Uploaded local save to RecompVault Cloud.".to_string(),
                })
            } else {
                Ok(SyncNowResult {
                    sync_status: SyncStatus::UpToDate,
                    conflict: None,
                    snapshot: latest_cloud,
                    backup_path: None,
                    message: "No local save files to upload.".to_string(),
                })
            }
        }
        SyncStatus::DownloadNeeded => {
            let snap = latest_cloud.expect("DownloadNeeded requires latest cloud snapshot");
            let (backup_path, restored_hash) = download_and_restore_cloud_snapshot(
                &cfg,
                &state.http,
                &game,
                &snap.snapshot_id,
                &state.backup_root(),
            )
            .await?;

            let mut lib = state.library.lock().await;
            if let Some(g) = lib.find_mut(&slug) {
                g.last_synced_hash = Some(restored_hash);
                g.last_synced_snapshot_id = Some(snap.snapshot_id.clone());
                state.save_library(&lib)?;
            }

            Ok(SyncNowResult {
                sync_status: SyncStatus::UpToDate,
                conflict: None,
                snapshot: Some(snap),
                backup_path: backup_path.map(|p| p.to_string_lossy().to_string()),
                message: "Downloaded and restored latest cloud snapshot.".to_string(),
            })
        }
        SyncStatus::Conflict => {
            let snap = latest_cloud.expect("Conflict requires cloud snapshot");
            let conflict = SyncConflictInfo {
                game_slug: slug,
                local_hash: local_hash.unwrap_or_default(),
                cloud_snapshot: snap,
                reason: "Local save files and cloud save snapshot have both changed since the last sync.".to_string(),
            };
            Ok(SyncNowResult {
                sync_status: SyncStatus::Conflict,
                conflict: Some(conflict),
                snapshot: None,
                backup_path: None,
                message: "Save conflict detected — choose which version to keep.".to_string(),
            })
        }
    }
}

#[tauri::command]
pub async fn restore_save(
    slug: String,
    source: String,
    id: String,
    state: State<'_, AppState>,
) -> Result<String, DesktopError> {
    if state.running_games.lock().await.contains_key(&slug) {
        return Err(DesktopError::AlreadyRunning(slug));
    }

    let game = state
        .library
        .lock()
        .await
        .find(&slug)
        .cloned()
        .ok_or_else(|| DesktopError::NotFound(format!("game `{slug}` not found")))?;

    let save_dir = resolve_save_dir_for_game(&game)?.ok_or_else(|| {
        DesktopError::InvalidInput("Save folder is not configured for this game".to_string())
    })?;

    match source.as_str() {
        "local" => {
            let safe_name = Path::new(&id)
                .file_name()
                .ok_or_else(|| DesktopError::InvalidInput("invalid backup id".to_string()))?;
            let archive_path = state.backup_root().join(&slug).join(safe_name);
            if !archive_path.is_file() {
                return Err(DesktopError::NotFound(format!(
                    "local backup `{id}` not found"
                )));
            }
            let res = restore_save_archive_safely(
                &archive_path,
                &save_dir,
                &state.backup_root(),
                &slug,
            )?;
            let _ = prune_local_backups(&state.backup_root(), &slug, MAX_LOCAL_BACKUPS_PER_GAME);
            let backup_note = res
                .backup_path
                .map(|p| format!(" (safety backup: {})", p.display()))
                .unwrap_or_default();
            Ok(format!(
                "Restored {} file(s) from local backup {}{}",
                res.restored_files, id, backup_note
            ))
        }
        "cloud" => {
            let cfg = state.config.lock().await.clone();
            let (backup_path, restored_hash) = download_and_restore_cloud_snapshot(
                &cfg,
                &state.http,
                &game,
                &id,
                &state.backup_root(),
            )
            .await?;

            let mut lib = state.library.lock().await;
            if let Some(g) = lib.find_mut(&slug) {
                g.last_synced_hash = Some(restored_hash);
                g.last_synced_snapshot_id = Some(id.clone());
                state.save_library(&lib)?;
            }

            let backup_note = backup_path
                .map(|p| format!(" (safety backup: {})", p.display()))
                .unwrap_or_default();
            Ok(format!("Restored cloud snapshot {id}{backup_note}"))
        }
        other => Err(DesktopError::InvalidInput(format!(
            "unsupported restore source `{other}`"
        ))),
    }
}

/// Checks save sync state before launching a game; automatically pulls `DownloadNeeded` after a safety backup,
/// or returns `Conflict` so the UI prompts the user.
pub async fn prepare_launch_internal(
    state: &AppState,
    slug: &str,
) -> Result<PrepareLaunchResult, DesktopError> {
    let cfg = state.config.lock().await.clone();
    let game = state
        .library
        .lock()
        .await
        .find(slug)
        .cloned()
        .ok_or_else(|| DesktopError::NotFound(format!("game `{slug}` not found")))?;

    if !cfg.is_authenticated() || !game.cloud_sync_enabled {
        return Ok(PrepareLaunchResult {
            ready: true,
            sync_status: SyncStatus::UpToDate,
            conflict: None,
            backup_path: None,
            message: "Ready to launch (local mode).".to_string(),
        });
    }

    let Some(save_dir) = resolve_save_dir_for_game(&game)? else {
        return Ok(PrepareLaunchResult {
            ready: true,
            sync_status: SyncStatus::UpToDate,
            conflict: None,
            backup_path: None,
            message: "Ready to launch (no save folder configured).".to_string(),
        });
    };

    let local_hash = compute_local_hash_optional(&save_dir)?;
    let cloud_list = match fetch_cloud_snapshots(&cfg, &state.http, slug).await {
        Ok(list) => list,
        Err(err) => {
            // Do not block playing offline if API is temporarily unreachable.
            return Ok(PrepareLaunchResult {
                ready: true,
                sync_status: SyncStatus::UpToDate,
                conflict: None,
                backup_path: None,
                message: format!("Cloud unreachable ({err}); launching with local saves."),
            });
        }
    };

    let latest_cloud = cloud_list.first().cloned();
    let status = evaluate_sync_state(
        local_hash.as_deref(),
        game.last_synced_hash.as_deref(),
        latest_cloud.as_ref(),
    );

    match status {
        SyncStatus::UpToDate | SyncStatus::UploadNeeded => Ok(PrepareLaunchResult {
            ready: true,
            sync_status: status,
            conflict: None,
            backup_path: None,
            message: "Local saves ready.".to_string(),
        }),
        SyncStatus::DownloadNeeded => {
            let snap = latest_cloud.expect("DownloadNeeded requires cloud snapshot");
            let (backup_path, restored_hash) = download_and_restore_cloud_snapshot(
                &cfg,
                &state.http,
                &game,
                &snap.snapshot_id,
                &state.backup_root(),
            )
            .await?;

            let mut lib = state.library.lock().await;
            if let Some(g) = lib.find_mut(slug) {
                g.last_synced_hash = Some(restored_hash);
                g.last_synced_snapshot_id = Some(snap.snapshot_id.clone());
                state.save_library(&lib)?;
            }

            Ok(PrepareLaunchResult {
                ready: true,
                sync_status: SyncStatus::DownloadNeeded,
                conflict: None,
                backup_path: backup_path.map(|p| p.to_string_lossy().to_string()),
                message: "Downloaded newer cloud save after creating local safety backup."
                    .to_string(),
            })
        }
        SyncStatus::Conflict => {
            let snap = latest_cloud.expect("Conflict requires cloud snapshot");
            Ok(PrepareLaunchResult {
                ready: false,
                sync_status: SyncStatus::Conflict,
                conflict: Some(SyncConflictInfo {
                    game_slug: slug.to_string(),
                    local_hash: local_hash.unwrap_or_default(),
                    cloud_snapshot: snap,
                    reason: "Local saves and cloud saves differ from the last synchronized state."
                        .to_string(),
                }),
                backup_path: None,
                message: "Save conflict requires user decision before launch.".to_string(),
            })
        }
    }
}

#[tauri::command]
pub async fn prepare_launch(
    slug: String,
    state: State<'_, AppState>,
) -> Result<PrepareLaunchResult, DesktopError> {
    prepare_launch_internal(&state, &slug).await
}

/// Applies a user's `ConflictDecision` before launching or during manual sync.
pub async fn resolve_conflict_internal(
    state: &AppState,
    slug: &str,
    decision: ConflictDecision,
) -> Result<PrepareLaunchResult, DesktopError> {
    if decision == ConflictDecision::Skip {
        return Ok(PrepareLaunchResult {
            ready: false,
            sync_status: SyncStatus::Conflict,
            conflict: None,
            backup_path: None,
            message: "Launch cancelled by user.".to_string(),
        });
    }

    let cfg = state.config.lock().await.clone();
    let game = state
        .library
        .lock()
        .await
        .find(slug)
        .cloned()
        .ok_or_else(|| DesktopError::NotFound(format!("game `{slug}` not found")))?;

    match decision {
        ConflictDecision::KeepLocal => {
            if cfg.is_authenticated() && game.cloud_sync_enabled {
                if let Some((snap, hash)) = upload_game_save_to_cloud(
                    &cfg,
                    &state.http,
                    &game,
                    true,
                    Some("Conflict resolved: KeepLocal"),
                )
                .await?
                {
                    let mut lib = state.library.lock().await;
                    if let Some(g) = lib.find_mut(slug) {
                        g.last_synced_hash = Some(hash);
                        g.last_synced_snapshot_id = Some(snap.snapshot_id);
                        state.save_library(&lib)?;
                    }
                }
            }
            Ok(PrepareLaunchResult {
                ready: true,
                sync_status: SyncStatus::UpToDate,
                conflict: None,
                backup_path: None,
                message: "Kept local saves and updated cloud.".to_string(),
            })
        }
        ConflictDecision::UseCloud | ConflictDecision::KeepBoth => {
            let cloud_list = fetch_cloud_snapshots(&cfg, &state.http, slug).await?;
            let snap = cloud_list.first().cloned().ok_or_else(|| {
                DesktopError::NotFound("no cloud snapshot found for conflict resolution".to_string())
            })?;

            // Both `UseCloud` and `KeepBoth` take a local safety backup before extracting cloud saves.
            // For `KeepBoth`, explicitly ensure local backup exists even if save dir is checked separately.
            let extra_backup = if decision == ConflictDecision::KeepBoth {
                if let Some(save_dir) = resolve_save_dir_for_game(&game)? {
                    backup_local_saves(&save_dir, &state.backup_root(), slug).ok().flatten()
                } else {
                    None
                }
            } else {
                None
            };

            let (restore_backup, restored_hash) = download_and_restore_cloud_snapshot(
                &cfg,
                &state.http,
                &game,
                &snap.snapshot_id,
                &state.backup_root(),
            )
            .await?;

            let mut lib = state.library.lock().await;
            if let Some(g) = lib.find_mut(slug) {
                g.last_synced_hash = Some(restored_hash);
                g.last_synced_snapshot_id = Some(snap.snapshot_id);
                state.save_library(&lib)?;
            }

            let chosen_backup = restore_backup.or(extra_backup);
            let msg = if decision == ConflictDecision::KeepBoth {
                "Saved local copy to .backups and downloaded cloud snapshot.".to_string()
            } else {
                "Backed up local saves and restored cloud snapshot.".to_string()
            };

            Ok(PrepareLaunchResult {
                ready: true,
                sync_status: SyncStatus::UpToDate,
                conflict: None,
                backup_path: chosen_backup.map(|p| p.to_string_lossy().to_string()),
                message: msg,
            })
        }
        ConflictDecision::Skip => unreachable!(),
    }
}

#[tauri::command]
pub async fn resolve_sync_conflict(
    slug: String,
    decision: ConflictDecision,
    state: State<'_, AppState>,
) -> Result<PrepareLaunchResult, DesktopError> {
    resolve_conflict_internal(&state, &slug, decision).await
}
