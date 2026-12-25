use bytes::Bytes;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchState {
    /// Durable and safe to attempt for the first time.
    Ready,
    /// Write-ahead intent persisted before network dispatch.
    DispatchIntent,
    /// A response was durably recorded.
    Complete,
    /// Dispatch may have happened, so recovery must never replay it.
    Unknown,
}

#[derive(Debug, Clone, Copy)]
pub struct SpoolQuota {
    pub max_entries: usize,
    pub max_bytes: u64,
    pub max_item_bytes: u64,
}

impl Default for SpoolQuota {
    fn default() -> Self {
        Self {
            max_entries: 1_000,
            max_bytes: 256 * 1024 * 1024,
            max_item_bytes: 32 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DispatchMeta {
    id: Uuid,
    state: DispatchState,
    payload_len: u64,
    sha256: String,
    created_unix_ms: u128,
}

#[derive(Debug, Default)]
struct DispatchInner {
    records: BTreeMap<Uuid, DispatchMeta>,
    payload_bytes: u64,
}

/// A write-ahead dispatch spool. A crash after `begin_dispatch` is recovered as `Unknown`,
/// which is excluded from `ready_ids` and cannot be replayed accidentally.
pub struct DispatchSpool {
    root: PathBuf,
    quota: SpoolQuota,
    inner: Mutex<DispatchInner>,
}

impl DispatchSpool {
    pub fn open(root: impl AsRef<Path>, quota: SpoolQuota) -> Result<Self, SpoolError> {
        let root = root.as_ref().to_path_buf();
        create_private_dir(&root)?;
        cleanup_temps(&root)?;
        let mut inner = DispatchInner::default();
        let mut manifests = Vec::new();
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("json")
                && path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| stem.starts_with("dispatch-"))
            {
                manifests.push(path);
            }
        }
        manifests.sort();
        let mut referenced = BTreeMap::new();
        for manifest in manifests {
            if !is_regular_file(&manifest) {
                continue;
            }
            let Ok(mut file) = File::open(&manifest) else {
                continue;
            };
            let mut bytes = Vec::new();
            if file.read_to_end(&mut bytes).is_err() {
                continue;
            }
            let Ok(mut meta) = serde_json::from_slice::<DispatchMeta>(&bytes) else {
                let _ = fs::remove_file(&manifest);
                continue;
            };
            let Ok(id_from_path) = parse_dispatch_id(&manifest) else {
                let _ = fs::remove_file(&manifest);
                continue;
            };
            if id_from_path != meta.id || meta.payload_len > quota.max_item_bytes {
                let _ = fs::remove_file(&manifest);
                continue;
            }
            let payload_path = dispatch_payload_path(&root, meta.id);
            if !is_regular_file(&payload_path) {
                let _ = fs::remove_file(&manifest);
                continue;
            }
            let Ok(payload_meta) = fs::symlink_metadata(&payload_path) else {
                let _ = fs::remove_file(&manifest);
                continue;
            };
            if payload_meta.len() != meta.payload_len {
                let _ = fs::remove_file(&manifest);
                continue;
            }
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            if meta.state == DispatchState::DispatchIntent {
                meta.state = DispatchState::Unknown;
                write_json_atomic(&root, &manifest, &meta)?;
            }
            if matches!(meta.state, DispatchState::Complete | DispatchState::Unknown)
                && now_ms.saturating_sub(meta.created_unix_ms) > 3_600_000
            {
                let _ = fs::remove_file(&payload_path);
                let _ = fs::remove_file(&manifest);
                continue;
            }
            inner.payload_bytes = inner.payload_bytes.saturating_add(meta.payload_len);
            inner.records.insert(meta.id, meta.clone());
            referenced.insert(payload_path, ());
        }
        // Remove payloads left between the payload write and manifest commit.
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("body")
                && path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| stem.starts_with("dispatch-"))
                && !referenced.contains_key(&path)
            {
                fs::remove_file(path)?;
            }
        }
        Ok(Self {
            root,
            quota,
            inner: Mutex::new(inner),
        })
    }

    pub fn enqueue(&self, payload: &[u8]) -> Result<Uuid, SpoolError> {
        let payload_len = payload.len() as u64;
        if payload_len > self.quota.max_item_bytes {
            return Err(SpoolError::ItemTooLarge {
                size: payload_len,
                limit: self.quota.max_item_bytes,
            });
        }
        let mut inner = self.inner.lock();
        if inner.records.len() >= self.quota.max_entries
            || inner.payload_bytes.saturating_add(payload_len) > self.quota.max_bytes
        {
            return Err(SpoolError::QuotaExceeded);
        }
        let id = Uuid::new_v4();
        let body_path = dispatch_payload_path(&self.root, id);
        let manifest_path = dispatch_manifest_path(&self.root, id);
        write_atomic(&self.root, &body_path, payload)?;
        let meta = DispatchMeta {
            id,
            state: DispatchState::Ready,
            payload_len,
            sha256: sha256_hex(payload),
            created_unix_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
        };
        if let Err(error) = write_json_atomic(&self.root, &manifest_path, &meta) {
            let _ = fs::remove_file(body_path);
            return Err(error);
        }
        inner.payload_bytes = inner.payload_bytes.saturating_add(payload_len);
        inner.records.insert(id, meta);
        Ok(id)
    }

    /// Zero-copy enqueue from an existing regular temp file (same filesystem rename + streaming SHA-256).
    pub fn enqueue_file(&self, src_path: &Path) -> Result<Uuid, SpoolError> {
        if !is_regular_file(src_path) {
            return Err(SpoolError::CorruptRecord);
        }
        let payload_len = fs::symlink_metadata(src_path)?.len();
        if payload_len > self.quota.max_item_bytes {
            return Err(SpoolError::ItemTooLarge {
                size: payload_len,
                limit: self.quota.max_item_bytes,
            });
        }
        // Reserve quota under the lock, then hash/copy outside the lock so concurrent
        // spool operations never stall on large SHA-256 or cross-device copies.
        {
            let mut inner = self.inner.lock();
            if inner.records.len() >= self.quota.max_entries
                || inner.payload_bytes.saturating_add(payload_len) > self.quota.max_bytes
            {
                return Err(SpoolError::QuotaExceeded);
            }
            inner.payload_bytes = inner.payload_bytes.saturating_add(payload_len);
        }
        struct QuotaRollback<'a> {
            inner: &'a Mutex<DispatchInner>,
            bytes: u64,
            committed: bool,
        }
        impl Drop for QuotaRollback<'_> {
            fn drop(&mut self) {
                if !self.committed {
                    let mut inner = self.inner.lock();
                    inner.payload_bytes = inner.payload_bytes.saturating_sub(self.bytes);
                }
            }
        }
        let mut rollback = QuotaRollback {
            inner: &self.inner,
            bytes: payload_len,
            committed: false,
        };
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut file = File::open(src_path)?;
        let mut counted = 0u64;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            counted = counted.saturating_add(n as u64);
            if counted > self.quota.max_item_bytes {
                return Err(SpoolError::ItemTooLarge {
                    size: counted,
                    limit: self.quota.max_item_bytes,
                });
            }
            hasher.update(&buf[..n]);
        }
        drop(file);
        if counted != payload_len {
            return Err(SpoolError::CorruptRecord);
        }
        let sha256 = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();

        let id = Uuid::new_v4();
        let body_path = dispatch_payload_path(&self.root, id);
        let manifest_path = dispatch_manifest_path(&self.root, id);
        if let Err(err) = fs::rename(src_path, &body_path) {
            // Fallback for cross-device move without buffering the whole payload in RAM.
            let mut src = File::open(src_path)?;
            let mut dst = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&body_path)?;
            if let Err(copy_err) = io::copy(&mut src, &mut dst) {
                drop(src);
                drop(dst);
                let _ = fs::remove_file(&body_path);
                return Err(copy_err.into());
            }
            if let Err(sync_err) = dst.sync_all() {
                drop(src);
                drop(dst);
                let _ = fs::remove_file(&body_path);
                return Err(sync_err.into());
            }
            drop(src);
            drop(dst);
            let _ = err;
            let _ = fs::remove_file(src_path);
        }
        sync_dir(&self.root)?;
        let meta = DispatchMeta {
            id,
            state: DispatchState::Ready,
            payload_len: counted,
            sha256,
            created_unix_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
        };
        if let Err(error) = write_json_atomic(&self.root, &manifest_path, &meta) {
            let _ = fs::remove_file(&body_path);
            return Err(error);
        }
        let mut inner = self.inner.lock();
        inner.records.insert(id, meta);
        rollback.committed = true;
        Ok(id)
    }

    pub fn payload_path(&self, id: Uuid) -> Result<PathBuf, SpoolError> {
        let inner = self.inner.lock();
        if !inner.records.contains_key(&id) {
            return Err(SpoolError::NotFound);
        }
        let path = dispatch_payload_path(&self.root, id);
        if !is_regular_file(&path) {
            return Err(SpoolError::CorruptRecord);
        }
        Ok(path)
    }

    /// Persist intent before any external side effect. Calling this twice is rejected.
    pub fn begin_dispatch(&self, id: Uuid) -> Result<(), SpoolError> {
        self.transition(id, DispatchState::Ready, DispatchState::DispatchIntent)
    }

    pub fn mark_complete(&self, id: Uuid) -> Result<(), SpoolError> {
        self.transition(id, DispatchState::DispatchIntent, DispatchState::Complete)
    }

    pub fn mark_unknown(&self, id: Uuid) -> Result<(), SpoolError> {
        self.transition(id, DispatchState::DispatchIntent, DispatchState::Unknown)
    }

    fn transition(
        &self,
        id: Uuid,
        from: DispatchState,
        to: DispatchState,
    ) -> Result<(), SpoolError> {
        let mut inner = self.inner.lock();
        let meta = inner.records.get_mut(&id).ok_or(SpoolError::NotFound)?;
        if meta.state != from {
            return Err(SpoolError::InvalidTransition {
                from: meta.state,
                to,
            });
        }
        let mut next = meta.clone();
        next.state = to;
        write_json_atomic(&self.root, &dispatch_manifest_path(&self.root, id), &next)?;
        *meta = next;
        Ok(())
    }

    pub fn state(&self, id: Uuid) -> Result<DispatchState, SpoolError> {
        self.inner
            .lock()
            .records
            .get(&id)
            .map(|meta| meta.state)
            .ok_or(SpoolError::NotFound)
    }

    pub fn ready_ids(&self) -> Vec<Uuid> {
        self.inner
            .lock()
            .records
            .values()
            .filter(|meta| meta.state == DispatchState::Ready)
            .map(|meta| meta.id)
            .collect()
    }

    pub fn read_payload(&self, id: Uuid) -> Result<Bytes, SpoolError> {
        let meta = self
            .inner
            .lock()
            .records
            .get(&id)
            .cloned()
            .ok_or(SpoolError::NotFound)?;
        let path = dispatch_payload_path(&self.root, id);
        if !is_regular_file(&path) || meta.payload_len > self.quota.max_item_bytes {
            return Err(SpoolError::CorruptRecord);
        }
        let mut payload = Vec::with_capacity(meta.payload_len as usize);
        File::open(path)?
            .take(meta.payload_len.saturating_add(1))
            .read_to_end(&mut payload)?;
        if payload.len() as u64 != meta.payload_len || sha256_hex(&payload) != meta.sha256 {
            return Err(SpoolError::CorruptRecord);
        }
        Ok(Bytes::from(payload))
    }

    pub fn remove(&self, id: Uuid) -> Result<(), SpoolError> {
        let mut inner = self.inner.lock();
        let meta = inner
            .records
            .get(&id)
            .cloned()
            .ok_or(SpoolError::NotFound)?;
        fs::remove_file(dispatch_manifest_path(&self.root, id))?;
        sync_dir(&self.root)?;
        inner.records.remove(&id);
        inner.payload_bytes = inner.payload_bytes.saturating_sub(meta.payload_len);
        match fs::remove_file(dispatch_payload_path(&self.root, id)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    pub fn payload_bytes(&self) -> u64 {
        self.inner.lock().payload_bytes
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResponseRef {
    pub id: Uuid,
    pub len: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoredField {
    Inline(Bytes),
    Spool(ResponseRef),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ResponseMeta {
    reference: ResponseRef,
}

#[derive(Debug, Default)]
struct ResponseInner {
    records: BTreeMap<Uuid, ResponseRef>,
    bytes: u64,
}

/// Stores small response fields in memory and large fields in a private durable spool.
pub struct ResponseSpool {
    root: PathBuf,
    inline_threshold: usize,
    max_bytes: u64,
    inner: Mutex<ResponseInner>,
}

impl ResponseSpool {
    pub fn open(
        root: impl AsRef<Path>,
        inline_threshold: usize,
        max_bytes: u64,
    ) -> Result<Self, SpoolError> {
        let root = root.as_ref().to_path_buf();
        create_private_dir(&root)?;
        cleanup_temps(&root)?;
        let mut inner = ResponseInner::default();
        let mut referenced = BTreeMap::new();
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json")
                || !path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| stem.starts_with("response-"))
            {
                continue;
            }
            if !is_regular_file(&path) {
                continue;
            }
            let Ok(raw) = fs::read(&path) else {
                continue;
            };
            let Ok(meta) = serde_json::from_slice::<ResponseMeta>(&raw) else {
                continue;
            };
            let Ok(id) = parse_response_id(&path) else {
                continue;
            };
            if meta.reference.id != id || meta.reference.len > max_bytes {
                continue;
            }
            let body = response_body_path(&root, id);
            if !is_regular_file(&body) {
                continue;
            }
            let Ok(file_meta) = fs::symlink_metadata(&body) else {
                continue;
            };
            if file_meta.len() != meta.reference.len {
                continue;
            }
            inner.bytes = inner.bytes.saturating_add(meta.reference.len);
            inner.records.insert(id, meta.reference.clone());
            referenced.insert(body, ());
        }
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) == Some("body")
                && path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| stem.starts_with("response-"))
                && !referenced.contains_key(&path)
            {
                fs::remove_file(path)?;
            }
        }
        Ok(Self {
            root,
            inline_threshold,
            max_bytes,
            inner: Mutex::new(inner),
        })
    }

    pub fn store_field(&self, bytes: &[u8]) -> Result<StoredField, SpoolError> {
        if bytes.len() <= self.inline_threshold {
            return Ok(StoredField::Inline(Bytes::copy_from_slice(bytes)));
        }
        let len = bytes.len() as u64;
        let mut inner = self.inner.lock();
        if inner.bytes.saturating_add(len) > self.max_bytes {
            return Err(SpoolError::QuotaExceeded);
        }
        let id = Uuid::new_v4();
        let reference = ResponseRef {
            id,
            len,
            sha256: sha256_hex(bytes),
        };
        let body_path = response_body_path(&self.root, id);
        write_atomic(&self.root, &body_path, bytes)?;
        let meta = ResponseMeta {
            reference: reference.clone(),
        };
        if let Err(error) =
            write_json_atomic(&self.root, &response_manifest_path(&self.root, id), &meta)
        {
            let _ = fs::remove_file(body_path);
            return Err(error);
        }
        inner.bytes = inner.bytes.saturating_add(len);
        inner.records.insert(id, reference.clone());
        Ok(StoredField::Spool(reference))
    }

    pub fn read_field(&self, reference: &ResponseRef) -> Result<Bytes, SpoolError> {
        let known = self
            .inner
            .lock()
            .records
            .get(&reference.id)
            .is_some_and(|stored| stored == reference);
        if !known {
            return Err(SpoolError::NotFound);
        }
        let body_path = response_body_path(&self.root, reference.id);
        if !is_regular_file(&body_path) || reference.len > self.max_bytes {
            return Err(SpoolError::CorruptRecord);
        }
        let mut bytes = Vec::with_capacity(reference.len as usize);
        File::open(body_path)?
            .take(reference.len.saturating_add(1))
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 != reference.len || sha256_hex(&bytes) != reference.sha256 {
            return Err(SpoolError::CorruptRecord);
        }
        Ok(Bytes::from(bytes))
    }

    pub fn remove(&self, id: Uuid) -> Result<(), SpoolError> {
        let mut inner = self.inner.lock();
        let reference = inner
            .records
            .get(&id)
            .cloned()
            .ok_or(SpoolError::NotFound)?;
        fs::remove_file(response_manifest_path(&self.root, id))?;
        sync_dir(&self.root)?;
        inner.records.remove(&id);
        inner.bytes = inner.bytes.saturating_sub(reference.len);
        match fs::remove_file(response_body_path(&self.root, id)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    pub fn bytes_on_disk(&self) -> u64 {
        self.inner.lock().bytes
    }
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

fn create_private_dir(root: &Path) -> Result<(), SpoolError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if !root.exists() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(root)?;
        }
        fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(root)?;
    }
    Ok(())
}

fn cleanup_temps(root: &Path) -> Result<(), SpoolError> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if (name.starts_with("wbtmp-") || name.starts_with("req-") || name.starts_with("up-"))
            && path.is_file()
        {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn write_atomic(root: &Path, destination: &Path, bytes: &[u8]) -> Result<(), SpoolError> {
    let temp = root.join(format!("wbtmp-{}.tmp", Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    drop(file);
    if let Err(error) = fs::rename(&temp, destination) {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    sync_dir(root)?;
    Ok(())
}

fn write_json_atomic<T: Serialize>(
    root: &Path,
    destination: &Path,
    value: &T,
) -> Result<(), SpoolError> {
    let bytes = serde_json::to_vec(value)?;
    write_atomic(root, destination, &bytes)
}

#[cfg(unix)]
fn sync_dir(root: &Path) -> Result<(), SpoolError> {
    File::open(root)?.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn sync_dir(_root: &Path) -> Result<(), SpoolError> {
    // Windows directory handles are not syncable through stable std APIs. File data and each
    // manifest are still flushed before an atomic same-volume rename.
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn dispatch_manifest_path(root: &Path, id: Uuid) -> PathBuf {
    root.join(format!("dispatch-{id}.json"))
}

fn dispatch_payload_path(root: &Path, id: Uuid) -> PathBuf {
    root.join(format!("dispatch-{id}.body"))
}

fn response_manifest_path(root: &Path, id: Uuid) -> PathBuf {
    root.join(format!("response-{id}.json"))
}

fn response_body_path(root: &Path, id: Uuid) -> PathBuf {
    root.join(format!("response-{id}.body"))
}

fn parse_dispatch_id(path: &Path) -> Result<Uuid, SpoolError> {
    parse_id(path, "dispatch-")
}

fn parse_response_id(path: &Path) -> Result<Uuid, SpoolError> {
    parse_id(path, "response-")
}

fn parse_id(path: &Path, prefix: &str) -> Result<Uuid, SpoolError> {
    let raw = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.strip_prefix(prefix))
        .ok_or(SpoolError::CorruptRecord)?;
    let parsed = Uuid::parse_str(raw).map_err(|_| SpoolError::CorruptRecord)?;
    if parsed.hyphenated().to_string() != raw {
        return Err(SpoolError::CorruptRecord);
    }
    Ok(parsed)
}

#[derive(Debug, Error)]
pub enum SpoolError {
    #[error("spool I/O: {0}")]
    Io(#[from] io::Error),
    #[error("spool metadata: {0}")]
    Json(#[from] serde_json::Error),
    #[error("spool quota exceeded")]
    QuotaExceeded,
    #[error("spool item is too large ({size} bytes; limit {limit})")]
    ItemTooLarge { size: u64, limit: u64 },
    #[error("spool record was not found")]
    NotFound,
    #[error("invalid dispatch transition from {from:?} to {to:?}")]
    InvalidTransition {
        from: DispatchState,
        to: DispatchState,
    },
    #[error("spool record is missing or corrupt")]
    CorruptRecord,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("wb-upstream-{name}-{}", Uuid::new_v4()))
    }

    #[test]
    fn dispatch_intent_recovers_as_unknown_and_is_never_replayable() {
        let root = temp_dir("recover");
        let quota = SpoolQuota::default();
        let id = {
            let spool = DispatchSpool::open(&root, quota).unwrap();
            let id = spool.enqueue(b"request").unwrap();
            assert_eq!(spool.ready_ids(), vec![id]);
            spool.begin_dispatch(id).unwrap();
            id
        };
        let recovered = DispatchSpool::open(&root, quota).unwrap();
        assert_eq!(recovered.state(id).unwrap(), DispatchState::Unknown);
        assert!(recovered.ready_ids().is_empty());
        assert_eq!(&recovered.read_payload(id).unwrap()[..], b"request");
        recovered.remove(id).unwrap();
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn state_transitions_are_durable_and_restricted() {
        let root = temp_dir("states");
        let spool = DispatchSpool::open(&root, SpoolQuota::default()).unwrap();
        let id = spool.enqueue(b"request").unwrap();
        assert!(matches!(
            spool.mark_complete(id),
            Err(SpoolError::InvalidTransition { .. })
        ));
        spool.begin_dispatch(id).unwrap();
        spool.mark_complete(id).unwrap();
        assert_eq!(spool.state(id).unwrap(), DispatchState::Complete);
        drop(spool);
        assert_eq!(
            DispatchSpool::open(&root, SpoolQuota::default())
                .unwrap()
                .state(id)
                .unwrap(),
            DispatchState::Complete
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn quotas_bound_entries_items_and_total_bytes() {
        let root = temp_dir("quota");
        let spool = DispatchSpool::open(
            &root,
            SpoolQuota {
                max_entries: 1,
                max_bytes: 4,
                max_item_bytes: 4,
            },
        )
        .unwrap();
        spool.enqueue(b"1234").unwrap();
        assert!(matches!(
            spool.enqueue(b"x"),
            Err(SpoolError::QuotaExceeded)
        ));
        assert!(matches!(
            spool.enqueue(b"12345"),
            Err(SpoolError::ItemTooLarge { .. })
        ));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn response_fields_switch_to_verified_spool_above_threshold() {
        let root = temp_dir("response");
        let spool = ResponseSpool::open(&root, 3, 20).unwrap();
        assert_eq!(
            spool.store_field(b"abc").unwrap(),
            StoredField::Inline(Bytes::from_static(b"abc"))
        );
        let StoredField::Spool(reference) = spool.store_field(b"large").unwrap() else {
            panic!("large field should be spooled")
        };
        assert_eq!(&spool.read_field(&reference).unwrap()[..], b"large");
        assert_eq!(spool.bytes_on_disk(), 5);
        spool.remove(reference.id).unwrap();
        assert_eq!(spool.bytes_on_disk(), 0);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn temp_files_are_cleaned_on_open() {
        let root = temp_dir("tmp-clean");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("wbtmp-leftover.tmp"), b"private").unwrap();
        DispatchSpool::open(&root, SpoolQuota::default()).unwrap();
        assert!(!root.join("wbtmp-leftover.tmp").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn enqueue_file_moves_payload_and_verifies_hash() {
        let root = temp_dir("enqueue-file");
        let spool = DispatchSpool::open(&root, SpoolQuota::default()).unwrap();
        let src = root.join("req-src.spool");
        let content = vec![b'a'; 128 * 1024];
        fs::write(&src, &content).unwrap();
        let id = spool.enqueue_file(&src).unwrap();
        assert!(!src.exists(), "source temp file should be moved into spool");
        let path = spool.payload_path(id).unwrap();
        assert!(path.exists());
        assert_eq!(spool.read_payload(id).unwrap().as_ref(), content.as_slice());
        spool.remove(id).unwrap();
        assert_eq!(spool.payload_bytes(), 0);
        let _ = fs::remove_dir_all(root);
    }
}
