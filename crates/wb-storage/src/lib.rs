use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid credential")]
    InvalidCredential,
    #[error("writer stopped")]
    WriterStopped,
}
pub type Result<T> = std::result::Result<T, StorageError>;

pub trait Repository: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>>;
    fn put(&self, key: &str, value: &[u8]) -> Result<u64>;
    fn delete(&self, key: &str) -> Result<()>;
    fn revision(&self) -> Result<u64>;
}

struct WriteJob {
    ops: Vec<(String, Option<Vec<u8>>)>,
    reply: mpsc::Sender<Result<u64>>,
}
pub struct SqliteWalStore {
    path: PathBuf,
    reader: Mutex<Connection>,
    write_lock: Arc<Mutex<()>>,
    writer: mpsc::SyncSender<WriteJob>,
    revision: Arc<AtomicU64>,
}

const WRITE_QUEUE_CAPACITY: usize = 64;
const MAX_RETAINED_LOG_ROWS: i64 = 1000;
const MAX_RETAINED_LOG_BYTES: i64 = 16 * 1024 * 1024;

fn invalid_data(message: impl Into<String>) -> StorageError {
    StorageError::Io(io::Error::new(io::ErrorKind::InvalidData, message.into()))
}

impl SqliteWalStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let conn = Connection::open(&path)?;
        configure(&conn)?;
        conn.query_row::<String, _, _>("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [
                path.clone(),
                PathBuf::from(format!("{}-wal", path.display())),
                PathBuf::from(format!("{}-shm", path.display())),
            ] {
                if p.exists() {
                    let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
                }
            }
        }
        create_schema(&conn)?;
        let rev: u64 =
            conn.query_row("SELECT COALESCE(MAX(revision),0) FROM revisions", [], |r| {
                r.get::<_, i64>(0)
            })? as u64;
        let (tx, rx) = mpsc::sync_channel::<WriteJob>(WRITE_QUEUE_CAPACITY);
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<()>>(1);
        let thread_path = path.clone();
        let write_lock = Arc::new(Mutex::new(()));
        let rev_atomic = Arc::new(AtomicU64::new(rev));
        let thread_write_lock = write_lock.clone();
        let thread_rev = rev_atomic.clone();
        std::thread::Builder::new()
            .name("wb-sqlite-writer".into())
            .spawn(move || {
                let conn = match Connection::open(thread_path).and_then(|c| {
                    configure(&c)?;
                    Ok(c)
                }) {
                    Ok(c) => {
                        let _ = init_tx.send(Ok(()));
                        c
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(StorageError::Sqlite(e)));
                        return;
                    }
                };
                for job in rx {
                    let result = (|| {
                        let _wguard = thread_write_lock.lock().unwrap_or_else(|e| e.into_inner());
                        conn.execute_batch("BEGIN IMMEDIATE;")?;
                        let step = (|| -> Result<u64> {
                            let next: i64 = conn.query_row(
                                "SELECT COALESCE(MAX(revision),0)+1 FROM revisions",
                                [],
                                |r| r.get(0),
                            )?;
                            for (key, value) in job.ops {
                                match value {
                                    Some(v) => {
                                        conn.execute(
                                            "INSERT INTO kv(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                                            params![key, v],
                                        )?;
                                    }
                                    None => {
                                        conn.execute("DELETE FROM kv WHERE key=?1", params![key])?;
                                    }
                                }
                            }
                            conn.execute(
                                "INSERT INTO revisions(revision,created_at) VALUES(?1,?2)",
                                params![next, Utc::now().timestamp()],
                            )?;
                            conn.execute_batch("COMMIT;")?;
                            let next_u = next as u64;
                            thread_rev.fetch_max(next_u, Ordering::SeqCst);
                            Ok(next_u)
                        })();
                        if step.is_err() {
                            let _ = conn.execute_batch("ROLLBACK;");
                        }
                        step
                    })();
                    let _ = job.reply.send(result);
                }
            })
            .map_err(|_| StorageError::WriterStopped)?;
        init_rx.recv().map_err(|_| StorageError::WriterStopped)??;
        Ok(Self {
            path,
            reader: Mutex::new(conn),
            write_lock,
            writer: tx,
            revision: rev_atomic,
        })
    }
    /// Return a value only when its serialized size is within `max_len`.
    /// Oversized BLOBs are rejected by SQLite before materializing their bytes.
    pub fn get_bounded(&self, key: &str, max_len: usize) -> Result<Option<Vec<u8>>> {
        let c = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        let max_len = i64::try_from(max_len).unwrap_or(i64::MAX);
        let row: Option<Option<Vec<u8>>> = c
            .query_row(
                "SELECT CASE WHEN length(value) <= ?2 THEN value ELSE NULL END
                 FROM kv WHERE key = ?1",
                params![key, max_len],
                |r| r.get(0),
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some(Some(bytes)) => Ok(Some(bytes)),
            Some(None) => Err(invalid_data(format!(
                "stored value for {key} exceeds {max_len} bytes"
            ))),
        }
    }

    /// Return the byte length of a stored value without loading its contents.
    pub fn value_len(&self, key: &str) -> Result<Option<usize>> {
        let c = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        let len: Option<i64> = c
            .query_row(
                "SELECT length(value) FROM kv WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        len.map(|n| {
            usize::try_from(n).map_err(|_| invalid_data(format!("invalid value length for {key}")))
        })
        .transpose()
    }

    /// Stream a value through a bounded 64 KiB reader while retaining a stable
    /// SQLite snapshot. The callback receives the exact BLOB length so callers
    /// can choose whether small values also need a cache copy.
    pub fn read_value_with<T, F>(&self, key: &str, max_len: usize, parse: F) -> Result<Option<T>>
    where
        F: FnOnce(&mut dyn Read, usize) -> Result<T>,
    {
        let conn = Connection::open(&self.path)?;
        configure(&conn)?;
        conn.execute_batch("BEGIN DEFERRED;")?;
        let result = (|| -> Result<Option<T>> {
            let row: Option<(i64, i64)> = conn
                .query_row(
                    "SELECT rowid, length(value) FROM kv WHERE key = ?1",
                    params![key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((rowid, raw_len)) = row else {
                return Ok(None);
            };
            let len = usize::try_from(raw_len)
                .map_err(|_| invalid_data(format!("invalid value length for {key}")))?;
            if len > max_len {
                return Err(invalid_data(format!(
                    "stored value for {key} exceeds {max_len} bytes"
                )));
            }
            let blob = conn.blob_open(rusqlite::MAIN_DB, "kv", "value", rowid, true)?;
            let mut reader = BufReader::with_capacity(64 * 1024, blob);
            parse(&mut reader, len).map(Some)
        })();
        let _ = conn.execute_batch("ROLLBACK;");
        result
    }
    /// 分页读取区间 (after, end) 内各记录的最后 64 字节。仅用于 BLOB 尾部元数据。
    /// 采用主键游标，前一页的过期记录被删除也不会使下一页漏项。
    pub fn value_tails_page(&self, after: &str, end: &str) -> Result<Vec<(String, Vec<u8>)>> {
        let c = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        c.execute_batch("BEGIN DEFERRED;")?;
        let res = (|| -> Result<Vec<(String, Vec<u8>)>> {
            let rows = {
                let mut stmt = c.prepare(
                    "SELECT key, rowid, length(value) FROM kv
                     WHERE key > ?1 AND key < ?2 ORDER BY key LIMIT 128",
                )?;
                let rows = stmt.query_map(params![after, end], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            let mut out = Vec::with_capacity(rows.len());
            for (key, rowid, len) in rows {
                let take = len.clamp(0, 64) as usize;
                let mut tail = vec![0u8; take];
                if take > 0 {
                    let blob = c.blob_open(rusqlite::MAIN_DB, "kv", "value", rowid, true)?;
                    blob.read_at_exact(&mut tail, len as usize - take)?;
                }
                out.push((key, tail));
            }
            Ok(out)
        })();
        let _ = c.execute_batch("ROLLBACK;");
        res
    }
    /// 已序列化的大快照直接移交写线程，避免排队时复制整个 BLOB。
    pub fn put_owned(&self, key: &str, value: Vec<u8>) -> Result<u64> {
        self.put_batch_owned(vec![(key.into(), value)])
    }
    /// 原子批量写入多个 KV 键（单一 SQLite 事务、仅递增一次 revision）。
    pub fn put_batch_owned(&self, items: Vec<(String, Vec<u8>)>) -> Result<u64> {
        if items.is_empty() {
            return Ok(self.revision.load(Ordering::SeqCst));
        }
        let ops = items.into_iter().map(|(k, v)| (k, Some(v))).collect();
        let (tx, rx) = mpsc::channel();
        self.writer
            .send(WriteJob { ops, reply: tx })
            .map_err(|_| StorageError::WriterStopped)?;
        let rev = rx.recv().map_err(|_| StorageError::WriterStopped)??;
        self.revision.fetch_max(rev, Ordering::SeqCst);
        Ok(rev)
    }
    /// 非阻塞温和 WAL 检查点（不阻塞并发读写）。
    pub fn checkpoint_passive(&self) -> Result<()> {
        let c = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        c.execute_batch("PRAGMA wal_checkpoint(PASSIVE);")?;
        Ok(())
    }
    pub fn append_retained_record(&self, table: &str, created_at: i64, bytes: &[u8]) -> Result<()> {
        let column = match table {
            "usage_buckets" => "last_seen",
            "ops_logs"
            | "req_error_logs"
            | "maintenance_status"
            | "daily_history"
            | "maintenance_cooldown" => "created_at",
            _ => return Err(StorageError::InvalidCredential),
        };
        let _wguard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let conn = Connection::open(&self.path)?;
        configure(&conn)?;
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let step = (|| -> Result<()> {
            conn.execute(
                &format!("INSERT INTO {table}({column},bytes) VALUES(?1,?2)"),
                params![created_at, bytes],
            )?;
            if matches!(table, "ops_logs" | "req_error_logs") {
                let mut report = RetentionReport::default();
                trim_logs(&conn, &mut report)?;
            }
            conn.execute_batch("COMMIT;")?;
            Ok(())
        })();
        if step.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        }
        step
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn tables() -> &'static [&'static str] {
        &[
            "pool_state",
            "daily_plan",
            "scheduler_state",
            "maintenance_cooldown",
            "maintenance_status",
            "daily_history",
            "session_bindings",
            "usage_buckets",
            "ops_logs",
            "req_error_logs",
            "model_policy",
            "egress_state",
            "deletion_journal",
            "deletion_blacklist",
            "mobile_devices",
            "revisions",
            "credit_daily_snapshots",
        ]
    }
    pub fn retain(&self, now: DateTime<Utc>) -> Result<RetentionReport> {
        self.retain_with_window(now, 24)
    }
    pub fn retain_with_window(
        &self,
        now: DateTime<Utc>,
        log_retention_hours: i64,
    ) -> Result<RetentionReport> {
        let _wguard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let conn = Connection::open(&self.path)?;
        configure(&conn)?;
        let log_hours = log_retention_hours.clamp(24, 168);
        let cut24 = (now - Duration::hours(24)).timestamp();
        let cut_logs = (now - Duration::hours(log_hours)).timestamp();
        let cut48 = (now - Duration::hours(48)).timestamp();
        let cut3 = (now - Duration::days(3)).timestamp();
        let cut14 = (now - Duration::days(14)).timestamp();
        let mut r = RetentionReport::default();
        conn.execute_batch("BEGIN IMMEDIATE;")?;
        let step = (|| -> Result<()> {
            r.usage_deleted = conn.execute(
                "DELETE FROM usage_buckets WHERE last_seen < ?1",
                params![cut24],
            )?;
            r.ops_deleted = conn.execute(
                "DELETE FROM ops_logs WHERE created_at < ?1",
                params![cut_logs],
            )?;
            r.req_deleted = conn.execute(
                "DELETE FROM req_error_logs WHERE created_at < ?1",
                params![cut_logs],
            )?;
            r.maintenance_deleted = conn.execute(
                "DELETE FROM maintenance_status WHERE created_at < ?1",
                params![cut48],
            )?;
            r.daily_history_deleted = conn.execute(
                "DELETE FROM daily_history WHERE created_at < ?1",
                params![cut3],
            )?;
            r.cooldown_deleted = conn.execute(
                "DELETE FROM maintenance_cooldown WHERE created_at < ?1",
                params![cut14],
            )?;
            trim_logs(&conn, &mut r)?;
            // 仅保留最新 1 行 revision，防止 revisions 表无限增长且保证 MAX(revision) 单调递增
            let _ = conn.execute(
                "DELETE FROM revisions WHERE revision < COALESCE((SELECT MAX(revision) FROM revisions), 0)",
                [],
            );
            conn.execute_batch("COMMIT;")?;
            Ok(())
        })();
        if step.is_err() {
            let _ = conn.execute_batch("ROLLBACK;");
        }
        step?;
        Ok(r)
    }
    /// 磁盘低余量触发日志裁剪后，执行 WAL 检查点与 VACUUM 以实际回收磁盘空间。
    pub fn compact(&self) -> Result<()> {
        let _wguard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let _rguard = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        let conn = Connection::open(&self.path)?;
        configure(&conn)?;
        let (busy, _log, _checkpointed): (i64, i64, i64) =
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        if busy != 0 {
            return Err(StorageError::Io(io::Error::new(
                io::ErrorKind::WouldBlock,
                "sqlite wal_checkpoint(TRUNCATE) busy",
            )));
        }
        conn.execute_batch("VACUUM;")?;
        Ok(())
    }
}
fn configure(c: &Connection) -> rusqlite::Result<()> {
    c.execute_batch(
        "PRAGMA busy_timeout=5000; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA cache_size=-2000; PRAGMA temp_store=MEMORY; PRAGMA journal_size_limit=4194304;",
    )
}
fn create_schema(c: &Connection) -> rusqlite::Result<()> {
    for table in SqliteWalStore::tables() {
        let sql=match *table{"revisions"=>"CREATE TABLE IF NOT EXISTS revisions(revision INTEGER PRIMARY KEY, created_at INTEGER NOT NULL)".to_owned(),"credit_daily_snapshots"=>"CREATE TABLE IF NOT EXISTS credit_daily_snapshots(uid TEXT NOT NULL, day TEXT NOT NULL, credits INTEGER NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY(uid,day))".to_owned(), "usage_buckets"=>"CREATE TABLE IF NOT EXISTS usage_buckets(id INTEGER PRIMARY KEY, last_seen INTEGER NOT NULL, bytes BLOB NOT NULL)".to_owned(), "ops_logs"=>"CREATE TABLE IF NOT EXISTS ops_logs(id INTEGER PRIMARY KEY, created_at INTEGER NOT NULL, bytes BLOB NOT NULL)".to_owned(), "req_error_logs"=>"CREATE TABLE IF NOT EXISTS req_error_logs(id INTEGER PRIMARY KEY, created_at INTEGER NOT NULL, bytes BLOB NOT NULL)".to_owned(), "maintenance_status"=>"CREATE TABLE IF NOT EXISTS maintenance_status(id INTEGER PRIMARY KEY, created_at INTEGER NOT NULL, bytes BLOB NOT NULL)".to_owned(), "daily_history"=>"CREATE TABLE IF NOT EXISTS daily_history(id INTEGER PRIMARY KEY, created_at INTEGER NOT NULL, bytes BLOB NOT NULL)".to_owned(), "maintenance_cooldown"=>"CREATE TABLE IF NOT EXISTS maintenance_cooldown(id INTEGER PRIMARY KEY, created_at INTEGER NOT NULL, bytes BLOB NOT NULL)".to_owned(), _=>format!("CREATE TABLE IF NOT EXISTS {table}(id INTEGER PRIMARY KEY, bytes BLOB NOT NULL)")};
        c.execute(&sql, [])?;
    }
    c.execute(
        "CREATE TABLE IF NOT EXISTS kv(key TEXT PRIMARY KEY,value BLOB NOT NULL)",
        [],
    )?;
    Ok(())
}
fn trim_logs(c: &Connection, r: &mut RetentionReport) -> rusqlite::Result<()> {
    for table in ["ops_logs", "req_error_logs"] {
        loop {
            let (n, bytes): (i64, i64) = c.query_row(
                &format!("SELECT COUNT(*),COALESCE(SUM(length(bytes)),0) FROM {table}"),
                [],
                |x| Ok((x.get(0)?, x.get(1)?)),
            )?;
            if n <= MAX_RETAINED_LOG_ROWS && bytes <= MAX_RETAINED_LOG_BYTES {
                break;
            }
            // Delete every prefix row whose remaining suffix still violates either cap.
            // One window scan avoids O(n^2) repeated COUNT/SUM passes on a large backlog.
            let sql = format!(
                "DELETE FROM {table} WHERE id IN (
                    SELECT id FROM (
                        SELECT id,
                            COUNT(*) OVER (
                                ORDER BY created_at ASC, id ASC
                                ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING
                            ) AS remaining_count,
                            COALESCE(SUM(length(bytes)) OVER (
                                ORDER BY created_at ASC, id ASC
                                ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING
                            ), 0) AS remaining_bytes
                        FROM {table}
                    )
                    WHERE remaining_count > ?1 OR remaining_bytes > ?2
                )"
            );
            let deleted =
                c.execute(&sql, params![MAX_RETAINED_LOG_ROWS, MAX_RETAINED_LOG_BYTES])?;
            r.hard_cap_deleted += deleted;
            if deleted == 0 {
                break;
            }
        }
    }
    Ok(())
}
impl Repository for SqliteWalStore {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let c = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        Ok(
            c.query_row("SELECT value FROM kv WHERE key=?1", params![key], |r| {
                r.get(0)
            })
            .optional()?,
        )
    }
    fn put(&self, key: &str, value: &[u8]) -> Result<u64> {
        self.put_owned(key, value.to_vec())
    }
    fn delete(&self, key: &str) -> Result<()> {
        let (tx, rx) = mpsc::channel();
        self.writer
            .send(WriteJob {
                ops: vec![(key.into(), None)],
                reply: tx,
            })
            .map_err(|_| StorageError::WriterStopped)?;
        let rev = rx.recv().map_err(|_| StorageError::WriterStopped)??;
        self.revision.fetch_max(rev, Ordering::SeqCst);
        Ok(())
    }
    fn revision(&self) -> Result<u64> {
        Ok(self.revision.load(Ordering::SeqCst))
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionReport {
    pub usage_deleted: usize,
    pub ops_deleted: usize,
    pub req_deleted: usize,
    pub maintenance_deleted: usize,
    pub daily_history_deleted: usize,
    pub cooldown_deleted: usize,
    pub hard_cap_deleted: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Credential {
    pub uid: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_profile: Option<wb_domain::account::DeviceProfile>,
}
impl Credential {
    fn validate(&self) -> bool {
        wb_domain::account::validate_uid(&self.uid).is_ok() && !self.access_token.is_empty()
    }
}
pub struct CredentialFileStore {
    root: PathBuf,
    io_lock: Mutex<()>,
    cache: RwLock<HashMap<String, Credential>>,
}
impl CredentialFileStore {
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        let auths = root.join("auths");
        let deleted = root.join("deleted-accounts");
        fs::create_dir_all(&auths)?;
        fs::create_dir_all(&deleted)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&root, fs::Permissions::from_mode(0o700));
            let _ = fs::set_permissions(&auths, fs::Permissions::from_mode(0o700));
            let _ = fs::set_permissions(&deleted, fs::Permissions::from_mode(0o700));
        }
        Ok(Self {
            root,
            io_lock: Mutex::new(()),
            cache: RwLock::new(HashMap::new()),
        })
    }
    pub fn invalidate(&self, uid: &str) {
        self.cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(uid);
    }
    fn checked_path(&self, uid: &str) -> Result<PathBuf> {
        wb_domain::account::validate_uid(uid).map_err(|_| StorageError::InvalidCredential)?;
        Ok(self
            .root
            .join("auths")
            .join(format!("workbuddy-{uid}.json")))
    }
    fn create_secret_file(path: &Path) -> io::Result<fs::File> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(path)
    }
    pub fn save(&self, c: &Credential) -> Result<()> {
        if !c.validate() {
            return Err(StorageError::InvalidCredential);
        }
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let p = self.checked_path(&c.uid)?;
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let tmp = p.with_extension(format!("json.{nonce}.tmp"));
        let bak = p.with_extension("json.bak");
        let bak_tmp = p.with_extension(format!("json.{nonce}.bak.tmp"));
        let bytes = serde_json::to_vec_pretty(c)?;
        let parsed: Credential =
            serde_json::from_slice(&bytes).map_err(|_| StorageError::InvalidCredential)?;
        if !parsed.validate() {
            return Err(StorageError::InvalidCredential);
        }
        let write_tmp = (|| -> Result<()> {
            let mut f = Self::create_secret_file(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(e) = write_tmp {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        if p.exists() {
            if let Ok(old) = fs::read(&p) {
                if let Ok(old_credential) = serde_json::from_slice::<Credential>(&old) {
                    if old_credential.validate() {
                        let bak_res = (|| -> Result<()> {
                            let mut b = Self::create_secret_file(&bak_tmp)?;
                            b.write_all(&old)?;
                            b.sync_all()?;
                            fs::rename(&bak_tmp, &bak)?;
                            Ok(())
                        })();
                        if bak_res.is_err() {
                            let _ = fs::remove_file(&bak_tmp);
                        }
                    }
                }
            }
        }
        if let Err(e) = fs::rename(&tmp, &p) {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        self.cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(c.uid.clone(), c.clone());
        Ok(())
    }
    pub fn load(&self, uid: &str) -> Result<Option<Credential>> {
        let _ = self.checked_path(uid)?;
        if let Some(cached) = self
            .cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(uid)
            .cloned()
        {
            return Ok(Some(cached));
        }
        self.load_fresh(uid)
    }
    pub fn load_fresh(&self, uid: &str) -> Result<Option<Credential>> {
        let p = self.checked_path(uid)?;
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        if !p.exists() {
            self.cache
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove(uid);
            return Ok(None);
        };
        let bytes = match fs::read(p) {
            Ok(b) => b,
            Err(e) => {
                self.cache
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(uid);
                return Err(e.into());
            }
        };
        let c: Credential = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => {
                self.cache
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(uid);
                return Err(e.into());
            }
        };
        if !c.validate() {
            self.cache
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .remove(uid);
            return Err(StorageError::InvalidCredential);
        }
        self.cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(uid.to_string(), c.clone());
        Ok(Some(c))
    }
    pub fn quarantine(&self, uid: &str, deleted_at: DateTime<Utc>) -> Result<()> {
        let p = self.checked_path(uid)?;
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        if p.exists() {
            let ts = deleted_at.timestamp();
            let mut dest = self
                .root
                .join("deleted-accounts")
                .join(format!("workbuddy-{uid}-{ts}.json"));
            if dest.exists() {
                dest = self.root.join("deleted-accounts").join(format!(
                    "workbuddy-{uid}-{ts}-{}.json",
                    &uuid::Uuid::new_v4().simple().to_string()[..8]
                ));
            }
            fs::rename(&p, dest)?;
        }
        let bak = p.with_extension("json.bak");
        let _ = fs::remove_file(bak);
        let prefix = format!("workbuddy-{uid}.json.");
        if let Ok(entries) = fs::read_dir(self.root.join("auths")) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(&prefix) && name.ends_with(".tmp") {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        self.cache
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(uid);
        Ok(())
    }
    pub fn prune_quarantine(&self, now: DateTime<Utc>) -> Result<usize> {
        let mut n = 0;
        for e in fs::read_dir(self.root.join("deleted-accounts"))? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(stem) = name
                .strip_prefix("workbuddy-")
                .and_then(|s| s.strip_suffix(".json"))
            else {
                continue;
            };
            let Some(stamp) = quarantine_timestamp(stem) else {
                continue;
            };
            if now.timestamp() >= stamp.saturating_add(7 * 24 * 3600) {
                fs::remove_file(e.path())?;
                n += 1;
            }
        }
        Ok(n)
    }
}

fn quarantine_timestamp(stem: &str) -> Option<i64> {
    let (left, last) = stem.rsplit_once('-')?;
    // Collision names are `workbuddy-{uid}-{timestamp}-{8 hex}.json`. Check
    // that shape first because an all-digit random suffix would otherwise be
    // parsed as an epoch timestamp and pruned immediately.
    if last.len() == 8
        && last.bytes().all(|b| b.is_ascii_hexdigit())
        && let Some((_, timestamp)) = left.rsplit_once('-')
        && let Ok(timestamp) = timestamp.parse::<i64>()
    {
        return Some(timestamp);
    }
    last.parse::<i64>().ok()
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MigrationReport {
    pub scanned: usize,
    pub imported: usize,
    pub skipped: usize,
    pub differences: Vec<String>,
}
pub fn migrate_from_v322(
    root: impl AsRef<Path>,
    store: &dyn Repository,
) -> Result<MigrationReport> {
    let mut report = MigrationReport::default();
    for name in [
        "state.json",
        "daily_plan.json",
        "cooldown.json",
        "maintenance.json",
    ] {
        let p = root.as_ref().join(name);
        if !p.exists() {
            continue;
        }
        report.scanned += 1;
        let bytes = fs::read(&p)?;
        let key = format!("migrate/{name}");
        if store.get(&key)?.is_some() {
            report.skipped += 1;
            report.differences.push(format!("{name}: already imported"));
        } else {
            store.put(&key, &bytes)?;
            report.imported += 1;
        }
    }
    Ok(report)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("wb-test-{name}-{}", uuid::Uuid::new_v4()))
    }
    #[test]
    fn wal_writer_and_parallel_readers_and_revision_persist() {
        let p = temp("wal");
        let s = Arc::new(SqliteWalStore::open(&p).unwrap());
        let mut hs = Vec::new();
        for i in 0..8 {
            let s = s.clone();
            hs.push(thread::spawn(move || {
                for j in 0..20 {
                    s.put(&format!("{i}-{j}"), b"x").unwrap();
                    assert_eq!(s.get(&format!("{i}-{j}")).unwrap(), Some(b"x".to_vec()));
                }
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(s.revision().unwrap(), 160);
        drop(s);
        let s2 = SqliteWalStore::open(&p).unwrap();
        assert_eq!(s2.revision().unwrap(), 160);
        let _ = fs::remove_file(&p);
        for suffix in ["db-wal", "db-shm"] {
            let _ = fs::remove_file(p.with_extension(suffix));
        }
    }
    #[test]
    fn bounded_write_queue_applies_backpressure_without_losing_jobs() {
        let p = temp("wal-queue");
        let s = Arc::new(SqliteWalStore::open(&p).unwrap());
        let barrier = Arc::new(std::sync::Barrier::new(WRITE_QUEUE_CAPACITY * 2));
        let mut hs = Vec::new();
        for i in 0..WRITE_QUEUE_CAPACITY * 2 {
            let s = s.clone();
            let barrier = barrier.clone();
            hs.push(thread::spawn(move || {
                barrier.wait();
                s.put_owned(&format!("queued/{i}"), vec![i as u8; 1024])
                    .unwrap();
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(s.revision().unwrap(), (WRITE_QUEUE_CAPACITY * 2) as u64);
        assert_eq!(s.get("queued/0").unwrap().unwrap().len(), 1024);
        drop(s);
        let _ = fs::remove_file(&p);
        for suffix in ["db-wal", "db-shm"] {
            let _ = fs::remove_file(p.with_extension(suffix));
        }
    }
    #[test]
    fn value_tail_page_reads_suffix_without_returning_the_large_prefix() {
        let p = temp("blob-tail");
        let s = SqliteWalStore::open(&p).unwrap();
        let mut value = vec![b'x'; 2 * 1024 * 1024];
        let suffix = br#","expires_at":"2030-01-01T00:00:00Z"}"#;
        let keep = 64 - suffix.len();
        value.extend_from_slice(&vec![b' '; keep]);
        value.extend_from_slice(suffix);
        s.put("conv/large", &value).unwrap();
        s.put("conv/short", b"{}").unwrap();
        let page = s.value_tails_page("conv/", "conv0").unwrap();
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].1.len(), 64);
        assert!(page[0].1.ends_with(suffix));
        assert_eq!(page[1], ("conv/short".into(), b"{}".to_vec()));
        drop(s);
        for ext in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{ext}", p.display()));
        }
    }
    #[test]
    fn bounded_value_reads_reject_oversized_blobs_before_invoking_parser() {
        let p = temp("bounded-read");
        let s = SqliteWalStore::open(&p).unwrap();
        s.put("conv/limited", br#"{"n":42}"#).unwrap();
        assert_eq!(s.value_len("conv/limited").unwrap(), Some(8));
        assert_eq!(
            s.get_bounded("conv/limited", 8).unwrap().unwrap(),
            br#"{"n":42}"#
        );
        let parsed: serde_json::Value = s
            .read_value_with("conv/limited", 8, |reader, len| {
                assert_eq!(len, 8);
                let mut raw = String::new();
                reader.read_to_string(&mut raw)?;
                Ok(serde_json::from_str(&raw)?)
            })
            .unwrap()
            .unwrap();
        assert_eq!(parsed["n"], 42);
        assert!(s.get_bounded("conv/limited", 7).is_err());
        let called = std::sync::atomic::AtomicBool::new(false);
        let result = s.read_value_with::<(), _>("conv/limited", 7, |_, _| {
            called.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });
        assert!(
            matches!(result, Err(StorageError::Io(ref e)) if e.kind() == io::ErrorKind::InvalidData)
        );
        assert!(!called.load(std::sync::atomic::Ordering::SeqCst));
        drop(s);
        for ext in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{ext}", p.display()));
        }
    }

    #[test]
    fn credentials_are_atomic_and_quarantine_prunable() {
        let root = temp("cred");
        let c = CredentialFileStore::new(&root).unwrap();
        c.save(&Credential {
            uid: "u1".into(),
            access_token: "secret".into(),
            refresh_token: None,
            expires_at: None,
            device_profile: None,
        })
        .unwrap();
        assert_eq!(c.load("u1").unwrap().unwrap().uid, "u1");
        let now = Utc::now();
        c.quarantine("u1", now - Duration::days(8)).unwrap();
        assert_eq!(c.prune_quarantine(now).unwrap(), 1);
        let collision = root
            .join("deleted-accounts")
            .join(format!("workbuddy-u2-{}-12345678.json", now.timestamp()));
        fs::write(&collision, b"quarantine-copy").unwrap();
        assert_eq!(c.prune_quarantine(now).unwrap(), 0);
        assert!(collision.exists());
        assert_eq!(c.prune_quarantine(now + Duration::days(8)).unwrap(), 1);
        assert!(!collision.exists());
        c.save(&Credential {
            uid: "u2".into(),
            access_token: "old".into(),
            refresh_token: None,
            expires_at: None,
            device_profile: None,
        })
        .unwrap();
        c.save(&Credential {
            uid: "u2".into(),
            access_token: "new".into(),
            refresh_token: None,
            expires_at: None,
            device_profile: None,
        })
        .unwrap();
        assert_eq!(c.load("u2").unwrap().unwrap().access_token, "new");
        assert!(root.join("auths/workbuddy-u2.json.bak").exists());
        let _ = fs::remove_dir_all(root);
    }
    #[test]
    fn migration_is_read_only_and_idempotent() {
        let root = temp("mig");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("state.json"), b"{}").unwrap();
        let db = temp("migdb");
        let s = SqliteWalStore::open(&db).unwrap();
        let a = migrate_from_v322(&root, &s).unwrap();
        let b = migrate_from_v322(&root, &s).unwrap();
        assert_eq!((a.imported, b.imported), (1, 0));
        let _ = fs::remove_dir_all(root);
        drop(s);
        let _ = fs::remove_file(&db);
        for suffix in ["db-wal", "db-shm"] {
            let _ = fs::remove_file(db.with_extension(suffix));
        }
    }
    #[test]
    fn retention_keeps_exact_boundaries_and_expires_each_class() {
        let db = temp("retention");
        let s = SqliteWalStore::open(&db).unwrap();
        let now = Utc::now();
        {
            let c = Connection::open(&db).unwrap();
            let at = now.timestamp();
            c.execute(
                "INSERT INTO usage_buckets(last_seen,bytes) VALUES(?1,x'01'),(?2,x'01')",
                params![
                    at - Duration::hours(24).num_seconds() - 1,
                    at - Duration::hours(24).num_seconds()
                ],
            )
            .unwrap();
            c.execute(
                "INSERT INTO maintenance_status(created_at,bytes) VALUES(?1,x'01'),(?2,x'01')",
                params![
                    at - Duration::hours(48).num_seconds() - 1,
                    at - Duration::hours(48).num_seconds()
                ],
            )
            .unwrap();
            c.execute(
                "INSERT INTO daily_history(created_at,bytes) VALUES(?1,x'01'),(?2,x'01')",
                params![
                    at - Duration::days(3).num_seconds() - 1,
                    at - Duration::days(3).num_seconds()
                ],
            )
            .unwrap();
            c.execute(
                "INSERT INTO maintenance_cooldown(created_at,bytes) VALUES(?1,x'01'),(?2,x'01')",
                params![
                    at - Duration::days(14).num_seconds() - 1,
                    at - Duration::days(14).num_seconds()
                ],
            )
            .unwrap();
        }
        let r = s.retain(now).unwrap();
        assert_eq!(
            (
                r.usage_deleted,
                r.maintenance_deleted,
                r.daily_history_deleted,
                r.cooldown_deleted
            ),
            (1, 1, 1, 1)
        );
        drop(s);
        let _ = fs::remove_file(&db);
        for suffix in ["db-wal", "db-shm"] {
            let _ = fs::remove_file(db.with_extension(suffix));
        }
    }
    #[test]
    fn retained_logs_obey_hard_count_and_byte_caps() {
        let db = temp("log-cap");
        let store = SqliteWalStore::open(&db).unwrap();
        let now = Utc::now().timestamp();
        for i in 0..1001 {
            store
                .append_retained_record("ops_logs", now + i, &[1])
                .unwrap();
        }
        let conn = Connection::open(&db).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM ops_logs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1000);
        drop(conn);
        drop(store);
        let _ = fs::remove_file(&db);
        for suffix in ["db-wal", "db-shm"] {
            let _ = fs::remove_file(db.with_extension(suffix));
        }
    }
    #[test]
    fn retained_logs_trim_large_backlog_to_byte_cap() {
        let db = temp("log-cap-bytes");
        let store = SqliteWalStore::open(&db).unwrap();
        let now = Utc::now().timestamp();
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
            let payload = vec![0x5au8; 20 * 1024];
            for i in 0..1500 {
                conn.execute(
                    "INSERT INTO ops_logs(created_at,bytes) VALUES(?1,?2)",
                    params![now + i, payload],
                )
                .unwrap();
            }
            conn.execute_batch("COMMIT;").unwrap();
        }
        store
            .append_retained_record("ops_logs", now + 1501, &[1])
            .unwrap();
        let conn = Connection::open(&db).unwrap();
        let (count, bytes): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(length(bytes)), 0) FROM ops_logs",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(count, 820);
        assert!(bytes <= MAX_RETAINED_LOG_BYTES);
        drop(conn);
        drop(store);
        let _ = fs::remove_file(&db);
        for suffix in ["db-wal", "db-shm"] {
            let _ = fs::remove_file(db.with_extension(suffix));
        }
    }
    #[test]
    fn revisions_prune_keeps_monotonic_revision() {
        let db = temp("rev-prune");
        let store = SqliteWalStore::open(&db).unwrap();
        for i in 0..10 {
            store.put(&format!("conv/id_{i}"), b"v").unwrap();
        }
        store.put("other/keep", b"x").unwrap();
        assert_eq!(store.revision().unwrap(), 11);
        store.retain(Utc::now()).unwrap();
        store.checkpoint_passive().unwrap();
        let conn = Connection::open(&db).unwrap();
        let rev_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM revisions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rev_rows, 1);
        drop(conn);
        drop(store);
        let reopened = SqliteWalStore::open(&db).unwrap();
        assert_eq!(reopened.revision().unwrap(), 11);
        assert_eq!(reopened.put("other/k2", b"y").unwrap(), 12);
        drop(reopened);
        let _ = fs::remove_file(&db);
        for suffix in ["db-wal", "db-shm"] {
            let _ = fs::remove_file(db.with_extension(suffix));
        }
    }

    #[test]
    fn credential_store_write_through_cache_and_invalidation() {
        let root = temp("cred-cache");
        let c = CredentialFileStore::new(&root).unwrap();
        let cred = Credential {
            uid: "u_cache".into(),
            access_token: "tok_v1".into(),
            refresh_token: Some("rt_1".into()),
            expires_at: None,
            device_profile: None,
        };
        c.save(&cred).unwrap();
        assert_eq!(c.load("u_cache").unwrap().unwrap().access_token, "tok_v1");

        // External manual edit on disk: cached load still returns tok_v1 until load_fresh/invalidate.
        let disk_path = root.join("auths/workbuddy-u_cache.json");
        let mut ext = cred.clone();
        ext.access_token = "tok_v2".into();
        fs::write(&disk_path, serde_json::to_vec(&ext).unwrap()).unwrap();
        assert_eq!(c.load("u_cache").unwrap().unwrap().access_token, "tok_v1");
        assert_eq!(
            c.load_fresh("u_cache").unwrap().unwrap().access_token,
            "tok_v2"
        );
        assert_eq!(c.load("u_cache").unwrap().unwrap().access_token, "tok_v2");

        ext.access_token = "tok_v3".into();
        fs::write(&disk_path, serde_json::to_vec(&ext).unwrap()).unwrap();
        c.invalidate("u_cache");
        assert_eq!(c.load("u_cache").unwrap().unwrap().access_token, "tok_v3");

        c.quarantine("u_cache", Utc::now()).unwrap();
        assert!(c.load("u_cache").unwrap().is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn wal_put_batch_owned_is_atomic_single_revision() {
        let db = temp("batch-owned");
        let store = SqliteWalStore::open(&db).unwrap();
        let rev0 = store.revision().unwrap();
        let rev1 = store
            .put_batch_owned(vec![
                ("control/cold".into(), b"{\"a\":1}".to_vec()),
                ("control/hot".into(), b"{\"b\":2}".to_vec()),
            ])
            .unwrap();
        assert_eq!(rev1, rev0 + 1);
        assert_eq!(store.revision().unwrap(), rev0 + 1);
        assert_eq!(
            store.get("control/cold").unwrap(),
            Some(b"{\"a\":1}".to_vec())
        );
        assert_eq!(
            store.get("control/hot").unwrap(),
            Some(b"{\"b\":2}".to_vec())
        );
        drop(store);
        let _ = fs::remove_file(&db);
        for suffix in ["db-wal", "db-shm"] {
            let _ = fs::remove_file(db.with_extension(suffix));
        }
    }
}
