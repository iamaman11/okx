use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use okx_github::REPOSITORY_ID;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{HostControlError, HostControlResult};

pub const INSTALLED_AGENT_PROVENANCE_SCHEMA_V1: &str = "okx.host-control.installed-agent/v1";

/// Common native provenance, not a shared release number or readiness claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct OwnerReleaseIdentity {
    repository_id: u64,
    run_id: u64,
    artifact_id: u64,
    source_head_sha: String,
    source_tree: String,
    image_sha256: String,
}

impl OwnerReleaseIdentity {
    pub(crate) fn image_sha256(&self) -> &str {
        &self.image_sha256
    }

    pub(crate) fn source_tree(&self) -> &str {
        &self.source_tree
    }

    pub(crate) fn source_head_sha(&self) -> &str {
        &self.source_head_sha
    }

    pub(crate) fn run_id(&self) -> u64 {
        self.run_id
    }

    pub(crate) fn checked(
        repository_id: u64,
        run_id: u64,
        artifact_id: u64,
        source_head_sha: &str,
        source_tree: &str,
        image_sha256: &str,
    ) -> Option<Self> {
        fn exact(value: &str, length: usize) -> bool {
            value.len() == length
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }
        if repository_id != REPOSITORY_ID
            || run_id == 0
            || artifact_id == 0
            || !exact(source_head_sha, 40)
            || !exact(source_tree, 40)
            || !exact(image_sha256, 64)
        {
            return None;
        }
        Some(Self {
            repository_id,
            run_id,
            artifact_id,
            source_head_sha: source_head_sha.to_owned(),
            source_tree: source_tree.to_owned(),
            image_sha256: image_sha256.to_owned(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledAgentProvenance {
    pub schema: String,
    pub repository_id: u64,
    pub run_id: u64,
    pub artifact_id: u64,
    pub source_head_sha: String,
    pub source_tree: String,
    pub rust_version: String,
    pub agent_sha256: String,
}

impl InstalledAgentProvenance {
    pub fn verified(
        run_id: u64,
        artifact_id: u64,
        source_head_sha: String,
        source_tree: String,
        rust_version: String,
        agent_sha256: String,
    ) -> Self {
        Self {
            schema: INSTALLED_AGENT_PROVENANCE_SCHEMA_V1.to_owned(),
            repository_id: REPOSITORY_ID,
            run_id,
            artifact_id,
            source_head_sha,
            source_tree,
            rust_version,
            agent_sha256,
        }
    }

    fn valid(&self) -> bool {
        self.schema == INSTALLED_AGENT_PROVENANCE_SCHEMA_V1
            && self.repository_id == REPOSITORY_ID
            && self.run_id != 0
            && self.artifact_id != 0
            && is_lower_hex(&self.source_head_sha, 40)
            && is_lower_hex(&self.source_tree, 40)
            && is_lower_hex(&self.agent_sha256, 64)
            && !self.rust_version.trim().is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct InstalledAgentProvenanceStore {
    path: PathBuf,
}

/// Verified on-disk Engine identity, before the public CONTROL JSON boundary.
/// Keep the legacy nullable fields and optional diagnostic exactly as emitted.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct InstalledAgentStatus {
    pub state: &'static str,
    pub reason: &'static str,
    pub binary_path: PathBuf,
    pub binary_present: bool,
    pub binary_sha256: Option<String>,
    pub provenance_path: PathBuf,
    pub provenance: Option<InstalledAgentProvenance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
}

impl InstalledAgentStatus {
    pub(crate) fn verified(&self) -> bool {
        self.state == "VERIFIED"
    }

    pub(crate) fn release_identity(&self) -> Option<OwnerReleaseIdentity> {
        let record = self.provenance.as_ref()?;
        let actual = self.binary_sha256.as_deref()?;
        if !self.verified() || actual != record.agent_sha256 {
            return None;
        }
        OwnerReleaseIdentity::checked(
            record.repository_id,
            record.run_id,
            record.artifact_id,
            &record.source_head_sha,
            &record.source_tree,
            actual,
        )
    }
}

impl InstalledAgentProvenanceStore {
    pub fn canonical() -> Self {
        Self::at(PathBuf::from(okx_host_launcher::RUNTIME_ROOT).join("installed-agent.json"))
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn save(&self, provenance: &InstalledAgentProvenance) -> HostControlResult<()> {
        let staged = self.stage(provenance)?;
        self.publish_staged(&staged)
    }

    pub(crate) fn stage(
        &self,
        provenance: &InstalledAgentProvenance,
    ) -> HostControlResult<PathBuf> {
        if !provenance.valid() {
            return Err(HostControlError::ArtifactVerification(
                "installed agent provenance is invalid",
            ));
        }

        let parent = self
            .path
            .parent()
            .ok_or(HostControlError::ArtifactVerification(
                "installed agent provenance path has no parent",
            ))?;
        fs::create_dir_all(parent)?;

        let payload = serde_json::to_vec_pretty(provenance)?;
        let temp = temp_path(&self.path);
        let mut file = File::create(&temp)?;
        file.write_all(&payload)?;
        file.sync_all()?;
        drop(file);

        Ok(temp)
    }

    pub(crate) fn publish_staged(&self, staged: &Path) -> HostControlResult<()> {
        atomic_replace(staged, &self.path)
    }

    pub(crate) fn status_snapshot(&self, binary_path: &Path) -> InstalledAgentStatus {
        let binary_present = binary_path.is_file();
        let binary_sha256 = binary_present.then(|| sha256_file(binary_path)).transpose();

        let record = match self.load() {
            Ok(value) => value,
            Err(error) => {
                return InstalledAgentStatus {
                    state: "UNKNOWN",
                    reason: "PROVENANCE_INVALID",
                    binary_path: binary_path.to_path_buf(),
                    binary_present,
                    binary_sha256: binary_sha256.ok().flatten(),
                    provenance_path: self.path.clone(),
                    provenance: None,
                    diagnostic: Some(error.to_string()),
                };
            }
        };

        let current_sha = match binary_sha256 {
            Ok(value) => value,
            Err(error) => {
                return InstalledAgentStatus {
                    state: "UNKNOWN",
                    reason: "BINARY_HASH_UNAVAILABLE",
                    binary_path: binary_path.to_path_buf(),
                    binary_present,
                    binary_sha256: None,
                    provenance_path: self.path.clone(),
                    provenance: record,
                    diagnostic: Some(error.to_string()),
                };
            }
        };

        let Some(provenance) = record else {
            return InstalledAgentStatus {
                state: "UNKNOWN",
                reason: "PROVENANCE_MISSING",
                binary_path: binary_path.to_path_buf(),
                binary_present,
                binary_sha256: current_sha,
                provenance_path: self.path.clone(),
                provenance: None,
                diagnostic: None,
            };
        };

        if !binary_present {
            return InstalledAgentStatus {
                state: "MISMATCH",
                reason: "BINARY_MISSING",
                binary_path: binary_path.to_path_buf(),
                binary_present: false,
                binary_sha256: None,
                provenance_path: self.path.clone(),
                provenance: Some(provenance),
                diagnostic: None,
            };
        }

        let state = if current_sha.as_deref() == Some(provenance.agent_sha256.as_str()) {
            "VERIFIED"
        } else {
            "MISMATCH"
        };
        let reason = if state == "VERIFIED" {
            "HASH_MATCH"
        } else {
            "BINARY_HASH_MISMATCH"
        };

        InstalledAgentStatus {
            state,
            reason,
            binary_path: binary_path.to_path_buf(),
            binary_present: true,
            binary_sha256: current_sha,
            provenance_path: self.path.clone(),
            provenance: Some(provenance),
            diagnostic: None,
        }
    }

    pub fn status_value(&self, binary_path: &Path) -> Value {
        serde_json::to_value(self.status_snapshot(binary_path))
            .expect("installed Engine status has a fixed serializable shape")
    }

    pub(crate) fn load(&self) -> HostControlResult<Option<InstalledAgentProvenance>> {
        if !self.path.exists() {
            return Ok(None);
        }
        let bytes = fs::read(&self.path)?;
        let provenance: InstalledAgentProvenance = serde_json::from_slice(&bytes)?;
        if !provenance.valid() {
            return Err(HostControlError::ArtifactVerification(
                "installed agent provenance identity is invalid",
            ));
        }
        Ok(Some(provenance))
    }
}

fn sha256_file(path: &Path) -> HostControlResult<String> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok(hex_digest(&digest.finalize()))
}

fn hex_digest(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .concat()
}

fn is_lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn temp_path(path: &Path) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(".tmp");
    PathBuf::from(value)
}

#[cfg(windows)]
pub(crate) fn atomic_replace(source: &Path, destination: &Path) -> HostControlResult<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    let source_w = wide(source);
    let destination_w = wide(destination);
    let ok = unsafe {
        MoveFileExW(
            source_w.as_ptr(),
            destination_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };

    if ok == 0 {
        Err(std::io::Error::last_os_error().into())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
pub(crate) fn atomic_replace(source: &Path, destination: &Path) -> HostControlResult<()> {
    // POSIX rename replaces atomically; unlinking first creates a crash gap.
    fs::rename(source, destination)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn owner_release_identity_requires_complete_canonical_provenance() {
        let head = "a".repeat(40);
        let tree = "b".repeat(40);
        let sha = "c".repeat(64);
        for (repo, run, artifact, h, t, image) in [
            (0, 1, 2, head.as_str(), tree.as_str(), sha.as_str()),
            (okx_github::REPOSITORY_ID, 0, 2, &head, &tree, &sha),
            (okx_github::REPOSITORY_ID, 1, 0, &head, &tree, &sha),
            (okx_github::REPOSITORY_ID, 1, 2, "", &tree, &sha),
            (okx_github::REPOSITORY_ID, 1, 2, &head, "invalid", &sha),
            (okx_github::REPOSITORY_ID, 1, 2, &head, &tree, "SECRET"),
        ] {
            assert!(
                super::OwnerReleaseIdentity::checked(repo, run, artifact, h, t, image).is_none()
            );
        }
        let identity = super::OwnerReleaseIdentity::checked(
            okx_github::REPOSITORY_ID,
            1,
            2,
            &head,
            &tree,
            &sha,
        )
        .unwrap();
        assert_eq!(identity.image_sha256(), sha);
        assert_eq!(identity.source_tree(), tree);
    }

    use super::*;
    use serde_json::json;

    fn temp_root(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "okx-installed-provenance-{name}-{}",
            std::process::id()
        ))
    }

    fn fixture(hash: String) -> InstalledAgentProvenance {
        InstalledAgentProvenance::verified(
            42,
            84,
            "a".repeat(40),
            "b".repeat(40),
            "rustc 1.100.0".to_owned(),
            hash,
        )
    }

    #[test]
    fn legacy_binary_without_record_is_unknown() {
        let root = temp_root("unknown");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("root");
        let binary = root.join("okx-agent.exe");
        fs::write(&binary, b"agent").expect("binary");
        let store = InstalledAgentProvenanceStore::at(root.join("installed-agent.json"));

        let status = store.status_value(&binary);
        assert_eq!(status["state"], "UNKNOWN");
        assert_eq!(status["reason"], "PROVENANCE_MISSING");
        assert_eq!(
            status,
            json!({
                "state":"UNKNOWN",
                "reason":"PROVENANCE_MISSING",
                "binary_path":binary,
                "binary_present":true,
                "binary_sha256":sha256_file(&root.join("okx-agent.exe")).unwrap(),
                "provenance_path":root.join("installed-agent.json"),
                "provenance":null
            })
        );
        assert!(status.get("diagnostic").is_none());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn corrupt_provenance_has_typed_unknown_and_no_fabricated_identity() {
        let root = temp_root("corrupt");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("root");
        let binary = root.join("okx-agent.exe");
        fs::write(&binary, b"agent").expect("binary");
        let path = root.join("installed-agent.json");
        fs::write(&path, b"{invalid json").expect("corrupt fixture");

        let status = InstalledAgentProvenanceStore::at(&path).status_snapshot(&binary);
        assert_eq!(status.state, "UNKNOWN");
        assert_eq!(status.reason, "PROVENANCE_INVALID");
        assert!(status.provenance.is_none());
        let wire = serde_json::to_value(status).unwrap();
        assert!(wire["diagnostic"].is_string());
        assert_eq!(wire["provenance"], Value::Null);
        assert_eq!(wire["binary_present"], true);
        assert_eq!(wire.as_object().unwrap().len(), 8);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn persisted_record_survives_store_reopen_and_verifies_binary() {
        let root = temp_root("verified");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("root");
        let binary = root.join("okx-agent.exe");
        fs::write(&binary, b"agent").expect("binary");
        let hash = sha256_file(&binary).expect("hash");
        let path = root.join("installed-agent.json");

        InstalledAgentProvenanceStore::at(&path)
            .save(&fixture(hash.clone()))
            .expect("save");
        let reopened = InstalledAgentProvenanceStore::at(&path);
        let status = reopened.status_value(&binary);

        assert_eq!(status["state"], "VERIFIED");
        assert_eq!(status["reason"], "HASH_MATCH");
        assert_eq!(status["binary_sha256"], hash);
        assert_eq!(
            status,
            json!({
                "state":"VERIFIED",
                "reason":"HASH_MATCH",
                "binary_path":binary,
                "binary_present":true,
                "binary_sha256":hash,
                "provenance_path":path,
                "provenance":fixture(hash.clone())
            })
        );

        let next = b"accepted successor";
        let next_hash = format!("{:x}", Sha256::digest(next));
        let staged = reopened.stage(&fixture(next_hash.clone())).expect("stage");
        assert_eq!(reopened.status_value(&binary)["binary_sha256"], hash);
        assert_eq!(reopened.status_value(&binary)["state"], "VERIFIED");
        assert!(reopened.publish_staged(&root.join("missing")).is_err());
        assert_eq!(reopened.load().unwrap().unwrap().agent_sha256, hash);
        fs::write(&binary, next).expect("successor");
        reopened.publish_staged(&staged).expect("publish");
        assert_eq!(reopened.status_value(&binary)["state"], "VERIFIED");
        assert_eq!(reopened.load().unwrap().unwrap().agent_sha256, next_hash);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn changed_binary_is_mismatch() {
        let root = temp_root("mismatch");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("root");
        let binary = root.join("okx-agent.exe");
        fs::write(&binary, b"agent-v1").expect("binary");
        let path = root.join("installed-agent.json");
        let hash = sha256_file(&binary).expect("hash");
        let store = InstalledAgentProvenanceStore::at(&path);
        store.save(&fixture(hash)).expect("save");

        fs::write(&binary, b"agent-v2").expect("mutate");
        let status = store.status_value(&binary);

        assert_eq!(status["state"], "MISMATCH");
        assert_eq!(status["reason"], "BINARY_HASH_MISMATCH");

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn status_contains_no_secret_material() {
        let root = temp_root("public");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("root");
        let binary = root.join("okx-agent.exe");
        fs::write(&binary, b"agent").expect("binary");
        let hash = sha256_file(&binary).expect("hash");
        let store = InstalledAgentProvenanceStore::at(root.join("installed-agent.json"));
        store.save(&fixture(hash)).expect("save");

        let json = serde_json::to_string(&store.status_value(&binary)).expect("json");
        assert!(!json.contains("token"));
        assert!(!json.contains("secret"));
        assert!(!json.contains("private"));

        let _ = fs::remove_dir_all(root);
    }
}
