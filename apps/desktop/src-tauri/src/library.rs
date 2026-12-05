use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use recompvault_core::manifest::{
    detect_game_folder, slugify, CandidateExecutable, ManifestKind, SuggestedSaveDir,
};
use recompvault_core::models::{GameEntry, UpsertGameRequest};
use recompvault_core::saves::PortablePathContext;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::error::DesktopError;
use crate::state::{unix_epoch_secs, AppConfig, AppState};

/// Locally tracked game entry stored in `library.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalGame {
    pub slug: String,
    pub title: String,
    pub platform: String,
    pub install_dir: String,
    pub exe_path: String,
    #[serde(default)]
    pub launch_args: Vec<String>,
    #[serde(default)]
    pub env_vars: BTreeMap<String, String>,
    #[serde(default)]
    pub save_path_template: Option<String>,
    #[serde(default)]
    pub cover_data_url: Option<String>,
    #[serde(default)]
    pub playtime_minutes: u64,
    #[serde(default)]
    pub session_count: u64,
    #[serde(default)]
    pub last_played: Option<u64>,
    #[serde(default)]
    pub last_synced_hash: Option<String>,
    #[serde(default)]
    pub last_synced_snapshot_id: Option<String>,
    #[serde(default = "default_cloud_sync_enabled")]
    pub cloud_sync_enabled: bool,
    #[serde(default = "unix_epoch_secs")]
    pub created_at: u64,
}

fn default_cloud_sync_enabled() -> bool {
    true
}

/// Persisted root structure for `library.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryStore {
    #[serde(default)]
    pub games: Vec<LocalGame>,
}

impl LibraryStore {
    pub fn find(&self, slug: &str) -> Option<&LocalGame> {
        self.games.iter().find(|g| g.slug == slug)
    }

    pub fn find_mut(&mut self, slug: &str) -> Option<&mut LocalGame> {
        self.games.iter_mut().find(|g| g.slug == slug)
    }

    pub fn ensure_unique_slug(&self, base_slug: &str) -> String {
        let normalized = slugify(base_slug);
        if self.find(&normalized).is_none() {
            return normalized;
        }
        let mut idx = 2u32;
        loop {
            let candidate = format!("{normalized}-{idx}");
            if self.find(&candidate).is_none() {
                return candidate;
            }
            idx += 1;
        }
    }
}

/// UI-facing game summary enriched with runtime status and resolved save directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameView {
    #[serde(flatten)]
    pub game: LocalGame,
    pub is_running: bool,
    pub resolved_save_dir: Option<String>,
    pub save_dir_exists: bool,
    pub exe_exists: bool,
}

/// Response returned by `scan_game_folder` to pre-populate the Add Game wizard.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanFolderResponse {
    pub root_dir: String,
    pub manifest_path: Option<String>,
    pub manifest_kind: Option<ManifestKind>,
    pub suggested_title: String,
    pub suggested_slug: String,
    pub suggested_platform: String,
    pub suggested_exe_path: Option<String>,
    pub suggested_launch_args: Vec<String>,
    pub suggested_env_vars: BTreeMap<String, String>,
    pub suggested_save_template: Option<String>,
    pub candidate_executables: Vec<CandidateExecutable>,
    pub suggested_save_dirs: Vec<SuggestedSaveDir>,
}

/// Payload to add a new local game to `library.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct AddGameInput {
    pub slug: Option<String>,
    pub title: String,
    pub platform: String,
    pub install_dir: String,
    pub exe_path: String,
    #[serde(default)]
    pub launch_args: Vec<String>,
    #[serde(default)]
    pub env_vars: BTreeMap<String, String>,
    #[serde(default)]
    pub save_path_template: Option<String>,
    #[serde(default)]
    pub cover_data_url: Option<String>,
    #[serde(default = "default_cloud_sync_enabled")]
    pub cloud_sync_enabled: bool,
}

/// Payload to update an existing local game configuration.
#[derive(Debug, Clone, Deserialize)]
pub struct UpdateGameInput {
    pub title: String,
    pub platform: String,
    pub install_dir: String,
    pub exe_path: String,
    #[serde(default)]
    pub launch_args: Vec<String>,
    #[serde(default)]
    pub env_vars: BTreeMap<String, String>,
    #[serde(default)]
    pub save_path_template: Option<String>,
    #[serde(default)]
    pub cover_data_url: Option<String>,
    #[serde(default = "default_cloud_sync_enabled")]
    pub cloud_sync_enabled: bool,
}

/// Inspects a local game folder via `recompvault_core::manifest::detect_game_folder`.
pub fn scan_game_folder_impl(folder: &Path) -> Result<ScanFolderResponse, DesktopError> {
    let detected = detect_game_folder(folder)?;

    let suggested_platform = detected
        .manifest
        .as_ref()
        .and_then(|m| m.platform.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            if detected.manifest_kind == Some(ManifestKind::RecompLauncher)
                || folder.join("save-profiles").is_dir()
            {
                "n64-recomp".to_string()
            } else {
                "recomp".to_string()
            }
        });

    let mut suggested_launch_args = Vec::new();
    let mut suggested_env_vars = BTreeMap::new();
    let mut suggested_exe_path = detected
        .candidate_executables
        .first()
        .map(|c| c.path.to_string_lossy().to_string());

    if let Some(manifest) = &detected.manifest {
        if let Some(start) = &manifest.start {
            suggested_launch_args = start.args.clone();
            suggested_env_vars = start.env.clone();
            let candidate_from_manifest = folder.join(&start.program);
            if candidate_from_manifest.is_file() {
                suggested_exe_path = Some(candidate_from_manifest.to_string_lossy().to_string());
            }
        }
    }

    let suggested_save_template = detected
        .suggested_save_dirs
        .first()
        .map(|s| s.template.clone());

    Ok(ScanFolderResponse {
        root_dir: detected.root_dir.to_string_lossy().to_string(),
        manifest_path: detected
            .manifest_path
            .map(|p| p.to_string_lossy().to_string()),
        manifest_kind: detected.manifest_kind,
        suggested_title: detected.suggested_title,
        suggested_slug: detected.suggested_slug,
        suggested_platform,
        suggested_exe_path,
        suggested_launch_args,
        suggested_env_vars,
        suggested_save_template,
        candidate_executables: detected.candidate_executables,
        suggested_save_dirs: detected.suggested_save_dirs,
    })
}

/// Resolves a game's `save_path_template` into a concrete local directory path.
pub fn resolve_save_dir_for_game(game: &LocalGame) -> Result<Option<PathBuf>, DesktopError> {
    let Some(template) = game
        .save_path_template
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };

    let install_dir = PathBuf::from(&game.install_dir);
    let ctx = PortablePathContext::from_env(Some(install_dir));
    Ok(Some(ctx.resolve_template(template)?))
}

/// Resolves a game's executable path (absolute or relative to `install_dir`).
pub fn resolve_exe_path_for_game(game: &LocalGame) -> PathBuf {
    let exe = Path::new(game.exe_path.trim());
    if exe.is_absolute() {
        exe.to_path_buf()
    } else {
        PathBuf::from(&game.install_dir).join(exe)
    }
}

pub fn build_game_view(game: LocalGame, is_running: bool) -> GameView {
    let resolved_save = resolve_save_dir_for_game(&game).ok().flatten();
    let save_dir_exists = resolved_save.as_ref().is_some_and(|p| p.is_dir());
    let exe_exists = resolve_exe_path_for_game(&game).is_file();

    GameView {
        game,
        is_running,
        resolved_save_dir: resolved_save.map(|p| p.to_string_lossy().to_string()),
        save_dir_exists,
        exe_exists,
    }
}

/// Pushes game metadata to `POST /api/v1/games` when authenticated (non-fatal if offline).
pub async fn push_game_metadata_to_cloud(
    config: &AppConfig,
    http: &reqwest::Client,
    game: &LocalGame,
) -> Result<Option<GameEntry>, DesktopError> {
    let Some(token) = config.token.as_deref().filter(|t| !t.trim().is_empty()) else {
        return Ok(None);
    };

    let url = format!("{}/api/v1/games", config.normalized_api_url());
    let body = UpsertGameRequest {
        slug: game.slug.clone(),
        title: game.title.clone(),
        platform: game.platform.clone(),
        cover_url: None,
        save_path_template: game.save_path_template.clone(),
    };

    let resp = http
        .post(&url)
        .bearer_auth(token)
        .json(&body)
        .send()
        .await?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let message = resp.text().await.unwrap_or_default();
        return Err(DesktopError::Api { status, message });
    }

    let entry: GameEntry = resp.json().await?;
    Ok(Some(entry))
}

#[tauri::command]
pub async fn scan_game_folder(folder: String) -> Result<ScanFolderResponse, DesktopError> {
    let path = PathBuf::from(folder.trim());
    scan_game_folder_impl(&path)
}

#[tauri::command]
pub async fn collapse_save_path_to_template(
    install_dir: String,
    save_dir: String,
) -> Result<String, DesktopError> {
    let install = install_dir.trim();
    let install_opt = if install.is_empty() {
        None
    } else {
        Some(PathBuf::from(install))
    };
    let ctx = PortablePathContext::from_env(install_opt);
    Ok(ctx.to_template(Path::new(save_dir.trim())))
}

#[tauri::command]
pub async fn list_games(state: State<'_, AppState>) -> Result<Vec<GameView>, DesktopError> {
    let running = state.running_games.lock().await;
    let library = state.library.lock().await;

    let mut views: Vec<GameView> = library
        .games
        .iter()
        .cloned()
        .map(|g| {
            let is_running = running.contains_key(&g.slug);
            build_game_view(g, is_running)
        })
        .collect();

    views.sort_by(|a, b| {
        b.game
            .last_played
            .cmp(&a.game.last_played)
            .then_with(|| a.game.title.to_lowercase().cmp(&b.game.title.to_lowercase()))
    });

    Ok(views)
}

#[tauri::command]
pub async fn get_game(slug: String, state: State<'_, AppState>) -> Result<GameView, DesktopError> {
    let running = state.running_games.lock().await;
    let library = state.library.lock().await;
    let game = library
        .find(&slug)
        .cloned()
        .ok_or_else(|| DesktopError::NotFound(format!("game `{slug}` not found")))?;
    let is_running = running.contains_key(&slug);
    Ok(build_game_view(game, is_running))
}

#[tauri::command]
pub async fn add_game(
    input: AddGameInput,
    state: State<'_, AppState>,
) -> Result<GameView, DesktopError> {
    let title = input.title.trim().to_string();
    if title.is_empty() {
        return Err(DesktopError::InvalidInput(
            "game title must not be empty".to_string(),
        ));
    }
    let exe_path = input.exe_path.trim().to_string();
    if exe_path.is_empty() {
        return Err(DesktopError::InvalidInput(
            "executable path must not be empty".to_string(),
        ));
    }

    let install_dir = if input.install_dir.trim().is_empty() {
        Path::new(&exe_path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default()
    } else {
        input.install_dir.trim().to_string()
    };

    let platform = if input.platform.trim().is_empty() {
        "recomp".to_string()
    } else {
        input.platform.trim().to_string()
    };

    let save_path_template = input
        .save_path_template
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let new_game = {
        let mut library = state.library.lock().await;
        let requested_slug = input
            .slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&title);
        let slug = library.ensure_unique_slug(requested_slug);

        let game = LocalGame {
            slug,
            title,
            platform,
            install_dir,
            exe_path,
            launch_args: input
                .launch_args
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            env_vars: input.env_vars,
            save_path_template,
            cover_data_url: input.cover_data_url.filter(|s| !s.trim().is_empty()),
            playtime_minutes: 0,
            session_count: 0,
            last_played: None,
            last_synced_hash: None,
            last_synced_snapshot_id: None,
            cloud_sync_enabled: input.cloud_sync_enabled,
            created_at: unix_epoch_secs(),
        };

        library.games.push(game.clone());
        state.save_library(&library)?;
        game
    };

    // Best-effort cloud metadata sync when signed in.
    let cfg = state.config.lock().await.clone();
    let _ = push_game_metadata_to_cloud(&cfg, &state.http, &new_game).await;

    Ok(build_game_view(new_game, false))
}

#[tauri::command]
pub async fn update_game(
    slug: String,
    input: UpdateGameInput,
    state: State<'_, AppState>,
) -> Result<GameView, DesktopError> {
    let title = input.title.trim().to_string();
    if title.is_empty() {
        return Err(DesktopError::InvalidInput(
            "game title must not be empty".to_string(),
        ));
    }
    let exe_path = input.exe_path.trim().to_string();
    if exe_path.is_empty() {
        return Err(DesktopError::InvalidInput(
            "executable path must not be empty".to_string(),
        ));
    }

    let updated = {
        let mut library = state.library.lock().await;
        let game = library
            .find_mut(&slug)
            .ok_or_else(|| DesktopError::NotFound(format!("game `{slug}` not found")))?;

        game.title = title;
        game.platform = if input.platform.trim().is_empty() {
            "recomp".to_string()
        } else {
            input.platform.trim().to_string()
        };
        game.install_dir = if input.install_dir.trim().is_empty() {
            Path::new(&exe_path)
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default()
        } else {
            input.install_dir.trim().to_string()
        };
        game.exe_path = exe_path;
        game.launch_args = input
            .launch_args
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        game.env_vars = input.env_vars;
        game.save_path_template = input
            .save_path_template
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        game.cover_data_url = input.cover_data_url.filter(|s| !s.trim().is_empty());
        game.cloud_sync_enabled = input.cloud_sync_enabled;

        let cloned = game.clone();
        state.save_library(&library)?;
        cloned
    };

    let cfg = state.config.lock().await.clone();
    let _ = push_game_metadata_to_cloud(&cfg, &state.http, &updated).await;

    let running = state.running_games.lock().await.contains_key(&slug);
    Ok(build_game_view(updated, running))
}

#[tauri::command]
pub async fn remove_game(
    slug: String,
    delete_local_backups: Option<bool>,
    state: State<'_, AppState>,
) -> Result<(), DesktopError> {
    if state.running_games.lock().await.contains_key(&slug) {
        return Err(DesktopError::AlreadyRunning(slug));
    }

    {
        let mut library = state.library.lock().await;
        let before = library.games.len();
        library.games.retain(|g| g.slug != slug);
        if library.games.len() == before {
            return Err(DesktopError::NotFound(format!("game `{slug}` not found")));
        }
        state.save_library(&library)?;
    }

    if delete_local_backups.unwrap_or(false) {
        let dir = state.backup_root().join(&slug);
        if dir.is_dir() {
            let _ = fs::remove_dir_all(&dir);
        }
    }

    Ok(())
}
