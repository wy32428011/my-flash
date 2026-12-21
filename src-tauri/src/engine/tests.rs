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
            headers: None,
            expected_sha256: None,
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
                headers: None,
                expected_sha256: None,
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
                headers: None,
                expected_sha256: None,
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
                headers: None,
                expected_sha256: None,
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
        let mut s = m.settings().unwrap();
        s.proxy = String::new();
        m.update_settings(s).unwrap();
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

#[tokio::test]
async fn multi_segment_64_connections_download_matches_source() {
    let size = 64 * 1024 * 1024;
    let h = serve(size, true, 0).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("out64.bin");
    let c = probe::build_client(None).unwrap();
    let p = probe::probe(&c, &format!("http://{}/f.bin", h.addr))
        .await
        .unwrap();
    assert_eq!(download::split_segments(size as u64, 64).len(), 64);
    let max_active = Arc::new(AtomicUsize::new(0));
    let max_active_cb = max_active.clone();
    let out = download::run(
        &c,
        spec_for(&h, dest.clone(), &p, 64),
        Limiter::new(0),
        CancellationToken::new(),
        Arc::new(move |pr| {
            max_active_cb.fetch_max(pr.active_threads as usize, Ordering::SeqCst);
        }),
    )
    .await
    .unwrap();
    assert_eq!(out, Outcome::Completed { total: size as u64 });
    assert_eq!(sha(&std::fs::read(&dest).unwrap()), sha(&h.srv.data));
    assert!(
        h.srv.gets.load(Ordering::SeqCst) >= 64,
        "应并发发起至少 64 段请求"
    );
}

#[tokio::test]
async fn presigned_cdn_403_single_flight_refresh_resumes() {
    use axum::extract::Query;
    use std::collections::HashMap;

    let size = 8 * 1024 * 1024;
    let data = Arc::new(make_data(size));
    let data_cdn = data.clone();
    let gen1_hits = Arc::new(AtomicUsize::new(0));
    let gen1_hits_cdn = gen1_hits.clone();

    let cdn_app = Router::new().route(
        "/signed",
        get(
            move |method: axum::http::Method,
                  headers: HeaderMap,
                  Query(q): Query<HashMap<String, String>>| {
                let data = data_cdn.clone();
                let gen1_hits = gen1_hits_cdn.clone();
                async move {
                    let total = data.len() as u64;
                    let g = q.get("gen").map(String::as_str).unwrap_or("0");
                    if method == axum::http::Method::HEAD {
                        if g == "1" {
                            return Response::builder()
                                .status(StatusCode::FORBIDDEN)
                                .body(Body::empty())
                                .unwrap();
                        }
                        return Response::builder()
                            .header(header::ACCEPT_RANGES, "bytes")
                            .header(header::CONTENT_LENGTH, total)
                            .header(header::ETAG, "\"etag-fixed\"")
                            .body(Body::empty())
                            .unwrap();
                    }
                    if g == "1" {
                        // 短暂放行前 1 次部分响应（半截断开）以保留进度，随后所有请求 403 模拟预签名失效
                        let n = gen1_hits.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            let range = headers
                                .get(header::RANGE)
                                .and_then(|v| v.to_str().ok())
                                .and_then(|v| v.strip_prefix("bytes="))
                                .and_then(|v| {
                                    let (a, e) = v.split_once('-')?;
                                    Some((a.parse::<u64>().ok()?, e.parse::<u64>().ok()?))
                                })
                                .unwrap_or((0, total - 1));
                            let (start, end) = (range.0, range.1.min(total - 1));
                            let slice = data[start as usize..=end as usize].to_vec();
                            let partial = slice[..slice.len().min(64 * 1024)].to_vec();
                            let st = futures_util::stream::iter(vec![
                                Ok::<_, std::io::Error>(partial),
                                Err(std::io::Error::other("expired")),
                            ]);
                            return Response::builder()
                                .status(StatusCode::PARTIAL_CONTENT)
                                .header(
                                    header::CONTENT_RANGE,
                                    format!("bytes {start}-{end}/{total}"),
                                )
                                .header(header::CONTENT_LENGTH, slice.len())
                                .body(Body::from_stream(st))
                                .unwrap();
                        }
                        return Response::builder()
                            .status(StatusCode::FORBIDDEN)
                            .body(Body::empty())
                            .unwrap();
                    }
                    let range = headers
                        .get(header::RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.strip_prefix("bytes="))
                        .and_then(|v| {
                            let (a, e) = v.split_once('-')?;
                            Some((a.parse::<u64>().ok()?, e.parse::<u64>().ok()?))
                        })
                        .unwrap_or((0, total - 1));
                    let (start, end) = (range.0, range.1.min(total - 1));
                    let slice = data[start as usize..=end as usize].to_vec();
                    Response::builder()
                        .status(StatusCode::PARTIAL_CONTENT)
                        .header(
                            header::CONTENT_RANGE,
                            format!("bytes {start}-{end}/{total}"),
                        )
                        .header(header::CONTENT_LENGTH, slice.len())
                        .header(header::ETAG, "\"etag-fixed\"")
                        .body(Body::from(slice))
                        .unwrap()
                }
            },
        ),
    );
    let cdn_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cdn_addr = cdn_listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(cdn_listener, cdn_app).await.unwrap() });

    let head_count = Arc::new(AtomicUsize::new(0));
    let head_count_srv = head_count.clone();
    let origin_app = Router::new().route(
        "/resolve/file.bin",
        axum::routing::any(move |method: axum::http::Method| {
            let head_count = head_count_srv.clone();
            async move {
                if method == axum::http::Method::HEAD {
                    head_count.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
                Response::builder()
                    .status(StatusCode::FOUND)
                    .header(header::LOCATION, format!("http://{cdn_addr}/signed?gen=2"))
                    .body(Body::empty())
                    .unwrap()
            }
        }),
    );
    let origin_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin_addr = origin_listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(origin_listener, origin_app).await.unwrap() });

    let c = probe::build_no_redirect_client(None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("presigned.bin");
    let spec = DownloadSpec {
        url: format!("http://{origin_addr}/resolve/file.bin"),
        dest: dest.clone(),
        size: Some(size as u64),
        accept_ranges: true,
        etag: Some("\"etag-fixed\"".into()),
        connections: 8,
        segments: Vec::new(),
    };
    let opts = download::DownloadOptions {
        resolved_url: Some(format!("http://{cdn_addr}/signed?gen=1")),
        headers: probe::HttpHeaders::default(),
        linked_etag: None,
        hf_mirror: String::new(),
    };
    let out = download::run_with_options(
        &c,
        spec,
        opts,
        Limiter::new(0),
        CancellationToken::new(),
        noop(),
    )
    .await
    .unwrap();
    assert_eq!(out, Outcome::Completed { total: size as u64 });
    assert_eq!(sha(&std::fs::read(&dest).unwrap()), sha(&data));
    assert_eq!(
        head_count.load(Ordering::SeqCst),
        1,
        "并发 403 下应单飞仅刷新一次预签名链接"
    );
}

#[tokio::test]
async fn rate_limit_429_honors_retry_after() {
    let size = 1024 * 1024;
    let data = Arc::new(make_data(size));
    let data_srv = data.clone();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();

    let app = Router::new().route(
        "/rl.bin",
        get(move |method: axum::http::Method, headers: HeaderMap| {
            let data = data_srv.clone();
            let hits = hits_srv.clone();
            async move {
                let total = data.len() as u64;
                if method == axum::http::Method::HEAD {
                    return Response::builder()
                        .header(header::ACCEPT_RANGES, "bytes")
                        .header(header::CONTENT_LENGTH, total)
                        .body(Body::empty())
                        .unwrap();
                }
                if hits.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Response::builder()
                        .status(StatusCode::TOO_MANY_REQUESTS)
                        .header(header::RETRY_AFTER, "1")
                        .body(Body::empty())
                        .unwrap();
                }
                let range = headers
                    .get(header::RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.strip_prefix("bytes="))
                    .and_then(|v| {
                        let (a, e) = v.split_once('-')?;
                        Some((a.parse::<u64>().ok()?, e.parse::<u64>().ok()?))
                    })
                    .unwrap_or((0, total - 1));
                let (start, end) = (range.0, range.1.min(total - 1));
                let slice = data[start as usize..=end as usize].to_vec();
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{total}"),
                    )
                    .header(header::CONTENT_LENGTH, slice.len())
                    .body(Body::from(slice))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let c = probe::build_client(None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("rl.bin");
    let spec = DownloadSpec {
        url: format!("http://{addr}/rl.bin"),
        dest: dest.clone(),
        size: Some(size as u64),
        accept_ranges: true,
        etag: None,
        connections: 1,
        segments: Vec::new(),
    };
    let start = Instant::now();
    download::run(&c, spec, Limiter::new(0), CancellationToken::new(), noop())
        .await
        .unwrap();
    let elapsed = start.elapsed();
    assert!(elapsed >= Duration::from_millis(900), "elapsed={elapsed:?}");
    assert_eq!(sha(&std::fs::read(&dest).unwrap()), sha(&data));
    assert!(hits.load(Ordering::SeqCst) >= 2);
}

#[tokio::test]
async fn cross_origin_redirect_strips_sensitive_headers() {
    #[derive(Debug, Default)]
    struct SeenHeaders {
        cookie: Option<String>,
        authorization: Option<String>,
        referer: Option<String>,
        user_agent: Option<String>,
    }
    let seen_b: Arc<Mutex<Vec<SeenHeaders>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_b_srv = seen_b.clone();

    let app_b = Router::new().route(
        "/target.gguf",
        axum::routing::any(move |headers: HeaderMap| {
            let seen = seen_b_srv.clone();
            async move {
                let get_h = |name: header::HeaderName| {
                    headers
                        .get(name)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string)
                };
                seen.lock().unwrap().push(SeenHeaders {
                    cookie: get_h(header::COOKIE),
                    authorization: get_h(header::AUTHORIZATION),
                    referer: get_h(header::REFERER),
                    user_agent: get_h(header::USER_AGENT),
                });
                Response::builder()
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header(header::CONTENT_LENGTH, 1024)
                    .body(Body::empty())
                    .unwrap()
            }
        }),
    );
    let listener_b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_b = listener_b.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener_b, app_b).await.unwrap() });

    let seen_a_auth = Arc::new(Mutex::new(Vec::new()));
    let seen_a_srv = seen_a_auth.clone();
    let app_a = Router::new().route(
        "/start.gguf",
        axum::routing::any(move |headers: HeaderMap| {
            let seen_a = seen_a_srv.clone();
            async move {
                seen_a.lock().unwrap().push((
                    headers
                        .get(header::COOKIE)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string),
                    headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string),
                ));
                Response::builder()
                    .status(StatusCode::FOUND)
                    .header(header::LOCATION, format!("http://{addr_b}/target.gguf"))
                    .header(
                        "x-linked-etag",
                        "\"AABBCCDDEEFF00112233445566778899AABBCCDDEEFF00112233445566778899\"",
                    )
                    .header("x-linked-size", "1024")
                    .body(Body::empty())
                    .unwrap()
            }
        }),
    );
    let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_a = listener_a.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener_a, app_a).await.unwrap() });

    let hdrs = probe::HttpHeaders {
        referer: Some("https://example.com/page".into()),
        user_agent: Some("CustomUA/1.0".into()),
        cookie: Some("session=super-secret".into()),
        authorization: Some("Bearer hf_secret_token".into()),
    };
    let dbg = format!("{hdrs:?}");
    assert!(dbg.contains("***"));
    assert!(!dbg.contains("super-secret"));
    assert!(!dbg.contains("hf_secret_token"));

    let c = probe::build_no_redirect_client(None).unwrap();
    let origin_url = format!("http://{addr_a}/start.gguf");
    let p = probe::probe_with_headers(&c, &origin_url, &hdrs, "")
        .await
        .unwrap();
    assert_eq!(p.url, origin_url, "Probe.url 必须保留原始稳定链接");
    assert_eq!(p.resolved_url, format!("http://{addr_b}/target.gguf"));
    assert_eq!(
        p.linked_etag.as_deref(),
        Some("aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899")
    );
    assert_eq!(p.size, Some(1024));
    assert_eq!(p.category, super::category::Category::Model);

    let a_vals = seen_a_auth.lock().unwrap();
    assert_eq!(
        a_vals[0],
        (
            Some("session=super-secret".into()),
            Some("Bearer hf_secret_token".into())
        ),
        "同源初始请求应携带敏感头"
    );
    let b_vals = seen_b.lock().unwrap();
    assert_eq!(b_vals[0].cookie, None, "跨端口/主机跳转不得泄露 Cookie");
    assert_eq!(
        b_vals[0].authorization, None,
        "跨端口/主机跳转不得泄露 Authorization"
    );
    assert_eq!(
        b_vals[0].referer.as_deref(),
        Some("https://example.com/page")
    );
    assert_eq!(b_vals[0].user_agent.as_deref(), Some("CustomUA/1.0"));

    // 校验 HTTPS -> HTTP 降级不附加敏感头
    let req = hdrs.apply_to_request(
        c.get("http://huggingface.co/a"),
        &url::Url::parse("http://huggingface.co/a").unwrap(),
        &url::Url::parse("https://huggingface.co/a").unwrap(),
    );
    let built = req.build().unwrap();
    assert!(built.headers().get(header::COOKIE).is_none());
    assert!(built.headers().get(header::AUTHORIZATION).is_none());
}

#[test]
fn error_variants_retryability() {
    use super::error::EngineError;
    assert!(EngineError::Stalled.retryable());
    assert_eq!(EngineError::Stalled.retry_after_secs(), None);
    let rl = EngineError::RateLimited {
        retry_after_secs: Some(7),
    };
    assert!(rl.retryable());
    assert_eq!(rl.retry_after_secs(), Some(7));
}

#[test]
fn sqlite_migration_and_settings_normalization() {
    use super::db::{self, Db, Settings};

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE tasks(
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               url TEXT NOT NULL,
               file_name TEXT NOT NULL,
               dir TEXT NOT NULL,
               size INTEGER,
               downloaded INTEGER NOT NULL DEFAULT 0,
               status TEXT NOT NULL,
               error TEXT,
               etag TEXT,
               accept_ranges INTEGER NOT NULL DEFAULT 0,
               connections INTEGER NOT NULL DEFAULT 8,
               segments TEXT NOT NULL DEFAULT '[]',
               trashed INTEGER NOT NULL DEFAULT 0,
               created_at INTEGER NOT NULL,
               completed_at INTEGER
             );
             INSERT INTO tasks(url,file_name,dir,status,created_at)
             VALUES('http://example.com/old.zip','old.zip','/tmp','paused',100);
             CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO kv(key,value)
             VALUES('settings','{\"downloadDir\":\"/dl\",\"maxConcurrent\":2,\"connections\":99}');",
        )
        .unwrap();
    }

    let db = Db::open(&db_path).unwrap();
    let old = db.list().unwrap();
    assert_eq!(old.len(), 1);
    assert_eq!(old[0].kind, db::KIND_HTTP);
    assert_eq!(old[0].category, "other");
    assert_eq!(old[0].referer, None);
    assert_eq!(old[0].user_agent, None);
    assert_eq!(old[0].expected_sha256, None);
    assert_eq!(old[0].stream_meta, None);

    let ext = db
        .insert_http_ext(
            &db::NewTask {
                url: "https://huggingface.co/org/repo/resolve/main/m.gguf".into(),
                file_name: "m.gguf".into(),
                dir: "/dl".into(),
                size: Some(1234),
                etag: Some("\"e1\"".into()),
                accept_ranges: true,
                connections: 64,
            },
            "model",
            Some("https://huggingface.co/org/repo"),
            Some("UA/2.0"),
            Some("abcd"),
        )
        .unwrap();
    assert_eq!(ext.category, "model");
    assert_eq!(
        ext.referer.as_deref(),
        Some("https://huggingface.co/org/repo")
    );
    assert_eq!(ext.user_agent.as_deref(), Some("UA/2.0"));
    assert_eq!(ext.expected_sha256.as_deref(), Some("abcd"));
    db.set_expected_sha256(ext.id, Some("ef01")).unwrap();
    assert_eq!(
        db.get(ext.id).unwrap().unwrap().expected_sha256.as_deref(),
        Some("ef01")
    );

    let special = db
        .insert_special(
            db::KIND_HLS,
            "https://cdn.example.com/a.m3u8",
            "a.mp4",
            "/dl",
            None,
            "video",
            Some("https://example.com"),
            Some("UA/3.0"),
            "{\"streamKind\":\"hls\"}",
            8,
        )
        .unwrap();
    assert_eq!(special.kind, db::KIND_HLS);
    assert_eq!(special.category, "video");
    assert_eq!(
        special.stream_meta.as_deref(),
        Some("{\"streamKind\":\"hls\"}")
    );
    db.set_stream_meta(special.id, "{\"streamKind\":\"dash\"}")
        .unwrap();
    assert_eq!(
        db.get(special.id).unwrap().unwrap().stream_meta.as_deref(),
        Some("{\"streamKind\":\"dash\"}")
    );

    let s = db.settings().unwrap().unwrap().normalized();
    assert_eq!(s.proxy, db::DEFAULT_PROXY);
    assert_eq!(db::DEFAULT_PROXY, "http://127.0.0.1:7890");
    assert_eq!(s.connections, 64);
    assert!(!s.auto_categorize);
    assert!(s.bridge_enabled);
    assert_eq!(s.bridge_port, 16800);
    assert_eq!(s.bridge_token.len(), 32);
    assert!(s
        .bridge_token
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    assert_eq!(s.theme, "system");
    assert_eq!(s.after_complete, "none");

    let clamped = Settings {
        connections: 0,
        bridge_port: 80,
        theme: "invalid".into(),
        after_complete: "exec".into(),
        hf_mirror: "https://hf-mirror.com/".into(),
        ..Settings::default()
    }
    .normalized();
    assert_eq!(clamped.connections, 1);
    assert_eq!(clamped.bridge_port, 1024);
    assert_eq!(clamped.theme, "system");
    assert_eq!(clamped.after_complete, "none");
    assert_eq!(clamped.hf_mirror, "https://hf-mirror.com");
}

mod integration_wave4 {
    use super::*;
    use crate::engine::db::{self, Db};
    use crate::engine::manager::{AddStreamReq, Event, Manager, NewItem};
    use crate::services::bridge::{BridgeHandle, BridgeNewTaskEvent};
    use axum::http::Method;
    use axum::routing::get;

    fn make_mgr(dir: &std::path::Path) -> Arc<Manager> {
        let db = Arc::new(Db::open_memory().unwrap());
        let emit = Arc::new(|_: Event| {});
        let m = Manager::new(db, emit, dir.to_str().unwrap(), dir).unwrap();
        let mut s = m.settings().unwrap();
        s.proxy = String::new();
        m.update_settings(s).unwrap();
        m
    }

    async fn wait_for_status(m: &Manager, id: i64, want: &str) -> db::Task {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let t = m.task(id).unwrap().unwrap();
            if t.status == want {
                return t;
            }
            if t.status == db::ERROR && want != db::ERROR {
                panic!("task {id} entered error: {:?}", t.error);
            }
            assert!(
                Instant::now() < deadline,
                "timeout waiting task {id} -> {want}, got {}",
                t.status
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test]
    async fn batch_pause_resume_and_remove() {
        let h = serve(4 * 1024 * 1024, true, 0).await;
        let dir = tempfile::tempdir().unwrap();
        let m = make_mgr(dir.path());
        let mut s = m.settings().unwrap();
        s.max_concurrent = 3;
        s.speed_limit_kb = 1500;
        m.update_settings(s).unwrap();

        let url = format!("http://{}/f.bin", h.addr);
        let items = (0..3)
            .map(|i| NewItem {
                url: url.clone(),
                dir: None,
                file_name: Some(format!("b{i}.bin")),
                connections: Some(2),
                headers: None,
                expected_sha256: None,
            })
            .collect();
        let results = m.add(items).await;
        let ids: Vec<i64> = results.into_iter().map(|r| r.task.unwrap().id).collect();
        for &id in &ids {
            wait_for_status(&m, id, db::DOWNLOADING).await;
        }

        m.pause_batch(ids.clone()).unwrap();
        for &id in &ids {
            wait_for_status(&m, id, db::PAUSED).await;
        }

        let mut s = m.settings().unwrap();
        s.speed_limit_kb = 0;
        m.update_settings(s).unwrap();
        m.resume_batch(ids.clone()).unwrap();
        for &id in &ids {
            wait_for_status(&m, id, db::COMPLETED).await;
        }

        m.remove_batch(ids.clone(), true).await.unwrap();
        for &id in &ids {
            assert!(m.task(id).unwrap().unwrap().trashed);
        }
        m.remove_batch(ids.clone(), true).await.unwrap();
        for (i, &id) in ids.iter().enumerate() {
            assert!(m.task(id).unwrap().is_none());
            assert!(!dir.path().join(format!("b{i}.bin")).exists());
        }
    }

    fn range_response(data: &[u8], headers: &HeaderMap, extra_etag: Option<&str>) -> Response {
        let total = data.len() as u64;
        let range = headers
            .get(header::RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("bytes="))
            .and_then(|v| {
                let (a, e) = v.split_once('-')?;
                Some((a.parse::<u64>().ok()?, e.parse::<u64>().ok()?))
            });
        let (status, start, end) = match range {
            Some((a, e)) if total > 0 => (StatusCode::PARTIAL_CONTENT, a, e.min(total - 1)),
            _ => (StatusCode::OK, 0, total.saturating_sub(1)),
        };
        let slice = if total == 0 {
            Vec::new()
        } else {
            data[start as usize..=end as usize].to_vec()
        };
        let mut b = Response::builder()
            .status(status)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_LENGTH, slice.len());
        if status == StatusCode::PARTIAL_CONTENT {
            b = b.header(
                header::CONTENT_RANGE,
                format!("bytes {start}-{end}/{total}"),
            );
        }
        if let Some(etag) = extra_etag {
            b = b.header("x-linked-etag", format!("\"{etag}\""));
        }
        b.body(Body::from(slice)).unwrap()
    }

    #[tokio::test]
    async fn auto_categorize_archives_into_subdir() {
        let payload = Arc::new(make_data(256 * 1024));
        let p_clone = payload.clone();
        let app = Router::new().route(
            "/{name}",
            get(move |method: Method, headers: HeaderMap| {
                let data = p_clone.clone();
                async move {
                    if method == Method::HEAD {
                        return Response::builder()
                            .header(header::CONTENT_LENGTH, data.len())
                            .header(header::ACCEPT_RANGES, "bytes")
                            .body(Body::empty())
                            .unwrap();
                    }
                    range_response(&data, &headers, None)
                }
            })
            .head(move || {
                let len = payload.len();
                async move {
                    Response::builder()
                        .header(header::CONTENT_LENGTH, len)
                        .header(header::ACCEPT_RANGES, "bytes")
                        .body(Body::empty())
                        .unwrap()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let m = make_mgr(dir.path());
        let mut s = m.settings().unwrap();
        s.auto_categorize = true;
        m.update_settings(s).unwrap();

        let res = m
            .add(vec![
                NewItem {
                    url: format!("http://{addr}/model.gguf"),
                    dir: None,
                    file_name: None,
                    connections: Some(2),
                    headers: None,
                    expected_sha256: None,
                },
                NewItem {
                    url: format!("http://{addr}/pack.zip"),
                    dir: None,
                    file_name: None,
                    connections: Some(2),
                    headers: None,
                    expected_sha256: None,
                },
            ])
            .await;
        let t_model = res[0].task.clone().unwrap();
        let t_zip = res[1].task.clone().unwrap();
        assert_eq!(t_model.category, "model");
        assert_eq!(t_zip.category, "archive");
        wait_for_status(&m, t_model.id, db::COMPLETED).await;
        wait_for_status(&m, t_zip.id, db::COMPLETED).await;

        assert!(dir.path().join("AI模型").join("model.gguf").is_file());
        assert!(dir.path().join("压缩包").join("pack.zip").is_file());
    }

    #[tokio::test]
    async fn hls_stream_inspect_and_download_via_manager() {
        let seg0 = Arc::new(make_data(64 * 1024));
        let seg1 = Arc::new(make_data(48 * 1024).into_iter().rev().collect::<Vec<_>>());
        let mut expected = Vec::with_capacity(seg0.len() + seg1.len());
        expected.extend_from_slice(&seg0);
        expected.extend_from_slice(&seg1);

        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\nv1.m3u8\n";
        let media = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4.0,\nseg0.ts\n#EXTINF:4.0,\nseg1.ts\n#EXT-X-ENDLIST\n";
        let s0 = seg0.clone();
        let s1 = seg1.clone();
        let app = Router::new()
            .route(
                "/master.m3u8",
                get(move || async move {
                    Response::builder()
                        .header(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")
                        .body(Body::from(master))
                        .unwrap()
                }),
            )
            .route(
                "/v1.m3u8",
                get(move || async move {
                    Response::builder()
                        .header(header::CONTENT_TYPE, "application/vnd.apple.mpegurl")
                        .body(Body::from(media))
                        .unwrap()
                }),
            )
            .route(
                "/seg0.ts",
                get(move || {
                    let b = s0.clone();
                    async move {
                        Response::builder()
                            .header(header::CONTENT_TYPE, "video/mp2t")
                            .body(Body::from(b.as_ref().clone()))
                            .unwrap()
                    }
                }),
            )
            .route(
                "/seg1.ts",
                get(move || {
                    let b = s1.clone();
                    async move {
                        Response::builder()
                            .header(header::CONTENT_TYPE, "video/mp2t")
                            .body(Body::from(b.as_ref().clone()))
                            .unwrap()
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let m = make_mgr(dir.path());
        let master_url = format!("http://{addr}/master.m3u8");
        let info = m.inspect_stream(&master_url, None).await.unwrap();
        assert_eq!(info.stream_type, "hls");
        assert_eq!(info.variants.len(), 1);
        let v = &info.variants[0];

        let task = m
            .add_stream(AddStreamReq {
                url: master_url,
                variant_url: v.url.clone(),
                audio_url: v.audio_url.clone(),
                stream_type: info.stream_type,
                file_name: Some("clip.mp4".into()),
                dir: None,
                connections: Some(2),
                headers: None,
            })
            .await
            .unwrap();
        assert_eq!(task.kind, db::KIND_HLS);
        assert_eq!(task.category, "video");

        wait_for_status(&m, task.id, db::COMPLETED).await;
        let actual = std::fs::read(dir.path().join("clip.mp4")).unwrap();
        assert_eq!(sha(&actual), sha(&expected));
        assert!(!crate::engine::stream::temp_dir(&dir.path().join("clip.mp4")).exists());
    }

    #[tokio::test]
    async fn verify_task_hash_sha256_and_md5_with_expected_fallback() {
        let data = Arc::new(b"abc".to_vec());
        let expected_sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let expected_md5 = "900150983cd24fb0d6963f7d28e17f72";

        let d = data.clone();
        let app = Router::new().route(
            "/abc.txt",
            get(move |headers: HeaderMap| {
                let bytes = d.clone();
                async move { range_response(&bytes, &headers, Some(expected_sha256)) }
            })
            .head(move || async move {
                Response::builder()
                    .header(header::CONTENT_LENGTH, data.len())
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header("x-linked-etag", format!("\"{expected_sha256}\""))
                    .body(Body::empty())
                    .unwrap()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let m = make_mgr(dir.path());
        let r = m
            .add(vec![NewItem {
                url: format!("http://{addr}/abc.txt"),
                dir: None,
                file_name: None,
                connections: Some(1),
                headers: None,
                expected_sha256: None,
            }])
            .await;
        let task = r[0].task.clone().unwrap();
        assert_eq!(task.expected_sha256.as_deref(), Some(expected_sha256));
        wait_for_status(&m, task.id, db::COMPLETED).await;

        let sha_ok = m.verify_task_hash(task.id, "sha256", None).await.unwrap();
        assert_eq!(sha_ok.matched, Some(true));
        assert_eq!(sha_ok.actual, expected_sha256);

        let sha_bad = m
            .verify_task_hash(task.id, "sha256", Some("deadbeef"))
            .await
            .unwrap();
        assert_eq!(sha_bad.matched, Some(false));

        let md5_ok = m
            .verify_task_hash(task.id, "md5", Some(expected_md5))
            .await
            .unwrap();
        assert_eq!(md5_ok.matched, Some(true));
        assert_eq!(md5_ok.actual, expected_md5);
    }

    #[tokio::test]
    async fn bridge_auth_security_and_no_secret_in_sqlite() {
        let payload = Arc::new(make_data(32 * 1024));
        let seen_cookies = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_check = seen_cookies.clone();
        let p_clone = payload.clone();
        let c_clone = seen_cookies.clone();
        let upstream = Router::new().route(
            "/secret.bin",
            get(move |method: Method, headers: HeaderMap| {
                let bytes = p_clone.clone();
                let seen = c_clone.clone();
                async move {
                    if let Some(c) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
                        seen.lock().unwrap().push(c.to_string());
                    }
                    if method == Method::HEAD {
                        return Response::builder()
                            .header(header::CONTENT_LENGTH, bytes.len())
                            .header(header::ACCEPT_RANGES, "bytes")
                            .body(Body::empty())
                            .unwrap();
                    }
                    range_response(&bytes, &headers, None)
                }
            })
            .head(move |headers: HeaderMap| {
                let len = payload.len();
                let seen = seen_cookies.clone();
                async move {
                    if let Some(c) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
                        seen.lock().unwrap().push(c.to_string());
                    }
                    Response::builder()
                        .header(header::CONTENT_LENGTH, len)
                        .header(header::ACCEPT_RANGES, "bytes")
                        .body(Body::empty())
                        .unwrap()
                }
            }),
        );
        let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_addr = up_listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(up_listener, upstream).await.unwrap() });

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("bridge.db");
        let db = Arc::new(Db::open(&db_path).unwrap());
        let emit = Arc::new(|_: Event| {});
        let m = Manager::new(db, emit, dir.path().to_str().unwrap(), dir.path()).unwrap();
        let mut s = m.settings().unwrap();
        s.proxy = String::new();
        let token = m.update_settings(s).unwrap().bridge_token;

        let dialogs = Arc::new(Mutex::new(Vec::<BridgeNewTaskEvent>::new()));
        let dialogs_cb = dialogs.clone();
        let cb = Arc::new(move |ev: BridgeNewTaskEvent| {
            dialogs_cb.lock().unwrap().push(ev);
        });
        let handle = BridgeHandle::start(0, m.clone(), cb).await.unwrap();
        let base = format!("http://127.0.0.1:{}", handle.port());
        let client = reqwest::Client::new();

        // /api/v1/ping 无需 Token，但拒绝恶意网页 Origin
        let ping_ok = client
            .get(format!("{base}/api/v1/ping"))
            .send()
            .await
            .unwrap();
        assert_eq!(ping_ok.status(), StatusCode::OK);
        let ping_evil = client
            .get(format!("{base}/api/v1/ping"))
            .header(header::ORIGIN, "https://evil.com")
            .send()
            .await
            .unwrap();
        assert_eq!(ping_evil.status(), StatusCode::FORBIDDEN);

        // /api/v1/status 缺 Token 或错 Token 返回 401
        let st_no_tok = client
            .get(format!("{base}/api/v1/status"))
            .send()
            .await
            .unwrap();
        assert_eq!(st_no_tok.status(), StatusCode::UNAUTHORIZED);
        let st_bad_tok = client
            .get(format!("{base}/api/v1/status"))
            .header("X-MyFlash-Token", "wrong-token")
            .send()
            .await
            .unwrap();
        assert_eq!(st_bad_tok.status(), StatusCode::UNAUTHORIZED);

        // Authorization: Bearer 也可用
        let st_bearer = client
            .get(format!("{base}/api/v1/status"))
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(st_bearer.status(), StatusCode::OK);

        // 恶意 Origin 即使携带正确 Token 也返回 403
        let evil_post = client
            .post(format!("{base}/api/v1/tasks"))
            .header(header::ORIGIN, "https://evil.com")
            .header("X-MyFlash-Token", &token)
            .json(&serde_json::json!({ "url": format!("http://{up_addr}/secret.bin") }))
            .send()
            .await
            .unwrap();
        assert_eq!(evil_post.status(), StatusCode::FORBIDDEN);

        // 非法 scheme 返回 400
        let bad_scheme = client
            .post(format!("{base}/api/v1/tasks"))
            .header(header::ORIGIN, "chrome-extension://abc")
            .header("X-MyFlash-Token", &token)
            .json(&serde_json::json!({ "url": "file:///etc/passwd" }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_scheme.status(), StatusCode::BAD_REQUEST);

        // 默认 openDialog=true 触发回调
        let dlg_secret = "session=top_secret_dlg_111";
        let dlg_resp = client
            .post(format!("{base}/api/v1/tasks"))
            .header(header::ORIGIN, "chrome-extension://abc")
            .header("X-MyFlash-Token", &token)
            .json(&serde_json::json!({
                "url": format!("http://{up_addr}/secret.bin"),
                "cookie": dlg_secret,
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(dlg_resp.status(), StatusCode::OK);
        assert_eq!(dialogs.lock().unwrap().len(), 1);
        assert_eq!(
            dialogs.lock().unwrap()[0].cookie.as_deref(),
            Some(dlg_secret)
        );

        // openDialog=false 直接入队，Cookie 仅存内存不落 SQLite
        let dl_secret = "session=top_secret_dl_999";
        let direct_resp = client
            .post(format!("{base}/api/v1/tasks"))
            .header(header::ORIGIN, "chrome-extension://abc")
            .header("X-MyFlash-Token", &token)
            .json(&serde_json::json!({
                "url": format!("http://{up_addr}/secret.bin"),
                "cookie": dl_secret,
                "openDialog": false,
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(direct_resp.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_str(&direct_resp.text().await.unwrap()).unwrap();
        let task_id = body["task"]["id"].as_i64().unwrap();
        wait_for_status(&m, task_id, db::COMPLETED).await;

        assert!(
            seen_check.lock().unwrap().iter().any(|c| c == dl_secret),
            "upstream should receive in-memory Cookie header"
        );
        assert!(
            db_excludes_secrets(&db_path, dl_secret, dlg_secret),
            "cookie secrets must never be persisted in SQLite"
        );
        handle.stop().await;
    }

    fn db_excludes_secrets(db_path: &std::path::Path, dl_secret: &str, dlg_secret: &str) -> bool {
        let mut raw = std::fs::read(db_path).unwrap_or_default();
        let wal = db_path.with_extension("db-wal");
        if wal.exists() {
            raw.extend(std::fs::read(&wal).unwrap_or_default());
        }
        let haystack = String::from_utf8_lossy(&raw);
        !haystack.contains(dl_secret) && !haystack.contains(dlg_secret)
    }

    #[tokio::test]
    async fn bridge_regenerate_token_takes_effect_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let m = make_mgr(dir.path());
        let old_token = m.settings().unwrap().bridge_token;
        assert_eq!(old_token.len(), 32);

        let cb = Arc::new(|_: BridgeNewTaskEvent| {});
        let handle = BridgeHandle::start(0, m.clone(), cb).await.unwrap();
        let base = format!("http://127.0.0.1:{}", handle.port());
        let client = reqwest::Client::new();

        let r1 = client
            .get(format!("{base}/api/v1/status"))
            .header("X-MyFlash-Token", &old_token)
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status(), StatusCode::OK);

        let new_settings = m.regenerate_bridge_token().unwrap();
        let new_token = new_settings.bridge_token;
        assert_eq!(new_token.len(), 32);
        assert_ne!(new_token, old_token);

        let r_old = client
            .get(format!("{base}/api/v1/status"))
            .header("X-MyFlash-Token", &old_token)
            .send()
            .await
            .unwrap();
        assert_eq!(r_old.status(), StatusCode::UNAUTHORIZED);

        let r_new = client
            .get(format!("{base}/api/v1/status"))
            .header("X-MyFlash-Token", &new_token)
            .send()
            .await
            .unwrap();
        assert_eq!(r_new.status(), StatusCode::OK);

        handle.stop().await;
    }
}
