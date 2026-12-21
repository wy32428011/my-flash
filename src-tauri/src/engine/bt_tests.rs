//! BT / magnet / thunder 相关测试。

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use sha2::{Digest, Sha256};

use super::db::{self, Db, NewBtTask, Settings};
use super::filename;
use super::links::{self, LinkKind};
use super::manager::{AddTorrentReq, Manager, NewItem};
use super::torrent::{self, Bt, BtConfig, TorrentSource};

const HASH_HEX: &str = "c12fe1c06bba254a9dc9f519b335aa7c1367a88a";

fn thunder(inner: &str) -> String {
    format!(
        "thunder://{}",
        base64::engine::general_purpose::STANDARD.encode(format!("AA{inner}ZZ"))
    )
}

// ---------- links ----------

#[test]
fn thunder_decodes_valid_link() {
    let t = thunder("http://example.com/a.zip");
    assert_eq!(
        links::decode_thunder(&t).unwrap(),
        "http://example.com/a.zip"
    );
    // 大小写不敏感的 scheme、尾部斜杠
    let upper = format!("{}/", t.replacen("thunder://", "THUNDER://", 1));
    assert_eq!(
        links::decode_thunder(&upper).unwrap(),
        "http://example.com/a.zip"
    );
    assert_eq!(
        links::normalize_link(&t).unwrap(),
        LinkKind::Http("http://example.com/a.zip".into())
    );
}

#[test]
fn thunder_rejects_bad_base64_and_missing_markers() {
    assert!(links::decode_thunder("thunder://@@@not-base64!!").is_err());
    let no_markers = format!(
        "thunder://{}",
        base64::engine::general_purpose::STANDARD.encode("http://example.com/a.zip")
    );
    assert!(links::decode_thunder(&no_markers).is_err());
    let only_aa = format!(
        "thunder://{}",
        base64::engine::general_purpose::STANDARD.encode("AAhttp://example.com/a.zip")
    );
    assert!(links::decode_thunder(&only_aa).is_err());
    assert!(links::decode_thunder(&thunder("")).is_err());
    assert!(links::decode_thunder("http://example.com").is_err());
}

#[test]
fn thunder_with_illegal_inner_scheme_is_rejected() {
    assert!(links::normalize_link(&thunder("file:///C:/Windows/win.ini")).is_err());
    assert!(links::normalize_link(&thunder("javascript:alert(1)")).is_err());
    let ftp = links::normalize_link(&thunder("ftp://example.com/a.zip"))
        .unwrap_err()
        .to_string();
    assert!(ftp.contains("FTP"), "{ftp}");
    // 不允许嵌套 thunder
    assert!(links::normalize_link(&thunder(&thunder("http://a.com/x"))).is_err());
}

#[test]
fn magnet_detection() {
    let hex = format!("magnet:?xt=urn:btih:{HASH_HEX}&dn=test");
    assert!(links::is_magnet(&hex));
    assert_eq!(links::magnet_info_hash(&hex).unwrap(), HASH_HEX);
    // 大写 hex 也规范化为小写
    let upper = format!("magnet:?xt=urn:btih:{}", HASH_HEX.to_uppercase());
    assert_eq!(links::magnet_info_hash(&upper).unwrap(), HASH_HEX);
    // 32 位 base32
    let b32 = "magnet:?xt=urn:btih:YEX6DQDLXISUVHOJ6UM3GNNKPQJWPKEK";
    assert_eq!(links::magnet_info_hash(b32).unwrap(), HASH_HEX);

    assert!(!links::is_magnet("magnet:?xt=urn:btih:1234"));
    assert!(!links::is_magnet("magnet:?dn=nohash"));
    assert!(!links::is_magnet("http://example.com/x.torrent"));
    assert!(links::normalize_link("magnet:?xt=urn:btih:zz").is_err());

    assert_eq!(
        links::normalize_link(&hex).unwrap(),
        LinkKind::Magnet(hex.clone())
    );
    assert_eq!(
        links::normalize_link(&thunder(&hex)).unwrap(),
        LinkKind::Magnet(hex.clone())
    );
    assert!(links::normalize_link("file:///etc/passwd").is_err());
}

#[test]
fn single_link_accepts_supported_kinds() {
    let m = format!("magnet:?xt=urn:btih:{HASH_HEX}");
    assert_eq!(links::single_link(&format!("  {m} ")), Some(m));
    assert!(links::single_link("https://a.com/b.zip").is_some());
    assert!(links::single_link(&thunder("http://a.com/b.zip")).is_some());
    assert!(links::single_link("hello world").is_none());
    assert!(links::single_link("file:///C:/x").is_none());
    assert!(links::single_link("https://a.com/1 https://a.com/2").is_none());
}

#[test]
fn magnet_from_encodes_name() {
    let m = links::magnet_from(HASH_HEX, "a b&c");
    assert_eq!(m, format!("magnet:?xt=urn:btih:{HASH_HEX}&dn=a%20b%26c"));
    assert_eq!(links::magnet_info_hash(&m).unwrap(), HASH_HEX);
}

// ---------- 种子解析 / 路径安全 ----------

fn bstr(b: &[u8]) -> Vec<u8> {
    let mut v = format!("{}:", b.len()).into_bytes();
    v.extend_from_slice(b);
    v
}

/// 手工构造多文件种子(只用于解析测试,内容不可下载)。
fn make_multi_torrent(name: &str, files: &[(&[&str], u64)]) -> Vec<u8> {
    let total: u64 = files.iter().map(|f| f.1).sum();
    let piece_len = 16384u64;
    let pieces = total.div_ceil(piece_len).max(1) as usize;
    let mut info = b"d".to_vec();
    info.extend(bstr(b"files"));
    info.push(b'l');
    for (path, len) in files {
        info.push(b'd');
        info.extend(bstr(b"length"));
        info.extend(format!("i{len}e").into_bytes());
        info.extend(bstr(b"path"));
        info.push(b'l');
        for c in *path {
            info.extend(bstr(c.as_bytes()));
        }
        info.push(b'e');
        info.push(b'e');
    }
    info.push(b'e');
    info.extend(bstr(b"name"));
    info.extend(bstr(name.as_bytes()));
    info.extend(bstr(b"piece length"));
    info.extend(format!("i{piece_len}e").into_bytes());
    info.extend(bstr(b"pieces"));
    info.extend(bstr(&vec![0u8; 20 * pieces]));
    info.push(b'e');
    let mut t = b"d".to_vec();
    t.extend(bstr(b"info"));
    t.extend(info);
    t.push(b'e');
    t
}

#[test]
fn component_safety_rules() {
    for ok in ["a.txt", "电影 1080p.mkv", ".hidden", "CONSOLE.txt", "a..b"] {
        assert!(torrent::component_safe(ok), "{ok}");
    }
    for bad in [
        "",
        ".",
        "..",
        "CON",
        "con.txt",
        "CON .txt",
        "Lpt1",
        "NUL.tar.gz",
        "COM¹",
        "COM².txt",
        "COM³",
        "LPT¹",
        "LPT².bin",
        "LPT³",
        "CONIN$",
        "CONOUT$",
        "conin$.txt",
        "a:b",
        "C:",
        "a?b",
        "a*b",
        "a<b",
        "a|b",
        "a\"b",
        "a/b",
        "a\\b",
        "trail.",
        "trail ",
        "ctl\u{1}",
    ] {
        assert!(!torrent::component_safe(bad), "{bad:?}");
    }
    for reserved in ["COM¹.txt", "LPT².bin", "CONIN$", "CONOUT$.log", "CON .txt"] {
        assert!(
            filename::sanitize(reserved).starts_with('_'),
            "sanitize({reserved:?}) = {:?}",
            filename::sanitize(reserved)
        );
    }
    let long = "x".repeat(256);
    assert!(!torrent::component_safe(&long));
}

#[test]
fn parse_marks_case_insensitive_duplicates_and_dir_clashes_unsafe() {
    let dup_bytes = make_multi_torrent(
        "dup",
        &[
            (&["d", "Movie.mkv"], 5),
            (&["d", "movie.mkv"], 5),
            (&["ok.txt"], 3),
        ],
    );
    let p = torrent::parse_torrent(&dup_bytes).unwrap();
    let safe: Vec<_> = p
        .info
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.safe))
        .collect();
    assert_eq!(
        safe,
        vec![
            ("d/Movie.mkv", false),
            ("d/movie.mkv", false),
            ("ok.txt", true),
        ]
    );
    assert!(p.has_unsafe());

    let clash_bytes = make_multi_torrent("clash", &[(&["A"], 4), (&["a", "b.txt"], 4)]);
    let p2 = torrent::parse_torrent(&clash_bytes).unwrap();
    assert!(p2.info.files.iter().all(|f| !f.safe));
    assert!(p2.has_unsafe());
}

#[test]
fn parse_marks_unsafe_files() {
    let bytes = make_multi_torrent(
        "pack",
        &[
            (&["ok.txt"], 3),
            (&["sub", "CON"], 2),
            (&["a:b.txt"], 2),
            (&["sub", "deep", "fine.bin"], 3),
        ],
    );
    let p = torrent::parse_torrent(&bytes).unwrap();
    assert!(p.multi);
    assert_eq!(p.info.name, "pack");
    assert_eq!(p.info.total_size, 10);
    assert_eq!(p.info.info_hash.len(), 40);
    let safe: Vec<_> = p
        .info
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.safe))
        .collect();
    assert_eq!(
        safe,
        vec![
            ("ok.txt", true),
            ("sub/CON", false),
            ("a:b.txt", false),
            ("sub/deep/fine.bin", true)
        ]
    );
    assert!(p.has_unsafe());
}

#[test]
fn parse_rejects_traversal_and_garbage() {
    // librqbit 自身也拒绝 `..`,这里确认我们不会把它当作正常种子
    let bytes = make_multi_torrent("pack", &[(&["..", "evil.txt"], 3)]);
    assert!(torrent::parse_torrent(&bytes).is_err());
    assert!(torrent::parse_torrent(b"not a torrent").is_err());
}

#[tokio::test]
async fn inspect_rejects_all_unsafe_and_add_rejects_any_unsafe() {
    let dir = tempfile::tempdir().unwrap();
    let all_bad = dir.path().join("bad.torrent");
    std::fs::write(
        &all_bad,
        make_multi_torrent("pack", &[(&["CON"], 3), (&["x?.txt"], 3)]),
    )
    .unwrap();
    let m = local_manager(dir.path(), &dir.path().join("dl"), vec![]);
    let err = m
        .inspect_torrent(TorrentSource::File {
            path: all_bad.to_string_lossy().into(),
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("不安全"), "{err}");

    let some_bad = dir.path().join("some.torrent");
    std::fs::write(
        &some_bad,
        make_multi_torrent("pack2", &[(&["ok.txt"], 3), (&["x?.txt"], 3)]),
    )
    .unwrap();
    let info = m
        .inspect_torrent(TorrentSource::File {
            path: some_bad.to_string_lossy().into(),
        })
        .await
        .unwrap();
    assert_eq!(info.files.iter().filter(|f| f.safe).count(), 1);
    let err = m
        .add_torrent(AddTorrentReq {
            info_hash: info.info_hash.clone(),
            dir: None,
            files: vec![info.files[0].index],
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("不安全"), "{err}");
}

#[tokio::test]
async fn torrent_file_source_is_restricted() {
    let dir = tempfile::tempdir().unwrap();
    let bt = Bt::new(BtConfig::local(dir.path()));
    let txt = dir.path().join("a.txt");
    std::fs::write(&txt, b"x").unwrap();
    assert!(bt
        .inspect(TorrentSource::File {
            path: txt.to_string_lossy().into()
        })
        .await
        .is_err());
    // 目录即使以 .torrent 结尾也拒绝
    let d = dir.path().join("d.torrent");
    std::fs::create_dir(&d).unwrap();
    assert!(bt
        .inspect(TorrentSource::File {
            path: d.to_string_lossy().into()
        })
        .await
        .is_err());
    // 超过 16 MiB
    let big = dir.path().join("big.torrent");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(torrent::MAX_TORRENT_FILE_BYTES + 1)
        .unwrap();
    let err = bt
        .inspect(TorrentSource::File {
            path: big.to_string_lossy().into(),
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("16 MiB"), "{err}");
    // 相对路径
    assert!(bt
        .inspect(TorrentSource::File {
            path: "x.torrent".into()
        })
        .await
        .is_err());
    // Windows 下拒绝 UNC / 网络 / 设备路径(在访问文件系统之前)
    #[cfg(windows)]
    for unc in [
        r"\\attacker-host\share\x.torrent",
        "//attacker-host/share/x.torrent",
        r"\\?\UNC\attacker-host\share\x.torrent",
        r"\\.\pipe\x.torrent",
    ] {
        assert!(!torrent::is_local_torrent_path(Path::new(unc)), "{unc}");
        assert!(!torrent::is_torrent_path(unc), "{unc}");
        assert!(
            bt.inspect(TorrentSource::File { path: unc.into() })
                .await
                .is_err(),
            "{unc}"
        );
    }
}

#[tokio::test]
async fn inspect_magnet_accepts_thunder_and_rejects_non_magnet() {
    let dir = tempfile::tempdir().unwrap();
    let bt = Bt::new(BtConfig::local(dir.path()));
    let tf = dir.path().join("ok.torrent");
    std::fs::write(&tf, make_multi_torrent("pack", &[(&["ok.txt"], 3)])).unwrap();
    let info = bt
        .inspect(TorrentSource::File {
            path: tf.to_string_lossy().into(),
        })
        .await
        .unwrap();
    let magnet = format!("magnet:?xt=urn:btih:{}", info.info_hash);
    let th = thunder(&magnet);
    let got = bt
        .inspect(TorrentSource::Magnet { uri: th.clone() })
        .await
        .unwrap();
    assert_eq!(got.info_hash, info.info_hash);
    // URL 百分号编码的 thunder:// 磁力链接
    let encoded_th = th
        .replace('=', "%3D")
        .replace('+', "%2B")
        .replace('/', "%2F");
    // 只替换 body 中的符号,保留 thunder:// 前缀
    let encoded_th = encoded_th.replacen("thunder:%2F%2F", "thunder://", 1);
    let got2 = bt
        .inspect(TorrentSource::Magnet { uri: encoded_th })
        .await
        .unwrap();
    assert_eq!(got2.info_hash, info.info_hash);
    // thunder 解出非磁力链接必须拒绝
    assert!(bt
        .inspect(TorrentSource::Magnet {
            uri: thunder("https://example.com/a.zip")
        })
        .await
        .is_err());
    assert!(bt
        .inspect(TorrentSource::Magnet {
            uri: "https://example.com/a.zip".into()
        })
        .await
        .is_err());
}

#[test]
fn torrent_source_and_req_deserialize() {
    let m: TorrentSource = serde_json::from_str(r#"{"type":"magnet","uri":"magnet:?x"}"#).unwrap();
    assert!(matches!(m, TorrentSource::Magnet { uri } if uri == "magnet:?x"));
    let f: TorrentSource =
        serde_json::from_str(r#"{"type":"file","path":"C:/a.torrent"}"#).unwrap();
    assert!(matches!(f, TorrentSource::File { path } if path == "C:/a.torrent"));
    let r: AddTorrentReq =
        serde_json::from_str(&format!(r#"{{"infoHash":"{HASH_HEX}","files":[1,2]}}"#)).unwrap();
    assert_eq!(r.files, vec![1, 2]);
    assert!(r.dir.is_none());
}

#[test]
fn socks_only_proxy_for_bt() {
    assert_eq!(
        torrent::socks_proxy("socks5://127.0.0.1:1080").as_deref(),
        Some("socks5://127.0.0.1:1080")
    );
    assert!(torrent::socks_proxy("SOCKS5H://h:1").is_some());
    assert!(torrent::socks_proxy("http://127.0.0.1:7890").is_none());
    assert!(torrent::socks_proxy("").is_none());
}

// ---------- DB ----------

#[test]
fn db_migrates_old_schema() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(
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
             CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO tasks(url,file_name,dir,size,status,created_at)
               VALUES('http://a/x.bin','x.bin','C:/d',10,'completed',1);
             INSERT INTO kv(key,value) VALUES('settings','{\"downloadDir\":\"C:/d\",\"maxConcurrent\":2}');",
        )
        .unwrap();
    }
    let db = Db::open(&path).unwrap();
    let list = db.list().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].kind, db::KIND_HTTP);
    assert_eq!(list[0].info_hash, None);
    assert_eq!(list[0].uploaded, 0);
    assert!(!list[0].is_bt());
    // 旧设置缺少 seedAfterComplete 时取默认值
    let s = db.settings().unwrap().unwrap();
    assert_eq!(s.max_concurrent, 2);
    assert!(!s.seed_after_complete);

    let bt = db
        .insert_bt(&NewBtTask {
            url: format!("magnet:?xt=urn:btih:{HASH_HEX}"),
            file_name: "pack".into(),
            dir: "C:/d".into(),
            size: 5,
            info_hash: HASH_HEX.into(),
            torrent: vec![1, 2, 3],
            bt_files: vec![0, 2],
        })
        .unwrap();
    assert!(bt.is_bt());
    assert_eq!(bt.bt_files, vec![0, 2]);
    assert_eq!(db.torrent_bytes(bt.id).unwrap(), Some(vec![1, 2, 3]));
    assert_eq!(db.torrent_bytes(list[0].id).unwrap(), None);
    assert!(db
        .find_by_info_hash(&HASH_HEX.to_uppercase())
        .unwrap()
        .is_some());
    db.set_uploaded(bt.id, 42).unwrap();
    assert_eq!(db.get(bt.id).unwrap().unwrap().uploaded, 42);
    drop(db);
    // 再次打开(列已存在)不报错
    let db = Db::open(&path).unwrap();
    assert_eq!(db.list().unwrap().len(), 2);
}

#[test]
fn task_serializes_bt_fields() {
    let db = Db::open_memory().unwrap();
    let t = db
        .insert_bt(&NewBtTask {
            url: "magnet:?xt=urn:btih:x".into(),
            file_name: "pack".into(),
            dir: "C:/d".into(),
            size: 5,
            info_hash: HASH_HEX.into(),
            torrent: vec![9; 10],
            bt_files: vec![1],
        })
        .unwrap();
    let v = serde_json::to_value(&t).unwrap();
    assert_eq!(v["kind"], "bt");
    assert_eq!(v["infoHash"], HASH_HEX);
    assert_eq!(v["uploaded"], 0);
    assert!(v.get("torrent").is_none());
    assert!(v.get("btFiles").is_none());
    let s = serde_json::to_value(Settings::default()).unwrap();
    assert_eq!(s["seedAfterComplete"], false);
}

#[tokio::test]
async fn restore_turns_seeding_into_completed() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Db::open_memory().unwrap());
    let t = db
        .insert_bt(&NewBtTask {
            url: "magnet:?xt=urn:btih:x".into(),
            file_name: "pack".into(),
            dir: dir.path().to_string_lossy().into(),
            size: 5,
            info_hash: HASH_HEX.into(),
            torrent: vec![],
            bt_files: vec![],
        })
        .unwrap();
    db.set_status(t.id, db::SEEDING, None).unwrap();
    let m = Manager::with_bt_config(
        db.clone(),
        Arc::new(|_| {}),
        dir.path().to_str().unwrap(),
        BtConfig::local(dir.path()),
    )
    .unwrap();
    m.restore().unwrap();
    assert_eq!(m.task(t.id).unwrap().unwrap().status, db::COMPLETED);
    // BT 任务不能重命名
    assert!(m.rename(t.id, "other").await.is_err());
}

#[tokio::test]
async fn add_tasks_rejects_magnet() {
    let dir = tempfile::tempdir().unwrap();
    let m = local_manager(dir.path(), dir.path(), vec![]);
    let magnet = format!("magnet:?xt=urn:btih:{HASH_HEX}");
    for url in [magnet.clone(), thunder(&magnet)] {
        let r = m
            .add(vec![NewItem {
                url,
                dir: None,
                file_name: None,
                connections: None,
                headers: None,
                expected_sha256: None,
            }])
            .await;
        assert_eq!(r[0].error.as_deref(), Some("磁力链接请通过 BT 解析添加"));
    }
    let r = m.add_torrent(AddTorrentReq {
        info_hash: HASH_HEX.into(),
        dir: None,
        files: vec![],
    });
    let err = r.await.unwrap_err().to_string();
    assert!(err.contains("请重新解析种子"), "{err}");
}

// ---------- 本机两会话:做种 → 下载 ----------

fn make_data(n: usize, seed: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761).max(1);
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x & 0xff) as u8
        })
        .collect()
}

fn sha_file(p: &Path) -> Vec<u8> {
    Sha256::digest(std::fs::read(p).unwrap()).to_vec()
}

fn local_manager(data: &Path, dl: &Path, peers: Vec<SocketAddr>) -> Arc<Manager> {
    let cfg = BtConfig {
        initial_peers: peers,
        ..BtConfig::local(&data.join("leech-data"))
    };
    let m = Manager::with_bt_config(
        Arc::new(Db::open_memory().unwrap()),
        Arc::new(|_| {}),
        dl.to_str().unwrap(),
        cfg,
    )
    .unwrap();
    let mut s = m.settings().unwrap();
    s.proxy = String::new();
    m.update_settings(s).unwrap();
    m
}

struct Seeder {
    bt: Bt,
    torrent_path: PathBuf,
    addr: SocketAddr,
}

/// 为 `content`(文件或目录)生成种子,并用独立会话做种。
async fn start_seeder(root: &Path, content: &Path) -> Seeder {
    let spawner = librqbit::spawn_utils::BlockingSpawner::new(4);
    let created = librqbit::create_torrent(
        content,
        librqbit::CreateTorrentOptions {
            name: None,
            trackers: vec![],
            piece_length: Some(64 * 1024),
        },
        &spawner,
    )
    .await
    .unwrap();
    let bytes = created.as_bytes().unwrap().to_vec();
    let torrent_path = root.join("t.torrent");
    std::fs::write(&torrent_path, &bytes).unwrap();
    let parsed = torrent::parse_torrent(&bytes).unwrap();
    let all: Vec<usize> = parsed.info.files.iter().map(|f| f.index).collect();

    let bt = Bt::new(BtConfig::local(&root.join("seed-data")));
    let h = bt.start(bytes, &created.output_folder, all).await.unwrap();
    for _ in 0..200 {
        if torrent::stats(&h).finished {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(torrent::stats(&h).finished, "做种端校验未完成");
    let port = bt.listen_addr().await.unwrap().unwrap().port();
    Seeder {
        bt,
        torrent_path,
        addr: SocketAddr::from(([127, 0, 0, 1], port)),
    }
}

async fn wait_status(m: &Arc<Manager>, id: i64, want: &str) -> db::Task {
    for _ in 0..1200 {
        let t = m.task(id).unwrap().unwrap();
        if t.status == want {
            return t;
        }
        assert_ne!(t.status, db::ERROR, "任务出错: {:?}", t.error);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("任务 {id} 未在时限内进入 {want}: {:?}", m.task(id).unwrap());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_seed_to_leech_multi_file() {
    let root = tempfile::tempdir().unwrap();
    let pack = root.path().join("src").join("pack");
    std::fs::create_dir_all(pack.join("sub")).unwrap();
    std::fs::write(pack.join("a.bin"), make_data(700 * 1024, 1)).unwrap();
    std::fs::write(pack.join("sub").join("b.bin"), make_data(300 * 1024 + 7, 2)).unwrap();
    let seeder = start_seeder(root.path(), &pack).await;

    let dl = root.path().join("dl");
    let m = local_manager(root.path(), &dl, vec![seeder.addr]);
    let info = m
        .inspect_torrent(TorrentSource::File {
            path: seeder.torrent_path.to_string_lossy().into(),
        })
        .await
        .unwrap();
    assert_eq!(info.name, "pack");
    assert_eq!(info.files.len(), 2);
    assert!(info.files.iter().all(|f| f.safe));
    assert_eq!(info.total_size, 700 * 1024 + 300 * 1024 + 7);

    let task = m
        .add_torrent(AddTorrentReq {
            info_hash: info.info_hash.clone(),
            dir: Some(dl.to_string_lossy().into()),
            files: vec![],
        })
        .await
        .unwrap();
    assert_eq!(task.kind, db::KIND_BT);
    assert_eq!(task.file_name, "pack");
    assert_eq!(task.info_hash.as_deref(), Some(info.info_hash.as_str()));
    assert!(task.url.starts_with("magnet:?xt=urn:btih:"));

    let done = wait_status(&m, task.id, db::COMPLETED).await;
    assert_eq!(done.downloaded, info.total_size);
    assert_eq!(
        sha_file(&dl.join("pack").join("a.bin")),
        sha_file(&pack.join("a.bin"))
    );
    assert_eq!(
        sha_file(&dl.join("pack").join("sub").join("b.bin")),
        sha_file(&pack.join("sub").join("b.bin"))
    );

    // 同一种子不能重复添加
    let dup = m
        .add_torrent(AddTorrentReq {
            info_hash: info.info_hash.clone(),
            dir: None,
            files: vec![],
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(dup.contains("已在任务列表中"), "{dup}");

    // 用户目录里与种子无关的文件不得被删除
    std::fs::write(dl.join("keep.txt"), b"keep").unwrap();
    m.remove(task.id, true).await.unwrap();
    m.remove(task.id, true).await.unwrap();
    assert!(m.task(task.id).unwrap().is_none());
    assert!(!dl.join("pack").exists());
    assert!(dl.join("keep.txt").exists());

    m.shutdown().await;
    seeder.bt.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_seed_to_leech_single_file_then_seed() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    let file = src.join("movie.bin");
    std::fs::write(&file, make_data(512 * 1024 + 3, 3)).unwrap();
    let seeder = start_seeder(root.path(), &file).await;

    let dl = root.path().join("dl");
    std::fs::create_dir_all(&dl).unwrap();
    // 目录里已有同名文件:BT 任务应放入子目录,不得覆盖它
    std::fs::write(dl.join("movie.bin"), b"user file").unwrap();

    let m = local_manager(root.path(), &dl, vec![seeder.addr]);
    let mut s = m.settings().unwrap();
    s.seed_after_complete = true;
    s.max_concurrent = 1;
    m.update_settings(s).unwrap();

    let info = m
        .inspect_torrent(TorrentSource::File {
            path: seeder.torrent_path.to_string_lossy().into(),
        })
        .await
        .unwrap();
    assert_eq!(info.files.len(), 1);
    let task = m
        .add_torrent(AddTorrentReq {
            info_hash: info.info_hash.clone(),
            dir: None,
            files: vec![0],
        })
        .await
        .unwrap();
    assert_eq!(task.file_name, "movie");

    let seeding = wait_status(&m, task.id, db::SEEDING).await;
    assert_eq!(seeding.downloaded, info.total_size);
    assert!(seeding.completed_at.is_some());
    assert_eq!(
        sha_file(&dl.join("movie").join("movie.bin")),
        sha_file(&file)
    );
    assert_eq!(std::fs::read(dl.join("movie.bin")).unwrap(), b"user file");

    // 暂停即停止做种,转为已完成
    m.pause(task.id).unwrap();
    wait_status(&m, task.id, db::COMPLETED).await;

    // 删除文件:只删任务自身的文件
    m.remove(task.id, false).await.unwrap();
    m.remove(task.id, true).await.unwrap();
    assert!(!dl.join("movie").exists());
    assert_eq!(std::fs::read(dl.join("movie.bin")).unwrap(), b"user file");

    m.shutdown().await;
    seeder.bt.stop().await;
}
