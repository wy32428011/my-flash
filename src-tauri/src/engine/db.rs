use std::path::Path;
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use super::download::Segment;
use super::error::{EngineError, Result};

pub const QUEUED: &str = "queued";
pub const DOWNLOADING: &str = "downloading";
pub const PAUSED: &str = "paused";
pub const COMPLETED: &str = "completed";
pub const ERROR: &str = "error";
/// BT 任务下载完成后继续上传。不占下载并发名额,重启后不恢复。
pub const SEEDING: &str = "seeding";

pub const KIND_HTTP: &str = "http";
pub const KIND_BT: &str = "bt";

/// 所有探测与下载默认走的本地代理。
pub const DEFAULT_PROXY: &str = "http://127.0.0.1:7890";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: i64,
    pub url: String,
    pub file_name: String,
    pub dir: String,
    pub size: Option<u64>,
    pub downloaded: u64,
    pub status: String,
    pub error: Option<String>,
    #[serde(skip)]
    pub etag: Option<String>,
    #[serde(skip)]
    pub accept_ranges: bool,
    pub connections: u32,
    #[serde(skip)]
    pub segments: Vec<Segment>,
    pub trashed: bool,
    pub created_at: i64,
    pub completed_at: Option<i64>,
    /// `http` / `bt`
    pub kind: String,
    pub info_hash: Option<String>,
    /// BT 已选中的文件索引
    #[serde(skip)]
    pub bt_files: Vec<usize>,
    pub uploaded: u64,
}

impl Task {
    pub fn is_bt(&self) -> bool {
        self.kind == KIND_BT
    }
}

pub struct NewBtTask {
    pub url: String,
    pub file_name: String,
    pub dir: String,
    pub size: u64,
    pub info_hash: String,
    pub torrent: Vec<u8>,
    pub bt_files: Vec<usize>,
}

pub struct NewTask {
    pub url: String,
    pub file_name: String,
    pub dir: String,
    pub size: Option<u64>,
    pub etag: Option<String>,
    pub accept_ranges: bool,
    pub connections: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub download_dir: String,
    pub max_concurrent: u32,
    pub connections: u32,
    /// KB/s,0 表示不限速
    pub speed_limit_kb: u64,
    pub proxy: String,
    pub clipboard_watch: bool,
    pub close_to_tray: bool,
    /// BT 任务完成后继续做种
    pub seed_after_complete: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            download_dir: String::new(),
            max_concurrent: 3,
            connections: 16,
            speed_limit_kb: 0,
            proxy: DEFAULT_PROXY.to_string(),
            clipboard_watch: true,
            close_to_tray: true,
            seed_after_complete: false,
        }
    }
}

impl Settings {
    pub fn normalized(mut self) -> Self {
        self.max_concurrent = self.max_concurrent.clamp(1, 10);
        self.connections = self.connections.clamp(1, 32);
        self
    }
}

pub struct Db {
    conn: Mutex<Connection>,
}

const COLS: &str = "id,url,file_name,dir,size,downloaded,status,error,etag,accept_ranges,connections,segments,trashed,created_at,completed_at,kind,info_hash,bt_files,uploaded";

fn row_to_task(r: &Row) -> rusqlite::Result<Task> {
    let segments: String = r.get(11)?;
    Ok(Task {
        id: r.get(0)?,
        url: r.get(1)?,
        file_name: r.get(2)?,
        dir: r.get(3)?,
        size: r.get::<_, Option<i64>>(4)?.map(|v| v as u64),
        downloaded: r.get::<_, i64>(5)? as u64,
        status: r.get(6)?,
        error: r.get(7)?,
        etag: r.get(8)?,
        accept_ranges: r.get::<_, i64>(9)? != 0,
        connections: r.get::<_, i64>(10)? as u32,
        segments: serde_json::from_str(&segments).unwrap_or_default(),
        trashed: r.get::<_, i64>(12)? != 0,
        created_at: r.get(13)?,
        completed_at: r.get(14)?,
        kind: r.get(15)?,
        info_hash: r.get(16)?,
        bt_files: serde_json::from_str(&r.get::<_, String>(17)?).unwrap_or_default(),
        uploaded: r.get::<_, i64>(18)?.max(0) as u64,
    })
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// 旧库升级:按 `PRAGMA table_info` 补齐缺失列。
fn migrate(conn: &Connection) -> Result<()> {
    let existing: Vec<String> = {
        let mut st = conn.prepare("PRAGMA table_info(tasks)")?;
        let rows = st.query_map([], |r| r.get::<_, String>(1))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    const ADD: [(&str, &str); 5] = [
        ("kind", "TEXT NOT NULL DEFAULT 'http'"),
        ("info_hash", "TEXT"),
        ("torrent", "BLOB"),
        ("bt_files", "TEXT NOT NULL DEFAULT '[]'"),
        ("uploaded", "INTEGER NOT NULL DEFAULT 0"),
    ];
    for (col, def) in ADD {
        if !existing.iter().any(|c| c.eq_ignore_ascii_case(col)) {
            conn.execute_batch(&format!("ALTER TABLE tasks ADD COLUMN {col} {def};"))?;
        }
    }
    Ok(())
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Self::init(Connection::open(path)?)
    }

    pub fn open_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS tasks(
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
             CREATE TABLE IF NOT EXISTS kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        migrate(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn c(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| EngineError::Other("数据库锁已损坏".into()))
    }

    pub fn insert(&self, t: &NewTask) -> Result<Task> {
        let id = {
            let c = self.c()?;
            c.execute(
                "INSERT INTO tasks(url,file_name,dir,size,status,etag,accept_ranges,connections,created_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    t.url,
                    t.file_name,
                    t.dir,
                    t.size.map(|v| v as i64),
                    QUEUED,
                    t.etag,
                    t.accept_ranges as i64,
                    t.connections as i64,
                    now()
                ],
            )?;
            c.last_insert_rowid()
        };
        self.get(id)?
            .ok_or_else(|| EngineError::Other("插入后读取任务失败".into()))
    }

    pub fn insert_bt(&self, t: &NewBtTask) -> Result<Task> {
        let files =
            serde_json::to_string(&t.bt_files).map_err(|e| EngineError::Other(e.to_string()))?;
        let id = {
            let c = self.c()?;
            c.execute(
                "INSERT INTO tasks(url,file_name,dir,size,status,accept_ranges,connections,created_at,kind,info_hash,torrent,bt_files)
                 VALUES(?1,?2,?3,?4,?5,0,1,?6,?7,?8,?9,?10)",
                params![
                    t.url,
                    t.file_name,
                    t.dir,
                    t.size as i64,
                    QUEUED,
                    now(),
                    KIND_BT,
                    t.info_hash,
                    t.torrent,
                    files
                ],
            )?;
            c.last_insert_rowid()
        };
        self.get(id)?
            .ok_or_else(|| EngineError::Other("插入后读取任务失败".into()))
    }

    /// BT 任务保存的种子字节。列表查询不读取该列,避免大量拷贝。
    pub fn torrent_bytes(&self, id: i64) -> Result<Option<Vec<u8>>> {
        let c = self.c()?;
        Ok(
            c.query_row("SELECT torrent FROM tasks WHERE id=?1", [id], |r| {
                r.get::<_, Option<Vec<u8>>>(0)
            })
            .optional()?
            .flatten(),
        )
    }

    /// 同一 info_hash 的任务(含回收站)。
    pub fn find_by_info_hash(&self, info_hash: &str) -> Result<Option<Task>> {
        let c = self.c()?;
        Ok(c.query_row(
            &format!("SELECT {COLS} FROM tasks WHERE info_hash=?1 COLLATE NOCASE LIMIT 1"),
            [info_hash],
            row_to_task,
        )
        .optional()?)
    }

    pub fn set_uploaded(&self, id: i64, uploaded: u64) -> Result<()> {
        self.c()?.execute(
            "UPDATE tasks SET uploaded=?2 WHERE id=?1",
            params![id, uploaded as i64],
        )?;
        Ok(())
    }

    /// BT 任务只记录已下载字节,没有分段信息。
    pub fn save_downloaded(&self, id: i64, downloaded: u64) -> Result<()> {
        self.c()?.execute(
            "UPDATE tasks SET downloaded=?2 WHERE id=?1",
            params![id, downloaded as i64],
        )?;
        Ok(())
    }

    pub fn get(&self, id: i64) -> Result<Option<Task>> {
        let c = self.c()?;
        Ok(c.query_row(
            &format!("SELECT {COLS} FROM tasks WHERE id=?1"),
            [id],
            row_to_task,
        )
        .optional()?)
    }

    pub fn list(&self) -> Result<Vec<Task>> {
        let c = self.c()?;
        let mut st = c.prepare(&format!("SELECT {COLS} FROM tasks ORDER BY id DESC"))?;
        let rows = st.query_map([], row_to_task)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 排队中且未进回收站的任务,按创建顺序。
    pub fn queued(&self) -> Result<Vec<Task>> {
        let c = self.c()?;
        let mut st = c.prepare(&format!(
            "SELECT {COLS} FROM tasks WHERE status=?1 AND trashed=0 ORDER BY id ASC"
        ))?;
        let rows = st.query_map([QUEUED], row_to_task)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn set_status(&self, id: i64, status: &str, error: Option<&str>) -> Result<()> {
        self.c()?.execute(
            "UPDATE tasks SET status=?2, error=?3 WHERE id=?1",
            params![id, status, error],
        )?;
        Ok(())
    }

    pub fn save_progress(&self, id: i64, downloaded: u64, segs: &[Segment]) -> Result<()> {
        let json = serde_json::to_string(segs).map_err(|e| EngineError::Other(e.to_string()))?;
        self.c()?.execute(
            "UPDATE tasks SET downloaded=?2, segments=?3 WHERE id=?1",
            params![id, downloaded as i64, json],
        )?;
        Ok(())
    }

    pub fn complete(&self, id: i64, total: u64) -> Result<()> {
        self.c()?.execute(
            "UPDATE tasks SET status=?2, error=NULL, size=?3, downloaded=?3, segments='[]', completed_at=?4 WHERE id=?1",
            params![id, COMPLETED, total as i64, now()],
        )?;
        Ok(())
    }

    /// 清空进度,重新开始下载。
    pub fn reset_progress(&self, id: i64) -> Result<()> {
        self.c()?.execute(
            "UPDATE tasks SET downloaded=0, segments='[]', completed_at=NULL WHERE id=?1",
            [id],
        )?;
        Ok(())
    }

    pub fn set_trashed(&self, id: i64, trashed: bool) -> Result<()> {
        self.c()?.execute(
            "UPDATE tasks SET trashed=?2 WHERE id=?1",
            params![id, trashed as i64],
        )?;
        Ok(())
    }

    pub fn set_file_name(&self, id: i64, name: &str) -> Result<()> {
        self.c()?.execute(
            "UPDATE tasks SET file_name=?2 WHERE id=?1",
            params![id, name],
        )?;
        Ok(())
    }

    /// 该目录下是否已有任务(含已完成、回收站)占用了此文件名。
    pub fn name_taken(&self, dir: &str, name: &str) -> Result<bool> {
        let c = self.c()?;
        let n: i64 = c.query_row(
            "SELECT COUNT(*) FROM tasks WHERE dir=?1 AND file_name=?2 COLLATE NOCASE",
            params![dir, name],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    pub fn delete(&self, id: i64) -> Result<()> {
        self.c()?.execute("DELETE FROM tasks WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn settings(&self) -> Result<Option<Settings>> {
        let c = self.c()?;
        let v: Option<String> = c
            .query_row("SELECT value FROM kv WHERE key='settings'", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(v.and_then(|s| serde_json::from_str::<Settings>(&s).ok()))
    }

    pub fn save_settings(&self, s: &Settings) -> Result<()> {
        let json = serde_json::to_string(s).map_err(|e| EngineError::Other(e.to_string()))?;
        self.c()?.execute(
            "INSERT INTO kv(key,value) VALUES('settings',?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [json],
        )?;
        Ok(())
    }
}
