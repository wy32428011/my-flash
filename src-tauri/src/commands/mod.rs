//! tauri 命令薄层:只做参数转发,业务逻辑在 engine。

use std::path::Path;
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::engine::checksum::HashVerifyResult;
use crate::engine::db::{Settings, Task};
use crate::engine::manager::{
    AddMediaReq, AddResult, AddStreamReq, AddTorrentReq, Manager, NewItem,
};
use crate::engine::media::{MediaInfo, ToolStatus};
use crate::engine::probe::{HttpHeaders, Probe};
use crate::engine::stream::StreamInfo;
use crate::engine::torrent::{TorrentInfo, TorrentSource};
use crate::engine::updater::{DownloadedUpdate, TargetPlatform, UpdateCheckResult, Updater};
use crate::services::bridge::{BridgeCallback, BridgeHandle};
use crate::updater_install::InstallOutcome;

pub struct AppState {
    pub manager: Arc<Manager>,
    pub bridge: Arc<tokio::sync::Mutex<Option<BridgeHandle>>>,
    pub bridge_callback: BridgeCallback,
    pub updater: Arc<Updater>,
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
pub async fn probe_url(
    state: State<'_, AppState>,
    url: String,
    headers: Option<HttpHeaders>,
) -> CmdResult<Probe> {
    Ok(state
        .manager
        .probe_with_headers(&url, headers.unwrap_or_default())
        .await?)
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
pub async fn inspect_stream(
    state: State<'_, AppState>,
    url: String,
    headers: Option<HttpHeaders>,
) -> CmdResult<StreamInfo> {
    Ok(state.manager.inspect_stream(&url, headers).await?)
}

#[tauri::command]
pub async fn add_stream(state: State<'_, AppState>, req: AddStreamReq) -> CmdResult<Task> {
    Ok(state.manager.add_stream(req).await?)
}

#[tauri::command]
pub async fn inspect_media(
    state: State<'_, AppState>,
    url: String,
    headers: Option<HttpHeaders>,
) -> CmdResult<MediaInfo> {
    Ok(state.manager.inspect_media(&url, headers).await?)
}

#[tauri::command]
pub async fn add_media(state: State<'_, AppState>, req: AddMediaReq) -> CmdResult<Task> {
    Ok(state.manager.add_media(req).await?)
}

#[tauri::command]
pub async fn pause_task(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    Ok(state.manager.pause(id)?)
}

#[tauri::command]
pub async fn pause_tasks(state: State<'_, AppState>, ids: Vec<i64>) -> CmdResult<()> {
    Ok(state.manager.pause_batch(ids)?)
}

#[tauri::command]
pub async fn resume_task(state: State<'_, AppState>, id: i64) -> CmdResult<()> {
    Ok(state.manager.resume(id)?)
}

#[tauri::command]
pub async fn resume_tasks(state: State<'_, AppState>, ids: Vec<i64>) -> CmdResult<()> {
    Ok(state.manager.resume_batch(ids)?)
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
pub async fn remove_tasks(
    state: State<'_, AppState>,
    ids: Vec<i64>,
    delete_file: bool,
) -> CmdResult<()> {
    Ok(state.manager.remove_batch(ids, delete_file).await?)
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
pub async fn verify_task_hash(
    state: State<'_, AppState>,
    id: i64,
    algorithm: String,
    expected: Option<String>,
) -> CmdResult<HashVerifyResult> {
    Ok(state
        .manager
        .verify_task_hash(id, &algorithm, expected.as_deref())
        .await?)
}

#[tauri::command]
pub async fn get_tool_status(state: State<'_, AppState>) -> CmdResult<ToolStatus> {
    Ok(state.manager.tool_status().await)
}

#[tauri::command]
pub async fn install_ytdlp(state: State<'_, AppState>) -> CmdResult<ToolStatus> {
    Ok(state.manager.install_ytdlp().await?)
}

#[tauri::command]
pub fn regenerate_bridge_token(state: State<'_, AppState>) -> CmdResult<String> {
    // 前端 src/lib/api.ts 与设置页期望返回新令牌字符串
    Ok(state.manager.regenerate_bridge_token()?.bridge_token)
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> CmdResult<Settings> {
    Ok(state.manager.settings()?)
}

#[tauri::command]
pub async fn save_settings(state: State<'_, AppState>, settings: Settings) -> CmdResult<Settings> {
    let prev = state.manager.settings()?;
    let next = state.manager.update_settings(settings)?;
    if prev.bridge_enabled != next.bridge_enabled || prev.bridge_port != next.bridge_port {
        let mut guard = state.bridge.lock().await;
        BridgeHandle::restart(
            &mut guard,
            next.bridge_enabled,
            next.bridge_port,
            state.manager.clone(),
            state.bridge_callback.clone(),
        )
        .await;
    }
    Ok(next)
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

#[tauri::command]
pub fn get_app_version() -> String {
    crate::engine::updater::CURRENT_VERSION.to_string()
}

#[tauri::command]
pub async fn check_update(state: State<'_, AppState>) -> CmdResult<UpdateCheckResult> {
    let client = state.manager.http_client();
    Ok(state
        .updater
        .check(&client, TargetPlatform::current())
        .await?)
}

#[tauri::command]
pub async fn download_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CmdResult<DownloadedUpdate> {
    let client = state.manager.http_client();
    let handle = app.clone();
    let info = state
        .updater
        .download(&client, move |progress| {
            let _ = handle.emit("update-progress", progress);
        })
        .await?;
    Ok(info)
}

#[tauri::command]
pub fn cancel_update_download(state: State<'_, AppState>) -> bool {
    state.updater.cancel_download()
}

#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    state: State<'_, AppState>,
) -> CmdResult<InstallOutcome> {
    Ok(
        crate::updater_install::install_downloaded_update(&app, &state.manager, &state.updater)
            .await?,
    )
}

#[tauri::command]
pub fn open_external_url(app: AppHandle, url: String) -> CmdResult<()> {
    use tauri_plugin_opener::OpenerExt;
    let validated = crate::engine::updater::validate_github_repo_url(&url)?;
    app.opener().open_url(validated.as_str(), None::<&str>)?;
    Ok(())
}
