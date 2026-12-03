//! tauri 命令薄层:只做参数转发,业务逻辑在 engine。

use std::path::Path;
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, State};

use crate::engine::db::{Settings, Task};
use crate::engine::manager::{AddResult, AddTorrentReq, Manager, NewItem};
use crate::engine::probe::Probe;
use crate::engine::torrent::{TorrentInfo, TorrentSource};

pub struct AppState {
    pub manager: Arc<Manager>,
}

#[derive(Debug, Serialize)]
pub struct CmdError(String);

impl<E: std::fmt::Display> From<E> for CmdError {
    fn from(e: E) -> Self {
        CmdError(e.to_string())
    }
}

type CmdResult<T> = Result<T, CmdError>;

#[tauri::command]
pub fn list_tasks(state: State<'_, AppState>) -> CmdResult<Vec<Task>> {
    Ok(state.manager.list()?)
}

#[tauri::command]
pub async fn probe_url(state: State<'_, AppState>, url: String) -> CmdResult<Probe> {
    Ok(state.manager.probe(&url).await?)
}

#[tauri::command]
pub async fn add_tasks(
    state: State<'_, AppState>,
    items: Vec<NewItem>,
) -> CmdResult<Vec<AddResult>> {
    Ok(state.manager.add(items).await)
}

#[tauri::command]
pub async fn inspect_torrent(
    state: State<'_, AppState>,
    source: TorrentSource,
) -> CmdResult<TorrentInfo> {
    Ok(state.manager.inspect_torrent(source).await?)
}

#[tauri::command]
pub async fn add_torrent(state: State<'_, AppState>, req: AddTorrentReq) -> CmdResult<Task> {
    Ok(state.manager.add_torrent(req).await?)
}

#[tauri::command]
pub async fn pause_task(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    Ok(state.manager.pause(id)?)
}

#[tauri::command]
pub async fn resume_task(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    Ok(state.manager.resume(id)?)
}

#[tauri::command]
pub async fn pause_all(state: State<'_, AppState>) -> CmdResult<()> {
    Ok(state.manager.pause_all()?)
}

#[tauri::command]
pub async fn resume_all(state: State<'_, AppState>) -> CmdResult<()> {
    Ok(state.manager.resume_all()?)
}

#[tauri::command]
pub async fn redownload_task(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    Ok(state.manager.redownload(id).await?)
}

#[tauri::command]
pub async fn remove_task(state: State<'_, AppState>, id: i64, delete_file: bool) -> CmdResult<()> {
    Ok(state.manager.remove(id, delete_file).await?)
}

#[tauri::command]
pub async fn restore_task(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    Ok(state.manager.restore_from_trash(id)?)
}

#[tauri::command]
pub async fn rename_task(state: State<'_, AppState>, id: i64, name: String) -> CmdResult<()> {
    Ok(state.manager.rename(id, &name).await?)
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> CmdResult<Settings> {
    Ok(state.manager.settings()?)
}

#[tauri::command]
pub fn save_settings(state: State<'_, AppState>, settings: Settings) -> CmdResult<Settings> {
    Ok(state.manager.update_settings(settings)?)
}

/// 只允许打开/定位下载任务自身的文件,不接受前端传入的任意路径。
fn task_path(state: &State<'_, AppState>, id: i64) -> CmdResult<std::path::PathBuf> {
    let t = state
        .manager
        .task(id)?
        .ok_or_else(|| CmdError("任务不存在".into()))?;
    Ok(Path::new(&t.dir).join(&t.file_name))
}

#[tauri::command]
pub fn open_task_file(app: AppHandle, state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt;
    let p = task_path(&state, id)?;
    if !p.exists() {
        return Err(CmdError("文件不存在,可能已被移动或删除".into()));
    }
    app.opener().open_path(p.to_string_lossy(), None::<&str>)?;
    Ok(())
}

#[tauri::command]
pub fn reveal_task_file(app: AppHandle, state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt;
    let p = task_path(&state, id)?;
    if p.exists() {
        app.opener().reveal_item_in_dir(&p)?;
    } else if let Some(dir) = p.parent().filter(|d| d.exists()) {
        app.opener()
            .open_path(dir.to_string_lossy(), None::<&str>)?;
    } else {
        return Err(CmdError("目录不存在".into()));
    }
    Ok(())
}
