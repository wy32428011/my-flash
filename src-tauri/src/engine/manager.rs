//! 任务调度:队列、并发数、全局限速、状态持久化与事件上报。不依赖 tauri。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::db::{self, Db, NewBtTask, NewTask, Settings, Task};
use super::download::{self, DownloadSpec, Outcome, Progress};
use super::error::{EngineError, Result};
use super::filename;
use super::limiter::Limiter;
use super::links::{self, LinkKind};
use super::probe::{self, Probe};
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
    emit: EmitFn,
    limiter: Arc<Limiter>,
    client: RwLock<Client>,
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
        let mut settings = db.settings()?.unwrap_or_default();
        if settings.download_dir.trim().is_empty() {
            settings.download_dir = default_dir.to_string();
        }
        let settings = settings.normalized();
        db.save_settings(&settings)?;
        let client =
            probe::build_client(Some(&settings.proxy)).or_else(|_| probe::build_client(None))?;
        let bt = Bt::new(bt_config);
        bt.set_proxy(&settings.proxy);
        bt.set_download_limit(settings.speed_limit_kb * 1024);
        Ok(Arc::new(Self {
            db,
            emit,
            limiter: Limiter::new(settings.speed_limit_kb * 1024),
            client: RwLock::new(client),
            running: Mutex::new(HashMap::new()),
            seeding: Mutex::new(HashMap::new()),
            bt,
            bt_add_lock: Mutex::new(()),
            shutting_down: AtomicBool::new(false),
        }))
    }

    fn client(&self) -> Client {
        self.client.read().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn settings(&self) -> Result<Settings> {
        Ok(self.db.settings()?.unwrap_or_default())
    }

    pub fn update_settings(&self, s: Settings) -> Result<Settings> {
        let s = s.normalized();
        // 先构建客户端:代理地址非法时直接报错,不保存
        let client = probe::build_client(Some(&s.proxy))?;
        self.db.save_settings(&s)?;
        if let Ok(mut c) = self.client.write() {
            *c = client;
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
        match links::normalize_link(url)? {
            LinkKind::Http(u) => probe::probe(&self.client(), &u).await,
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
        let info = probe::probe(&self.client(), &url).await?;
        let (dir, dir_path) = resolve_dir(item.dir, &settings).await?;
        let wanted = item
            .file_name
            .filter(|n| !n.trim().is_empty())
            .map(|n| filename::sanitize(&n))
            .unwrap_or_else(|| info.file_name.clone());
        let name = self.pick_name(&dir_path, &dir, &wanted)?;
        let task = self.db.insert(&NewTask {
            url: info.url,
            file_name: name,
            dir,
            size: info.size,
            etag: info.etag,
            accept_ranges: info.accept_ranges,
            connections: item
                .connections
                .unwrap_or(settings.connections)
                .clamp(1, 32),
        })?;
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
        if !t.is_bt() {
            remove_files(t);
            return;
        }
        match self.db.torrent_bytes(t.id) {
            Ok(Some(b)) => match torrent::parse_torrent(&b) {
                Ok(p) => torrent::remove_task_files(Path::new(&t.dir), &t.file_name, &p),
                Err(e) => tracing::warn!("任务 {} 种子数据无效,未删除文件: {e}", t.id),
            },
            _ => tracing::warn!("任务 {} 缺少种子数据,未删除文件", t.id),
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
                let _ = std::fs::remove_file(download::part_path(
                    &Path::new(&t.dir).join(&t.file_name),
                ));
            }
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
        let is_bt = matches!(self.db.get(id), Ok(Some(t)) if t.is_bt());
        let result = if is_bt {
            self.run_bt(id, &cancel).await
        } else {
            self.run_inner(id, &cancel).await.map(RunEnd::from)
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

        let res = download::run(
            &self.client(),
            spec,
            self.limiter.clone(),
            cancel.clone(),
            cb,
        )
        .await;

        // 无论结果如何,都保存最后一次进度,保证下次可从此处续传
        let last = latest.lock().ok().and_then(|mut l| l.take());
        if let Some(p) = last {
            if !matches!(res, Ok(Outcome::Completed { .. })) {
                self.db.save_progress(id, p.downloaded, &p.segments)?;
            }
        }
        res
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

async fn resolve_dir(dir: Option<String>, settings: &Settings) -> Result<(String, PathBuf)> {
    let dir = dir
        .filter(|d| !d.trim().is_empty())
        .unwrap_or_else(|| settings.download_dir.clone());
    let dir_path = PathBuf::from(&dir);
    if !dir_path.is_absolute() {
        return Err(EngineError::Other("保存目录必须是绝对路径".into()));
    }
    tokio::fs::create_dir_all(&dir_path).await?;
    Ok((dir, dir_path))
}

fn remove_files(t: &Task) {
    let dest = Path::new(&t.dir).join(&t.file_name);
    let _ = std::fs::remove_file(&dest);
    let _ = std::fs::remove_file(download::part_path(&dest));
}
