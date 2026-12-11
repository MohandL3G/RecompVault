use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use recompvault_core::models::{SaveSnapshotInfo, SyncStatus};
use tempfile::tempdir;

use crate::library::{scan_game_folder_impl, LibraryStore, LocalGame};
use crate::runner::calculate_session_playtime;
use crate::state::{AppConfig, AppState, DEFAULT_API_URL, MAX_LOCAL_BACKUPS_PER_GAME};
use crate::sync::{create_local_backup_for_game, evaluate_sync_state, list_local_backups};

fn sample_game(slug: &str, install_dir: PathBuf, save_template: Option<String>) -> LocalGame {
    LocalGame {
        slug: slug.to_string(),
        title: "Sample Recomp".to_string(),
        platform: "n64-recomp".to_string(),
        install_dir: install_dir.to_string_lossy().to_string(),
        exe_path: install_dir.join("game.exe").to_string_lossy().to_string(),
        launch_args: vec![],
        env_vars: BTreeMap::new(),
        save_path_template: save_template,
        cover_data_url: None,
        playtime_minutes: 0,
        session_count: 0,
        last_played: None,
        last_synced_hash: None,
        last_synced_snapshot_id: None,
        cloud_sync_enabled: true,
        created_at: 1_764_900_000,
    }
}

fn sample_cloud_snapshot(hash: &str) -> SaveSnapshotInfo {
    SaveSnapshotInfo {
        snapshot_id: "snap-1".to_string(),
        game_slug: "zelda-64".to_string(),
        device_id: "dev-other".to_string(),
        device_name: Some("SteamDeck".to_string()),
        content_hash: hash.to_string(),
        size_bytes: 1024,
        file_count: 2,
        created_at: 1_764_900_100,
        notes: None,
        object_key: None,
    }
}

#[test]
fn library_and_config_persistence_round_trip() {
    let tmp = tempdir().unwrap();
    let data_dir = tmp.path().join("RecompVault");

    let state = AppState::load_from_dir(data_dir.clone()).unwrap();
    assert!(data_dir.join("config.json").is_file());
    assert!(data_dir.join("library.json").is_file());

    {
        let cfg = state.config.blocking_lock();
        assert_eq!(cfg.normalized_api_url(), DEFAULT_API_URL);
        assert!(cfg.close_to_tray);
        assert!(!cfg.device_id.is_empty());
    }

    {
        let mut lib = state.library.blocking_lock();
        let slug1 = lib.ensure_unique_slug("Majora's Mask Recompiled");
        assert_eq!(slug1, "majora-s-mask-recompiled");
        lib.games.push(sample_game(
            &slug1,
            tmp.path().join("mm"),
            Some("{install}/saves".to_string()),
        ));

        let slug2 = lib.ensure_unique_slug("Majora's Mask Recompiled");
        assert_eq!(slug2, "majora-s-mask-recompiled-2");
        state.save_library(&lib).unwrap();
    }

    // Reload from disk and verify persistence
    let reloaded = AppState::load_from_dir(data_dir).unwrap();
    let lib = reloaded.library.blocking_lock();
    assert_eq!(lib.games.len(), 1);
    assert_eq!(lib.games[0].slug, "majora-s-mask-recompiled");
    assert_eq!(
        lib.games[0].save_path_template.as_deref(),
        Some("{install}/saves")
    );
}

#[test]
fn local_folder_scan_uses_manifest_and_heuristics() {
    let tmp = tempdir().unwrap();
    let game_dir = tmp.path().join("Zelda64Recomp");
    fs::create_dir_all(game_dir.join("save-profiles/default")).unwrap();
    fs::write(game_dir.join("Zelda64Recompiled.exe"), b"mz").unwrap();
    fs::write(game_dir.join("unins000.exe"), b"mz").unwrap();
    fs::write(
        game_dir.join("recomplauncher.json"),
        r#"{
            "id": "zelda-mm-recomp",
            "title": "Majora's Mask Recompiled",
            "platform": "n64-recomp",
            "start": {
                "program": "Zelda64Recompiled.exe",
                "args": ["--fullscreen"],
                "env": { "SDL_VIDEODRIVER": "wayland" }
            },
            "saves": ["{install}/save-profiles/default"]
        }"#,
    )
    .unwrap();

    let scanned = scan_game_folder_impl(&game_dir).unwrap();
    assert_eq!(scanned.suggested_title, "Majora's Mask Recompiled");
    assert_eq!(scanned.suggested_slug, "zelda-mm-recomp");
    assert_eq!(scanned.suggested_platform, "n64-recomp");
    assert_eq!(scanned.suggested_launch_args, vec!["--fullscreen"]);
    assert_eq!(
        scanned.suggested_env_vars.get("SDL_VIDEODRIVER").map(String::as_str),
        Some("wayland")
    );
    assert_eq!(
        scanned.suggested_save_template.as_deref(),
        Some("{install}/save-profiles/default")
    );
    assert_eq!(scanned.candidate_executables.len(), 1);
    assert!(scanned
        .suggested_exe_path
        .as_deref()
        .unwrap()
        .ends_with("Zelda64Recompiled.exe"));
}

#[test]
fn local_folder_scan_without_manifest_falls_back_cleanly() {
    let tmp = tempdir().unwrap();
    let game_dir = tmp.path().join("StarFox64");
    fs::create_dir_all(game_dir.join("saves")).unwrap();
    fs::write(game_dir.join("Starship.exe"), b"mz").unwrap();

    let scanned = scan_game_folder_impl(&game_dir).unwrap();
    assert_eq!(scanned.suggested_title, "StarFox64");
    assert_eq!(scanned.suggested_slug, "starfox64");
    assert_eq!(scanned.suggested_platform, "recomp");
    assert_eq!(
        scanned.suggested_save_template.as_deref(),
        Some("{install}/saves")
    );
}

#[test]
fn conflict_state_machine_covers_all_sync_transitions() {
    let cloud_a = sample_cloud_snapshot("hash-a");
    let cloud_b = sample_cloud_snapshot("hash-b");

    assert_eq!(evaluate_sync_state(None, None, None), SyncStatus::UpToDate);
    assert_eq!(
        evaluate_sync_state(Some("hash-a"), None, None),
        SyncStatus::UploadNeeded
    );
    assert_eq!(
        evaluate_sync_state(None, None, Some(&cloud_a)),
        SyncStatus::DownloadNeeded
    );
    assert_eq!(
        evaluate_sync_state(Some("hash-a"), Some("hash-old"), Some(&cloud_a)),
        SyncStatus::UpToDate
    );
    // Cloud matches last_synced_hash while local changed -> UploadNeeded
    assert_eq!(
        evaluate_sync_state(Some("hash-local-new"), Some("hash-a"), Some(&cloud_a)),
        SyncStatus::UploadNeeded
    );
    // Local matches last_synced_hash while cloud changed -> DownloadNeeded
    assert_eq!(
        evaluate_sync_state(Some("hash-a"), Some("hash-a"), Some(&cloud_b)),
        SyncStatus::DownloadNeeded
    );
    // Neither matches last_synced_hash -> Conflict
    assert_eq!(
        evaluate_sync_state(Some("hash-local-new"), Some("hash-a"), Some(&cloud_b)),
        SyncStatus::Conflict
    );
    // First-time mismatch with no prior sync -> Conflict
    assert_eq!(
        evaluate_sync_state(Some("hash-local"), None, Some(&cloud_b)),
        SyncStatus::Conflict
    );
}

#[test]
fn playtime_calculation_enforces_10s_minimum_and_rounds_fairly() {
    assert_eq!(calculate_session_playtime(0), None);
    assert_eq!(calculate_session_playtime(9), None);
    assert_eq!(calculate_session_playtime(10), Some((1, 1)));
    assert_eq!(calculate_session_playtime(59), Some((1, 1)));
    assert_eq!(calculate_session_playtime(89), Some((1, 1)));
    assert_eq!(calculate_session_playtime(90), Some((2, 1)));
    assert_eq!(calculate_session_playtime(3600), Some((60, 1)));
}

#[test]
fn local_backups_retain_newest_ten_archives() {
    let tmp = tempdir().unwrap();
    let install_dir = tmp.path().join("game");
    let save_dir = install_dir.join("saves");
    let backup_root = tmp.path().join(".backups");
    fs::create_dir_all(&save_dir).unwrap();
    fs::write(save_dir.join("slot0.sav"), b"save-v1").unwrap();

    let game = sample_game("test-game", install_dir, Some("{install}/saves".to_string()));

    for i in 0..12 {
        fs::write(save_dir.join("slot0.sav"), format!("save-v{i}").as_bytes()).unwrap();
        let created = create_local_backup_for_game(&game, &backup_root).unwrap();
        assert!(created.is_some());
    }

    let backups = list_local_backups(&backup_root, "test-game").unwrap();
    assert_eq!(backups.len(), MAX_LOCAL_BACKUPS_PER_GAME);
}

#[test]
fn app_config_defaults_and_normalization() {
    let mut cfg = AppConfig::default();
    assert_eq!(cfg.normalized_api_url(), DEFAULT_API_URL);
    cfg.api_url = "  https://recompapi.mohandl3g.ly/  ".to_string();
    assert_eq!(cfg.normalized_api_url(), "https://recompapi.mohandl3g.ly");
    assert!(!cfg.is_authenticated());
    cfg.token = Some("jwt-token".to_string());
    assert!(cfg.is_authenticated());
    let _ = LibraryStore::default();
}

#[test]
fn devtools_flag_matches_compile_feature() {
    assert_eq!(
        crate::devtools::is_devtools_enabled(),
        cfg!(any(debug_assertions, feature = "devtools"))
    );
}
