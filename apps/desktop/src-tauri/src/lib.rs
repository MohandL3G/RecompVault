pub mod error;
pub mod library;
pub mod runner;
pub mod state;
pub mod sync;

#[cfg(test)]
mod tests;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, WindowEvent};

use crate::state::AppState;

fn show_main_window<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app_state = AppState::load_or_init().expect("failed to initialize RecompVault state");

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .manage(app_state)
        .setup(|app| {
            let show_item = MenuItem::with_id(app, "show", "Show RecompVault", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let tray_menu = Menu::with_items(app, &[&show_item, &quit_item])?;

            let tray_icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;

            TrayIconBuilder::with_id("recompvault-tray")
                .icon(tray_icon)
                .menu(&tray_menu)
                .tooltip("RecompVault v0.0.1")
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_main_window(app),
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                })
                .build(app)?;

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let state = window.state::<AppState>();
                let close_to_tray = state
                    .config
                    .try_lock()
                    .map(|cfg| cfg.close_to_tray)
                    .unwrap_or(false);
                if close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            library::scan_game_folder,
            library::collapse_save_path_to_template,
            library::list_games,
            library::get_game,
            library::add_game,
            library::update_game,
            library::remove_game,
            sync::get_account_settings,
            sync::update_app_settings,
            sync::check_api_connection,
            sync::auth_login,
            sync::auth_register,
            sync::auth_logout,
            sync::list_game_saves,
            sync::backup_now,
            sync::sync_now,
            sync::restore_save,
            sync::prepare_launch,
            sync::resolve_sync_conflict,
            runner::launch_game,
            runner::get_running_games,
        ])
        .run(tauri::generate_context!())
        .expect("error while running RecompVault desktop application");
}
