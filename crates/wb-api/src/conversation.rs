//! `/v1/responses` 有状态多轮对话历史存储（对齐 Go v3.2.2 `internal/conversation/store.go`）。
//!
//! 特性：
//! - 热内存有界 LRU（上限 256 条 / 32 MiB）+ SQLite WAL 持久化（`conv/{response_id}`，24 小时 TTL）；
//! - 收到携带 `previous_response_id` 的 `/v1/responses` 请求时自动还原历史消息列表并拼接本轮输入；
//! - 本轮完成后保存新 `response_id -> 完整 messages[]`（含 assistant 回复），支持连续多轮与重启恢复。

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

use chrono::{DateTime, Duration, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wb_storage::{Repository, SqliteWalStore};

const MAX_HOT_ENTRIES: usize = 32;
const MAX_HOT_BYTES: usize = 4 * 1024 * 1024;
const CONV_TTL_HOURS: i64 = 24;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredConversation {
    pub response_id: String,
    pub model: String,
    #[serde(default)]
    pub session_key: Option<String>,
    pub messages: Vec<Value>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Default)]
struct HotCache {
    map: HashMap<String, (StoredConversation, usize)>,
    order: VecDeque<String>,
    total_bytes: usize,
}

pub struct ConversationStore {
    store: Arc<SqliteWalStore>,
    hot: Mutex<HotCache>,
}

impl ConversationStore {
    pub fn new(store: Arc<SqliteWalStore>) -> Self {
        Self {
            store,
            hot: Mutex::new(HotCache::default()),
        }
    }

    fn kv_key(response_id: &str) -> String {
        format!("conv/{response_id}")
    }

    pub fn load(&self, response_id: &str, now: DateTime<Utc>) -> Option<StoredConversation> {
        let id = response_id.trim();
        if id.is_empty() || id.len() > 128 {
            return None;
        }
        {
            let mut hot = self.hot.lock();
            if let Some((conv, _)) = hot.map.get(id).cloned() {
                if conv.expires_at > now {
                    if let Some(pos) = hot.order.iter().position(|k| k == id) {
                        hot.order.remove(pos);
                    }
                    hot.order.push_back(id.to_string());
                    return Some(conv);
                } else {
                    if let Some((_, sz)) = hot.map.remove(id) {
                        hot.total_bytes = hot.total_bytes.saturating_sub(sz);
                    }
                    hot.order.retain(|k| k != id);
                }
            }
        }
        let key = Self::kv_key(id);
        let bytes = self.store.get(&key).ok().flatten()?;
        let conv: StoredConversation = serde_json::from_slice(&bytes).ok()?;
        if conv.expires_at <= now {
            let _ = self.store.delete(&key);
            return None;
        }
        if bytes.len() <= 8 * 1024 * 1024 {
            self.insert_hot(conv.clone(), bytes.len());
        }
        Some(conv)
    }

    pub fn save(
        &self,
        response_id: &str,
        model: &str,
        messages: Vec<Value>,
        now: DateTime<Utc>,
    ) {
        self.save_with_session(response_id, model, None, messages, now);
    }

    pub fn save_with_session(
        &self,
        response_id: &str,
        model: &str,
        session_key: Option<String>,
        messages: Vec<Value>,
        now: DateTime<Utc>,
    ) {
        let id = response_id.trim();
        if id.is_empty() || id.len() > 128 || messages.is_empty() {
            return;
        }
        let conv = StoredConversation {
            response_id: id.to_string(),
            model: model.to_string(),
            session_key: session_key.filter(|s| !s.is_empty() && s.len() <= 256),
            messages,
            expires_at: now + Duration::hours(CONV_TTL_HOURS),
        };
        let Ok(bytes) = serde_json::to_vec(&conv) else {
            return;
        };
        if bytes.len() > 8 * 1024 * 1024 {
            tracing::warn!(response_id = id, bytes = bytes.len(), "conversation snapshot exceeds 8 MiB limit; skipped");
            return;
        }
        if self.store.put(&Self::kv_key(id), &bytes).is_ok() {
            self.insert_hot(conv, bytes.len());
        }
    }

    /// 定期清理热缓存与 SQLite `kv` 表中已过期的 `conv/*` 记录（返回 SQLite 删除条数）。
    pub fn prune_expired(&self, now: DateTime<Utc>) -> usize {
        {
            let mut hot = self.hot.lock();
            let expired_ids: Vec<String> = hot
                .map
                .iter()
                .filter(|(_, (conv, _))| conv.expires_at <= now)
                .map(|(k, _)| k.clone())
                .collect();
            for id in expired_ids {
                if let Some((_, sz)) = hot.map.remove(&id) {
                    hot.total_bytes = hot.total_bytes.saturating_sub(sz);
                }
                hot.order.retain(|k| k != &id);
            }
        }
        let mut deleted = 0usize;
        if let Ok(entries) = self.store.list_prefix("conv/") {
            for (key, bytes) in entries {
                let expired = if bytes.len() > 8 * 1024 * 1024 {
                    true
                } else {
                    match serde_json::from_slice::<StoredConversation>(&bytes) {
                        Ok(conv) => conv.expires_at <= now,
                        Err(_) => true,
                    }
                };
                if expired && self.store.delete(&key).is_ok() {
                    deleted += 1;
                }
            }
        }
        deleted
    }

    fn insert_hot(&self, conv: StoredConversation, byte_len: usize) {
        let mut hot = self.hot.lock();
        let id = conv.response_id.clone();
        if let Some((_, old_sz)) = hot.map.remove(&id) {
            hot.total_bytes = hot.total_bytes.saturating_sub(old_sz);
            hot.order.retain(|k| k != &id);
        }
        while hot.map.len() >= MAX_HOT_ENTRIES || hot.total_bytes.saturating_add(byte_len) > MAX_HOT_BYTES {
            let Some(oldest) = hot.order.pop_front() else {
                break;
            };
            if let Some((_, sz)) = hot.map.remove(&oldest) {
                hot.total_bytes = hot.total_bytes.saturating_sub(sz);
            }
        }
        hot.total_bytes = hot.total_bytes.saturating_add(byte_len);
        hot.order.push_back(id.clone());
        hot.map.insert(id, (conv, byte_len));
    }

    /// 定期回收已过期热缓存条目并收缩容器容量，降低小内存 VPS 的常驻堆占用。
    pub fn trim_hot(&self) {
        let now = Utc::now();
        let mut hot = self.hot.lock();
        let expired_ids: Vec<String> = hot
            .map
            .iter()
            .filter(|(_, (conv, _))| conv.expires_at <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for id in expired_ids {
            if let Some((_, sz)) = hot.map.remove(&id) {
                hot.total_bytes = hot.total_bytes.saturating_sub(sz);
            }
            hot.order.retain(|k| k != &id);
        }
        if hot.map.capacity() > hot.map.len().saturating_mul(2).saturating_add(16) {
            hot.map.shrink_to_fit();
        }
        if hot.order.capacity() > hot.order.len().saturating_mul(2).saturating_add(16) {
            hot.order.shrink_to_fit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn conversation_store_persists_across_reopen_and_enforces_ttl() {
        let path = std::env::temp_dir().join(format!("wb-conv-{}.db", uuid::Uuid::new_v4()));
        let db = Arc::new(SqliteWalStore::open(&path).unwrap());
        let cs = ConversationStore::new(db.clone());
        let now = Utc::now();
        cs.save(
            "wb_resp_1",
            "gpt-5",
            vec![
                json!({"role": "user", "content": "hello"}),
                json!({"role": "assistant", "content": "world"}),
            ],
            now,
        );
        // Drop hot cache and reopen to prove SQLite persistence
        let cs2 = ConversationStore::new(db);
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
        );
        cs2.save(
            "wb_resp_keep",
            "gpt-5",
            vec![json!({"role": "user", "content": "fresh"})],
            now + Duration::hours(20),
        );
        let removed = cs2.prune_expired(now + Duration::hours(25));
        assert_eq!(removed, 1);
        assert!(cs2.load("wb_resp_exp", now + Duration::hours(25)).is_none());
        assert!(cs2.load("wb_resp_keep", now + Duration::hours(25)).is_some());
        let _ = std::fs::remove_file(&path);
    }
}
