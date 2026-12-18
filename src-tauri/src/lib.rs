pub mod api;
pub mod engine;
pub mod money;
pub mod state;

use state::{get_snapshot, load_target, login_account, logout_account, open_log_folder, quit_app, start_guard, stop_guard, AppState};
use std::sync::Arc;
use tauri::{Emitter, Manager, WindowEvent};

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .setup(|app| {
            let log_dir = match std::env::var("SHOUKOU_LOG_DIR") {
                Ok(custom) if !custom.trim().is_empty() => std::path::PathBuf::from(custom),
                _ => app.path().app_data_dir()?.join("logs"),
            };
            let state = AppState::new(log_dir).map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
            app.manage(state);
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let state = window.state::<Arc<AppState>>();
                let blocked = {
                    let rt = state.runtime.lock().unwrap();
                    rt.view.phase.is_active() || state.starting.load(std::sync::atomic::Ordering::SeqCst)
                };
                if blocked {
                    api.prevent_close();
                    let _ = window.emit("guard-close-blocked", "值守仍在进行。请先停止值守；若已进入提交阶段，请等待平台返回结果。");
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            login_account,
            logout_account,
            load_target,
            start_guard,
            stop_guard,
            open_log_folder,
            quit_app
        ])
        .run(tauri::generate_context!())
        .expect("error while running Shoukou Guard");

}
