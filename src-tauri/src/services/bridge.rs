//! 本地回环 HTTP 桥接服务：供浏览器扩展调用，仅监听 `127.0.0.1`。
//! 通过回调与 Tauri 解耦，便于独立集成测试。

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{self, HeaderValue};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::engine::db;
use crate::engine::links::{self, LinkKind};
use crate::engine::manager::{Manager, NewItem};
use crate::engine::probe::HttpHeaders;

const ALLOWED_ORIGIN_PREFIXES: [&str; 3] = [
    "chrome-extension://",
    "moz-extension://",
    "safari-web-extension://",
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeNewTaskEvent {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub referer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cookie: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

impl std::fmt::Debug for BridgeNewTaskEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BridgeNewTaskEvent")
            .field("url", &self.url)
            .field("file_name", &self.file_name)
            .field("referer", &self.referer)
            .field("user_agent", &self.user_agent)
            .field("cookie", &self.cookie.as_ref().map(|_| "***"))
            .field("mode", &self.mode)
            .finish()
    }
}

pub type BridgeCallback = Arc<dyn Fn(BridgeNewTaskEvent) + Send + Sync>;

#[derive(Clone)]
struct BridgeState {
    manager: Arc<Manager>,
    on_new_task: BridgeCallback,
}

pub struct BridgeHandle {
    port: u16,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

impl BridgeHandle {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub async fn start(
        port: u16,
        manager: Arc<Manager>,
        on_new_task: BridgeCallback,
    ) -> std::io::Result<Self> {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let listener = tokio::net::TcpListener::bind(addr).await?;
        let actual_port = listener.local_addr()?.port();
        let cancel = CancellationToken::new();
        let shutdown = cancel.clone();
        let app = router(manager, on_new_task);
        let task = tokio::spawn(async move {
            tracing::info!("本地桥接服务已监听 127.0.0.1:{actual_port}");
            let res = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    shutdown.cancelled().await;
                })
                .await;
            if let Err(e) = res {
                tracing::warn!("本地桥接服务异常退出: {e}");
            }
        });
        Ok(Self {
            port: actual_port,
            cancel,
            task,
        })
    }

    pub async fn stop(self) {
        self.cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(3), self.task).await;
    }

    pub async fn restart(
        current: &mut Option<BridgeHandle>,
        enabled: bool,
        port: u16,
        manager: Arc<Manager>,
        on_new_task: BridgeCallback,
    ) {
        if let Some(handle) = current.take() {
            handle.stop().await;
        }
        if !enabled {
            return;
        }
        match Self::start(port, manager, on_new_task).await {
            Ok(handle) => *current = Some(handle),
            Err(e) => tracing::warn!("启动本地桥接服务 127.0.0.1:{port} 失败: {e}"),
        }
    }
}

pub fn router(manager: Arc<Manager>, on_new_task: BridgeCallback) -> Router {
    let state = BridgeState {
        manager,
        on_new_task,
    };
    Router::new()
        .route("/api/v1/ping", get(ping))
        .route("/api/v1/status", get(status))
        .route("/api/v1/tasks", post(create_task))
        .route("/api/v1/inspect", post(inspect_url))
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_guard,
        ))
        .with_state(state)
}

fn is_allowed_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    ALLOWED_ORIGIN_PREFIXES.iter().any(|prefix| {
        trimmed.len() >= prefix.len()
            && trimmed.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
    })
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max_len {
        let ba = a.get(i).copied().unwrap_or(0);
        let bb = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(ba ^ bb);
    }
    diff == 0
}

fn extract_token(headers: &HeaderMap) -> Option<&str> {
    if let Some(raw) = headers.get("x-myflash-token") {
        let token = raw.to_str().ok()?.trim();
        if !token.is_empty() {
            return Some(token);
        }
    }
    let auth = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    if auth.len() >= 7 && auth.as_bytes()[..7].eq_ignore_ascii_case(b"bearer ") {
        let token = auth[7..].trim();
        if !token.is_empty() {
            return Some(token);
        }
    }
    None
}

fn token_matches(expected: &str, provided: Option<&str>) -> bool {
    let exp = expected.trim();
    let Some(prov) = provided else {
        return false;
    };
    if exp.is_empty() || prov.is_empty() {
        return false;
    }
    constant_time_eq(exp.as_bytes(), prov.as_bytes())
}

fn attach_cors_headers(resp: &mut Response, allowed_origin: Option<&HeaderValue>) {
    if let Some(origin) = allowed_origin {
        resp.headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
        resp.headers_mut()
            .insert(header::VARY, HeaderValue::from_static("Origin"));
    }
}

async fn security_guard(
    State(state): State<BridgeState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    let allowed_origin = match req.headers().get(header::ORIGIN) {
        Some(raw) => match raw.to_str() {
            Ok(s) if is_allowed_origin(s) => Some(raw.clone()),
            _ => {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "ok": false, "error": "禁止跨站访问本地桥接服务" })),
                )
                    .into_response();
            }
        },
        None => None,
    };

    if req.method() == Method::OPTIONS {
        let mut resp = StatusCode::NO_CONTENT.into_response();
        attach_cors_headers(&mut resp, allowed_origin.as_ref());
        resp.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST, OPTIONS"),
        );
        resp.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("Content-Type, X-MyFlash-Token, Authorization"),
        );
        return resp;
    }

    let is_ping = req.method() == Method::GET && req.uri().path() == "/api/v1/ping";
    if !is_ping {
        let expected = state
            .manager
            .settings()
            .map(|s| s.bridge_token)
            .unwrap_or_default();
        let provided = extract_token(req.headers());
        if !token_matches(&expected, provided) {
            let mut resp = (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "ok": false, "error": "桥接令牌无效或未提供" })),
            )
                .into_response();
            attach_cors_headers(&mut resp, allowed_origin.as_ref());
            return resp;
        }
    }

    let mut resp = next.run(req).await;
    attach_cors_headers(&mut resp, allowed_origin.as_ref());
    resp
}

async fn ping() -> impl IntoResponse {
    Json(json!({
        "ok": true,
        "app": "my-flash",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

async fn status(State(state): State<BridgeState>) -> Response {
    let tasks = match state.manager.list() {
        Ok(list) => list,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e.to_string() })),
            )
                .into_response();
        }
    };
    let port = state
        .manager
        .settings()
        .map(|s| s.bridge_port)
        .unwrap_or(16800);
    let mut downloading = 0usize;
    let mut queued = 0usize;
    let mut completed = 0usize;
    let mut seeding = 0usize;
    for t in tasks {
        if t.trashed {
            continue;
        }
        match t.status.as_str() {
            db::DOWNLOADING => downloading += 1,
            db::QUEUED => queued += 1,
            db::COMPLETED => completed += 1,
            db::SEEDING => seeding += 1,
            _ => {}
        }
    }
    Json(json!({
        "ok": true,
        "app": "my-flash",
        "version": env!("CARGO_PKG_VERSION"),
        "port": port,
        "downloading": downloading,
        "queued": queued,
        "completed": completed,
        "seeding": seeding,
    }))
    .into_response()
}

fn default_true() -> bool {
    true
}

fn clean_opt(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn normalize_mode(raw: Option<String>) -> Option<String> {
    match raw.as_deref().map(|s| s.trim().to_ascii_lowercase()) {
        Some(m) if m == "auto" || m == "stream" || m == "video" => Some(m),
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateTaskReq {
    url: String,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    referer: Option<String>,
    #[serde(default)]
    user_agent: Option<String>,
    #[serde(default)]
    cookie: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default = "default_true")]
    open_dialog: bool,
}

async fn create_task(State(state): State<BridgeState>, Json(req): Json<CreateTaskReq>) -> Response {
    let raw_url = req.url.trim().to_string();
    let normalized = match links::normalize_link(&raw_url) {
        Ok(k) => k,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": e.to_string() })),
            )
                .into_response();
        }
    };

    let mode = normalize_mode(req.mode);
    let file_name = clean_opt(req.file_name);
    let headers = HttpHeaders {
        referer: clean_opt(req.referer),
        user_agent: clean_opt(req.user_agent),
        cookie: clean_opt(req.cookie),
        authorization: None,
    };

    let emit_dialog = |url: String| {
        (state.on_new_task)(BridgeNewTaskEvent {
            url,
            file_name: file_name.clone(),
            referer: headers.referer.clone(),
            user_agent: headers.user_agent.clone(),
            cookie: headers.cookie.clone(),
            mode: mode.clone(),
        });
        Json(json!({ "ok": true, "mode": "dialog" })).into_response()
    };

    if req.open_dialog {
        return emit_dialog(raw_url);
    }

    match normalized {
        LinkKind::Http(u)
            if mode.as_deref() != Some("stream")
                && mode.as_deref() != Some("video")
                && !links::is_stream_url(&u)
                && !links::is_video_page_url(&u) =>
        {
            let results = state
                .manager
                .add(vec![NewItem {
                    url: u,
                    dir: None,
                    file_name: file_name.clone(),
                    connections: None,
                    headers: Some(headers.clone()),
                    expected_sha256: None,
                }])
                .await;
            match results.into_iter().next() {
                Some(r) if r.task.is_some() => Json(json!({
                    "ok": true,
                    "mode": "direct",
                    "task": r.task,
                }))
                .into_response(),
                Some(r) => (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({
                        "ok": false,
                        "error": r.error.unwrap_or_else(|| "创建任务失败".to_string()),
                    })),
                )
                    .into_response(),
                None => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": "创建任务失败" })),
                )
                    .into_response(),
            }
        }
        _ => emit_dialog(raw_url),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectReq {
    url: String,
    #[serde(default)]
    referer: Option<String>,
    #[serde(default)]
    user_agent: Option<String>,
    #[serde(default)]
    cookie: Option<String>,
}

async fn inspect_url(State(state): State<BridgeState>, Json(req): Json<InspectReq>) -> Response {
    let raw_url = req.url.trim().to_string();
    let normalized = match links::normalize_link(&raw_url) {
        Ok(k) => k,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": e.to_string() })),
            )
                .into_response();
        }
    };
    let headers = HttpHeaders {
        referer: clean_opt(req.referer),
        user_agent: clean_opt(req.user_agent),
        cookie: clean_opt(req.cookie),
        authorization: None,
    };

    match normalized {
        LinkKind::Magnet(_) => Json(json!({ "ok": true, "kind": "magnet" })).into_response(),
        LinkKind::Http(u) if links::is_stream_url(&u) => {
            match state.manager.inspect_stream(&u, Some(headers)).await {
                Ok(stream) => {
                    Json(json!({ "ok": true, "kind": "stream", "stream": stream })).into_response()
                }
                Err(e) => (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": e.to_string() })),
                )
                    .into_response(),
            }
        }
        LinkKind::Http(u) if links::is_video_page_url(&u) => {
            match state.manager.inspect_media(&u, Some(headers)).await {
                Ok(media) => {
                    Json(json!({ "ok": true, "kind": "video", "media": media })).into_response()
                }
                Err(e) => (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": e.to_string() })),
                )
                    .into_response(),
            }
        }
        LinkKind::Http(u) => match state.manager.probe_with_headers(&u, headers).await {
            Ok(probe) => {
                Json(json!({ "ok": true, "kind": "http", "probe": probe })).into_response()
            }
            Err(e) => (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "ok": false, "error": e.to_string() })),
            )
                .into_response(),
        },
    }
}
