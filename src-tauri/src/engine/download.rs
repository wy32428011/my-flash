//! 单个 HTTP 任务的分段下载:预分配 `.part` 文件、并发取段、重试、续传、完成后原子重命名。
//! 本模块不依赖 tauri,进度通过回调上报。

use std::collections::VecDeque;
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::header::RANGE;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::fs::OpenOptions;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::error::{EngineError, Result};
use super::limiter::Limiter;
use super::probe;

const MIN_SEGMENT: u64 = 1 << 20;
const MAX_CONNECTIONS: usize = 32;
const WRITE_BUF: usize = 256 * 1024;
const FLUSH_INTERVAL: Duration = Duration::from_millis(300);
const MAX_RETRIES: u32 = 6;
/// 剩余量不少于该值的段才会被拆分给空闲连接
const MIN_STEAL: u64 = 2 << 20;
const SPEED_WINDOW: Duration = Duration::from_secs(4);

/// 闭区间 `[start, end]`,`downloaded` 为该段已落盘字节数。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Segment {
    pub start: u64,
    pub end: u64,
    pub downloaded: u64,
}

impl Segment {
    pub fn len(&self) -> u64 {
        self.end.saturating_sub(self.start).saturating_add(1)
    }
    pub fn is_empty(&self) -> bool {
        false
    }
    pub fn is_done(&self) -> bool {
        self.downloaded >= self.len()
    }
}

#[derive(Debug, Clone)]
pub struct DownloadSpec {
    pub url: String,
    /// 最终文件路径;下载中写入 `<dest>.part`
    pub dest: PathBuf,
    pub size: Option<u64>,
    pub accept_ranges: bool,
    pub etag: Option<String>,
    pub connections: usize,
    /// 上次保存的分段状态;空表示全新下载
    pub segments: Vec<Segment>,
}

#[derive(Debug, Clone)]
pub struct Progress {
    pub downloaded: u64,
    /// 平滑后的速度,字节/秒
    pub speed: u64,
    pub segments: Vec<Segment>,
    /// 因服务器内容变化而丢弃了旧进度时为 true(仅在首次回调中有意义)
    pub restarted: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Completed { total: u64 },
    Paused,
}

pub type ProgressFn = Arc<dyn Fn(Progress) + Send + Sync>;

pub fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

pub fn split_segments(size: u64, connections: usize) -> Vec<Segment> {
    if size == 0 {
        return Vec::new();
    }
    let by_size = size.div_ceil(MIN_SEGMENT).max(1) as usize;
    let n = connections.clamp(1, MAX_CONNECTIONS).min(by_size) as u64;
    let base = size / n;
    let rem = size % n;
    let mut out = Vec::with_capacity(n as usize);
    let mut start = 0;
    for i in 0..n {
        let len = base + u64::from(i < rem);
        out.push(Segment {
            start,
            end: start + len - 1,
            downloaded: 0,
        });
        start += len;
    }
    out
}

fn segments_valid(segs: &[Segment], size: u64) -> bool {
    if segs.is_empty() {
        return size == 0;
    }
    let mut expect = 0;
    for s in segs {
        if s.start != expect || s.end < s.start || s.downloaded > s.len() {
            return false;
        }
        expect = s.end + 1;
    }
    expect == size
}

struct Seg {
    start: u64,
    /// 可被拆分缩短,所以是原子量
    end: AtomicU64,
    downloaded: AtomicU64,
    claimed: AtomicBool,
}

impl Seg {
    fn new(start: u64, end: u64, downloaded: u64) -> Arc<Self> {
        Arc::new(Self {
            start,
            end: AtomicU64::new(end),
            downloaded: AtomicU64::new(downloaded),
            claimed: AtomicBool::new(false),
        })
    }
    fn len(&self) -> u64 {
        self.end
            .load(Ordering::Acquire)
            .saturating_sub(self.start)
            .saturating_add(1)
    }
    fn remaining(&self) -> u64 {
        self.len()
            .saturating_sub(self.downloaded.load(Ordering::Acquire))
    }
}

struct Shared {
    segs: Mutex<Vec<Arc<Seg>>>,
}

impl Shared {
    fn from(segments: &[Segment]) -> Self {
        Self {
            segs: Mutex::new(
                segments
                    .iter()
                    .map(|s| Seg::new(s.start, s.end, s.downloaded))
                    .collect(),
            ),
        }
    }
    fn all(&self) -> Vec<Arc<Seg>> {
        self.segs.lock().map(|v| v.clone()).unwrap_or_default()
    }
    fn snapshot(&self) -> Vec<Segment> {
        let mut out: Vec<Segment> = self
            .all()
            .iter()
            .map(|s| Segment {
                start: s.start,
                end: s.end.load(Ordering::Acquire),
                downloaded: s.downloaded.load(Ordering::Acquire).min(s.len()),
            })
            .collect();
        out.sort_by_key(|s| s.start);
        out
    }
    fn total(&self) -> u64 {
        self.all()
            .iter()
            .map(|s| s.downloaded.load(Ordering::Acquire).min(s.len()))
            .sum()
    }
    /// 领取一个无人负责的未完成段;都有人负责时,把剩余最多的段对半拆开。
    /// 这样所有连接一直工作到文件下完,不会出现最后只剩一条慢连接的情况。
    fn next(&self, allow_steal: bool) -> Option<Arc<Seg>> {
        let mut segs = self.segs.lock().ok()?;
        for s in segs.iter() {
            if s.remaining() > 0
                && s.claimed
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                return Some(s.clone());
            }
        }
        if !allow_steal {
            return None;
        }
        let victim = segs
            .iter()
            .filter(|s| s.remaining() >= MIN_STEAL)
            .max_by_key(|s| s.remaining())?
            .clone();
        let pos = victim.start + victim.downloaded.load(Ordering::Acquire);
        let end = victim.end.load(Ordering::Acquire);
        let mid = pos + (end + 1 - pos) / 2;
        // 先缩短原段,原连接写到新边界后会自行停止
        victim.end.store(mid - 1, Ordering::Release);
        let fresh = Seg::new(mid, end, 0);
        fresh.claimed.store(true, Ordering::Release);
        segs.push(fresh.clone());
        Some(fresh)
    }
}

struct SpeedMeter {
    samples: VecDeque<(Instant, u64)>,
}

impl SpeedMeter {
    fn new() -> Self {
        Self {
            samples: VecDeque::new(),
        }
    }
    fn update(&mut self, total: u64) -> u64 {
        let now = Instant::now();
        self.samples.push_back((now, total));
        while let Some(&(t, _)) = self.samples.front() {
            if now.duration_since(t) > SPEED_WINDOW && self.samples.len() > 2 {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        match (self.samples.front(), self.samples.back()) {
            (Some(&(t0, b0)), Some(&(t1, b1))) if t1 > t0 => {
                let secs = t1.duration_since(t0).as_secs_f64();
                (b1.saturating_sub(b0) as f64 / secs) as u64
            }
            _ => 0,
        }
    }
}

pub async fn run(
    client: &Client,
    spec: DownloadSpec,
    limiter: Arc<Limiter>,
    cancel: CancellationToken,
    on_progress: ProgressFn,
) -> Result<Outcome> {
    let part = part_path(&spec.dest);
    if let Some(dir) = spec.dest.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }

    let use_range = spec.accept_ranges && spec.size.is_some();
    let unknown_size = spec.size.is_none();

    // ---- 决定起始分段 ----
    let mut segments = spec.segments.clone();
    let had_progress = segments.iter().any(|s| s.downloaded > 0);
    let mut restarted = false;
    if had_progress {
        let mut ok = use_range
            && spec
                .size
                .map(|sz| segments_valid(&segments, sz))
                .unwrap_or(false)
            && part.exists();
        if ok {
            // 续传前确认服务器文件没有变化
            match probe::probe(client, &spec.url).await {
                Ok(p) => {
                    if p.size != spec.size {
                        ok = false;
                    }
                    if let (Some(a), Some(b)) = (&p.etag, &spec.etag) {
                        if a != b {
                            ok = false;
                        }
                    }
                }
                Err(e) if e.retryable() => return Err(e),
                Err(_) => ok = false,
            }
        }
        if !ok {
            segments.clear();
            restarted = true;
        }
    }
    if segments.is_empty() {
        segments = match spec.size {
            Some(sz) if use_range => split_segments(sz, spec.connections),
            Some(sz) => vec![Segment {
                start: 0,
                end: sz.saturating_sub(1),
                downloaded: 0,
            }]
            .into_iter()
            .filter(|_| sz > 0)
            .collect(),
            None => vec![Segment {
                start: 0,
                end: u64::MAX,
                downloaded: 0,
            }],
        };
    }

    // ---- 预分配 ----
    {
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&part)
            .await?;
        if let Some(sz) = spec.size {
            if f.metadata().await?.len() != sz {
                f.set_len(sz).await?;
            }
        }
    }

    let shared = Arc::new(Shared::from(&segments));
    let stop = cancel.child_token();
    let mut set: JoinSet<Result<()>> = JoinSet::new();
    let workers = if use_range {
        spec.connections.clamp(1, MAX_CONNECTIONS)
    } else {
        1
    };
    for _ in 0..workers {
        let ctx = WorkerCtx {
            client: client.clone(),
            url: spec.url.clone(),
            part: part.clone(),
            shared: shared.clone(),
            stop: stop.clone(),
            limiter: limiter.clone(),
            use_range,
            unknown_size,
        };
        set.spawn(worker(ctx));
    }

    let mut first_err: Option<EngineError> = None;
    let mut meter = SpeedMeter::new();
    let mut ticker = tokio::time::interval(Duration::from_millis(250));
    let mut first_emit = true;
    loop {
        tokio::select! {
            res = set.join_next() => match res {
                None => break,
                Some(Ok(Ok(()))) => {}
                Some(Ok(Err(e))) => {
                    first_err.get_or_insert(e);
                    stop.cancel();
                }
                Some(Err(join)) => {
                    first_err.get_or_insert(EngineError::Other(format!("下载线程异常: {join}")));
                    stop.cancel();
                }
            },
            _ = ticker.tick() => {
                let total = shared.total();
                on_progress(Progress {
                    downloaded: total,
                    speed: meter.update(total),
                    segments: shared.snapshot(),
                    restarted: restarted && first_emit,
                });
                first_emit = false;
            }
        }
    }

    let total = shared.total();
    let snapshot = shared.snapshot();
    on_progress(Progress {
        downloaded: total,
        speed: 0,
        segments: snapshot.clone(),
        restarted: restarted && first_emit,
    });

    if let Some(e) = first_err {
        return Err(e);
    }
    if cancel.is_cancelled() {
        return Ok(Outcome::Paused);
    }

    // ---- 完成校验与重命名 ----
    if !unknown_size && !snapshot.iter().all(Segment::is_done) {
        return Err(EngineError::UnexpectedEof);
    }
    if let Some(sz) = spec.size {
        let actual = tokio::fs::metadata(&part).await?.len();
        if actual != sz || total != sz {
            return Err(EngineError::SizeMismatch {
                expected: sz,
                actual,
            });
        }
    } else {
        let f = OpenOptions::new().write(true).open(&part).await?;
        f.set_len(total).await?;
    }
    tokio::fs::rename(&part, &spec.dest).await?;
    Ok(Outcome::Completed { total })
}

struct WorkerCtx {
    client: Client,
    url: String,
    part: PathBuf,
    shared: Arc<Shared>,
    stop: CancellationToken,
    limiter: Arc<Limiter>,
    use_range: bool,
    unknown_size: bool,
}

async fn worker(ctx: WorkerCtx) -> Result<()> {
    while let Some(seg) = ctx.shared.next(ctx.use_range) {
        let mut attempt = 0u32;
        loop {
            if ctx.stop.is_cancelled() {
                return Ok(());
            }
            let before = seg.downloaded.load(Ordering::Acquire);
            match fetch_segment(&ctx, &seg).await {
                Ok(()) => break,
                Err(e) if e.retryable() && attempt < MAX_RETRIES => {
                    if seg.downloaded.load(Ordering::Acquire) > before {
                        attempt = 0;
                    }
                    attempt += 1;
                    let delay = Duration::from_millis(500u64 << attempt.min(5));
                    tokio::select! {
                        _ = tokio::time::sleep(delay) => {}
                        _ = ctx.stop.cancelled() => return Ok(()),
                    }
                }
                Err(e) => return Err(e),
            }
        }
        if ctx.stop.is_cancelled() {
            return Ok(());
        }
    }
    Ok(())
}

async fn fetch_segment(ctx: &WorkerCtx, seg: &Seg) -> Result<()> {
    if !ctx.use_range {
        // 不能续传:每次尝试都从头开始
        seg.downloaded.store(0, Ordering::Release);
    }
    if !ctx.unknown_size && seg.remaining() == 0 {
        return Ok(());
    }
    let offset = seg.start + seg.downloaded.load(Ordering::Acquire);
    let end = seg.end.load(Ordering::Acquire);

    let mut req = ctx.client.get(&ctx.url);
    if ctx.use_range {
        req = req.header(RANGE, format!("bytes={offset}-{end}"));
    }
    let resp = req.send().await?;
    let status = resp.status();
    if ctx.use_range {
        if status.as_u16() == 200 {
            return Err(EngineError::RangeNotSupported);
        }
        if status.as_u16() != 206 {
            return Err(EngineError::Status(status.as_u16()));
        }
    } else if !status.is_success() {
        return Err(EngineError::Status(status.as_u16()));
    }

    let mut file = OpenOptions::new().write(true).open(&ctx.part).await?;
    file.seek(SeekFrom::Start(offset)).await?;

    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::with_capacity(WRITE_BUF);
    let mut last_flush = Instant::now();

    let result: Result<()> = async {
        loop {
            let item = tokio::select! {
                _ = ctx.stop.cancelled() => break,
                item = stream.next() => item,
            };
            let Some(item) = item else { break };
            let chunk = item?;
            // 段可能被拆分缩短,每次都按最新边界截断
            let have = seg.downloaded.load(Ordering::Acquire) + buf.len() as u64;
            let remaining = seg.len().saturating_sub(have);
            let take = (chunk.len() as u64).min(remaining) as usize;
            if take == 0 {
                break;
            }
            ctx.limiter.acquire(take).await;
            buf.extend_from_slice(&chunk[..take]);
            if buf.len() >= WRITE_BUF || last_flush.elapsed() >= FLUSH_INTERVAL {
                flush_buf(&mut file, &mut buf, seg).await?;
                last_flush = Instant::now();
            }
            if take < chunk.len() {
                break;
            }
        }
        Ok(())
    }
    .await;

    // 无论成功、暂停还是出错,都先把已收到的数据落盘再计数
    let flushed = flush_buf(&mut file, &mut buf, seg).await;
    result?;
    flushed?;

    if ctx.stop.is_cancelled() {
        return Ok(());
    }
    if !ctx.unknown_size && seg.remaining() > 0 {
        return Err(EngineError::UnexpectedEof);
    }
    Ok(())
}

async fn flush_buf(file: &mut tokio::fs::File, buf: &mut Vec<u8>, seg: &Seg) -> Result<()> {
    // 拆分后边界可能前移,超出部分由新段的连接负责
    let allowed = seg.remaining().min(buf.len() as u64) as usize;
    buf.truncate(allowed);
    if buf.is_empty() {
        return Ok(());
    }
    file.write_all(buf).await?;
    file.flush().await?;
    seg.downloaded.fetch_add(buf.len() as u64, Ordering::AcqRel);
    buf.clear();
    Ok(())
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn split_covers_whole_file() {
        for (size, n) in [
            (1u64, 8usize),
            (10, 8),
            (1 << 20, 8),
            ((5 << 20) + 3, 8),
            (100 << 20, 64),
        ] {
            let segs = split_segments(size, n);
            assert!(segments_valid(&segs, size), "size={size} n={n}");
            assert!(segs.len() <= MAX_CONNECTIONS);
        }
        assert!(split_segments(0, 8).is_empty());
    }

    #[test]
    fn small_file_uses_one_segment() {
        assert_eq!(split_segments(500_000, 8).len(), 1);
        assert_eq!(split_segments(3 << 20, 8).len(), 3);
    }

    #[test]
    fn rejects_gapped_segments() {
        let segs = vec![
            Segment {
                start: 0,
                end: 9,
                downloaded: 0,
            },
            Segment {
                start: 11,
                end: 19,
                downloaded: 0,
            },
        ];
        assert!(!segments_valid(&segs, 20));
    }
}
