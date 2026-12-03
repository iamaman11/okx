//! Immutable content-addressed research artifacts and causal strategy replay.
pub mod economic_audit;
pub mod economics;
pub mod graph_grid;
pub mod graph_grid_anchor_transfer;
pub mod graph_grid_oos_multi_period;
pub mod graph_grid_oos_temporal;
pub mod graph_signal;
pub mod joint_graph;
pub mod portfolio_replay;
pub mod strategy_registry;
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock, Weak},
};
#[derive(Debug, thiserror::Error)]
pub enum ResearchError {
    #[error("research storage: {0}")]
    Io(#[from] std::io::Error),
    #[error("research serialization: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("invalid artifact identity")]
    InvalidArtifactId,
    #[error("artifact content does not match identity")]
    ArtifactIdentityMismatch,
    #[error("artifact exceeds the read limit")]
    ArtifactReadLimit,
    #[error("RESEARCH_STORAGE_BYTE_QUOTA_EXCEEDED:used={used},new={additional},limit={limit}")]
    StorageByteQuotaExceeded {
        used: u64,
        additional: u64,
        limit: u64,
    },
    #[error("RESEARCH_STORAGE_INVENTORY_LIMIT")]
    StorageInventoryLimit,
    #[error("RESEARCH_STORAGE_UNSAFE_ENTRY")]
    StorageUnsafeEntry,
    #[error("RESEARCH_STORAGE_LOCK_POISONED")]
    StorageLockPoisoned,
}
const EVIDENCE_DIR: &str = "evidence";
const SOURCE_CACHE_DIR: &str = "source-cache";
/// Logical SHA payload bytes (not SQLite or filesystem allocation overhead).
pub const DEFAULT_RESEARCH_STORAGE_BYTE_LIMIT: u64 = 8 * 1024 * 1024 * 1024;
const MAX_STORAGE_INVENTORY_ENTRIES: usize = 1_000_000;
const MAX_EVIDENCE_INVENTORY_ENTRIES: usize = 65_536;
const MAX_EVIDENCE_ONE_SHOT: usize = 8_192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArtifactStorageStats {
    pub used_bytes: u64,
    pub max_bytes: u64,
    pub evidence_files: u64,
    pub source_files: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct StorageCounts {
    used_bytes: u64,
    evidence_files: u64,
    source_files: u64,
}

#[derive(Debug, Default)]
struct StorageInventory {
    counts: Option<StorageCounts>,
}

fn root_storage_inventory(root: &Path) -> Arc<Mutex<StorageInventory>> {
    static ROOTS: OnceLock<Mutex<BTreeMap<PathBuf, Weak<Mutex<StorageInventory>>>>> =
        OnceLock::new();
    let registry = ROOTS.get_or_init(|| Mutex::new(BTreeMap::new()));
    // Existing instances retain the same process-local publication mutex;
    // completed test roots do not accumulate indefinitely in the registry.
    let mut roots = registry.lock().unwrap_or_else(|error| error.into_inner());
    roots.retain(|_, handle| handle.strong_count() > 0);
    if let Some(shared) = roots.get(root).and_then(Weak::upgrade) {
        return shared;
    }
    let shared = Arc::new(Mutex::new(StorageInventory::default()));
    roots.insert(root.to_owned(), Arc::downgrade(&shared));
    shared
}

fn count_storage_files(root: &Path) -> Result<StorageCounts, ResearchError> {
    let mut counts = StorageCounts::default();
    let mut entries = 0;
    for (directory, evidence) in [(EVIDENCE_DIR, true), (SOURCE_CACHE_DIR, false)] {
        let path = root.join(directory);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(ResearchError::StorageUnsafeEntry),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }
        let files = match fs::read_dir(&path) {
            Ok(files) => files,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in files {
            let entry = entry?;
            entries += 1;
            if entries > MAX_STORAGE_INVENTORY_ENTRIES {
                return Err(ResearchError::StorageInventoryLimit);
            }
            let metadata = fs::symlink_metadata(entry.path())?;
            if !metadata.is_file() {
                return Err(ResearchError::StorageUnsafeEntry);
            }
            counts.used_bytes = counts
                .used_bytes
                .checked_add(metadata.len())
                .ok_or(ResearchError::StorageInventoryLimit)?;
            if evidence {
                counts.evidence_files += 1;
            } else {
                counts.source_files += 1;
            }
        }
    }
    Ok(counts)
}

impl StorageInventory {
    fn counts(&mut self, root: &Path) -> Result<&mut StorageCounts, ResearchError> {
        if self.counts.is_none() {
            self.counts = Some(count_storage_files(root)?);
        }
        Ok(self.counts.as_mut().expect("initialized above"))
    }
}
pub fn sha256_bytes(value: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(value))
}
pub fn canonical_sha256<T: Serialize>(value: &T) -> Result<String, ResearchError> {
    Ok(sha256_bytes(&serde_json::to_vec(value)?))
}
#[derive(Debug, Clone)]
pub struct ResearchArtifactStore {
    root: PathBuf,
    max_bytes: u64,
    storage: Arc<Mutex<StorageInventory>>,
}

/// Freezes SHA publication and deletion for one Research root. Obtain only
/// under the Research catalog retention lease, and keep it through the
/// catalog root scan and all orphan deletions.
pub struct EvidenceCollectionGuard<'a> {
    store: &'a ResearchArtifactStore,
    inventory: MutexGuard<'a, StorageInventory>,
}

impl EvidenceCollectionGuard<'_> {
    /// One bounded and sorted filesystem snapshot, suitable for a startup-
    /// only orphan sweep. Refuses malformed names rather than partially
    /// deleting if ownership or the inventory budget cannot be proven.
    pub fn inventory_evidence(&self, limit: usize) -> Result<Vec<String>, ResearchError> {
        if !(1..=MAX_EVIDENCE_ONE_SHOT).contains(&limit) {
            return Err(ResearchError::StorageInventoryLimit);
        }
        let mut ids = Vec::new();
        let directory = self.store.evidence_dir();
        match fs::symlink_metadata(&directory) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(ResearchError::StorageUnsafeEntry),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(ids),
            Err(error) => return Err(error.into()),
        }
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(ids),
            Err(error) => return Err(error.into()),
        };
        let mut examined = 0usize;
        for entry in entries {
            let entry = entry?;
            examined += 1;
            if examined > MAX_EVIDENCE_INVENTORY_ENTRIES {
                return Err(ResearchError::StorageInventoryLimit);
            }
            if !fs::symlink_metadata(entry.path())?.is_file() {
                return Err(ResearchError::StorageUnsafeEntry);
            }
            let filename = entry.file_name();
            let name = filename.to_str().ok_or(ResearchError::StorageUnsafeEntry)?;
            if let Some(hex) = name.strip_suffix(".json") {
                let id = format!("sha256:{hex}");
                validate_sha256_id(&id).map_err(|_| ResearchError::StorageUnsafeEntry)?;
                ids.push(id);
                if ids.len() > limit {
                    return Err(ResearchError::StorageInventoryLimit);
                }
                continue;
            }
            // The atomic publisher may leave a temp file after a crash.
            // Count its occupied bytes but never treat it as a SHA orphan.
            let Some((hex, suffix)) = name.split_once(".tmp-") else {
                return Err(ResearchError::StorageUnsafeEntry);
            };
            validate_sha256_id(&format!("sha256:{hex}"))
                .map_err(|_| ResearchError::StorageUnsafeEntry)?;
            let Some((pid, counter)) = suffix.split_once('-') else {
                return Err(ResearchError::StorageUnsafeEntry);
            };
            if pid.is_empty()
                || counter.is_empty()
                || !pid.bytes().all(|byte| byte.is_ascii_digit())
                || !counter.bytes().all(|byte| byte.is_ascii_digit())
            {
                return Err(ResearchError::StorageUnsafeEntry);
            }
        }
        ids.sort_unstable();
        Ok(ids)
    }

    /// Called only after the catalog's live-root reachability proof. Does
    /// not accept paths or arbitrary filenames.
    pub fn remove_evidence(&mut self, id: &str) -> Result<(), ResearchError> {
        let directory = self.store.evidence_dir();
        match fs::symlink_metadata(&directory) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(ResearchError::StorageUnsafeEntry),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        }
        let path = directory.join(format!("{}.json", sha256_hex(id)?));
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => metadata,
            Ok(_) => return Err(ResearchError::StorageUnsafeEntry),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.inventory.counts = None;
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        // Fill the cache *before* deleting, so subtraction remains correct
        // after startup or a previously interrupted publication.
        self.inventory.counts(&self.store.root)?;
        fs::remove_file(&path)?;
        if let Some(counts) = self.inventory.counts.as_mut() {
            if let (Some(bytes), Some(files)) = (
                counts.used_bytes.checked_sub(metadata.len()),
                counts.evidence_files.checked_sub(1),
            ) {
                counts.used_bytes = bytes;
                counts.evidence_files = files;
            } else {
                self.inventory.counts = None;
            }
        }
        Ok(())
    }
}

impl ResearchArtifactStore {
    pub fn begin_evidence_collection(&self) -> Result<EvidenceCollectionGuard<'_>, ResearchError> {
        Ok(EvidenceCollectionGuard {
            store: self,
            inventory: self
                .storage
                .lock()
                .map_err(|_| ResearchError::StorageLockPoisoned)?,
        })
    }
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self::at_with_byte_limit(root, DEFAULT_RESEARCH_STORAGE_BYTE_LIMIT)
    }

    /// Test/owner configuration; multiple handles for the same Research root
    /// share a publication lock and physical occupancy counter.
    pub fn at_with_byte_limit(root: impl Into<PathBuf>, max_bytes: u64) -> Self {
        let root = root.into();
        // Canonicalize a preexisting root, or its nearest existing parent
        // while a new Research root is not yet created. This preserves a
        // shared capacity fence across two handles to a new relative root.
        let absolute = if root.is_absolute() {
            root.clone()
        } else {
            std::env::current_dir().unwrap_or_default().join(&root)
        };
        let mut ancestor = absolute.as_path();
        let mut unresolved = Vec::new();
        let key = loop {
            if let Ok(mut canonical) = fs::canonicalize(ancestor) {
                for component in unresolved.iter().rev() {
                    canonical.push(component);
                }
                break canonical;
            }
            match (ancestor.file_name(), ancestor.parent()) {
                (Some(name), Some(parent)) if parent != ancestor => {
                    unresolved.push(name.to_os_string());
                    ancestor = parent;
                }
                _ => break absolute.clone(),
            }
        };
        Self {
            root,
            max_bytes,
            storage: root_storage_inventory(&key),
        }
    }

    /// Snapshot of *logical file sizes* in Research SHA directories. The
    /// counter includes unfinished temporary files left after a crash.
    pub fn storage_stats(&self) -> Result<ArtifactStorageStats, ResearchError> {
        let mut storage = self
            .storage
            .lock()
            .map_err(|_| ResearchError::StorageLockPoisoned)?;
        let counts = *storage.counts(&self.root)?;
        Ok(ArtifactStorageStats {
            used_bytes: counts.used_bytes,
            max_bytes: self.max_bytes,
            evidence_files: counts.evidence_files,
            source_files: counts.source_files,
        })
    }

    fn publish_metered(
        &self,
        path: &Path,
        bytes: &[u8],
        evidence: bool,
    ) -> Result<(), ResearchError> {
        let mut storage = self
            .storage
            .lock()
            .map_err(|_| ResearchError::StorageLockPoisoned)?;
        let directory = path.parent().ok_or(ResearchError::InvalidArtifactId)?;
        match fs::symlink_metadata(directory) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(ResearchError::StorageUnsafeEntry),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        // Identical SHA files are reusable even when an old Research root
        // already exceeds its cap. Never overwrite an existing identity.
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() => return publish_atomic_verified(path, bytes),
            Ok(_) => return Err(ResearchError::StorageUnsafeEntry),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let counts = storage.counts(&self.root)?;
        let additional =
            u64::try_from(bytes.len()).map_err(|_| ResearchError::StorageInventoryLimit)?;
        if counts
            .used_bytes
            .checked_add(additional)
            .is_none_or(|sum| sum > self.max_bytes)
        {
            return Err(ResearchError::StorageByteQuotaExceeded {
                used: counts.used_bytes,
                additional,
                limit: self.max_bytes,
            });
        }
        if let Err(error) = publish_atomic_verified(path, bytes) {
            // Re-inventory after IO failures: a partial temporary file may
            // have consumed disk bytes before the error was reported.
            storage.counts = None;
            return Err(error);
        }
        let counts = storage.counts(&self.root)?;
        counts.used_bytes += additional;
        if evidence {
            counts.evidence_files += 1;
        } else {
            counts.source_files += 1;
        }
        Ok(())
    }

    pub fn evidence_dir(&self) -> PathBuf {
        self.root.join(EVIDENCE_DIR)
    }

    pub fn source_cache_dir(&self) -> PathBuf {
        self.root.join(SOURCE_CACHE_DIR)
    }

    pub fn publish_evidence<T: Serialize>(
        &self,
        value: &T,
    ) -> Result<(String, PathBuf), ResearchError> {
        let bytes = serde_json::to_vec(value)?;
        let artifact_id = sha256_bytes(&bytes);
        let path = self
            .evidence_dir()
            .join(format!("{}.json", sha256_hex(&artifact_id)?));
        self.publish_metered(&path, &bytes, true)?;
        Ok((artifact_id, path))
    }

    pub fn publish_source_bytes(
        &self,
        raw_sha256: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, ResearchError> {
        validate_sha256_id(raw_sha256)?;
        if sha256_bytes(bytes) != raw_sha256 {
            return Err(ResearchError::ArtifactIdentityMismatch);
        }
        let path = self
            .source_cache_dir()
            .join(format!("{}.bin", sha256_hex(raw_sha256)?));
        self.publish_metered(&path, bytes, false)?;
        Ok(path)
    }

    pub fn read_evidence(&self, artifact_id: &str) -> Result<Vec<u8>, ResearchError> {
        validate_sha256_id(artifact_id)?;
        let path = self
            .evidence_dir()
            .join(format!("{}.json", sha256_hex(artifact_id)?));
        let bytes = fs::read(path)?;
        if sha256_bytes(&bytes) != artifact_id {
            return Err(ResearchError::ArtifactIdentityMismatch);
        }
        Ok(bytes)
    }

    pub fn read_evidence_json<T: DeserializeOwned>(
        &self,
        artifact_id: &str,
    ) -> Result<T, ResearchError> {
        let bytes = self.read_evidence(artifact_id)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub fn read_source_bytes(&self, raw_sha256: &str) -> Result<Vec<u8>, ResearchError> {
        validate_sha256_id(raw_sha256)?;
        let path = self
            .source_cache_dir()
            .join(format!("{}.bin", sha256_hex(raw_sha256)?));
        let bytes = fs::read(path)?;
        if sha256_bytes(&bytes) != raw_sha256 {
            return Err(ResearchError::ArtifactIdentityMismatch);
        }
        Ok(bytes)
    }

    /// Bounded immutable evidence read. The byte limit is enforced on the
    /// opened file and on the actual read, before any JSON deserialization.
    pub fn read_evidence_bounded(
        &self,
        artifact_id: &ArtifactId,
        max_bytes: u64,
    ) -> Result<Vec<u8>, ResearchError> {
        let path = self
            .evidence_dir()
            .join(format!("{}.json", sha256_hex(artifact_id.as_str())?));
        read_verified_bytes_bounded(&path, artifact_id.as_str(), max_bytes)
    }

    /// Reads an immutable source from a caller-selected content address,
    /// bounding both filesystem I/O and memory independently of storage quota.
    pub fn read_source_bytes_bounded(
        &self,
        raw_sha256: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>, ResearchError> {
        let path = self
            .source_cache_dir()
            .join(format!("{}.bin", sha256_hex(raw_sha256)?));
        read_verified_bytes_bounded(&path, raw_sha256, max_bytes)
    }
}

fn read_verified_bytes_bounded(
    path: &Path,
    expected: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, ResearchError> {
    let directory = path.parent().ok_or(ResearchError::InvalidArtifactId)?;
    if !fs::symlink_metadata(directory)?.is_dir() || !fs::symlink_metadata(path)?.is_file() {
        return Err(ResearchError::StorageUnsafeEntry);
    }
    let file = fs::File::open(path)?;
    if file.metadata()?.len() > max_bytes {
        return Err(ResearchError::ArtifactReadLimit);
    }
    let mut bytes = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(ResearchError::ArtifactReadLimit);
    }
    if sha256_bytes(&bytes) != expected {
        return Err(ResearchError::ArtifactIdentityMismatch);
    }
    Ok(bytes)
}

/// A validated content address, distinct from domain-specific result hashes.
/// Construction and deserialization share the store's canonical SHA validator.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "String")]
pub struct ArtifactId(String);

impl ArtifactId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ArtifactId {
    type Error = ResearchError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        validate_sha256_id(&value)?;
        Ok(Self(value))
    }
}

impl TryFrom<&str> for ArtifactId {
    type Error = ResearchError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        validate_sha256_id(value)?;
        Ok(Self(value.to_owned()))
    }
}

impl std::fmt::Display for ArtifactId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

fn validate_sha256_id(value: &str) -> Result<(), ResearchError> {
    sha256_hex(value).map(|_| ())
}

fn sha256_hex(value: &str) -> Result<&str, ResearchError> {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return Err(ResearchError::InvalidArtifactId);
    };
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(ResearchError::InvalidArtifactId);
    }
    Ok(hex)
}

fn publish_atomic_verified(path: &Path, bytes: &[u8]) -> Result<(), ResearchError> {
    if path.exists() {
        let existing = fs::read(path)?;
        if existing == bytes {
            return Ok(());
        }
        return Err(ResearchError::ArtifactIdentityMismatch);
    }

    let parent = path.parent().ok_or(ResearchError::InvalidArtifactId)?;
    fs::create_dir_all(parent)?;
    if !fs::symlink_metadata(parent)?.is_dir() {
        return Err(ResearchError::StorageUnsafeEntry);
    }
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let temp = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    // A predictable PID/counter name must never permit following an existing
    // symlink or overwriting a stale crash artifact. The counter is unique
    // within this process; a collision after PID reuse fails closed.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);

    match fs::rename(&temp, path) {
        Ok(()) => Ok(()),
        Err(_error) if path.exists() => {
            let _ = fs::remove_file(&temp);
            let existing = fs::read(path)?;
            if existing == bytes {
                Ok(())
            } else {
                Err(ResearchError::ArtifactIdentityMismatch)
            }
        }
        Err(error) => {
            let _ = fs::remove_file(&temp);
            Err(error.into())
        }
    }
}

impl ResearchArtifactStore {
    /// Delete only a caller-selected, validated content address after retention reachability checks.
    pub fn remove_evidence(&self, id: &str) -> Result<(), ResearchError> {
        self.begin_evidence_collection()?.remove_evidence(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_root(label: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "okx-storage-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ))
    }

    #[test]
    fn quota_counts_evidence_and_source_bytes_without_double_charging_shared_sha() {
        let root = test_root("quota");
        let evidence_bytes = serde_json::to_vec(&vec![1, 2, 3]).unwrap();
        let source = b"sealed-source";
        let limit = (evidence_bytes.len() + source.len()) as u64;
        let store = ResearchArtifactStore::at_with_byte_limit(&root, limit);
        let (id, _) = store.publish_evidence(&vec![1, 2, 3]).unwrap();
        let source_id = sha256_bytes(source);
        store.publish_source_bytes(&source_id, source).unwrap();
        let stats = store.storage_stats().unwrap();
        assert_eq!(stats.used_bytes, limit);
        assert_eq!(stats.max_bytes, limit);
        assert_eq!((stats.evidence_files, stats.source_files), (1, 1));

        // A distinct handle, a reopened handle and a clone must share the
        // exact same immutable identities even at the hard byte cap.
        let other = ResearchArtifactStore::at_with_byte_limit(&root, limit);
        assert_eq!(other.publish_evidence(&vec![1, 2, 3]).unwrap().0, id);
        other.publish_source_bytes(&source_id, source).unwrap();
        assert!(matches!(
            store.publish_evidence(&vec![9]).unwrap_err(),
            ResearchError::StorageByteQuotaExceeded { .. }
        ));
        assert!(matches!(
            other
                .publish_source_bytes(&sha256_bytes(b"x"), b"x")
                .unwrap_err(),
            ResearchError::StorageByteQuotaExceeded { .. }
        ));
        assert_eq!(store.storage_stats().unwrap().used_bytes, limit);
        drop(store);
        drop(other);
        assert_eq!(
            ResearchArtifactStore::at_with_byte_limit(&root, limit)
                .storage_stats()
                .unwrap()
                .used_bytes,
            limit
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn quota_rescans_restarted_root_and_accounts_for_abandoned_temp_bytes() {
        let root = test_root("restart");
        let store = ResearchArtifactStore::at_with_byte_limit(&root, 64);
        let (_, path) = store.publish_evidence(&vec![4, 5]).unwrap();
        let payload_len = fs::metadata(&path).unwrap().len();
        drop(store);
        fs::write(
            root.join(EVIDENCE_DIR).join("uncommitted.tmp-9"),
            b"partial",
        )
        .unwrap();
        let store = ResearchArtifactStore::at_with_byte_limit(&root, payload_len + 7);
        let stats = store.storage_stats().unwrap();
        assert_eq!(stats.used_bytes, payload_len + 7);
        assert_eq!(stats.evidence_files, 2);
        assert!(matches!(
            store.publish_evidence(&vec![6]).unwrap_err(),
            ResearchError::StorageByteQuotaExceeded { .. }
        ));
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn startup_orphan_inventory_only_returns_canonical_sha_files() {
        let root = test_root("inventory");
        let store = ResearchArtifactStore::at(&root);
        let (first, _) = store.publish_evidence(&serde_json::json!({"a":1})).unwrap();
        let (second, _) = store.publish_evidence(&serde_json::json!({"b":2})).unwrap();
        let temp_name = format!("{}.tmp-1-9", first.trim_start_matches("sha256:"));
        drop(store);
        fs::write(root.join(EVIDENCE_DIR).join(temp_name), b"partial").unwrap();
        let store = ResearchArtifactStore::at(&root);
        let mut guard = store.begin_evidence_collection().unwrap();
        let expected = {
            let mut values = vec![first.clone(), second.clone()];
            values.sort();
            values
        };
        assert_eq!(guard.inventory_evidence(2).unwrap(), expected);
        assert!(matches!(
            guard.inventory_evidence(1).unwrap_err(),
            ResearchError::StorageInventoryLimit
        ));
        fs::write(root.join(EVIDENCE_DIR).join("not-a-sha.json"), b"bad").unwrap();
        assert!(matches!(
            guard.inventory_evidence(2).unwrap_err(),
            ResearchError::StorageUnsafeEntry
        ));
        fs::remove_file(root.join(EVIDENCE_DIR).join("not-a-sha.json")).unwrap();
        guard.remove_evidence(&first).unwrap();
        assert_eq!(guard.inventory_evidence(2).unwrap(), vec![second]);
        drop(guard);
        assert_eq!(store.storage_stats().unwrap().evidence_files, 2);
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_research_sha_directories_are_never_followed() {
        use std::os::unix::fs::symlink;
        let root = test_root("symlink");
        let outside = test_root("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        symlink(&outside, root.join(EVIDENCE_DIR)).unwrap();
        let store = ResearchArtifactStore::at(&root);
        assert!(matches!(
            store.publish_evidence(&vec![1]).unwrap_err(),
            ResearchError::StorageUnsafeEntry
        ));
        assert!(matches!(
            store.storage_stats().unwrap_err(),
            ResearchError::StorageUnsafeEntry
        ));
        assert!(matches!(
            store
                .begin_evidence_collection()
                .unwrap()
                .inventory_evidence(8)
                .unwrap_err(),
            ResearchError::StorageUnsafeEntry
        ));
        fs::remove_file(root.join(EVIDENCE_DIR)).unwrap();
        symlink(&outside, root.join(SOURCE_CACHE_DIR)).unwrap();
        let source = b"source";
        assert!(matches!(
            store
                .publish_source_bytes(&sha256_bytes(source), source)
                .unwrap_err(),
            ResearchError::StorageUnsafeEntry
        ));
        drop(store);
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(outside).unwrap();
    }

    #[test]
    fn immutable_artifact_detects_corruption_and_path_escape() {
        let root = std::env::temp_dir().join(format!("okx-artifact-{}", std::process::id()));
        let store = ResearchArtifactStore::at(root);
        let (id, path) = store.publish_evidence(&vec![1, 2, 3]).unwrap();
        assert_eq!(
            store.read_evidence_json::<Vec<i32>>(&id).unwrap(),
            vec![1, 2, 3]
        );
        assert!(store.read_evidence("../escape").is_err());
        std::fs::write(&path, b"corrupt").unwrap();
        assert!(store.read_evidence(&id).is_err());
        std::fs::remove_file(path).unwrap();
    }
}

#[cfg(test)]
mod artifact_id_tests {
    use super::*;

    #[test]
    fn typed_addresses_and_bounded_reads_verify_actual_bytes() {
        let root = std::env::temp_dir().join(format!(
            "okx-bounded-evidence-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = ResearchArtifactStore::at(&root);
        let (text, path) = store.publish_evidence(&vec![1u8, 2, 3]).unwrap();
        let id = ArtifactId::try_from(text.as_str()).unwrap();
        let bytes = store.read_evidence(id.as_str()).unwrap();
        assert_eq!(
            store
                .read_evidence_bounded(&id, bytes.len() as u64)
                .unwrap(),
            bytes
        );
        assert!(matches!(
            store.read_evidence_bounded(&id, bytes.len() as u64 - 1),
            Err(ResearchError::ArtifactReadLimit)
        ));
        let wire = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<ArtifactId>(&wire).unwrap(), id);
        for bad in [
            "sha256:short".to_owned(),
            text.to_uppercase(),
            format!("sha256:{}", "g".repeat(64)),
        ] {
            assert!(ArtifactId::try_from(bad.as_str()).is_err());
            assert!(serde_json::from_value::<ArtifactId>(serde_json::json!(bad)).is_err());
        }
        std::fs::write(path, b"wrong").unwrap();
        assert!(matches!(
            store.read_evidence_bounded(&id, 100),
            Err(ResearchError::ArtifactIdentityMismatch)
        ));
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
