use std::path::PathBuf;
use std::process::Stdio;
use std::time::Instant;

use recompvault_core::models::{ConflictDecision, PlaytimePushRequest, SyncConflictInfo};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::process::Command;

use crate::error::DesktopError;
use crate::library::{resolve_exe_path_for_game, resolve_save_dir_for_game, LocalGame};
use crate::state::{unix_epoch_secs, AppState, RunningGameInfo};
use crate::sync::{
    compute_local_hash_optional, create_local_backup_for_game, prepare_launch_internal,
    push_playtime_or_queue, resolve_conflict_internal, upload_game_save_to_cloud,
};

pub const MIN_SESSION_DURATION_SECS: u64 = 10;

/// Event payload emitted to the UI on game start / exit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameRunStateEvent {
    pub slug: String,
    pub running: bool,
    pub pid: Option<u32>,
    pub duration_secs: Option<u64>,
    pub delta_minutes: Option<u64>,
    pub session_counted: bool,
    pub sync_message: Option<String>,
    pub error: Option<String>,
}

/// Response returned immediately from `launch_game`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchGameResponse {
    pub launched: bool,
    pub cancelled: bool,
    pub conflict: Option<SyncConflictInfo>,
    pub pid: Option<u32>,
    pub message: String,
}

/// Computes `(delta_minutes, session_count_delta)` for a completed game session.
///
/// Sessions shorter than `10` seconds are ignored (`None`) to avoid accidental launches
/// or instant crashes polluting playtime and session counts.
pub fn calculate_session_playtime(duration_secs: u64) -> Option<(u64, u64)> {
    if duration_secs < MIN_SESSION_DURATION_SECS {
        return None;
    }
    let rounded_minutes = ((duration_secs + 30) / 60).max(1);
    Some((rounded_minutes, 1))
}

/// Spawns the game executable, tracks playtime in the background, creates local backups,
/// and syncs changed saves + playtime on exit.
#[tauri::command]
pub async fn launch_game(
    slug: String,
    conflict_resolution: Option<ConflictDecision>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<LaunchGameResponse, DesktopError> {
    if state.running_games.lock().await.contains_key(&slug) {
        return Err(DesktopError::AlreadyRunning(slug));
    }

    let prep = match conflict_resolution {
        Some(decision) => resolve_conflict_internal(&state, &slug, decision).await?,
        None => prepare_launch_internal(&state, &slug).await?,
    };

    if !prep.ready {
        if prep.conflict.is_some() {
            return Ok(LaunchGameResponse {
                launched: false,
                cancelled: false,
                conflict: prep.conflict,
                pid: None,
                message: prep.message,
            });
        }
        return Ok(LaunchGameResponse {
            launched: false,
            cancelled: true,
            conflict: None,
            pid: None,
            message: prep.message,
        });
    }

    let game: LocalGame = state
        .library
        .lock()
        .await
        .find(&slug)
        .cloned()
        .ok_or_else(|| DesktopError::NotFound(format!("game `{slug}` not found")))?;

    let exe_path = resolve_exe_path_for_game(&game);
    if !exe_path.is_file() {
        return Err(DesktopError::NotFound(format!(
            "game executable does not exist: {}",
            exe_path.display()
        )));
    }

    let working_dir = {
        let dir = PathBuf::from(game.install_dir.trim());
        if dir.is_dir() {
            dir
        } else {
            exe_path
                .parent()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
        }
    };

    let mut cmd = Command::new(&exe_path);
    cmd.current_dir(&working_dir)
        .args(&game.launch_args)
        .envs(&game.env_vars)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let mut child = cmd.spawn().map_err(|err| {
        DesktopError::InvalidInput(format!(
            "failed to launch `{}`: {err}",
            exe_path.display()
        ))
    })?;

    let pid = child.id();
    let started_at_epoch = unix_epoch_secs();
    let started_instant = Instant::now();

    {
        let mut running = state.running_games.lock().await;
        running.insert(
            slug.clone(),
            RunningGameInfo {
                slug: slug.clone(),
                pid,
                started_at: started_at_epoch,
            },
        );
    }

    let _ = app.emit(
        "game-state-changed",
        GameRunStateEvent {
            slug: slug.clone(),
            running: true,
            pid,
            duration_secs: None,
            delta_minutes: None,
            session_counted: false,
            sync_message: Some(prep.message.clone()),
            error: None,
        },
    );

    let app_clone = app.clone();
    let slug_clone = slug.clone();

    tauri::async_runtime::spawn(async move {
        let wait_result = child.wait().await;
        let duration_secs = started_instant.elapsed().as_secs();
        let ended_at_epoch = unix_epoch_secs();
        let state = app_clone.state::<AppState>();

        {
            let mut running = state.running_games.lock().await;
            running.remove(&slug_clone);
        }

        let mut error_msg: Option<String> = None;
        if let Err(err) = &wait_result {
            error_msg = Some(format!("Process wait error: {err}"));
        }

        let session_playtime = calculate_session_playtime(duration_secs);
        let mut delta_minutes_out: Option<u64> = None;
        let mut sync_notes = Vec::new();

        // Update local playtime stats when session lasted >= 10 seconds.
        let (updated_game_opt, playtime_req_opt) = if let Some((delta_minutes, session_delta)) =
            session_playtime
        {
            delta_minutes_out = Some(delta_minutes);
            let mut lib = state.library.lock().await;
            if let Some(g) = lib.find_mut(&slug_clone) {
                g.playtime_minutes = g.playtime_minutes.saturating_add(delta_minutes);
                g.session_count = g.session_count.saturating_add(session_delta);
                g.last_played = Some(ended_at_epoch);
                let cloned = g.clone();
                let _ = state.save_library(&lib);

                let device_id = state.config.lock().await.device_id.clone();
                let req = PlaytimePushRequest {
                    game_slug: cloned.slug.clone(),
                    device_id: Some(device_id),
                    delta_minutes,
                    total_minutes: Some(cloned.playtime_minutes),
                    session_count_delta: session_delta,
                    played_at: ended_at_epoch,
                    title: Some(cloned.title.clone()),
                    platform: Some(cloned.platform.clone()),
                };
                (Some(cloned), Some(req))
            } else {
                (None, None)
            }
        } else {
            let lib = state.library.lock().await;
            (lib.find(&slug_clone).cloned(), None)
        };

        if let Some(req) = playtime_req_opt {
            match push_playtime_or_queue(&state, req).await {
                Ok(Some(_)) => sync_notes.push("Playtime synced".to_string()),
                Ok(None) => sync_notes.push("Playtime saved locally (offline)".to_string()),
                Err(err) => sync_notes.push(format!("Playtime queued ({err})")),
            }
        }

        // Create local backup + upload changed save archive if signed in.
        if let Some(game) = updated_game_opt {
            match create_local_backup_for_game(&game, &state.backup_root()) {
                Ok(Some(backup)) => {
                    sync_notes.push(format!("Backup {}", backup.file_name));
                }
                Ok(None) => {}
                Err(err) => {
                    sync_notes.push(format!("Local backup failed: {err}"));
                }
            }

            let cfg = state.config.lock().await.clone();
            if cfg.is_authenticated() && game.cloud_sync_enabled {
                if let Ok(Some(save_dir)) = resolve_save_dir_for_game(&game) {
                    if let Ok(Some(current_hash)) = compute_local_hash_optional(&save_dir) {
                        if game.last_synced_hash.as_deref() != Some(current_hash.as_str()) {
                            match upload_game_save_to_cloud(
                                &cfg,
                                &state.http,
                                &game,
                                false,
                                Some("Post-session auto sync"),
                            )
                            .await
                            {
                                Ok(Some((snap, hash))) => {
                                    let mut lib = state.library.lock().await;
                                    if let Some(g) = lib.find_mut(&slug_clone) {
                                        g.last_synced_hash = Some(hash);
                                        g.last_synced_snapshot_id = Some(snap.snapshot_id);
                                        let _ = state.save_library(&lib);
                                    }
                                    sync_notes.push("Cloud save uploaded".to_string());
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    sync_notes.push(format!("Cloud upload failed: {err}"));
                                }
                            }
                        } else {
                            sync_notes.push("Cloud save unchanged".to_string());
                        }
                    }
                }
            }
        }

        let _ = app_clone.emit(
            "game-state-changed",
            GameRunStateEvent {
                slug: slug_clone,
                running: false,
                pid,
                duration_secs: Some(duration_secs),
                delta_minutes: delta_minutes_out,
                session_counted: session_playtime.is_some(),
                sync_message: if sync_notes.is_empty() {
                    None
                } else {
                    Some(sync_notes.join(" • "))
                },
                error: error_msg,
            },
        );
        let _ = app_clone.emit("library-updated", ());
    });

    Ok(LaunchGameResponse {
        launched: true,
        cancelled: false,
        conflict: None,
        pid,
        message: format!("Launched {} (PID {})", game.title, pid.unwrap_or(0)),
    })
}

#[tauri::command]
pub async fn get_running_games(
    state: State<'_, AppState>,
) -> Result<Vec<RunningGameInfo>, DesktopError> {
    let running = state.running_games.lock().await;
    Ok(running.values().cloned().collect())
}
