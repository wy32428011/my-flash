//! 任务调度:队列、并发数、全局限速、状态持久化与事件上报。不依赖 tauri。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::category::{self, Category};
use super::checksum::{self, HashAlgo, HashVerifyResult};
use super::db::{self, Db, NewBtTask, NewTask, Settings, Task};
use super::download::{self, DownloadOptions, DownloadSpec, Outcome, Progress, Segment};
use super::error::{EngineError, Result};
use super::filename;
use super::limiter::Limiter;
use super::links::{self, LinkKind};
use super::media::{self, MediaInfo, MediaSpec, ToolStatus};
use super::probe::{self, HttpHeaders, Probe};
use super::stream::{self, StreamInfo, StreamSpec};
use super::torrent::{self, Bt, BtConfig, TorrentInfo, TorrentSource};

const MAGNET_VIA_BT: &str = "磁力链接请通过 BT 解析添加";

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)] // 事件即发即弃,不值得为 Task 加一层 Box
pub enum Event {
    Progress {
        id: i64,
        downloaded: u64,
        speed: u64,
        /// BT 任务:已连接的对端数
        peers: Option<u32>,
        /// BT 任务:上传速度,字节/秒
        up_speed: Option<u64>,
        /// BT 任务:累计已上传字节
        uploaded: Option<u64>,
        /// HTTP 多段下载:各分段实时进度
        segments: Vec<Segment>,
        /// 当前活跃连接/线程数
        active_threads: Option<u32>,
    },
    Updated(Task),
    Removed(i64),
}

pub type EmitFn = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewItem {
    pub url: String,
    pub dir: Option<String>,
    pub file_name: Option<String>,
    pub connections: Option<u32>,
    #[serde(default)]
    pub headers: Option<HttpHeaders>,
    #[serde(default)]
    pub expected_sha256: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddStreamReq {
    pub url: String,
    pub variant_url: String,
    #[serde(default)]
    pub audio_url: Option<String>,
    pub stream_type: String,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub dir: Option<String>,
    #[serde(default)]
    pub connections: Option<u32>,
    #[serde(default)]
    pub headers: Option<HttpHeaders>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddMediaReq {
    pub url: String,
    pub format_id: String,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub dir: Option<String>,
    #[serde(default)]
    pub connections: Option<u32>,
    #[serde(default)]
    pub headers: Option<HttpHeaders>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddTorrentReq {
    pub info_hash: String,
    pub dir: Option<String>,
    /// 空数组 = 全部文件
    #[serde(default)]
    pub files: Vec<usize>,
}

/// 敏感请求头仅驻留内存，绝不写入 SQLite、日志或前端响应。
#[derive(Clone, Default)]
struct SecretHeaders {
    cookie: Option<String>,
    authorization: Option<String>,
}

impl SecretHeaders {
    fn from_http(h: &HttpHeaders) -> Option<Self> {
        let cookie = clean_opt(h.cookie.as_deref());
        let authorization = clean_opt(h.authorization.as_deref());
        if cookie.is_none() && authorization.is_none() {
            None
        } else {
            Some(Self {
                cookie,
                authorization,
            })
        }
    }
}

/// 首次探测得到的重定向目标与 `X-Linked-Etag`，供下载启动及预签名 403 刷新使用。
#[derive(Clone, Default)]
struct ProbeHint {
    resolved_url: Option<String>,
    linked_etag: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StreamMeta {
    stream_kind: String,
    variant_url: String,
    #[serde(default)]
    audio_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MediaMeta {
    format_id: String,
}

/// 任务一次运行的结局。
enum RunEnd {
    Completed {
        total: u64,
    },
    Paused,
    /// 做种被停止,任务保持已完成
    SeedStopped,
}

impl From<Outcome> for RunEnd {
    fn from(o: Outcome) -> Self {
        match o {
            Outcome::Completed { total } => RunEnd::Completed { total },
            Outcome::Paused => RunEnd::Paused,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddResult {
    pub url: String,
    pub task: Option<Task>,
    pub error: Option<String>,
}

#[derive(Clone)]
struct ActiveTask {
    cancel: CancellationToken,
    done: tokio::sync::watch::Receiver<bool>,
}

/// 保证 run_task 在任意退出路径(含 panic)都唤醒 stop_and_wait。
struct DoneGuard(tokio::sync::watch::Sender<bool>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        let _ = self.0.send(true);
    }
}

pub struct Manager {
    db: Arc<Db>,
    data_dir: PathBuf,
    emit: EmitFn,
    limiter: Arc<Limiter>,
    client: RwLock<Client>,
    no_redirect_client: RwLock<Client>,
    secret_headers: Mutex<HashMap<i64, SecretHeaders>>,
    probe_hints: Mutex<HashMap<i64, ProbeHint>>,
    running: Mutex<HashMap<i64, ActiveTask>>,
    /// 做种中的 BT 任务,不占下载并发名额
    seeding: Mutex<HashMap<i64, ActiveTask>>,
    bt: Bt,
    /// 串行化"检查重复 info_hash + 插入"
    bt_add_lock: Mutex<()>,
    shutting_down: AtomicBool,
}

impl Manager {
    /// `data_dir`:应用数据目录,BT 的 DHT 状态保存于此。
    pub fn new(db: Arc<Db>, emit: EmitFn, default_dir: &str, data_dir: &Path) -> Result<Arc<Self>> {
        Self::with_bt_config(db, emit, default_dir, BtConfig::new(data_dir))
    }

    pub fn with_bt_config(
        db: Arc<Db>,
        emit: EmitFn,
        default_dir: &str,
        bt_config: BtConfig,
    ) -> Result<Arc<Self>> {
        let data_dir = bt_config.data_dir.clone();
        let mut settings = db.settings()?.unwrap_or_default();
        if settings.download_dir.trim().is_empty() {
            settings.download_dir = default_dir.to_string();
        }
        let settings = settings.normalized();
        db.save_settings(&settings)?;
        let client =
            probe::build_client(Some(&settings.proxy)).or_else(|_| probe::build_client(None))?;
        let no_redirect_client = probe::build_no_redirect_client(Some(&settings.proxy))
            .or_else(|_| probe::build_no_redirect_client(None))?;
        let bt = Bt::new(bt_config);
        bt.set_proxy(&settings.proxy);
        bt.set_download_limit(settings.speed_limit_kb * 1024);
        Ok(Arc::new(Self {
            db,
            data_dir,
            emit,
            limiter: Limiter::new(settings.speed_limit_kb * 1024),
            client: RwLock::new(client),
            no_redirect_client: RwLock::new(no_redirect_client),
            secret_headers: Mutex::new(HashMap::new()),
            probe_hints: Mutex::new(HashMap::new()),
            running: Mutex::new(HashMap::new()),
            seeding: Mutex::new(HashMap::new()),
            bt,
            bt_add_lock: Mutex::new(()),
            shutting_down: AtomicBool::new(false),
        }))
    }

    fn no_redirect_client(&self) -> Result<Client> {
        self.no_redirect_client
            .read()
            .map(|c| c.clone())
            .map_err(|_| EngineError::Other("内部锁已损坏".into()))
    }

    pub fn http_client(&self) -> Client {
        self.client.read().map(|c| c.clone()).unwrap_or_default()
    }

    fn store_secret_headers(&self, id: i64, headers: &HttpHeaders) {
        if let Some(secret) = SecretHeaders::from_http(headers) {
            if let Ok(mut map) = self.secret_headers.lock() {
                map.insert(id, secret);
            }
        }
    }

    fn get_secret_headers(&self, id: i64) -> Option<SecretHeaders> {
        self.secret_headers.lock().ok()?.get(&id).cloned()
    }

    fn store_probe_hint(&self, id: i64, hint: ProbeHint) {
        if let Ok(mut map) = self.probe_hints.lock() {
            map.insert(id, hint);
        }
    }

    fn get_probe_hint(&self, id: i64) -> Option<ProbeHint> {
        self.probe_hints.lock().ok()?.get(&id).cloned()
    }

    fn clear_ephemeral(&self, id: i64) {
        if let Ok(mut map) = self.secret_headers.lock() {
            map.remove(&id);
        }
        if let Ok(mut map) = self.probe_hints.lock() {
            map.remove(&id);
        }
    }

    pub fn settings(&self) -> Result<Settings> {
        Ok(self.db.settings()?.unwrap_or_default())
    }

    pub fn update_settings(&self, mut s: Settings) -> Result<Settings> {
        let mirror = s.hf_mirror.trim();
        if !mirror.is_empty() {
            let ok = url::Url::parse(mirror)
                .ok()
                .is_some_and(|u| u.scheme() == "https" && u.host_str().is_some());
            if !ok {
                return Err(EngineError::Other(
                    "HuggingFace 镜像地址必须使用 https://".into(),
                ));
            }
        }
        if s.bridge_token.trim().is_empty() {
            if let Some(prev) = self.db.settings()? {
                if !prev.bridge_token.trim().is_empty() {
                    s.bridge_token = prev.bridge_token;
                }
            }
        }
        let s = s.normalized();
        // 先构建客户端:代理地址非法时直接报错,不保存
        let client = probe::build_client(Some(&s.proxy))?;
        let no_redirect_client = probe::build_no_redirect_client(Some(&s.proxy))?;
        self.db.save_settings(&s)?;
        if let Ok(mut c) = self.client.write() {
            *c = client;
        }
        if let Ok(mut c) = self.no_redirect_client.write() {
            *c = no_redirect_client;
        }
        self.limiter.set_rate(s.speed_limit_kb * 1024);
        self.bt.set_proxy(&s.proxy);
        self.bt.set_download_limit(s.speed_limit_kb * 1024);
        Ok(s)
    }

    pub fn list(&self) -> Result<Vec<Task>> {
        self.db.list()
    }

    /// 探测 http/https(含 thunder 解出的 http 链接)。
    pub async fn probe(&self, url: &str) -> Result<Probe> {
        self.probe_with_headers(url, HttpHeaders::default()).await
    }

    /// 带可选请求头探测 http/https（使用不自动重定向客户端防止敏感头跨主机泄露）。
    pub async fn probe_with_headers(&self, url: &str, headers: HttpHeaders) -> Result<Probe> {
        let settings = self.settings()?;
        match links::normalize_link(url)? {
            LinkKind::Http(u) => {
                let client = self.no_redirect_client()?;
                probe::probe_with_headers(&client, &u, &headers, &settings.hf_mirror).await
            }
            LinkKind::Magnet(_) => Err(EngineError::Other(MAGNET_VIA_BT.into())),
        }
    }

    /// 启动时调用:上次退出时仍在下载/排队的任务重新进入队列。
    pub fn restore(self: &Arc<Self>) -> Result<()> {
        for t in self.db.list()? {
            if t.status == db::DOWNLOADING && !t.trashed {
                self.db.set_status(t.id, db::QUEUED, None)?;
            }
            // 做种不跨重启恢复
            if t.status == db::SEEDING {
                self.db.set_status(t.id, db::COMPLETED, None)?;
            }
        }
        self.schedule();
        Ok(())
    }

    pub async fn add(self: &Arc<Self>, items: Vec<NewItem>) -> Vec<AddResult> {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let url = item.url.trim().to_string();
            match self.add_one(&url, item).await {
                Ok(task) => out.push(AddResult {
                    url,
                    task: Some(task),
                    error: None,
                }),
                Err(e) => out.push(AddResult {
                    url,
                    task: None,
                    error: Some(e.to_string()),
                }),
            }
        }
        self.schedule();
        out
    }

    async fn add_one(&self, url: &str, item: NewItem) -> Result<Task> {
        let settings = self.settings()?;
        let url = match links::normalize_link(url)? {
            LinkKind::Http(u) => u,
            LinkKind::Magnet(_) => return Err(EngineError::Other(MAGNET_VIA_BT.into())),
        };
        let headers = item.headers.unwrap_or_default();
        let client = self.no_redirect_client()?;
        let info = probe::probe_with_headers(&client, &url, &headers, &settings.hf_mirror).await?;
        let (dir, dir_path) = resolve_dir_for(item.dir, &settings, Some(info.category)).await?;
        let wanted = item
            .file_name
            .filter(|n| !n.trim().is_empty())
            .map(|n| filename::sanitize(&n))
            .unwrap_or_else(|| info.file_name.clone());
        let name = self.pick_name(&dir_path, &dir, &wanted)?;
        let referer = clean_opt(headers.referer.as_deref());
        let user_agent = clean_opt(headers.user_agent.as_deref());
        let expected_sha256 = clean_opt(item.expected_sha256.as_deref()).or_else(|| {
            info.linked_etag
                .as_deref()
                .filter(|e| is_sha256_hex(e))
                .map(|e| e.to_ascii_lowercase())
        });
        let connections = item
            .connections
            .unwrap_or(settings.connections)
            .clamp(1, 64);
        let task = self.db.insert_http_ext(
            &NewTask {
                url: info.url,
                file_name: name,
                dir,
                size: info.size,
                etag: info.etag,
                accept_ranges: info.accept_ranges,
                connections,
            },
            info.category.as_str(),
            referer.as_deref(),
            user_agent.as_deref(),
            expected_sha256.as_deref(),
        )?;
        self.store_secret_headers(task.id, &headers);
        self.store_probe_hint(
            task.id,
            ProbeHint {
                resolved_url: Some(info.resolved_url),
                linked_etag: info.linked_etag,
            },
        );
        (self.emit)(Event::Updated(task.clone()));
        Ok(task)
    }

    /// 在 `dir` 下选一个磁盘与任务列表都未占用的名字(文件或目录)。
    fn pick_name(&self, dir_path: &Path, dir: &str, wanted: &str) -> Result<String> {
        let mut name = filename::unique_name(dir_path, wanted);
        // 磁盘上还没有文件时,其他任务可能已占用该名字(批量添加、排队中)
        let mut n = 1;
        while self.db.name_taken(dir, &name)? {
            let (stem, ext) = match wanted.rfind('.') {
                Some(i) if i > 0 => (&wanted[..i], &wanted[i..]),
                _ => (wanted, ""),
            };
            name = format!("{stem} ({n}){ext}");
            n += 1;
            if n > 10_000 {
                return Err(EngineError::Other("无法生成不冲突的文件名".into()));
            }
        }
        Ok(name)
    }

    /// 解析种子来源(magnet 或本地 .torrent),结果缓存供 `add_torrent` 使用。
    pub async fn inspect_torrent(&self, source: TorrentSource) -> Result<TorrentInfo> {
        self.bt.inspect(source).await
    }

    /// 由已解析的种子创建 BT 任务并排队。
    pub async fn add_torrent(self: &Arc<Self>, req: AddTorrentReq) -> Result<Task> {
        let hash = req.info_hash.trim().to_ascii_lowercase();
        if hash.len() != 40 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(EngineError::Other("无效的 info_hash".into()));
        }
        let bytes = self
            .bt
            .cached(&hash)
            .ok_or_else(|| EngineError::Other("请重新解析种子".into()))?;
        let parsed = torrent::parse_torrent(&bytes)?;
        // librqbit 会在磁盘上为种子中每个文件(含未选中的)创建文件,
        // 因此只要有一个路径不安全就整体拒绝
        if parsed.has_unsafe() {
            return Err(EngineError::Other(
                "种子包含不安全的文件路径,无法添加".into(),
            ));
        }
        let mut files: Vec<usize> = if req.files.is_empty() {
            parsed.info.files.iter().map(|f| f.index).collect()
        } else {
            let mut v = Vec::with_capacity(req.files.len());
            for i in req.files {
                if parsed.file(i).is_none() {
                    return Err(EngineError::Other(format!("文件索引 {i} 无效")));
                }
                v.push(i);
            }
            v
        };
        files.sort_unstable();
        files.dedup();
        let size: u64 = files
            .iter()
            .filter_map(|i| parsed.file(*i))
            .map(|f| f.size)
            .sum();

        let settings = self.settings()?;
        let (dir, dir_path) = resolve_dir(req.dir, &settings).await?;

        let task = {
            let _guard = self
                .bt_add_lock
                .lock()
                .map_err(|_| EngineError::Other("内部锁已损坏".into()))?;
            if self.db.find_by_info_hash(&hash)?.is_some() {
                return Err(EngineError::Other("该种子已在任务列表中".into()));
            }
            let file_name = self.bt_name(&dir_path, &dir, &parsed)?;
            self.db.insert_bt(&NewBtTask {
                url: links::magnet_from(&hash, &parsed.info.name),
                file_name,
                dir,
                size,
                info_hash: hash,
                torrent: bytes,
                bt_files: files,
            })?
        };
        (self.emit)(Event::Updated(task.clone()));
        self.schedule();
        Ok(task)
    }

    /// BT 任务名:单文件种子尽量保持原名直接放在目录下,冲突或需净化时放入子目录;
    /// 多文件种子用净化后的种子名作目录。
    fn bt_name(
        &self,
        dir_path: &Path,
        dir: &str,
        parsed: &torrent::ParsedTorrent,
    ) -> Result<String> {
        if parsed.multi {
            return self.pick_name(dir_path, dir, &filename::sanitize(&parsed.info.name));
        }
        let raw = parsed
            .info
            .files
            .first()
            .map(|f| f.path.clone())
            .unwrap_or_default();
        let clean = filename::sanitize(&raw);
        if clean == raw && self.pick_name(dir_path, dir, &raw)? == raw {
            return Ok(raw);
        }
        let stem = match clean.rfind('.') {
            Some(i) if i > 0 => clean[..i].to_string(),
            _ => clean.clone(),
        };
        let name = self.pick_name(dir_path, dir, &stem)?;
        if name == raw {
            // 目录名与原文件名相同会被视作"直接放在目录下",换一个
            return self.pick_name(dir_path, dir, &format!("{stem} (bt)"));
        }
        Ok(name)
    }

    fn active_of(&self, id: i64) -> Option<ActiveTask> {
        if let Some(a) = self.running.lock().ok().and_then(|r| r.get(&id).cloned()) {
            return Some(a);
        }
        self.seeding.lock().ok().and_then(|r| r.get(&id).cloned())
    }

    fn token_of(&self, id: i64) -> Option<CancellationToken> {
        self.active_of(id).map(|a| a.cancel)
    }

    fn is_active(&self, id: i64) -> bool {
        let running = self
            .running
            .lock()
            .map(|r| r.contains_key(&id))
            .unwrap_or(false);
        running
            || self
                .seeding
                .lock()
                .map(|r| r.contains_key(&id))
                .unwrap_or(false)
    }

    fn remove_task_files(&self, t: &Task) {
        if t.is_bt() {
            match self.db.torrent_bytes(t.id) {
                Ok(Some(b)) => match torrent::parse_torrent(&b) {
                    Ok(p) => torrent::remove_task_files(Path::new(&t.dir), &t.file_name, &p),
                    Err(e) => tracing::warn!("任务 {} 种子数据无效,未删除文件: {e}", t.id),
                },
                _ => tracing::warn!("任务 {} 缺少种子数据,未删除文件", t.id),
            }
            return;
        }
        remove_files(t);
        if t.kind == db::KIND_HLS {
            stream::cleanup_temp(&Path::new(&t.dir).join(&t.file_name));
        }
    }

    pub fn pause(&self, id: i64) -> Result<()> {
        let Some(t) = self.db.get(id)? else {
            return Ok(());
        };
        if t.status == db::COMPLETED {
            return Ok(());
        }
        match self.token_of(id) {
            // 运行中的任务由收尾逻辑写入 paused(做种中的写入 completed)
            Some(tok) => tok.cancel(),
            // 做种状态但已无运行循环(异常残留):停止做种即视为完成
            None if t.status == db::SEEDING => self.set_and_emit(id, db::COMPLETED, None)?,
            None => self.set_and_emit(id, db::PAUSED, None)?,
        }
        Ok(())
    }

    pub fn pause_batch(&self, ids: Vec<i64>) -> Result<()> {
        for id in ids {
            self.pause(id)?;
        }
        Ok(())
    }

    pub fn pause_all(&self) -> Result<()> {
        for t in self.db.list()? {
            if !t.trashed && (t.status == db::QUEUED || t.status == db::DOWNLOADING) {
                self.pause(t.id)?;
            }
        }
        Ok(())
    }

    pub fn resume(self: &Arc<Self>, id: i64) -> Result<()> {
        let Some(t) = self.db.get(id)? else {
            return Ok(());
        };
        if t.status == db::PAUSED || t.status == db::ERROR {
            self.set_and_emit(id, db::QUEUED, None)?;
            self.schedule();
        }
        Ok(())
    }

    pub fn resume_batch(self: &Arc<Self>, ids: Vec<i64>) -> Result<()> {
        let mut changed = false;
        for id in ids {
            let Some(t) = self.db.get(id)? else {
                continue;
            };
            if !t.trashed && (t.status == db::PAUSED || t.status == db::ERROR) {
                self.db.set_status(id, db::QUEUED, None)?;
                if let Some(updated) = self.db.get(id)? {
                    (self.emit)(Event::Updated(updated));
                }
                changed = true;
            }
        }
        if changed {
            self.schedule();
        }
        Ok(())
    }

    pub fn resume_all(self: &Arc<Self>) -> Result<()> {
        for t in self.db.list()? {
            if !t.trashed && (t.status == db::PAUSED || t.status == db::ERROR) {
                self.db.set_status(t.id, db::QUEUED, None)?;
                if let Some(t) = self.db.get(t.id)? {
                    (self.emit)(Event::Updated(t));
                }
            }
        }
        self.schedule();
        Ok(())
    }

    /// 已完成的任务重新下载:丢弃旧文件与进度。
    pub async fn redownload(self: &Arc<Self>, id: i64) -> Result<()> {
        let Some(t) = self.db.get(id)? else {
            return Ok(());
        };
        self.stop_and_wait(id).await?;
        self.remove_task_files(&t);
        self.db.reset_progress(id)?;
        self.set_and_emit(id, db::QUEUED, None)?;
        self.schedule();
        Ok(())
    }

    /// 首次删除进回收站;已在回收站则彻底删除。`delete_file` 决定是否同时删文件。
    pub async fn remove(self: &Arc<Self>, id: i64, delete_file: bool) -> Result<()> {
        let Some(t) = self.db.get(id)? else {
            return Ok(());
        };
        self.stop_and_wait(id).await?;
        if t.trashed {
            if delete_file {
                self.remove_task_files(&t);
            } else if !t.is_bt() {
                // 保留已完成文件,但未完成的临时文件没有意义
                let dest = Path::new(&t.dir).join(&t.file_name);
                let _ = std::fs::remove_file(download::part_path(&dest));
                if t.kind == db::KIND_HLS {
                    stream::cleanup_temp(&dest);
                }
            }
            self.clear_ephemeral(id);
            self.db.delete(id)?;
            (self.emit)(Event::Removed(id));
        } else {
            if t.status == db::QUEUED || t.status == db::DOWNLOADING {
                self.db.set_status(id, db::PAUSED, None)?;
            }
            self.db.set_trashed(id, true)?;
            if let Some(t) = self.db.get(id)? {
                (self.emit)(Event::Updated(t));
            }
        }
        Ok(())
    }

    pub async fn remove_batch(self: &Arc<Self>, ids: Vec<i64>, delete_file: bool) -> Result<()> {
        for id in ids {
            self.remove(id, delete_file).await?;
        }
        Ok(())
    }

    pub async fn verify_task_hash(
        &self,
        id: i64,
        algorithm: &str,
        expected: Option<&str>,
    ) -> Result<HashVerifyResult> {
        let algo = HashAlgo::from_str(algorithm)?;
        let task = self
            .db
            .get(id)?
            .ok_or_else(|| EngineError::Other("任务不存在".into()))?;
        if task.is_bt() {
            return Err(EngineError::Other("BT 任务暂不支持单文件哈希校验".into()));
        }
        if task.status != db::COMPLETED {
            return Err(EngineError::Other("仅支持校验已完成的任务".into()));
        }
        let path = Path::new(&task.dir).join(&task.file_name);
        if !path.is_file() {
            return Err(EngineError::Other("文件不存在,可能已被移动或删除".into()));
        }
        let exp_owned = clean_opt(expected).or_else(|| {
            if algo == HashAlgo::Sha256 {
                task.expected_sha256.clone()
            } else {
                None
            }
        });
        checksum::verify_file(&path, algo, exp_owned.as_deref()).await
    }

    pub async fn inspect_stream(
        &self,
        url: &str,
        headers: Option<HttpHeaders>,
    ) -> Result<StreamInfo> {
        let url = match links::normalize_link(url)? {
            LinkKind::Http(u) => u,
            LinkKind::Magnet(_) => return Err(EngineError::Other(MAGNET_VIA_BT.into())),
        };
        let client = self.no_redirect_client()?;
        stream::inspect_stream(&client, &url, &headers.unwrap_or_default()).await
    }

    pub async fn add_stream(self: &Arc<Self>, req: AddStreamReq) -> Result<Task> {
        let url = match links::normalize_link(&req.url)? {
            LinkKind::Http(u) => u,
            LinkKind::Magnet(_) => return Err(EngineError::Other(MAGNET_VIA_BT.into())),
        };
        let variant_url = match links::normalize_link(&req.variant_url)? {
            LinkKind::Http(u) => u,
            LinkKind::Magnet(_) => return Err(EngineError::Other("无效的流媒体变体链接".into())),
        };
        let audio_url = match clean_opt(req.audio_url.as_deref()) {
            Some(raw) => match links::normalize_link(&raw)? {
                LinkKind::Http(u) => Some(u),
                LinkKind::Magnet(_) => return Err(EngineError::Other("无效的音轨链接".into())),
            },
            None => None,
        };
        let stream_kind = match req.stream_type.trim().to_ascii_lowercase().as_str() {
            "hls" => "hls".to_string(),
            "dash" => "dash".to_string(),
            other => return Err(EngineError::Other(format!("不支持的流类型: {other}"))),
        };

        let settings = self.settings()?;
        let (dir, dir_path) = resolve_dir_for(req.dir, &settings, Some(Category::Video)).await?;
        let wanted = stream_file_name(&url, req.file_name.as_deref());
        let name = self.pick_name(&dir_path, &dir, &wanted)?;
        let headers = req.headers.unwrap_or_default();
        let referer = clean_opt(headers.referer.as_deref());
        let user_agent = clean_opt(headers.user_agent.as_deref());
        let meta = serde_json::to_string(&StreamMeta {
            stream_kind,
            variant_url,
            audio_url,
        })
        .map_err(|e| EngineError::Other(e.to_string()))?;
        let connections = req.connections.unwrap_or(settings.connections).clamp(1, 64);

        let task = self.db.insert_special(
            db::KIND_HLS,
            &url,
            &name,
            &dir,
            None,
            Category::Video.as_str(),
            referer.as_deref(),
            user_agent.as_deref(),
            &meta,
            connections,
        )?;
        self.store_secret_headers(task.id, &headers);
        (self.emit)(Event::Updated(task.clone()));
        self.schedule();
        Ok(task)
    }

    pub async fn inspect_media(
        &self,
        url: &str,
        headers: Option<HttpHeaders>,
    ) -> Result<MediaInfo> {
        let url = match links::normalize_link(url)? {
            LinkKind::Http(u) => u,
            LinkKind::Magnet(_) => return Err(EngineError::Other(MAGNET_VIA_BT.into())),
        };
        let settings = self.settings()?;
        let tools =
            media::detect_tools(&self.data_dir, &settings.ytdlp_path, &settings.ffmpeg_path).await;
        media::inspect_media(&url, &headers.unwrap_or_default(), &settings.proxy, &tools).await
    }

    pub async fn add_media(self: &Arc<Self>, req: AddMediaReq) -> Result<Task> {
        let url = match links::normalize_link(&req.url)? {
            LinkKind::Http(u) => u,
            LinkKind::Magnet(_) => return Err(EngineError::Other(MAGNET_VIA_BT.into())),
        };
        let format_id = {
            let trimmed = req.format_id.trim();
            if trimmed.starts_with('-') {
                return Err(EngineError::Other("format_id 不得以 '-' 开头".into()));
            }
            if trimmed.is_empty() {
                "best".to_string()
            } else {
                trimmed.to_string()
            }
        };
        let requested_name = clean_opt(req.file_name.as_deref()).map(|n| filename::sanitize(&n));
        let cat = if format_id == "bestaudio"
            || requested_name
                .as_deref()
                .is_some_and(|n| category::classify(n) == Category::Audio)
        {
            Category::Audio
        } else {
            Category::Video
        };
        let wanted = requested_name.unwrap_or_else(|| {
            if cat == Category::Audio {
                "audio.m4a".to_string()
            } else {
                "video.mp4".to_string()
            }
        });

        let settings = self.settings()?;
        let (dir, dir_path) = resolve_dir_for(req.dir, &settings, Some(cat)).await?;
        let name = self.pick_name(&dir_path, &dir, &wanted)?;
        let headers = req.headers.unwrap_or_default();
        let referer = clean_opt(headers.referer.as_deref());
        let user_agent = clean_opt(headers.user_agent.as_deref());
        let meta = serde_json::to_string(&MediaMeta { format_id })
            .map_err(|e| EngineError::Other(e.to_string()))?;
        let connections = req.connections.unwrap_or(settings.connections).clamp(1, 64);

        let task = self.db.insert_special(
            db::KIND_VIDEO,
            &url,
            &name,
            &dir,
            None,
            cat.as_str(),
            referer.as_deref(),
            user_agent.as_deref(),
            &meta,
            connections,
        )?;
        self.store_secret_headers(task.id, &headers);
        (self.emit)(Event::Updated(task.clone()));
        self.schedule();
        Ok(task)
    }

    pub async fn tool_status(&self) -> ToolStatus {
        let s = self.settings().unwrap_or_default();
        media::detect_tools(&self.data_dir, &s.ytdlp_path, &s.ffmpeg_path).await
    }

    pub async fn install_ytdlp(&self) -> Result<ToolStatus> {
        let client = self.no_redirect_client()?;
        media::install_ytdlp(&client, &self.data_dir).await
    }

    pub fn regenerate_bridge_token(&self) -> Result<Settings> {
        let mut s = self.settings()?;
        let token = db::generate_bridge_token();
        if token.is_empty() {
            return Err(EngineError::Other("生成随机桥接令牌失败".into()));
        }
        s.bridge_token = token;
        let s = s.normalized();
        self.db.save_settings(&s)?;
        Ok(s)
    }

    pub fn restore_from_trash(&self, id: i64) -> Result<()> {
        self.db.set_trashed(id, false)?;
        if let Some(t) = self.db.get(id)? {
            (self.emit)(Event::Updated(t));
        }
        Ok(())
    }

    pub async fn rename(&self, id: i64, new_name: &str) -> Result<()> {
        let Some(t) = self.db.get(id)? else {
            return Ok(());
        };
        if t.is_bt() {
            return Err(EngineError::Other("BT 任务不支持重命名".into()));
        }
        if self.is_active(id) {
            return Err(EngineError::Other("下载中的任务不能重命名,请先暂停".into()));
        }
        let name = filename::sanitize(new_name);
        if name == t.file_name {
            return Ok(());
        }
        let dir = Path::new(&t.dir);
        if dir.join(&name).exists() {
            return Err(EngineError::Other("同名文件已存在".into()));
        }
        let old = dir.join(&t.file_name);
        if t.status == db::COMPLETED {
            if old.exists() {
                tokio::fs::rename(&old, dir.join(&name)).await?;
            }
        } else {
            let old_part = download::part_path(&old);
            if old_part.exists() {
                tokio::fs::rename(&old_part, download::part_path(&dir.join(&name))).await?;
            }
        }
        self.db.set_file_name(id, &name)?;
        if let Some(t) = self.db.get(id)? {
            (self.emit)(Event::Updated(t));
        }
        Ok(())
    }

    /// 应用退出:暂停所有运行中的任务并等待落盘。下次启动自动恢复为排队。
    pub async fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let mut tokens: Vec<_> = self
            .running
            .lock()
            .map(|r| r.values().map(|a| a.cancel.clone()).collect())
            .unwrap_or_default();
        tokens.extend(
            self.seeding
                .lock()
                .map(|r| r.values().map(|a| a.cancel.clone()).collect::<Vec<_>>())
                .unwrap_or_default(),
        );
        for t in tokens {
            t.cancel();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let idle = self.running.lock().map(|r| r.is_empty()).unwrap_or(true)
                && self.seeding.lock().map(|r| r.is_empty()).unwrap_or(true);
            if idle {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.bt.stop().await;
    }

    pub fn task(&self, id: i64) -> Result<Option<Task>> {
        self.db.get(id)
    }

    fn set_and_emit(&self, id: i64, status: &str, err: Option<&str>) -> Result<()> {
        self.db.set_status(id, status, err)?;
        if let Some(t) = self.db.get(id)? {
            (self.emit)(Event::Updated(t));
        }
        Ok(())
    }

    async fn stop_and_wait(&self, id: i64) -> Result<()> {
        if let Some(mut active) = self.active_of(id) {
            active.cancel.cancel();
            let waited =
                tokio::time::timeout(Duration::from_secs(15), active.done.wait_for(|&d| d)).await;
            if waited.is_err() {
                return Err(EngineError::Other("等待任务停止超时,请稍后重试".into()));
            }
        }
        Ok(())
    }

    /// 在并发上限内启动排队中的任务。
    pub fn schedule(self: &Arc<Self>) {
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let Ok(settings) = self.settings() else {
            return;
        };
        let Ok(queued) = self.db.queued() else { return };
        let mut to_start = Vec::new();
        {
            let Ok(mut running) = self.running.lock() else {
                return;
            };
            let mut slots = (settings.max_concurrent as usize).saturating_sub(running.len());
            for t in queued {
                if slots == 0 {
                    break;
                }
                if running.contains_key(&t.id) {
                    continue;
                }
                let tok = CancellationToken::new();
                let (done_tx, done_rx) = tokio::sync::watch::channel(false);
                running.insert(
                    t.id,
                    ActiveTask {
                        cancel: tok.clone(),
                        done: done_rx,
                    },
                );
                to_start.push((t.id, tok, done_tx));
                slots -= 1;
            }
        }
        for (id, tok, done_tx) in to_start {
            let me = self.clone();
            tokio::spawn(async move { me.run_task(id, tok, done_tx).await });
        }
    }

    async fn run_task(
        self: Arc<Self>,
        id: i64,
        cancel: CancellationToken,
        done_tx: tokio::sync::watch::Sender<bool>,
    ) {
        let done_guard = DoneGuard(done_tx);
        let kind = self
            .db
            .get(id)
            .ok()
            .flatten()
            .map(|t| t.kind)
            .unwrap_or_else(|| db::KIND_HTTP.to_string());
        let result = match kind.as_str() {
            db::KIND_BT => self.run_bt(id, &cancel).await,
            db::KIND_HLS => self.run_stream(id, &cancel).await.map(RunEnd::from),
            db::KIND_VIDEO => self.run_media(id, &cancel).await.map(RunEnd::from),
            _ => self.run_inner(id, &cancel).await.map(RunEnd::from),
        };
        let shutting = self.shutting_down.load(Ordering::SeqCst);
        let end = match result {
            Ok(RunEnd::Completed { total }) => self.db.complete(id, total),
            Ok(RunEnd::SeedStopped) => self.db.set_status(id, db::COMPLETED, None),
            Ok(RunEnd::Paused) if shutting => Ok(()), // 保持 queued/downloading,下次启动继续
            Ok(RunEnd::Paused) => self.db.set_status(id, db::PAUSED, None),
            Err(_) if shutting => Ok(()), // 退出期间的取消/中止错误不覆写为 error
            Err(e) => self.db.set_status(id, db::ERROR, Some(&e.to_string())),
        };
        if let Err(e) = end {
            tracing::error!("保存任务 {id} 状态失败: {e}");
        }
        if let Ok(Some(t)) = self.db.get(id) {
            (self.emit)(Event::Updated(t));
        }
        if let Ok(mut r) = self.running.lock() {
            r.remove(&id);
        }
        if let Ok(mut r) = self.seeding.lock() {
            r.remove(&id);
        }
        drop(done_guard);
        self.schedule();
    }

    async fn run_inner(&self, id: i64, cancel: &CancellationToken) -> Result<Outcome> {
        let task = self
            .db
            .get(id)?
            .ok_or_else(|| EngineError::Other("任务不存在".into()))?;
        self.set_and_emit(id, db::DOWNLOADING, None)?;

        let settings = self.settings()?;
        let secret = self.get_secret_headers(id);
        let hint = self.get_probe_hint(id);
        let headers = merge_headers(&task, secret);
        let opts = DownloadOptions {
            resolved_url: hint.as_ref().and_then(|h| h.resolved_url.clone()),
            headers,
            linked_etag: hint.as_ref().and_then(|h| h.linked_etag.clone()),
            hf_mirror: settings.hf_mirror,
        };

        let spec = DownloadSpec {
            url: task.url.clone(),
            dest: Path::new(&task.dir).join(&task.file_name),
            size: task.size,
            accept_ranges: task.accept_ranges,
            etag: task.etag.clone(),
            connections: task.connections as usize,
            segments: task.segments.clone(),
        };

        let latest: Arc<Mutex<Option<Progress>>> = Arc::new(Mutex::new(None));
        let last_persist = Arc::new(Mutex::new(Instant::now()));
        let cb = {
            let latest = latest.clone();
            let db = self.db.clone();
            let emit = self.emit.clone();
            Arc::new(move |p: Progress| {
                emit(Event::Progress {
                    id,
                    downloaded: p.downloaded,
                    speed: p.speed,
                    peers: None,
                    up_speed: None,
                    uploaded: None,
                    segments: p.segments.clone(),
                    active_threads: Some(p.active_threads),
                });
                if let Ok(mut last) = last_persist.lock() {
                    if last.elapsed() >= Duration::from_secs(1) {
                        let _ = db.save_progress(id, p.downloaded, &p.segments);
                        *last = Instant::now();
                    }
                }
                if let Ok(mut l) = latest.lock() {
                    *l = Some(p);
                }
            })
        };

        let client = self.no_redirect_client()?;
        let res = download::run_with_options(
            &client,
            spec,
            opts,
            self.limiter.clone(),
            cancel.clone(),
            cb,
        )
        .await;

        // 无论结果如何,都保存最后一次进度,保证下次可从此处续传;仅完成时清理内存态敏感头与探测缓存
        let last = latest.lock().ok().and_then(|mut l| l.take());
        if matches!(res, Ok(Outcome::Completed { .. })) {
            self.clear_ephemeral(id);
        } else if let Some(p) = last {
            self.db.save_progress(id, p.downloaded, &p.segments)?;
        }
        res
    }

    async fn run_stream(&self, id: i64, cancel: &CancellationToken) -> Result<Outcome> {
        let task = self
            .db
            .get(id)?
            .ok_or_else(|| EngineError::Other("任务不存在".into()))?;
        self.set_and_emit(id, db::DOWNLOADING, None)?;

        let meta_raw = task
            .stream_meta
            .as_deref()
            .ok_or_else(|| EngineError::Other("流媒体任务元数据缺失".into()))?;
        let meta: StreamMeta = serde_json::from_str(meta_raw)
            .map_err(|e| EngineError::Other(format!("流媒体任务元数据无效: {e}")))?;

        let settings = self.settings()?;
        let tools =
            media::detect_tools(&self.data_dir, &settings.ytdlp_path, &settings.ffmpeg_path).await;
        let headers = merge_headers(&task, self.get_secret_headers(id));
        let spec = StreamSpec {
            url: task.url.clone(),
            variant_url: meta.variant_url,
            audio_url: meta.audio_url,
            stream_type: meta.stream_kind,
            dest: Path::new(&task.dir).join(&task.file_name),
            connections: task.connections as usize,
            headers,
            ffmpeg_path: tools.ffmpeg_path.map(PathBuf::from),
        };

        let latest: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
        let last_persist = Arc::new(Mutex::new(Instant::now()));
        let cb = {
            let latest = latest.clone();
            let db = self.db.clone();
            let emit = self.emit.clone();
            Arc::new(move |p: Progress| {
                emit(Event::Progress {
                    id,
                    downloaded: p.downloaded,
                    speed: p.speed,
                    peers: None,
                    up_speed: None,
                    uploaded: None,
                    segments: Vec::new(),
                    active_threads: Some(p.active_threads),
                });
                if let Ok(mut last) = last_persist.lock() {
                    if last.elapsed() >= Duration::from_secs(1) {
                        let _ = db.save_downloaded(id, p.downloaded);
                        *last = Instant::now();
                    }
                }
                if let Ok(mut l) = latest.lock() {
                    *l = Some(p.downloaded);
                }
            })
        };

        let client = self.no_redirect_client()?;
        let res = stream::run_stream(&client, spec, self.limiter.clone(), cancel.clone(), cb).await;

        let last = latest.lock().ok().and_then(|mut l| l.take());
        if matches!(res, Ok(Outcome::Completed { .. })) {
            self.clear_ephemeral(id);
        } else if let Some(dl) = last {
            self.db.save_downloaded(id, dl)?;
        }
        res
    }

    async fn run_media(&self, id: i64, cancel: &CancellationToken) -> Result<Outcome> {
        let task = self
            .db
            .get(id)?
            .ok_or_else(|| EngineError::Other("任务不存在".into()))?;
        self.set_and_emit(id, db::DOWNLOADING, None)?;

        let meta_raw = task
            .stream_meta
            .as_deref()
            .ok_or_else(|| EngineError::Other("视频任务元数据缺失".into()))?;
        let meta: MediaMeta = serde_json::from_str(meta_raw)
            .map_err(|e| EngineError::Other(format!("视频任务元数据无效: {e}")))?;

        let settings = self.settings()?;
        let tools =
            media::detect_tools(&self.data_dir, &settings.ytdlp_path, &settings.ffmpeg_path).await;
        let headers = merge_headers(&task, self.get_secret_headers(id));
        let dest_dir = PathBuf::from(&task.dir);
        let spec = MediaSpec {
            url: task.url.clone(),
            format_id: meta.format_id,
            dest_dir: dest_dir.clone(),
            file_name: task.file_name.clone(),
            headers,
        };

        let latest: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
        let last_persist = Arc::new(Mutex::new(Instant::now()));
        let cb = {
            let latest = latest.clone();
            let db = self.db.clone();
            let emit = self.emit.clone();
            Arc::new(move |p: Progress| {
                emit(Event::Progress {
                    id,
                    downloaded: p.downloaded,
                    speed: p.speed,
                    peers: None,
                    up_speed: None,
                    uploaded: None,
                    segments: Vec::new(),
                    active_threads: Some(p.active_threads),
                });
                if let Ok(mut last) = last_persist.lock() {
                    if last.elapsed() >= Duration::from_secs(1) {
                        let _ = db.save_downloaded(id, p.downloaded);
                        *last = Instant::now();
                    }
                }
                if let Ok(mut l) = latest.lock() {
                    *l = Some(p.downloaded);
                }
            })
        };

        let res = media::run_media(
            spec,
            &settings.proxy,
            settings.speed_limit_kb,
            &tools,
            cancel.clone(),
            cb,
        )
        .await;

        let last = latest.lock().ok().and_then(|mut l| l.take());
        match res {
            Ok((Outcome::Completed { total }, actual_path)) => {
                if actual_path.parent() == Some(dest_dir.as_path()) {
                    if let Some(actual_name) = actual_path.file_name().and_then(|n| n.to_str()) {
                        if !actual_name.is_empty() && actual_name != task.file_name {
                            let _ = self.db.set_file_name(id, actual_name);
                        }
                    }
                }
                self.clear_ephemeral(id);
                Ok(Outcome::Completed { total })
            }
            Ok((outcome, _)) => {
                if let Some(dl) = last {
                    self.db.save_downloaded(id, dl)?;
                }
                Ok(outcome)
            }
            Err(e) => {
                if let Some(dl) = last {
                    let _ = self.db.save_downloaded(id, dl);
                }
                Err(e)
            }
        }
    }
}

impl Manager {
    /// BT 任务运行循环:每 250ms 上报进度,≥1s 落盘;完成后按设置做种。
    async fn run_bt(self: &Arc<Self>, id: i64, cancel: &CancellationToken) -> Result<RunEnd> {
        let task = self
            .db
            .get(id)?
            .ok_or_else(|| EngineError::Other("任务不存在".into()))?;
        self.set_and_emit(id, db::DOWNLOADING, None)?;
        let bytes = self
            .db
            .torrent_bytes(id)?
            .ok_or_else(|| EngineError::Other("种子数据丢失,请删除后重新添加".into()))?;
        let parsed = torrent::parse_torrent(&bytes)?;
        if parsed.has_unsafe() {
            return Err(EngineError::Other("种子包含不安全的文件路径".into()));
        }
        let out = torrent::output_folder(Path::new(&task.dir), &task.file_name, &parsed);
        tokio::fs::create_dir_all(&out).await?;
        let files = if task.bt_files.is_empty() {
            parsed.info.files.iter().map(|f| f.index).collect()
        } else {
            task.bt_files.clone()
        };
        if cancel.is_cancelled() {
            return Ok(RunEnd::Paused);
        }
        let handle = match self.bt.start(bytes, &out, files).await {
            Ok(h) => h,
            Err(_) if cancel.is_cancelled() => return Ok(RunEnd::Paused),
            Err(e) => return Err(e),
        };

        let base_up = task.uploaded;
        let res: Result<RunEnd> = async {
            let mut seeding = false;
            let mut last_downloaded = task.downloaded;
            let mut saw_valid = false;
            let mut last_persist = Instant::now();
            let mut ticker = tokio::time::interval(Duration::from_millis(250));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = ticker.tick() => {}
                }
                let s = torrent::stats(&handle);
                let uploaded = base_up + s.uploaded;
                if s.progress_valid {
                    last_downloaded = s.downloaded;
                    saw_valid = true;
                }
                if let Some(err) = s.error {
                    let _ = self.db.set_uploaded(id, uploaded);
                    return Err(EngineError::Other(err));
                }
                (self.emit)(Event::Progress {
                    id,
                    downloaded: last_downloaded,
                    speed: if seeding { 0 } else { s.down_speed },
                    peers: Some(s.peers),
                    up_speed: Some(s.up_speed),
                    uploaded: Some(uploaded),
                    segments: Vec::new(),
                    active_threads: None,
                });
                if last_persist.elapsed() >= Duration::from_secs(1) {
                    if !seeding && s.progress_valid {
                        let _ = self.db.save_downloaded(id, last_downloaded);
                    }
                    let _ = self.db.set_uploaded(id, uploaded);
                    last_persist = Instant::now();
                }
                if s.finished && !seeding {
                    let total = if s.total > 0 {
                        s.total
                    } else {
                        task.size.unwrap_or(last_downloaded)
                    };
                    self.db.set_uploaded(id, uploaded)?;
                    if !self.settings()?.seed_after_complete {
                        return Ok(RunEnd::Completed { total });
                    }
                    self.db.complete(id, total)?;
                    self.set_and_emit(id, db::SEEDING, None)?;
                    // 让出下载并发名额
                    if let (Ok(mut r), Ok(mut sd)) = (self.running.lock(), self.seeding.lock()) {
                        if let Some(active) = r.remove(&id) {
                            sd.insert(id, active);
                        }
                    }
                    seeding = true;
                    self.schedule();
                }
            }

            let s = torrent::stats(&handle);
            if s.progress_valid {
                last_downloaded = s.downloaded;
                saw_valid = true;
            }
            self.db.set_uploaded(id, base_up + s.uploaded)?;
            if seeding {
                Ok(RunEnd::SeedStopped)
            } else {
                if saw_valid {
                    self.db.save_downloaded(id, last_downloaded)?;
                }
                Ok(RunEnd::Paused)
            }
        }
        .await;

        self.bt.remove(&handle).await;
        res
    }
}

fn clean_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn merge_headers(task: &Task, secret: Option<SecretHeaders>) -> HttpHeaders {
    HttpHeaders {
        referer: task.referer.clone(),
        user_agent: task.user_agent.clone(),
        cookie: secret.as_ref().and_then(|s| s.cookie.clone()),
        authorization: secret.as_ref().and_then(|s| s.authorization.clone()),
    }
}

fn stream_file_name(url: &str, requested: Option<&str>) -> String {
    if let Some(name) = clean_opt(requested) {
        return filename::sanitize(&name);
    }
    let from_url = url::Url::parse(url)
        .ok()
        .and_then(|u| filename::from_url(&u))
        .unwrap_or_else(|| "stream.mp4".to_string());
    let lower = from_url.to_ascii_lowercase();
    let replaced = if let Some(stem) = lower
        .strip_suffix(".m3u8")
        .or_else(|| lower.strip_suffix(".mpd"))
    {
        let keep_len = stem.len();
        let orig_stem = from_url.get(..keep_len).unwrap_or("stream");
        format!("{orig_stem}.mp4")
    } else if Path::new(&from_url).extension().is_none() {
        format!("{from_url}.mp4")
    } else {
        from_url
    };
    filename::sanitize(&replaced)
}

async fn resolve_dir(dir: Option<String>, settings: &Settings) -> Result<(String, PathBuf)> {
    resolve_dir_for(dir, settings, None).await
}

async fn resolve_dir_for(
    dir: Option<String>,
    settings: &Settings,
    auto_cat: Option<Category>,
) -> Result<(String, PathBuf)> {
    let explicit = dir.filter(|d| !d.trim().is_empty());
    let dir_path = match explicit {
        Some(d) => PathBuf::from(d),
        None => {
            let mut base = PathBuf::from(&settings.download_dir);
            if let Some(cat) = auto_cat.filter(|_| settings.auto_categorize) {
                base.push(cat.subdir_name());
            }
            base
        }
    };
    if !dir_path.is_absolute() {
        return Err(EngineError::Other("保存目录必须是绝对路径".into()));
    }
    tokio::fs::create_dir_all(&dir_path).await?;
    Ok((dir_path.to_string_lossy().to_string(), dir_path))
}

fn remove_files(t: &Task) {
    let dest = Path::new(&t.dir).join(&t.file_name);
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(download::part_path(&dest));
}
