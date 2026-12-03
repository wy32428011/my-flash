pub mod commands;
pub mod engine;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_clipboard_manager::ClipboardExt;

use commands::AppState;
use engine::db::Db;
use engine::manager::{Event, Manager as TaskManager};

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// 文本是单个 http/https/magnet/thunder 链接时返回它。
fn single_link(text: &str) -> Option<String> {
    engine::links::single_link(text)
}

fn watch_clipboard(app: AppHandle, manager: Arc<TaskManager>) {
    tauri::async_runtime::spawn(async move {
        let mut last = String::new();
        loop {
            tokio::time::sleep(Duration::from_millis(1200)).await;
            if !manager
                .settings()
                .map(|s| s.clipboard_watch)
                .unwrap_or(false)
            {
                continue;
            }
            let Ok(text) = app.clipboard().read_text() else {
                continue;
            };
            if text == last {
                continue;
            }
            last = text.clone();
            if let Some(link) = single_link(&text) {
                show_main(&app);
                let _ = app.emit("clipboard-link", link);
            }
        }
    });
}

fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    let mut b = TrayIconBuilder::new()
        .tooltip("my-flash")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, ev| match ev.id.as_ref() {
            "show" => show_main(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        b = b.icon(icon.clone());
    }
    b.build(app)?;
    Ok(())
}

pub fn run() {
    let _ = tracing_subscriber::fmt().with_target(false).try_init();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            show_main(app);
            // 重复启动时把命令行里的链接转交给已有实例
            for a in args.iter().skip(1) {
                if let Some(link) = single_link(a) {
                    let _ = app.emit("clipboard-link", link);
                } else if engine::torrent::is_torrent_path(a) {
                    let _ = app.emit("torrent-file", a.trim().to_string());
                }
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let db = Arc::new(Db::open(&data_dir.join("my-flash.db"))?);
            let default_dir = app
                .path()
                .download_dir()
                .unwrap_or_else(|_| data_dir.join("downloads"))
                .to_string_lossy()
                .to_string();

            let handle = app.handle().clone();
            // 记录上次状态:只在"进入完成/做种"时通知一次,做种停止转为完成时不重复通知
            let last_status: std::sync::Mutex<HashMap<i64, String>> =
                std::sync::Mutex::new(HashMap::new());
            let emit: engine::manager::EmitFn = Arc::new(move |ev| match ev {
                Event::Progress {
                    id,
                    downloaded,
                    speed,
                    peers,
                    up_speed,
                    uploaded,
                } => {
                    let mut payload =
                        serde_json::json!({ "id": id, "downloaded": downloaded, "speed": speed });
                    if let Some(p) = peers {
                        payload["peers"] = p.into();
                    }
                    if let Some(u) = up_speed {
                        payload["upSpeed"] = u.into();
                    }
                    if let Some(up) = uploaded {
                        payload["uploaded"] = up.into();
                    }
                    let _ = handle.emit("task-progress", payload);
                }
                Event::Updated(t) => {
                    let is_done = |s: &str| s == engine::db::COMPLETED || s == engine::db::SEEDING;
                    let prev = last_status
                        .lock()
                        .ok()
                        .and_then(|mut m| m.insert(t.id, t.status.clone()));
                    let done = is_done(&t.status) && !prev.as_deref().is_some_and(is_done);
                    let name = t.file_name.clone();
                    let _ = handle.emit("task-updated", &t);
                    if done {
                        use tauri_plugin_notification::NotificationExt;
                        let _ = handle
                            .notification()
                            .builder()
                            .title("下载完成")
                            .body(name)
                            .show();
                    }
                }
                Event::Removed(id) => {
                    if let Ok(mut m) = last_status.lock() {
                        m.remove(&id);
                    }
                    let _ = handle.emit("task-removed", id);
                }
            });

            let manager = TaskManager::new(db, emit, &default_dir, &data_dir)?;
            app.manage(AppState {
                manager: manager.clone(),
            });
            // setup 不在 tokio 运行时内,调度器要 spawn 任务,必须先进入 tauri 的运行时
            let _guard = tauri::async_runtime::handle().inner().enter();
            manager.restore()?;

            setup_tray(app.handle())?;
            watch_clipboard(app.handle().clone(), manager);
            Ok(())
        })
        .on_window_event(|window, ev| {
            if let WindowEvent::CloseRequested { api, .. } = ev {
                let to_tray = window
                    .app_handle()
                    .try_state::<AppState>()
                    .and_then(|s| s.manager.settings().ok())
                    .map(|s| s.close_to_tray)
                    .unwrap_or(true);
                if to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_tasks,
            commands::probe_url,
            commands::add_tasks,
            commands::inspect_torrent,
            commands::add_torrent,
            commands::pause_task,
            commands::resume_task,
            commands::pause_all,
            commands::resume_all,
            commands::redownload_task,
            commands::remove_task,
            commands::restore_task,
            commands::rename_task,
            commands::get_settings,
            commands::save_settings,
            commands::open_task_file,
            commands::reveal_task_file,
        ])
        .build(tauri::generate_context!())
        .expect("构建 tauri 应用失败");

    app.run(|handle, event| {
        if let RunEvent::ExitRequested { .. } = event {
            // 退出前暂停所有任务并落盘,下次启动自动恢复
            if let Some(state) = handle.try_state::<AppState>() {
                let m = state.manager.clone();
                tauri::async_runtime::block_on(async move { m.shutdown().await });
            }
        }
    });
}
