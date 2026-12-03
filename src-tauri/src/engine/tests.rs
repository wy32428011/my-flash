use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::download::{self, DownloadSpec, Outcome, Progress, Segment};
use super::limiter::Limiter;
use super::probe;

#[derive(Clone)]
struct Srv {
    data: Arc<Vec<u8>>,
    ranges: bool,
    etag: Arc<Mutex<String>>,
    /// 前 N 次 GET 请求在发出部分数据后断开连接
    fail_first: Arc<AtomicUsize>,
    gets: Arc<AtomicUsize>,
}

fn make_data(n: usize) -> Vec<u8> {
    (0..n)
        .map(|i| (i.wrapping_mul(31).wrapping_add(i >> 8)) as u8)
        .collect()
}

fn sha(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

async fn handler(State(s): State<Srv>, method: axum::http::Method, headers: HeaderMap) -> Response {
    let total = s.data.len() as u64;
    let etag = s.etag.lock().unwrap().clone();
    let mut b = Response::builder().header(header::ETAG, etag).header(
        header::CONTENT_DISPOSITION,
        "attachment; filename=\"a b.bin\"",
    );
    if s.ranges {
        b = b.header(header::ACCEPT_RANGES, "bytes");
    }
    if method == axum::http::Method::HEAD {
        return b
            .header(header::CONTENT_LENGTH, total)
            .body(Body::empty())
            .unwrap();
    }
    s.gets.fetch_add(1, Ordering::SeqCst);

    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("bytes="))
        .and_then(|v| {
            let (a, e) = v.split_once('-')?;
            Some((a.parse::<u64>().ok()?, e.parse::<u64>().ok()?))
        });

    let (status, start, end) = match (s.ranges, range) {
        (true, Some((a, e))) => (StatusCode::PARTIAL_CONTENT, a, e.min(total - 1)),
        _ => (StatusCode::OK, 0, total - 1),
    };
    let slice = s.data[start as usize..=end as usize].to_vec();
    if status == StatusCode::PARTIAL_CONTENT {
        b = b.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{end}/{total}"),
        );
    }
    b = b.header(header::CONTENT_LENGTH, slice.len());

    let should_fail = slice.len() > 4096
        && s.fail_first
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| v.checked_sub(1))
            .is_ok();

    let body = if should_fail {
        let half = slice.len() / 2;
        let first = slice[..half].to_vec();
        let st = futures_util::stream::iter(vec![
            Ok::<_, std::io::Error>(first),
            Err(std::io::Error::other("boom")),
        ]);
        Body::from_stream(st)
    } else {
        let chunks: Vec<_> = slice
            .chunks(16 * 1024)
            .map(|c| Ok::<_, std::io::Error>(c.to_vec()))
            .collect();
        Body::from_stream(futures_util::stream::iter(chunks))
    };
    b.status(status).body(body).unwrap()
}

struct Harness {
    srv: Srv,
    addr: SocketAddr,
}

async fn serve(size: usize, ranges: bool, fail_first: usize) -> Harness {
    let srv = Srv {
        data: Arc::new(make_data(size)),
        ranges,
        etag: Arc::new(Mutex::new("\"v1\"".into())),
        fail_first: Arc::new(AtomicUsize::new(fail_first)),
        gets: Arc::new(AtomicUsize::new(0)),
    };
    let app = Router::new()
        .route("/f.bin", get(handler).head(handler))
        .with_state(srv.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Harness { srv, addr }
}

fn noop() -> download::ProgressFn {
    Arc::new(|_| {})
}

fn spec_for(h: &Harness, dest: std::path::PathBuf, p: &probe::Probe, conns: usize) -> DownloadSpec {
    let _ = h;
    DownloadSpec {
        url: p.url.clone(),
        dest,
        size: p.size,
        accept_ranges: p.accept_ranges,
        etag: p.etag.clone(),
        connections: conns,
        segments: Vec::new(),
    }
}

#[tokio::test]
async fn probe_reads_size_ranges_and_name() {
    let h = serve(300_000, true, 0).await;
    let c = probe::build_client(None).unwrap();
    let p = probe::probe(&c, &format!("http://{}/f.bin", h.addr))
        .await
        .unwrap();
    assert_eq!(p.size, Some(300_000));
    assert!(p.accept_ranges);
    assert_eq!(p.file_name, "a b.bin");
    assert_eq!(p.etag.as_deref(), Some("\"v1\""));
}

#[tokio::test]
async fn probe_rejects_non_http() {
    let c = probe::build_client(None).unwrap();
    assert!(probe::probe(&c, "file:///etc/passwd").await.is_err());
    assert!(probe::probe(&c, "ftp://x/y").await.is_err());
}

#[tokio::test]
async fn multi_segment_download_matches_source() {
    let h = serve(9 * 1024 * 1024 + 123, true, 0).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("out.bin");
    let c = probe::build_client(None).unwrap();
    let p = probe::probe(&c, &format!("http://{}/f.bin", h.addr))
        .await
        .unwrap();
    let out = download::run(
        &c,
        spec_for(&h, dest.clone(), &p, 8),
        Limiter::new(0),
        CancellationToken::new(),
        noop(),
    )
    .await
    .unwrap();
    assert_eq!(
        out,
        Outcome::Completed {
            total: h.srv.data.len() as u64
        }
    );
    assert_eq!(sha(&std::fs::read(&dest).unwrap()), sha(&h.srv.data));
    assert!(!download::part_path(&dest).exists());
    assert!(
        h.srv.gets.load(Ordering::SeqCst) >= 8,
        "应当并发发起多段请求"
    );
}

#[tokio::test]
async fn falls_back_to_single_stream_without_range() {
    let h = serve(3 * 1024 * 1024, false, 0).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("out.bin");
    let c = probe::build_client(None).unwrap();
    let p = probe::probe(&c, &format!("http://{}/f.bin", h.addr))
        .await
        .unwrap();
    assert!(!p.accept_ranges);
    download::run(
        &c,
        spec_for(&h, dest.clone(), &p, 8),
        Limiter::new(0),
        CancellationToken::new(),
        noop(),
    )
    .await
    .unwrap();
    assert_eq!(sha(&std::fs::read(&dest).unwrap()), sha(&h.srv.data));
    assert_eq!(
        h.srv.gets.load(Ordering::SeqCst),
        2,
        "探测 1 次 + 下载 1 次"
    );
}

#[tokio::test]
async fn retries_after_mid_stream_disconnect() {
    let h = serve(6 * 1024 * 1024, true, 3).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("out.bin");
    let c = probe::build_client(None).unwrap();
    let p = probe::probe(&c, &format!("http://{}/f.bin", h.addr))
        .await
        .unwrap();
    download::run(
        &c,
        spec_for(&h, dest.clone(), &p, 4),
        Limiter::new(0),
        CancellationToken::new(),
        noop(),
    )
    .await
    .unwrap();
    assert_eq!(sha(&std::fs::read(&dest).unwrap()), sha(&h.srv.data));
}

#[tokio::test]
async fn pause_then_resume_completes_correctly() {
    let size = 8 * 1024 * 1024;
    let h = serve(size, true, 0).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("out.bin");
    let c = probe::build_client(None).unwrap();
    let p = probe::probe(&c, &format!("http://{}/f.bin", h.addr))
        .await
        .unwrap();

    // 第一阶段:限速到 2MB/s,约 1 秒后暂停
    let last: Arc<Mutex<Option<Progress>>> = Arc::new(Mutex::new(None));
    let sink = last.clone();
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1000)).await;
        c2.cancel();
    });
    let out = download::run(
        &c,
        spec_for(&h, dest.clone(), &p, 4),
        Limiter::new(2 * 1024 * 1024),
        cancel,
        Arc::new(move |pr| *sink.lock().unwrap() = Some(pr)),
    )
    .await
    .unwrap();
    assert_eq!(out, Outcome::Paused);
    let saved = last.lock().unwrap().clone().unwrap();
    assert!(
        saved.downloaded > 0 && (saved.downloaded as usize) < size,
        "downloaded={}",
        saved.downloaded
    );
    assert!(download::part_path(&dest).exists());
    assert!(!dest.exists());

    // 第二阶段:带着保存的分段状态续传
    let mut spec = spec_for(&h, dest.clone(), &p, 4);
    spec.segments = saved.segments.clone();
    let progress_log: Arc<Mutex<Vec<bool>>> = Arc::new(Mutex::new(vec![]));
    let log = progress_log.clone();
    let before_gets = h.srv.gets.load(Ordering::SeqCst);
    let out = download::run(
        &c,
        spec,
        Limiter::new(0),
        CancellationToken::new(),
        Arc::new(move |pr| log.lock().unwrap().push(pr.restarted)),
    )
    .await
    .unwrap();
    assert_eq!(out, Outcome::Completed { total: size as u64 });
    assert_eq!(sha(&std::fs::read(&dest).unwrap()), sha(&h.srv.data));
    assert!(
        progress_log.lock().unwrap().iter().all(|r| !r),
        "不应判定为重新开始"
    );
    assert!(h.srv.gets.load(Ordering::SeqCst) > before_gets);
}

#[tokio::test]
async fn resume_restarts_when_etag_changed() {
    let size = 4 * 1024 * 1024;
    let h = serve(size, true, 0).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("out.bin");
    let c = probe::build_client(None).unwrap();
    let p = probe::probe(&c, &format!("http://{}/f.bin", h.addr))
        .await
        .unwrap();

    // 伪造一个旧进度:第一段声称已下完一部分,但 .part 里是垃圾数据
    let segs = download::split_segments(size as u64, 4);
    let mut stale = segs.clone();
    stale[0].downloaded = stale[0].len() / 2;
    std::fs::write(download::part_path(&dest), vec![0xAAu8; size]).unwrap();
    *h.srv.etag.lock().unwrap() = "\"v2\"".into();

    let mut spec = spec_for(&h, dest.clone(), &p, 4);
    spec.etag = Some("\"v1\"".into());
    spec.segments = stale;
    let flagged = Arc::new(Mutex::new(false));
    let f2 = flagged.clone();
    download::run(
        &c,
        spec,
        Limiter::new(0),
        CancellationToken::new(),
        Arc::new(move |pr| {
            if pr.restarted {
                *f2.lock().unwrap() = true;
            }
        }),
    )
    .await
    .unwrap();
    assert!(*flagged.lock().unwrap(), "etag 变化应触发重新下载");
    assert_eq!(sha(&std::fs::read(&dest).unwrap()), sha(&h.srv.data));
}

#[tokio::test]
async fn http_error_status_fails_without_retry_storm() {
    let h = serve(1024, true, 0).await;
    let c = probe::build_client(None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let spec = DownloadSpec {
        url: format!("http://{}/missing", h.addr),
        dest: dir.path().join("x.bin"),
        size: Some(2_000_000),
        accept_ranges: true,
        etag: None,
        connections: 2,
        segments: vec![],
    };
    let started = Instant::now();
    let err = download::run(&c, spec, Limiter::new(0), CancellationToken::new(), noop())
        .await
        .unwrap_err();
    assert!(
        matches!(err, super::error::EngineError::Status(404)),
        "{err:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn limiter_caps_throughput() {
    let l = Limiter::new(1_000_000);
    let t = Instant::now();
    for _ in 0..30 {
        l.acquire(50_000).await;
    }
    let secs = t.elapsed().as_secs_f64();
    // 1.5MB @ 1MB/s,令牌桶初始为空 => 约 1.5s
    assert!(secs > 1.2 && secs < 2.5, "elapsed={secs}");
}

#[test]
fn sanitize_blocks_traversal_and_reserved_names() {
    use super::filename::sanitize;
    assert_eq!(sanitize("../../etc/passwd"), "passwd");
    assert_eq!(sanitize("C:\\Windows\\evil.exe"), "evil.exe");
    assert_eq!(sanitize("a<b>c:d\"e|f?g*h.txt"), "a_b_c_d_e_f_g_h.txt");
    assert_eq!(sanitize("CON.txt"), "_CON.txt");
    assert_eq!(sanitize("  .. "), "download");
    assert_eq!(sanitize(""), "download");
    let long = format!("{}.mp4", "x".repeat(400));
    let s = sanitize(&long);
    assert!(s.chars().count() <= 180 && s.ends_with(".mp4"));
}

#[test]
fn content_disposition_variants() {
    use super::filename::from_content_disposition as cd;
    assert_eq!(
        cd("attachment; filename=\"a.zip\"").as_deref(),
        Some("a.zip")
    );
    assert_eq!(cd("attachment; filename=a.zip").as_deref(), Some("a.zip"));
    assert_eq!(
        cd("attachment; filename=\"x.zip\"; filename*=UTF-8''%E4%B8%AD%E6%96%87.zip").as_deref(),
        Some("中文.zip")
    );
    assert_eq!(cd("inline"), None);
}

#[test]
fn unique_name_appends_counter() {
    use super::filename::unique_name;
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(unique_name(dir.path(), "a.zip"), "a.zip");
    std::fs::write(dir.path().join("a.zip"), b"x").unwrap();
    assert_eq!(unique_name(dir.path(), "a.zip"), "a (1).zip");
    std::fs::write(dir.path().join("a (1).zip.part"), b"x").unwrap();
    assert_eq!(unique_name(dir.path(), "a.zip"), "a (2).zip");
}

#[allow(dead_code)]
fn _assert_segment_traits(s: Segment) -> Segment {
    s.clone()
}

mod manager_tests {
    use super::*;
    use crate::engine::db::{self, Db};
    use crate::engine::manager::{Event, Manager, NewItem};

    async fn wait_status(m: &Arc<Manager>, id: i64, want: &str) -> db::Task {
        for _ in 0..200 {
            if let Some(t) = m.task(id).unwrap() {
                if t.status == want {
                    return t;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!(
            "任务 {id} 未在时限内进入 {want}: {:?}",
            m.task(id).unwrap().map(|t| (t.status, t.error))
        );
    }

    fn mgr(dir: &std::path::Path) -> (Arc<Manager>, Arc<Mutex<Vec<String>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let ev = events.clone();
        let emit: crate::engine::manager::EmitFn = Arc::new(move |e| {
            if let Event::Updated(t) = e {
                ev.lock().unwrap().push(t.status);
            }
        });
        let m = Manager::new(
            Arc::new(Db::open_memory().unwrap()),
            emit,
            dir.to_str().unwrap(),
            dir,
        )
        .unwrap();
        // 默认设置会走 127.0.0.1:7890 代理;这些测试直连本地服务器,需清空
        let mut s = m.settings().unwrap();
        s.proxy = String::new();
        m.update_settings(s).unwrap();
        (m, events)
    }

    #[tokio::test]
    async fn default_settings_route_through_proxy_7890() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Db::open_memory().unwrap());
        let m = Manager::new(
            db,
            Arc::new(|_| {}),
            dir.path().to_str().unwrap(),
            dir.path(),
        )
        .unwrap();
        assert_eq!(m.settings().unwrap().proxy, "http://127.0.0.1:7890");

        // 假代理:记录收到的请求目标,返回 502
        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));
        let rec = seen.clone();
        let app = Router::new().fallback(move |req: axum::http::Request<Body>| {
            let rec = rec.clone();
            async move {
                rec.lock().unwrap().push(req.uri().to_string());
                StatusCode::BAD_GATEWAY
            }
        });
        let Ok(listener) = tokio::net::TcpListener::bind("127.0.0.1:7890").await else {
            eprintln!("端口 7890 已被占用(可能是真实代理),跳过转发断言");
            return;
        };
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let res = m.probe("http://example.invalid/a.zip").await;
        assert!(res.is_err(), "假代理返回 502,探测应失败");
        let uris = seen.lock().unwrap().clone();
        assert!(
            uris.iter().any(|u| u.contains("example.invalid/a.zip")),
            "请求应以绝对地址发给代理: {uris:?}"
        );
    }

    #[tokio::test]
    async fn add_download_complete_and_dedupe_name() {
        let h = serve(2 * 1024 * 1024, true, 0).await;
        let dir = tempfile::tempdir().unwrap();
        let (m, events) = mgr(dir.path());
        let url = format!("http://{}/f.bin", h.addr);
        let item = || NewItem {
            url: url.clone(),
            dir: None,
            file_name: None,
            connections: Some(4),
        };
        let r = m.add(vec![item(), item()]).await;
        let t1 = r[0].task.clone().unwrap();
        let t2 = r[1].task.clone().unwrap();
        assert_eq!(t1.file_name, "a b.bin");
        // 第二个任务探测时第一个文件可能还没落盘,但 .part 已占位或已完成,名字不得冲突
        wait_status(&m, t1.id, "completed").await;
        wait_status(&m, t2.id, "completed").await;
        let n1 = m.task(t1.id).unwrap().unwrap().file_name;
        let n2 = m.task(t2.id).unwrap().unwrap().file_name;
        assert_ne!(n1, n2, "两个任务不应写同一个文件");
        assert_eq!(
            sha(&std::fs::read(dir.path().join(&n1)).unwrap()),
            sha(&h.srv.data)
        );
        assert_eq!(
            sha(&std::fs::read(dir.path().join(&n2)).unwrap()),
            sha(&h.srv.data)
        );
        assert!(events.lock().unwrap().iter().any(|s| s == "downloading"));
    }

    #[tokio::test]
    async fn invalid_url_reports_error_per_item() {
        let dir = tempfile::tempdir().unwrap();
        let (m, _) = mgr(dir.path());
        let r = m
            .add(vec![NewItem {
                url: "file:///c:/x".into(),
                dir: None,
                file_name: None,
                connections: None,
            }])
            .await;
        assert!(r[0].task.is_none() && r[0].error.is_some());
    }

    #[tokio::test]
    async fn pause_resume_and_trash_flow() {
        let h = serve(6 * 1024 * 1024, true, 0).await;
        let dir = tempfile::tempdir().unwrap();
        let (m, _) = mgr(dir.path());
        let mut s = m.settings().unwrap();
        s.speed_limit_kb = 3000;
        m.update_settings(s).unwrap();
        let url = format!("http://{}/f.bin", h.addr);
        let r = m
            .add(vec![NewItem {
                url,
                dir: None,
                file_name: Some("../x.bin".into()),
                connections: Some(4),
            }])
            .await;
        let t = r[0].task.clone().unwrap();
        assert_eq!(t.file_name, "x.bin", "文件名必须被净化");
        wait_status(&m, t.id, "downloading").await;
        tokio::time::sleep(Duration::from_millis(600)).await;
        m.pause(t.id).unwrap();
        let paused = wait_status(&m, t.id, "paused").await;
        assert!(paused.downloaded > 0 && paused.downloaded < paused.size.unwrap());

        let mut s = m.settings().unwrap();
        s.speed_limit_kb = 0;
        m.update_settings(s).unwrap();
        m.resume(t.id).unwrap();
        wait_status(&m, t.id, "completed").await;
        assert_eq!(
            sha(&std::fs::read(dir.path().join("x.bin")).unwrap()),
            sha(&h.srv.data)
        );

        m.remove(t.id, true).await.unwrap();
        assert!(m.task(t.id).unwrap().unwrap().trashed);
        assert!(dir.path().join("x.bin").exists(), "首次删除只进回收站");
        m.remove(t.id, true).await.unwrap();
        assert!(m.task(t.id).unwrap().is_none());
        assert!(!dir.path().join("x.bin").exists());
    }

    #[tokio::test]
    async fn respects_max_concurrent() {
        let h = serve(4 * 1024 * 1024, true, 0).await;
        let dir = tempfile::tempdir().unwrap();
        let (m, _) = mgr(dir.path());
        let mut s = m.settings().unwrap();
        s.max_concurrent = 1;
        s.speed_limit_kb = 4000;
        m.update_settings(s).unwrap();
        let url = format!("http://{}/f.bin", h.addr);
        let items = (0..3)
            .map(|i| NewItem {
                url: url.clone(),
                dir: None,
                file_name: Some(format!("f{i}.bin")),
                connections: Some(2),
            })
            .collect();
        let r = m.add(items).await;
        tokio::time::sleep(Duration::from_millis(700)).await;
        let running = m
            .list()
            .unwrap()
            .iter()
            .filter(|t| t.status == "downloading")
            .count();
        assert_eq!(running, 1);
        for x in r {
            m.pause(x.task.unwrap().id).unwrap();
        }
    }

    #[tokio::test]
    async fn restore_requeues_interrupted_tasks() {
        let h = serve(1024 * 1024, true, 0).await;
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Db::open_memory().unwrap());
        let t = db
            .insert(&db::NewTask {
                url: format!("http://{}/f.bin", h.addr),
                file_name: "r.bin".into(),
                dir: dir.path().to_string_lossy().into(),
                size: Some(1024 * 1024),
                etag: None,
                accept_ranges: true,
                connections: 2,
            })
            .unwrap();
        // 模拟上次异常退出:任务停在 downloading
        db.set_status(t.id, "downloading", None).unwrap();
        let m = Manager::new(
            db.clone(),
            Arc::new(|_| {}),
            dir.path().to_str().unwrap(),
            dir.path(),
        )
        .unwrap();
        m.restore().unwrap();
        wait_status(&m, t.id, "completed").await;
        assert_eq!(
            sha(&std::fs::read(dir.path().join("r.bin")).unwrap()),
            sha(&h.srv.data)
        );
    }
}

#[tokio::test]
async fn idle_connections_split_remaining_work() {
    // 8MB 文件只预切 1 段,但给 8 条连接:空闲连接必须拆分剩余部分
    let size = 8 * 1024 * 1024 + 7;
    let h = serve(size, true, 0).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("steal.bin");
    let c = probe::build_client(None).unwrap();
    let p = probe::probe(&c, &format!("http://{}/f.bin", h.addr))
        .await
        .unwrap();
    let mut spec = spec_for(&h, dest.clone(), &p, 8);
    spec.segments = vec![Segment {
        start: 0,
        end: size as u64 - 1,
        downloaded: 0,
    }];
    let before = h.srv.gets.load(Ordering::SeqCst);
    download::run(&c, spec, Limiter::new(0), CancellationToken::new(), noop())
        .await
        .unwrap();
    assert_eq!(sha(&std::fs::read(&dest).unwrap()), sha(&h.srv.data));
    let gets = h.srv.gets.load(Ordering::SeqCst) - before;
    assert!(gets >= 4, "应拆分出多条并发请求, 实际 {gets}");
}
