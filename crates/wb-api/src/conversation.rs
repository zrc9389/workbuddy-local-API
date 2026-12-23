//! Responses 历史按 response_id 持久化到 SQLite WAL，TTL 为 24 小时。
//! 热 LRU 最多 32 条，缓存序列化快照而非展开的 JSON 树，正文总计不超过 4 MiB。

use std::{
    collections::{HashMap, VecDeque},
    io::{self, Write},
    sync::Arc,
};

use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, IgnoredAny, MapAccess, Visitor},
};
use serde_json::Value;
use wb_storage::{Repository, Result, SqliteWalStore};

const MAX_HOT_ENTRIES: usize = 32;
const MAX_HOT_BYTES: usize = 4 * 1024 * 1024;
// 与 Go internal/conversation/store.go 的 maxPersistedBytes 一致。
const MAX_SNAPSHOT_BYTES: usize = 260 * 1024 * 1024;
const CONV_TTL_HOURS: i64 = 24;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredConversation {
    pub response_id: String,
    pub model: String,
    #[serde(default)]
    pub session_key: Option<String>,
    pub messages: Vec<Value>,
    // 保留在最后以便清理时只读取 BLOB 的末尾，与已有快照相容。
    pub expires_at: DateTime<Utc>,
}

struct SnapshotWriter {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for SnapshotWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "conversation snapshot exceeds storage limit",
            ));
        }
        // Vec 默认会成倍扩容，临近上限时避免一次跳到 512 MiB。
        let required = self.bytes.len() + buf.len();
        if required > self.bytes.capacity() {
            let capacity = self
                .bytes
                .capacity()
                .saturating_mul(2)
                .max(128)
                .max(required)
                .min(self.limit);
            self.bytes
                .try_reserve_exact(capacity - self.bytes.len())
                .map_err(io::Error::other)?;
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct HotCache {
    map: HashMap<String, (Arc<[u8]>, DateTime<Utc>)>,
    order: VecDeque<String>,
    total_bytes: usize,
}

impl HotCache {
    fn remove(&mut self, id: &str) {
        if let Some((bytes, _)) = self.map.remove(id) {
            self.total_bytes -= bytes.len();
            self.order.retain(|k| k != id);
        }
    }

    fn get(&mut self, id: &str, now: DateTime<Utc>) -> Option<Arc<[u8]>> {
        if self.map.get(id).is_none_or(|(_, expiry)| *expiry <= now) {
            self.remove(id);
            return None;
        }
        self.order.retain(|k| k != id);
        self.order.push_back(id.to_owned());
        Some(self.map.get(id).expect("checked above").0.clone())
    }

    fn insert(&mut self, id: &str, bytes: Arc<[u8]>, expiry: DateTime<Utc>) {
        self.remove(id);
        if bytes.len() > MAX_HOT_BYTES {
            return;
        }
        while self.map.len() >= MAX_HOT_ENTRIES || self.total_bytes + bytes.len() > MAX_HOT_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                return;
            };
            if let Some((old, _)) = self.map.remove(&oldest) {
                self.total_bytes -= old.len();
            }
        }
        self.total_bytes += bytes.len();
        self.order.push_back(id.to_owned());
        self.map.insert(id.to_owned(), (bytes, expiry));
    }

    fn purge(&mut self, now: DateTime<Utc>) {
        self.map.retain(|_, (bytes, expiry)| {
            if *expiry <= now {
                self.total_bytes -= bytes.len();
                return false;
            }
            true
        });
        self.order.retain(|id| self.map.contains_key(id));
    }
}

pub struct ConversationStore {
    store: Arc<SqliteWalStore>,
    hot: Mutex<HotCache>,
    // 序列化落盘、冷读回填和分批清理，避免旧记录盖回新缓存或清理误删同 ID 的新快照。
    disk: Mutex<()>,
}

impl ConversationStore {
    pub fn new(store: Arc<SqliteWalStore>) -> Self {
        Self {
            store,
            hot: Mutex::new(HotCache::default()),
            disk: Mutex::new(()),
        }
    }

    fn kv_key(response_id: &str) -> String {
        format!("conv/{response_id}")
    }

    pub fn load(&self, response_id: &str, now: DateTime<Utc>) -> Option<StoredConversation> {
        self.try_load(response_id, now).unwrap_or_else(|_| {
            tracing::warn!("failed to read conversation snapshot");
            None
        })
    }

    pub fn try_load(
        &self,
        response_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<StoredConversation>> {
        let id = response_id.trim();
        if id.is_empty() || id.len() > 128 {
            return Ok(None);
        }
        let cached = self.hot.lock().get(id, now);
        if let Some(bytes) = cached {
            return Ok(Some(serde_json::from_slice(&bytes)?));
        }
        let _disk = self.disk.lock();
        if let Some(bytes) = self.hot.lock().get(id, now) {
            return Ok(Some(serde_json::from_slice(&bytes)?));
        }
        let key = Self::kv_key(id);
        let Some(len) = self.store.value_len(&key)? else {
            return Ok(None);
        };
        if len > MAX_SNAPSHOT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "conversation snapshot exceeds storage limit",
            )
            .into());
        }
        let (conv, cache_bytes): (StoredConversation, Option<Vec<u8>>) = if len <= MAX_HOT_BYTES {
            let Some(bytes) = self.store.get_bounded(&key, MAX_HOT_BYTES)? else {
                return Ok(None);
            };
            (serde_json::from_slice(&bytes)?, Some(bytes))
        } else {
            let Some(conv) =
                self.store
                    .read_value_with(&key, MAX_SNAPSHOT_BYTES, |reader, _| {
                        Ok(serde_json::from_reader(reader)?)
                    })?
            else {
                return Ok(None);
            };
            (conv, None)
        };
        if conv.response_id != id {
            return Err(
                io::Error::new(io::ErrorKind::InvalidData, "conversation id mismatch").into(),
            );
        }
        if conv.expires_at <= now {
            self.store.delete(&key)?;
            self.hot.lock().remove(id);
            return Ok(None);
        }
        if let Some(bytes) = cache_bytes {
            self.hot.lock().insert(id, bytes.into(), conv.expires_at);
        }
        Ok(Some(conv))
    }

    pub fn save(
        &self,
        response_id: &str,
        model: &str,
        messages: Vec<Value>,
        now: DateTime<Utc>,
    ) -> Result<()> {
        self.save_with_session(response_id, model, None, messages, now)
    }

    pub fn save_with_session(
        &self,
        response_id: &str,
        model: &str,
        session_key: Option<String>,
        messages: Vec<Value>,
        now: DateTime<Utc>,
    ) -> Result<()> {
        let id = response_id.trim();
        if id.is_empty() || id.len() > 128 || messages.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid conversation snapshot",
            )
            .into());
        }
        let expires_at = now
            .checked_add_signed(Duration::hours(CONV_TTL_HOURS))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "conversation expiry out of range",
                )
            })?;
        let conv = StoredConversation {
            response_id: id.to_owned(),
            model: model.to_owned(),
            session_key: session_key.filter(|s| !s.is_empty() && s.len() <= 256),
            messages,
            expires_at,
        };
        let _disk = self.disk.lock();
        let mut writer = SnapshotWriter {
            bytes: Vec::new(),
            limit: MAX_SNAPSHOT_BYTES,
        };
        serde_json::to_writer(&mut writer, &conv)?;
        drop(conv);
        let bytes = writer.bytes;
        let key = Self::kv_key(id);
        if bytes.len() <= MAX_HOT_BYTES {
            self.store.put(&key, &bytes)?;
            self.hot.lock().insert(id, bytes.into(), expires_at);
        } else {
            self.store.put_owned(&key, bytes)?;
            self.hot.lock().remove(id);
        }
        Ok(())
    }

    pub fn prune_expired(&self, now: DateTime<Utc>) -> usize {
        self.hot.lock().purge(now);
        let mut deleted = 0;
        let mut after = String::from("conv/");
        loop {
            let _disk = self.disk.lock();
            // ASCII '/' 的下一个字符为 '0'，恰好覆盖 conv/ 前缀。
            let Ok(rows) = self.store.value_tails_page(&after, "conv0") else {
                tracing::warn!("failed to scan conversation expiry metadata");
                break;
            };
            if rows.is_empty() {
                break;
            }
            for (key, tail) in rows {
                after = key;
                let expiry = match expiry_from_tail(&tail) {
                    Some(expiry) => expiry,
                    None => {
                        // Legacy snapshots with whitespace or another field order are parsed
                        // as a streaming top-level object. Ignored values are skipped by
                        // serde without materializing the large messages tree.
                        let parsed =
                            self.store
                                .read_value_with(&after, MAX_SNAPSHOT_BYTES, |reader, _| {
                                    Ok(serde_json::from_reader::<_, SnapshotExpiry>(reader)?)
                                });
                        match parsed {
                            Ok(Some(SnapshotExpiry(Some(expiry)))) => expiry,
                            Ok(Some(SnapshotExpiry(None))) => {
                                tracing::warn!(
                                    "conversation expiry marker missing; retaining snapshot"
                                );
                                continue;
                            }
                            Ok(None) => continue,
                            Err(_) => {
                                tracing::warn!(
                                    "failed to parse legacy conversation expiry metadata; retaining snapshot"
                                );
                                continue;
                            }
                        }
                    }
                };
                if expiry <= now {
                    if self.store.delete(&after).is_err() {
                        tracing::warn!("failed to delete expired conversation snapshot");
                        continue;
                    }
                    if let Some(id) = after.strip_prefix("conv/") {
                        self.hot.lock().remove(id);
                    }
                    deleted += 1;
                }
            }
        }
        deleted
    }

    pub fn trim_hot(&self) {
        let mut hot = self.hot.lock();
        hot.purge(Utc::now());
        if hot.map.capacity() > hot.map.len().saturating_mul(2).saturating_add(16) {
            hot.map.shrink_to_fit();
        }
        if hot.order.capacity() > hot.order.len().saturating_mul(2).saturating_add(16) {
            hot.order.shrink_to_fit();
        }
    }
}

/// Fast path for current compact snapshots whose `expires_at` is the final
/// top-level field. Anything after the timestamp other than the root `}` is
/// rejected so a nested user value cannot masquerade as the snapshot expiry.
fn expiry_from_tail(tail: &[u8]) -> Option<DateTime<Utc>> {
    // 截取的前几个字节可能属于多字节字符，仅把时间戳本身按 JSON 解码。
    const MARKER: &[u8] = br#","expires_at":"#;
    let marker = tail.windows(MARKER.len()).rposition(|s| s == MARKER)?;
    let rest = &tail[marker + MARKER.len()..];
    let close = 1 + rest.get(1..)?.iter().position(|&byte| byte == b'"')?;
    let after = &rest[close + 1..];
    let mut index = 0;
    while after
        .get(index)
        .is_some_and(|byte| byte.is_ascii_whitespace())
    {
        index += 1;
    }
    if after.get(index) != Some(&b'}')
        || !after[index + 1..]
            .iter()
            .all(|byte| byte.is_ascii_whitespace())
    {
        return None;
    }
    serde_json::from_slice(&rest[..=close]).ok()
}

/// Streaming extractor for legacy snapshots with arbitrary top-level field
/// order or whitespace. It keeps only `expires_at` and skips every other value.
struct SnapshotExpiry(Option<DateTime<Utc>>);

impl<'de> Deserialize<'de> for SnapshotExpiry {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct ExpiryVisitor;

        impl<'de> Visitor<'de> for ExpiryVisitor {
            type Value = SnapshotExpiry;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a conversation snapshot object")
            }

            fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut expiry = None;
                let mut seen_expiry = false;
                while let Some(key) = map.next_key::<String>()? {
                    if key == "expires_at" {
                        if seen_expiry {
                            return Err(de::Error::duplicate_field("expires_at"));
                        }
                        seen_expiry = true;
                        expiry = Some(map.next_value::<DateTime<Utc>>()?);
                    } else {
                        let _: IgnoredAny = map.next_value()?;
                    }
                }
                Ok(SnapshotExpiry(expiry))
            }
        }

        deserializer.deserialize_map(ExpiryVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct TestDb(std::path::PathBuf);

    impl TestDb {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("wb-conv-{}.db", uuid::Uuid::new_v4())))
        }

        fn open(&self) -> ConversationStore {
            ConversationStore::new(Arc::new(SqliteWalStore::open(&self.0).unwrap()))
        }
    }

    impl Drop for TestDb {
        fn drop(&mut self) {
            // Windows 上写线程在通道关闭后异步释放最后一个 SQLite 文件句柄。
            for ext in ["db", "db-shm", "db-wal"] {
                let path = self.0.with_extension(ext);
                for _ in 0..25 {
                    match std::fs::remove_file(&path) {
                        Err(e)
                            if e.kind() == io::ErrorKind::PermissionDenied
                                || e.raw_os_error() == Some(32) =>
                        {
                            std::thread::sleep(std::time::Duration::from_millis(4));
                        }
                        _ => break,
                    }
                }
            }
        }
    }

    #[test]
    fn large_snapshot_survives_prune_and_restart_without_entering_hot_cache() {
        let db = TestDb::new();
        let now = Utc::now();
        let text = "x".repeat(8 * 1024 * 1024) + "结尾🦀";
        {
            let cs = db.open();
            cs.save_with_session(
                "large",
                "m",
                Some("test-session".into()),
                vec![json!({"role":"user", "content":text})],
                now,
            )
            .unwrap();
            assert_eq!(cs.hot.lock().total_bytes, 0);
            let page = cs.store.value_tails_page("conv/", "conv0").unwrap();
            assert_eq!(page.len(), 1);
            assert_eq!(page[0].1.len(), 64);
            assert_eq!(
                expiry_from_tail(&page[0].1),
                Some(now + Duration::hours(24))
            );
            assert_eq!(cs.prune_expired(now + Duration::hours(23)), 0);
        }
        let cs = db.open();
        let loaded = cs.try_load("large", now).unwrap().unwrap();
        assert_eq!(loaded.messages[0]["content"].as_str(), Some(text.as_str()));
        assert_eq!(loaded.session_key.as_deref(), Some("test-session"));
        assert_eq!(cs.hot.lock().total_bytes, 0);
        assert_eq!(cs.prune_expired(now + Duration::hours(24)), 1);
        assert!(cs.load("large", now).is_none());
    }

    #[test]
    fn oversized_hot_entry_replaces_stale_value_without_evicting_unrelated_entry() {
        let db = TestDb::new();
        let cs = db.open();
        let now = Utc::now();
        cs.save("keep", "m", vec![json!("other")], now).unwrap();
        let keep_bytes = cs.hot.lock().total_bytes;
        cs.save("changed", "m", vec![json!("old")], now).unwrap();
        let text = "x".repeat(5 * 1024 * 1024);
        cs.save("changed", "m", vec![Value::String(text.clone())], now)
            .unwrap();
        assert_eq!(cs.hot.lock().total_bytes, keep_bytes);
        assert_eq!(
            cs.load("changed", now).unwrap().messages[0].as_str(),
            Some(text.as_str())
        );
        let hot = cs.hot.lock();
        assert_eq!(hot.total_bytes, keep_bytes);
        assert_eq!(hot.order, ["keep"]);
        assert!(!hot.map.contains_key("changed"));
    }

    #[test]
    fn hot_cache_evicts_lru_at_exact_byte_and_entry_limits() {
        let now = Utc::now();
        let expires = now + Duration::hours(24);
        let mut cache = HotCache::default();
        let half: Arc<[u8]> = vec![1; MAX_HOT_BYTES / 2].into();
        cache.insert("first", half.clone(), expires);
        cache.insert("second", half, expires);
        assert_eq!(cache.total_bytes, MAX_HOT_BYTES);
        assert!(cache.get("first", now).is_some());
        cache.insert("small", Arc::from([1]), expires);
        assert_eq!(cache.order, ["first", "small"]);
        assert_eq!(cache.total_bytes, MAX_HOT_BYTES / 2 + 1);
        for i in 0..MAX_HOT_ENTRIES {
            cache.insert(&i.to_string(), Arc::from([1]), expires);
        }
        assert_eq!(cache.map.len(), MAX_HOT_ENTRIES);
        assert_eq!(cache.total_bytes, MAX_HOT_ENTRIES);
        cache.purge(expires);
        assert!(cache.map.is_empty() && cache.order.is_empty());
        assert_eq!(cache.total_bytes, 0);
    }

    #[test]
    fn expired_hot_entry_is_removed_on_lookup() {
        let now = Utc::now();
        let expires = now + Duration::minutes(1);
        let mut cache = HotCache::default();
        cache.insert("short", Arc::from([1, 2, 3]), expires);
        assert!(cache.get("short", expires).is_none());
        assert!(cache.map.is_empty());
        assert!(cache.order.is_empty());
        assert_eq!(cache.total_bytes, 0);
    }

    #[test]
    fn prune_paginates_without_skipping_legacy_records_or_deleting_other_keys() {
        let db = TestDb::new();
        let cs = db.open();
        let now = Utc::now();
        cs.store.put("conv0", b"keep").unwrap();
        cs.store.put("conv.", b"keep").unwrap();
        for i in 0..260 {
            cs.save(&format!("{i:03}"), "m", vec![json!("旧记录")], now)
                .unwrap();
        }
        let legacy = json!({"expires_at":now,"messages":["x".repeat(300)],"response_id":"legacy","model":"m"});
        cs.store
            .put("conv/legacy", &serde_json::to_vec(&legacy).unwrap())
            .unwrap();
        let nested_decoy = json!({
            "expires_at": now + Duration::hours(48),
            "messages": [{"role":"user","content":{"expires_at":now - Duration::hours(24)}}],
            "response_id": "nested-decoy",
            "model": "m"
        });
        cs.store
            .put(
                "conv/nested-decoy",
                &serde_json::to_vec(&nested_decoy).unwrap(),
            )
            .unwrap();
        let page = cs.store.value_tails_page("conv/", "conv0").unwrap();
        assert_eq!(page.len(), 128);
        assert!(page.iter().all(|(_, tail)| tail.len() <= 64));
        assert_eq!(cs.prune_expired(now + Duration::hours(24)), 261);
        assert!(cs.store.get("conv/nested-decoy").unwrap().is_some());
        let remaining = cs.store.value_tails_page("conv/", "conv0").unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].0, "conv/nested-decoy");
        assert!(cs.hot.lock().map.is_empty());
        assert!(cs.store.get("conv0").unwrap().is_some());
        assert!(cs.store.get("conv.").unwrap().is_some());
    }

    #[test]
    fn prune_uses_only_top_level_expiry_for_legacy_json_shapes() {
        let db = TestDb::new();
        let cs = db.open();
        let now = Utc::now();
        let future = now + Duration::hours(48);
        let past = now - Duration::hours(2);

        // This nested marker is within the final 64 bytes and resembles the compact tail,
        // but trailing ]}} must prevent it from being treated as the snapshot expiry.
        let nested_decoy = format!(
            r#"{{"expires_at":"{}","response_id":"fresh","messages":[{{"x":1,"expires_at":"2000-01-01T00:00:00Z"}}]}}"#,
            future.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        );
        let tail = &nested_decoy.as_bytes()[nested_decoy.len().saturating_sub(64)..];
        assert!(expiry_from_tail(tail).is_none());
        cs.store
            .put("conv/fresh-decoy", nested_decoy.as_bytes())
            .unwrap();

        // A valid legacy expiry after messages and before another top-level field.
        let reordered = format!(
            r#"{{"response_id":"due-reordered","messages":[{{"x":1,"expires_at":"2099-01-01T00:00:00Z"}}],"expires_at":"{}","model":"m"}}"#,
            past.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        );
        cs.store
            .put("conv/due-reordered", reordered.as_bytes())
            .unwrap();

        let pretty = serde_json::to_vec_pretty(&json!({
            "response_id": "due-pretty",
            "messages": [{"content": "x".repeat(256)}],
            "model": "m",
            "expires_at": past,
        }))
        .unwrap();
        cs.store.put("conv/due-pretty", &pretty).unwrap();

        assert_eq!(cs.prune_expired(now), 2);
        assert!(cs.store.get("conv/fresh-decoy").unwrap().is_some());
        assert!(cs.store.get("conv/due-reordered").unwrap().is_none());
        assert!(cs.store.get("conv/due-pretty").unwrap().is_none());
    }

    #[test]
    fn storage_errors_are_distinct_from_missing_history() {
        let db = TestDb::new();
        let cs = db.open();
        let now = Utc::now();
        assert!(cs.try_load("unknown", now).unwrap().is_none());
        cs.store.put("conv/bad", b"broken json").unwrap();
        assert!(cs.try_load("bad", now).is_err());
        cs.save("a", "m", vec![json!("a")], now).unwrap();
        let saved = cs.store.get("conv/a").unwrap().unwrap();
        cs.store.put("conv/b", &saved).unwrap();
        assert!(cs.try_load("b", now).is_err());
        assert!(
            cs.save(
                "out_of_range",
                "m",
                vec![json!("a")],
                DateTime::<Utc>::MAX_UTC
            )
            .is_err()
        );
        assert!(cs.save("", "m", vec![json!("invalid")], now).is_err());
        let mut writer = SnapshotWriter {
            bytes: Vec::new(),
            limit: 4,
        };
        writer.write_all(b"abcd").unwrap();
        assert!(writer.write_all(b"e").is_err());
        assert_eq!(writer.bytes, b"abcd");
    }

    #[test]
    fn conversation_store_persists_across_reopen_and_enforces_ttl() {
        let db = TestDb::new();
        let cs = db.open();
        let now = Utc::now();
        cs.save(
            "wb_resp_1",
            "gpt-5",
            vec![
                json!({"role": "user", "content": "hello"}),
                json!({"role": "assistant", "content": "world"}),
            ],
            now,
        )
        .unwrap();
        // Drop hot cache and reopen to prove SQLite persistence
        drop(cs);
        let cs2 = db.open();
        let loaded = cs2.load("wb_resp_1", now + Duration::minutes(5)).unwrap();
        assert_eq!(loaded.messages.len(), 2);
        assert_eq!(loaded.messages[1]["content"], "world");
        // Expired after 25h
        assert!(cs2.load("wb_resp_1", now + Duration::hours(25)).is_none());
        cs2.save(
            "wb_resp_exp",
            "gpt-5",
            vec![json!({"role": "user", "content": "old"})],
            now,
        )
        .unwrap();
        cs2.save(
            "wb_resp_keep",
            "gpt-5",
            vec![json!({"role": "user", "content": "fresh"})],
            now + Duration::hours(20),
        )
        .unwrap();
        let removed = cs2.prune_expired(now + Duration::hours(25));
        assert_eq!(removed, 1);
        assert!(cs2.load("wb_resp_exp", now + Duration::hours(25)).is_none());
        assert!(
            cs2.load("wb_resp_keep", now + Duration::hours(25))
                .is_some()
        );
    }
}
