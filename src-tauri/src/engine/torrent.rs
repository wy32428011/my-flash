//! BitTorrent / magnet:封装 librqbit `Session`。不依赖 tauri。

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use librqbit::api::TorrentIdOrHash;
use librqbit::dht::DhtPersistenceConfig;
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ConnectionOptions, DhtSessionConfig,
    ListenerOptions, ManagedTorrent, Session, SessionOptions, TorrentStatsState,
};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use super::error::{EngineError, Result};
use super::filename;
use super::links;

pub const MAX_TORRENT_FILE_BYTES: u64 = 16 * 1024 * 1024;
pub const INSPECT_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TorrentSource {
    Magnet { uri: String },
    File { path: String },
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TorrentFile {
    /// librqbit 中的文件索引(padding 文件不列出,但索引保持原值)
    pub index: usize,
    /// 种子内相对路径,分量以 `/` 连接
    pub path: String,
    pub size: u64,
    /// 路径不安全的文件不可选
    pub safe: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentInfo {
    pub info_hash: String,
    pub name: String,
    pub total_size: u64,
    pub files: Vec<TorrentFile>,
}

/// 解析后的种子:对外信息 + 布局。
#[derive(Debug, Clone)]
pub struct ParsedTorrent {
    pub info: TorrentInfo,
    /// 多文件种子(文件位于以种子名命名的目录下)
    pub multi: bool,
}

impl ParsedTorrent {
    pub fn file(&self, index: usize) -> Option<&TorrentFile> {
        self.info.files.iter().find(|f| f.index == index)
    }

    pub fn has_unsafe(&self) -> bool {
        self.info.files.iter().any(|f| !f.safe)
    }
}

/// 种子内单个路径分量是否可安全落盘(按 Windows 规则,最严格)。
pub fn component_safe(c: &str) -> bool {
    if c.is_empty() || c == "." || c == ".." || c.len() > 255 {
        return false;
    }
    if c.chars().any(|ch| {
        matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || ch.is_control()
    }) {
        return false;
    }
    if c.ends_with('.') || c.ends_with(' ') {
        return false;
    }
    !filename::is_windows_reserved(c)
}

pub fn path_safe(components: &[String]) -> bool {
    !components.is_empty() && components.iter().all(|c| component_safe(c))
}

/// 解析 .torrent 字节,不做网络访问。
pub fn parse_torrent(bytes: &[u8]) -> Result<ParsedTorrent> {
    let t = librqbit::torrent_from_bytes(bytes)
        .map_err(|e| EngineError::Other(format!("种子文件解析失败: {e}")))?;
    let info_hash = t.info_hash.as_string();
    let multi = t.info.data.files.is_some();
    let info = t
        .info
        .data
        .validate()
        .map_err(|e| EngineError::Other(format!("种子文件无效: {e}")))?;
    let mut raw_files = Vec::new();
    let mut path_counts: HashMap<Vec<String>, usize> = HashMap::new();
    let mut dir_prefixes: HashSet<Vec<String>> = HashSet::new();
    for (index, fd) in info.iter_file_details().enumerate() {
        if fd.attrs().padding {
            continue;
        }
        let comps = fd.filename.to_vec();
        let norm: Vec<String> = comps.iter().map(|c| c.to_lowercase()).collect();
        *path_counts.entry(norm.clone()).or_insert(0) += 1;
        for k in 1..norm.len() {
            dir_prefixes.insert(norm[..k].to_vec());
        }
        raw_files.push((index, comps, norm, fd.len));
    }
    let mut files = Vec::with_capacity(raw_files.len());
    for (index, comps, norm, size) in raw_files {
        let dup = path_counts.get(&norm).copied().unwrap_or(0) > 1;
        let is_dir_prefix = dir_prefixes.contains(&norm);
        let under_file = (1..norm.len()).any(|k| path_counts.contains_key(&norm[..k]));
        let safe = path_safe(&comps) && !dup && !is_dir_prefix && !under_file;
        files.push(TorrentFile {
            index,
            safe,
            path: comps.join("/"),
            size,
        });
    }
    let name = info
        .name()
        .map(|n| n.into_owned())
        .filter(|n| !n.trim().is_empty())
        .or_else(|| files.first().map(|f| f.path.clone()))
        .unwrap_or_else(|| "torrent".to_string());
    Ok(ParsedTorrent {
        info: TorrentInfo {
            info_hash,
            total_size: files.iter().map(|f| f.size).sum(),
            name,
            files,
        },
        multi,
    })
}

/// 任务在磁盘上的 librqbit `output_folder`。
///
/// 多文件种子与改名后的单文件种子:`dir/file_name`(一个目录);
/// 单文件种子且未改名:`dir`(文件即 `dir/file_name`)。
pub fn output_folder(dir: &Path, file_name: &str, parsed: &ParsedTorrent) -> PathBuf {
    let single_raw = parsed.info.files.first().map(|f| f.path.as_str());
    if !parsed.multi && single_raw == Some(file_name) {
        dir.to_path_buf()
    } else {
        dir.join(file_name)
    }
}

/// 删除任务的文件:只删种子中列出的文件(librqbit 会为未选中的文件也创建空文件),
/// 随后删除变空的子目录;不递归删除任何目录内容。
pub fn remove_task_files(dir: &Path, file_name: &str, parsed: &ParsedTorrent) {
    let out = output_folder(dir, file_name, parsed);
    let mut dirs = std::collections::BTreeSet::new();
    for f in &parsed.info.files {
        let comps: Vec<String> = f.path.split('/').map(str::to_string).collect();
        if !path_safe(&comps) {
            continue;
        }
        let mut p = out.clone();
        for c in &comps {
            p.push(c);
        }
        let _ = std::fs::remove_file(&p);
        let mut parent = p.parent().map(Path::to_path_buf);
        while let Some(d) = parent {
            if d == out || !d.starts_with(&out) {
                break;
            }
            parent = d.parent().map(Path::to_path_buf);
            dirs.insert(d);
        }
    }
    // 深的目录先删;remove_dir 只删空目录
    let mut dirs: Vec<_> = dirs.into_iter().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in dirs {
        let _ = std::fs::remove_dir(&d);
    }
    if out != dir {
        let _ = std::fs::remove_dir(&out);
    }
}

/// BT 会话配置。默认值用于正式运行;测试可关闭 DHT/tracker/LSD 并指定对端。
#[derive(Debug, Clone)]
pub struct BtConfig {
    /// 应用数据目录,DHT 状态保存在 `<data_dir>/bt/dht.json`
    pub data_dir: PathBuf,
    pub dht: bool,
    pub trackers: bool,
    pub lsd: bool,
    pub listen_addr: SocketAddr,
    /// 每个种子额外直连的对端(测试用)
    pub initial_peers: Vec<SocketAddr>,
}

impl BtConfig {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            dht: true,
            trackers: true,
            lsd: true,
            listen_addr: SocketAddr::from(([0, 0, 0, 0], 0)),
            initial_peers: Vec::new(),
        }
    }

    /// 本机回环、无 DHT/tracker/LSD,用于测试。
    pub fn local(data_dir: &Path) -> Self {
        Self {
            dht: false,
            trackers: false,
            lsd: false,
            listen_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            ..Self::new(data_dir)
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct BtStats {
    pub downloaded: u64,
    pub total: u64,
    pub uploaded: u64,
    /// 字节/秒
    pub down_speed: u64,
    pub up_speed: u64,
    pub peers: u32,
    pub finished: bool,
    /// 仅在 Live/Paused 状态为 true;Initializing 哈希校验阶段的 progress_bytes 是已校验字节而非有效下载进度
    pub progress_valid: bool,
    pub error: Option<String>,
}

pub fn stats(h: &ManagedTorrent) -> BtStats {
    let st = h.stats();
    let live = st.live.as_ref();
    let progress_valid = matches!(
        st.state,
        TorrentStatsState::Live | TorrentStatsState::Paused
    );
    BtStats {
        downloaded: st.progress_bytes,
        total: st.total_bytes,
        uploaded: st.uploaded_bytes,
        down_speed: live.map(|l| l.download_speed.as_bytes()).unwrap_or(0),
        up_speed: live.map(|l| l.upload_speed.as_bytes()).unwrap_or(0),
        peers: live.map(|l| l.snapshot.peer_stats.live).unwrap_or(0),
        finished: st.finished,
        progress_valid,
        error: match st.state {
            TorrentStatsState::Error => Some(st.error.unwrap_or_else(|| "BT 任务出错".into())),
            _ => None,
        },
    }
}

fn bps_limit(bps: u64) -> Option<NonZeroU32> {
    NonZeroU32::new(bps.min(u32::MAX as u64) as u32)
}

/// 只有 SOCKS5 代理能承载 BT 对等连接;HTTP 代理直接忽略(直连)。
pub fn socks_proxy(proxy: &str) -> Option<String> {
    let p = proxy.trim();
    let lower = p.to_ascii_lowercase();
    (lower.starts_with("socks5://") || lower.starts_with("socks5h://")).then(|| p.to_string())
}

pub struct Bt {
    cfg: BtConfig,
    session: OnceCell<Arc<Session>>,
    proxy: Mutex<Option<String>>,
    download_bps: Mutex<u64>,
    /// info_hash -> 种子字节,供 inspect 之后的 add 使用
    cache: Mutex<HashMap<String, Vec<u8>>>,
    cancel: CancellationToken,
}

impl Bt {
    pub fn new(cfg: BtConfig) -> Self {
        Self {
            cfg,
            session: OnceCell::new(),
            proxy: Mutex::new(None),
            download_bps: Mutex::new(0),
            cache: Mutex::new(HashMap::new()),
            cancel: CancellationToken::new(),
        }
    }

    pub fn config(&self) -> &BtConfig {
        &self.cfg
    }

    /// 代理在会话创建时生效;会话已创建时需重启应用。
    pub fn set_proxy(&self, proxy: &str) {
        if let Ok(mut p) = self.proxy.lock() {
            *p = socks_proxy(proxy);
        }
    }

    /// 全局下载限速(字节/秒,0 不限),运行期立即生效。
    pub fn set_download_limit(&self, bps: u64) {
        if let Ok(mut g) = self.download_bps.lock() {
            *g = bps;
            if let Some(s) = self.session.get() {
                s.ratelimits.set_download_bps(bps_limit(bps));
            }
        }
    }

    pub async fn session(&self) -> Result<Arc<Session>> {
        if self.cancel.is_cancelled() {
            return Err(EngineError::Other("应用正在退出".into()));
        }
        let mut created = false;
        let mut init_limit = None;
        let s = self
            .session
            .get_or_try_init(|| async {
                let base = self.cfg.data_dir.join("bt");
                tokio::fs::create_dir_all(&base).await?;
                let proxy = self.proxy.lock().ok().and_then(|p| p.clone());
                let limit = bps_limit(self.download_bps.lock().map(|g| *g).unwrap_or(0));
                init_limit = Some(limit);
                let opts = SessionOptions {
                    dht: self.cfg.dht.then(|| DhtSessionConfig {
                        bootstrap_addrs: None,
                        port: None,
                        persistence: Some(DhtPersistenceConfig {
                            dump_interval: None,
                            config_filename: Some(base.join("dht.json")),
                        }),
                    }),
                    disable_trackers: !self.cfg.trackers,
                    disable_local_service_discovery: !self.cfg.lsd,
                    fastresume: false,
                    persistence: None,
                    listen: Some(ListenerOptions {
                        listen_addr: self.cfg.listen_addr,
                        ipv4_only: self.cfg.listen_addr.is_ipv4(),
                        ..Default::default()
                    }),
                    connect: proxy.map(|p| ConnectionOptions {
                        proxy_url: Some(p),
                        ..Default::default()
                    }),
                    ratelimits: LimitsConfig {
                        upload_bps: None,
                        download_bps: limit,
                    },
                    ipv4_only: self.cfg.listen_addr.is_ipv4(),
                    ..Default::default()
                };
                let session = Session::new_with_opts(base.join("downloads"), opts)
                    .await
                    .map_err(|e| EngineError::Other(format!("BT 引擎启动失败: {e:#}")))?;
                created = true;
                Ok::<_, EngineError>(session)
            })
            .await
            .cloned()?;
        if created {
            if let Ok(g) = self.download_bps.lock() {
                let want = bps_limit(*g);
                if Some(want) != init_limit {
                    s.ratelimits.set_download_bps(want);
                }
            }
        }
        Ok(s)
    }

    /// 会话的实际监听地址(测试用于互连)。
    pub async fn listen_addr(&self) -> Result<Option<SocketAddr>> {
        Ok(self.session().await?.listen_addr())
    }

    pub fn cached(&self, info_hash: &str) -> Option<Vec<u8>> {
        self.cache
            .lock()
            .ok()
            .and_then(|c| c.get(&info_hash.to_ascii_lowercase()).cloned())
    }

    fn cache_put(&self, info_hash: &str, bytes: Vec<u8>) {
        if let Ok(mut c) = self.cache.lock() {
            // 简单上限,防止反复解析导致内存增长
            if c.len() >= 64 {
                c.clear();
            }
            c.insert(info_hash.to_ascii_lowercase(), bytes);
        }
    }

    /// 解析种子来源,结果缓存在内存。magnet 最多等待 90 秒获取元数据。
    pub async fn inspect(&self, source: TorrentSource) -> Result<TorrentInfo> {
        let bytes = match source {
            TorrentSource::File { path } => read_torrent_file(Path::new(&path)).await?,
            TorrentSource::Magnet { uri } => self.fetch_magnet(&uri).await?,
        };
        let parsed = parse_torrent(&bytes)?;
        if !parsed.info.files.iter().any(|f| f.safe) {
            return Err(EngineError::Other(
                "种子中的文件路径全部不安全,已拒绝".into(),
            ));
        }
        self.cache_put(&parsed.info.info_hash, bytes);
        Ok(parsed.info)
    }

    async fn fetch_magnet(&self, uri: &str) -> Result<Vec<u8>> {
        let uri = match links::normalize_link(uri)? {
            links::LinkKind::Magnet(m) => m,
            _ => return Err(EngineError::InvalidUrl("无效的磁力链接".into())),
        };
        let hash = links::magnet_info_hash(&uri)
            .ok_or_else(|| EngineError::InvalidUrl("无效的磁力链接".into()))?;
        if let Some(b) = self.cached(&hash) {
            return Ok(b);
        }
        let session = self.session().await?;
        let opts = AddTorrentOptions {
            list_only: true,
            initial_peers: self.initial_peers(),
            ..Default::default()
        };
        let fut = session.add_torrent(AddTorrent::from_url(uri), Some(opts));
        let res = tokio::select! {
            r = tokio::time::timeout(INSPECT_TIMEOUT, fut) => r,
            _ = self.cancel.cancelled() => return Err(EngineError::Other("已取消".into())),
        };
        let bytes = match res {
            Err(_) => {
                return Err(EngineError::Other(
                    "解析磁力链接超时:90 秒内未获取到种子信息".into(),
                ))
            }
            Ok(Err(e)) => return Err(EngineError::Other(format!("解析磁力链接失败: {e:#}"))),
            Ok(Ok(AddTorrentResponse::ListOnly(r))) => r.torrent_bytes.to_vec(),
            Ok(Ok(_)) => return Err(EngineError::Other("解析磁力链接失败".into())),
        };
        Ok(bytes)
    }

    fn initial_peers(&self) -> Option<Vec<SocketAddr>> {
        (!self.cfg.initial_peers.is_empty()).then(|| self.cfg.initial_peers.clone())
    }

    /// 开始(或续传)下载。`overwrite: true`:已有文件会被校验后续传。
    pub async fn start(
        &self,
        bytes: Vec<u8>,
        output_folder: &Path,
        only_files: Vec<usize>,
    ) -> Result<Arc<ManagedTorrent>> {
        let session = self.session().await?;
        let out = output_folder
            .to_str()
            .ok_or_else(|| EngineError::Other("保存路径包含无效字符".into()))?
            .to_string();
        let opts = AddTorrentOptions {
            overwrite: true,
            output_folder: Some(out),
            only_files: Some(only_files),
            initial_peers: self.initial_peers(),
            ..Default::default()
        };
        let resp = session
            .add_torrent(AddTorrent::from_bytes(bytes), Some(opts))
            .await
            .map_err(|e| EngineError::Other(format!("添加种子失败: {e:#}")))?;
        match resp {
            AddTorrentResponse::Added(_, h) | AddTorrentResponse::AlreadyManaged(_, h) => Ok(h),
            AddTorrentResponse::ListOnly(_) => Err(EngineError::Other("添加种子失败".into())),
        }
    }

    /// 从会话移除种子,保留文件。
    pub async fn remove(&self, h: &ManagedTorrent) {
        if let Some(s) = self.session.get() {
            if let Err(e) = s.delete(TorrentIdOrHash::Id(h.id()), false).await {
                tracing::warn!("移除种子失败: {e:#}");
            }
        }
    }

    /// 应用退出:取消进行中的解析并停止会话。
    pub async fn stop(&self) {
        self.cancel.cancel();
        if let Some(s) = self.session.get() {
            s.stop().await;
        }
    }
}

/// 路径是否为本地磁盘上的 `.torrent` 绝对路径(在任何文件系统访问前拒绝 UNC/网络/设备路径)。
pub fn is_local_torrent_path(path: &Path) -> bool {
    let ext_ok = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("torrent"))
        .unwrap_or(false);
    #[cfg(windows)]
    {
        ext_ok
            && path.is_absolute()
            && matches!(
                path.components().next(),
                Some(std::path::Component::Prefix(p))
                    if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))
            )
    }
    #[cfg(not(windows))]
    {
        ext_ok && path.is_absolute()
    }
}

/// 读取本地 .torrent:仅接受本地磁盘上扩展名 `.torrent`、≤16 MiB 的普通文件。
pub async fn read_torrent_file(path: &Path) -> Result<Vec<u8>> {
    if !is_local_torrent_path(path) {
        return Err(EngineError::Other("只能打开本地 .torrent 种子文件".into()));
    }
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| EngineError::Other("种子文件不存在或无法读取".into()))?;
    let meta = file
        .metadata()
        .await
        .map_err(|_| EngineError::Other("种子文件不存在或无法读取".into()))?;
    if !meta.is_file() {
        return Err(EngineError::Other("只能打开 .torrent 种子文件".into()));
    }
    if meta.len() > MAX_TORRENT_FILE_BYTES {
        return Err(EngineError::Other("种子文件过大(超过 16 MiB)".into()));
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(MAX_TORRENT_FILE_BYTES as usize));
    file.take(MAX_TORRENT_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .await?;
    if buf.len() as u64 > MAX_TORRENT_FILE_BYTES {
        return Err(EngineError::Other("种子文件过大(超过 16 MiB)".into()));
    }
    Ok(buf)
}

/// 文本是否为存在的本地 .torrent 文件路径(单实例参数)。
pub fn is_torrent_path(arg: &str) -> bool {
    let p = Path::new(arg.trim());
    is_local_torrent_path(p) && p.is_file()
}
