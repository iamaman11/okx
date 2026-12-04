use super::*;
use crate::research_supervisor::ResearchSupervisor;
use okx_github::{WorkflowArtifact, WorkflowJob, WorkflowRun};
use std::{path::PathBuf, time::Instant};

// A composition has its own accepted source identity. Each component records
// its immutable origin separately, allowing previously accepted bytes to be
// reused without claiming they were built by the composition run.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct ComponentManifest {
    sha256: String,
    size: u64,
    source_head_sha: String,
    source_tree: String,
    run_id: u64,
    artifact_id: u64,
    protocol_version: u32,
    storage_version: u32,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BundleManifestV2 {
    schema: String,
    repository_id: u64,
    source_head_sha: String,
    source_tree: String,
    rust_version: String,
    components: BTreeMap<String, ComponentManifest>,
}

/// The sole current independent Research release contract.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ResearchComponentManifest {
    #[serde(rename = "schema")]
    _schema: ResearchComponentSchema,
    repository_id: u64,
    source_head_sha: String,
    source_tree: String,
    rust_version: String,
    cargo_lock_sha256: String,
    #[serde(rename = "ci_status_policy")]
    _ci_status_policy: ResearchReadyPolicy,
    worker: ResearchComponentWorkerV1,
}

#[derive(Debug, Deserialize, Serialize)]
enum ResearchComponentSchema {
    #[serde(rename = "okx.windows.research-component/v3")]
    V3,
}

#[derive(Debug, Deserialize, Serialize)]
enum ResearchReadyPolicy {
    #[serde(rename = "okx.github.actions.research-ready/v3")]
    V3,
}

const RESEARCH_READY_GATES: [&str; 9] = [
    "select-checks",
    "architecture-contracts",
    "dependency-audit",
    "cloudflare-mcp",
    "research-windows",
    "research-ipc-windows",
    "research-clippy-windows",
    "research-component-windows",
    "ci",
];

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ResearchComponentWorkerV1 {
    sha256: String,
    size: u64,
    protocol_version: u32,
    storage_version: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct InstalledResearch {
    schema: String,
    repository_id: u64,
    run_id: u64,
    artifact_id: u64,
    source_head_sha: String,
    source_tree: String,
    worker_sha256: String,
    protocol_version: u32,
    storage_version: u32,
}

#[derive(Debug, Clone)]
struct StagedResearchTransition {
    target: InstalledResearch,
    current: Option<InstalledResearch>,
}

impl StagedResearchTransition {
    fn previous_sha(&self) -> Option<&str> {
        self.current
            .as_ref()
            .map(|record| record.worker_sha256.as_str())
    }
}

/// Immutable, freshly checked Research image. The caller must not derive an
/// executable pathname from an unverified JSON pointer.
#[derive(Debug, Clone)]
pub(crate) struct VerifiedResearchImage {
    pub binary: PathBuf,
    pub identity: crate::provenance::OwnerReleaseIdentity,
}

const COMPONENT_NAMES: [&str; 4] = [
    "okx-agent.exe",
    "okx-host-control.exe",
    "okx-host-launcher.exe",
    "okx-research-service.exe",
];
const MAX_COMPONENT_BYTES: u64 = 128 * 1024 * 1024;
const MAX_RESEARCH_POINTER_BYTES: u64 = 64 * 1024;
const MAX_RESEARCH_LOCK_BYTES: u64 = 4 * 1024 * 1024;
const CURRENT_RESEARCH_POINTER: &str = "installed-research.json";

/// The parent CONTROL singleton is scoped to the interactive Windows session.
/// Independent sessions therefore need an installation-scoped kernel guard
/// over the entire forward-only pointer transition.
/// The name contains a path fingerprint, never the installation path itself.
#[cfg(windows)]
struct ResearchPointerGuard {
    handle: windows_sys::Win32::Foundation::HANDLE,
    // Win32 mutex ownership belongs to the acquiring *thread*, not merely
    // the HANDLE or task. Reject accidental transfer to another thread.
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[cfg(windows)]
impl ResearchPointerGuard {
    fn acquire(root: &Path) -> HostControlResult<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::{
            Foundation::{CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0},
            System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
        };

        let fingerprint = sha256_hex(root.to_string_lossy().to_lowercase().as_bytes());
        let name = format!(
            r"Global\iamaman11-okx-research-pointer-{}",
            &fingerprint[..32]
        );
        let wide: Vec<u16> = std::ffi::OsStr::new(&name)
            .encode_wide()
            .chain(Some(0))
            .collect();
        // The current Windows token's default DACL owns the mutex. Reusing a
        // cross-session object requires the same rights; access denied, held
        // and abandoned states all fail closed without touching the pointer.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
        if handle.is_null() {
            return Err(HostControlError::ResearchPointerLockUnavailable);
        }
        let wait = unsafe { WaitForSingleObject(handle, 0) };
        if wait != WAIT_OBJECT_0 {
            if wait == WAIT_ABANDONED {
                unsafe { ReleaseMutex(handle) };
            }
            unsafe { CloseHandle(handle) };
            return Err(HostControlError::ResearchPointerLockUnavailable);
        }
        Ok(Self {
            handle,
            _not_send: std::marker::PhantomData,
        })
    }
}

#[cfg(windows)]
impl Drop for ResearchPointerGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::ReleaseMutex};
        unsafe {
            ReleaseMutex(self.handle);
            CloseHandle(self.handle);
        }
    }
}

#[cfg(not(windows))]
struct ResearchPointerGuard;

#[cfg(not(windows))]
impl ResearchPointerGuard {
    fn acquire(_root: &Path) -> HostControlResult<Self> {
        // Production Research supervision is Windows-only; this fallback only
        // allows cross-platform unit tests to exercise pointer transitions.
        Ok(Self)
    }
}

fn valid_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn component_valid(c: &ComponentManifest) -> bool {
    valid_hex(&c.sha256, 64)
        && valid_hex(&c.source_head_sha, 40)
        && valid_hex(&c.source_tree, 40)
        && c.size > 0
        && c.size <= MAX_COMPONENT_BYTES
        && ((c.run_id == 0 && c.artifact_id == 0) || (c.run_id != 0 && c.artifact_id != 0))
        && c.protocol_version == 1
        && c.storage_version == 1
}

fn validate_component_bytes(c: &ComponentManifest, bytes: &[u8]) -> HostControlResult<()> {
    if !component_valid(c) || bytes.len() as u64 != c.size || sha256_hex(bytes) != c.sha256 {
        return Err(HostControlError::ArtifactVerification(
            "invalid component identity, compatibility or bytes",
        ));
    }
    Ok(())
}

/// An upload-artifact archive has exactly these three root files. In particular,
/// it is not a bundle and cannot borrow an Engine, CONTROL, or Launcher image.
fn parse_research_component_archive(
    bytes: &[u8],
    expected_head: &str,
    expected_tree: &str,
    run_id: u64,
    artifact_id: u64,
) -> HostControlResult<(InstalledResearch, Vec<u8>)> {
    if !valid_hex(expected_head, 40)
        || !valid_hex(expected_tree, 40)
        || run_id == 0
        || artifact_id == 0
    {
        return Err(HostControlError::ArtifactVerification(
            "invalid standalone research release identity",
        ));
    }
    let mut archive = validated_archive(bytes)?;
    if archive.len() != 3 {
        return Err(HostControlError::ArtifactVerification(
            "research release must contain exactly three files",
        ));
    }
    let mut names = std::collections::BTreeSet::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        let name = entry.name()?;
        let name = name.as_ref();
        if !matches!(
            name,
            "manifest.json" | "Cargo.lock" | "okx-research-service.exe"
        ) || entry.is_dir()
            || entry.unix_mode().is_some_and(|mode| {
                let file_type = mode & 0o170000;
                file_type != 0 && file_type != 0o100000
            })
            || !names.insert(name.to_owned())
        {
            return Err(HostControlError::ArtifactVerification(
                "research release has an unexpected, duplicate or linked entry",
            ));
        }
    }
    if names.len() != 3 {
        return Err(HostControlError::ArtifactVerification(
            "research release is incomplete",
        ));
    }

    let manifest: ResearchComponentManifest = serde_json::from_slice(&read_entry(
        &mut archive,
        "manifest.json",
        MAX_MANIFEST_BYTES,
    )?)?;
    if manifest.repository_id != REPOSITORY_ID
        || manifest.source_head_sha != expected_head
        || manifest.source_tree != expected_tree
        || manifest.rust_version.trim().is_empty()
        || manifest.rust_version.len() > 128
        || !valid_hex(&manifest.cargo_lock_sha256, 64)
        || !valid_hex(&manifest.worker.sha256, 64)
        || manifest.worker.size == 0
        || manifest.worker.size > MAX_COMPONENT_BYTES
        || manifest.worker.protocol_version != 1
        || manifest.worker.storage_version != 1
    {
        return Err(HostControlError::ArtifactVerification(
            "standalone research manifest identity or compatibility mismatch",
        ));
    }
    let lock = read_entry(&mut archive, "Cargo.lock", MAX_RESEARCH_LOCK_BYTES)?;
    if lock.is_empty() || sha256_hex(&lock) != manifest.cargo_lock_sha256 {
        return Err(HostControlError::ArtifactHashMismatch);
    }
    let worker = read_entry(
        &mut archive,
        "okx-research-service.exe",
        MAX_COMPONENT_BYTES,
    )?;
    if worker.len() < 1024
        || !worker.starts_with(b"MZ")
        || worker.len() as u64 != manifest.worker.size
        || sha256_hex(&worker) != manifest.worker.sha256
    {
        return Err(HostControlError::ArtifactHashMismatch);
    }
    let record = InstalledResearch {
        schema: "okx.host-control.installed-research/v1".to_owned(),
        repository_id: REPOSITORY_ID,
        run_id,
        artifact_id,
        source_head_sha: manifest.source_head_sha,
        source_tree: manifest.source_tree,
        worker_sha256: manifest.worker.sha256,
        protocol_version: manifest.worker.protocol_version,
        storage_version: manifest.worker.storage_version,
    };
    validate_research_record(&record)?;
    Ok((record, worker))
}

/// This is a CONTROL trust anchor only: it examines its own active record and
/// executable, never Engine files or the Launcher payload in another release.
fn verify_active_control_identity_at(
    active_path: &Path,
    running_exe: &Path,
) -> HostControlResult<()> {
    let metadata = fs::symlink_metadata(active_path)?;
    if !metadata.is_file()
        || is_reparse(&metadata)
        || metadata.len() == 0
        || metadata.len() > MAX_RESEARCH_POINTER_BYTES
    {
        return Err(HostControlError::ArtifactVerification(
            "active controller provenance is not a plain bounded file",
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(active_path)?;
    let opened = file.metadata()?;
    if !opened.is_file()
        || is_reparse(&opened)
        || opened.len() == 0
        || opened.len() > MAX_RESEARCH_POINTER_BYTES
    {
        return Err(HostControlError::ArtifactVerification(
            "active controller provenance changed during read",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_RESEARCH_POINTER_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RESEARCH_POINTER_BYTES {
        return Err(HostControlError::ArtifactVerification(
            "active controller provenance exceeds size limit",
        ));
    }
    let active: okx_host_launcher::ActiveController = serde_json::from_slice(&bytes)?;
    active.active.validate()?;
    if active.schema != "okx.host-launcher.active/v1"
        || active.repository_id != REPOSITORY_ID
        || okx_host_launcher::sha256_file(running_exe)? != active.active.controller_sha256
    {
        return Err(HostControlError::ArtifactVerification(
            "active controller executable identity mismatch",
        ));
    }
    Ok(())
}

fn verify_active_control_identity() -> HostControlResult<()> {
    verify_active_control_identity_at(
        Path::new(okx_host_launcher::ACTIVE_PATH),
        &std::env::current_exe()?,
    )
}

fn is_canonical_ci_workflow_path(path: &str) -> bool {
    // Live workflow-run REST data uses the plain path; documented examples
    // may include an @ref suffix. Bind the exact canonical filename in either
    // representation without accepting a broader workflow-path prefix.
    if path == ".github/workflows/ci.yml" {
        return true;
    }
    let Some(reference) = path.strip_prefix(".github/workflows/ci.yml@") else {
        return false;
    };
    !reference.is_empty()
        && reference.len() <= 256
        && !reference.contains("..")
        && !reference.contains("//")
        && reference
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_/.".contains(&byte))
}

/// A green workflow by itself can be a Draft run whose required Ready checks
/// never executed. Bind the accepted component to *this attempt's* completed
/// required jobs, not another attempt or a similarly named Draft artifact.
fn validate_research_ready_jobs(
    run: &WorkflowRun,
    artifact: &WorkflowArtifact,
    jobs: &[WorkflowJob],
) -> HostControlResult<()> {
    if run.name != "CI"
        || !is_canonical_ci_workflow_path(&run.path)
        || run.event != "pull_request"
        || run.status != "completed"
        || run.conclusion.as_deref() != Some("success")
        // GitHub's artifact API does not attest the producing attempt. A
        // successful rerun could otherwise reuse an artifact from an earlier
        // failed attempt of the same run. Only first attempts are accepted.
        || run.run_attempt != 1
        || !valid_hex(&run.head_sha, 40)
        || artifact.expired
        || artifact.name != format!("okx-research-component-{}", run.head_sha)
        || artifact
            .digest
            .as_deref()
            .is_none_or(|digest| !digest.starts_with("sha256:") || !valid_hex(&digest[7..], 64))
        || artifact.workflow_run.as_ref().is_none_or(|source| {
            source.id != run.id
                || source.repository_id != REPOSITORY_ID
                || source.head_repository_id != REPOSITORY_ID
                || source.head_sha != run.head_sha
        })
    {
        return Err(HostControlError::ArtifactVerification(
            "research release provenance is not an accepted Ready PR CI artifact",
        ));
    }
    // The API method rejects duplicate/truncated lists. The local verification
    // also detects duplicate names to keep direct mock/fixture calls fail-closed.
    let mut seen = std::collections::BTreeSet::new();
    for job in jobs {
        if !seen.insert(job.name.as_str()) || job.run_id != run.id || job.head_sha != run.head_sha {
            return Err(HostControlError::ArtifactVerification(
                "research release job identity mismatch",
            ));
        }
    }
    for name in RESEARCH_READY_GATES {
        if !jobs.iter().any(|job| {
            job.name == name
                && job.status == "completed"
                && job.conclusion.as_deref() == Some("success")
        }) {
            return Err(HostControlError::ArtifactVerification(
                "research release missing successful Ready CI gate",
            ));
        }
    }
    // Research-only Ready must not borrow a successful Engine/Host owner or
    // regression job. Include retired legacy names for older accepted runs.
    // GitHub may report an unexpanded matrix job name when the entire matrix
    // was skipped; a skipped conclusion is explicitly permitted in that case.
    for job in jobs {
        let is_native_owner = matches!(
            job.name.as_str(),
            "trading-engine-acceptance-windows"
                | "trading-engine-build-windows"
                | "host-controller-launcher-checks"
                | "engine-windows"
                | "host-windows"
        ) || job.name.starts_with("trading-engine-regressions-windows");
        if is_native_owner && job.conclusion.as_deref() != Some("skipped") {
            return Err(HostControlError::ArtifactVerification(
                "research-only release unexpectedly executed Native Engine/Host CI",
            ));
        }
    }
    Ok(())
}

fn verify_research_zip_digest(artifact: &WorkflowArtifact, bytes: &[u8]) -> HostControlResult<()> {
    if artifact.digest.as_deref() != Some(format!("sha256:{}", sha256_hex(bytes)).as_str()) {
        return Err(HostControlError::ArtifactHashMismatch);
    }
    Ok(())
}

/// Single pre-activation verification path for the current Research manifest.
/// Require the archive digest, exact three-file shape, typed schema, source
/// identity, payload hashes and all Ready jobs of this first run attempt.
/// This function is pure: no active CONTROL identity or installation pointer
/// is consulted or modified until the caller receives its verified result.
fn verify_research_ready_archive(
    run: &WorkflowRun,
    artifact: &WorkflowArtifact,
    jobs: &[WorkflowJob],
    zip_bytes: &[u8],
    expected_source_tree: &str,
) -> HostControlResult<(InstalledResearch, Vec<u8>)> {
    verify_research_zip_digest(artifact, zip_bytes)?;
    let (record, worker) = parse_research_component_archive(
        zip_bytes,
        &run.head_sha,
        expected_source_tree,
        run.id,
        artifact.id,
    )?;
    validate_research_ready_jobs(run, artifact, jobs)?;
    Ok((record, worker))
}

#[derive(Debug, Serialize)]
struct ResearchDeployTiming {
    fetch_accepted_archive: u128,
    verify_research_component: u128,
    stage_and_publish_pointer: u128,
    control_total: u128,
}

#[derive(Debug, Serialize)]
pub struct DeployResearchReceipt {
    installed: bool,
    provenance: InstalledResearch,
    agent_lifecycle_changed: bool,
    engine_installation: &'static str,
    activation: &'static str,
    research_process: okx_host_protocol::ResearchRuntimeStatus,
    image_cleanup: ResearchImageCleanup,
    timing_ms: ResearchDeployTiming,
}

pub async fn deploy_research(
    github: &GitHubClient,
    supervisor: &mut ResearchSupervisor,
    run_id: u64,
    artifact_id: u64,
    expected_source_tree: &str,
) -> HostControlResult<DeployResearchReceipt> {
    let started = Instant::now();
    let run = github.workflow_run(run_id).await?;
    let artifact = github.workflow_artifact(run_id, artifact_id).await?;
    if run.name != "CI"
        || run.event != "pull_request"
        || run.status != "completed"
        || run.conclusion.as_deref() != Some("success")
        || artifact.expired
        || !valid_hex(&run.head_sha, 40)
    {
        return Err(HostControlError::ArtifactVerification(
            "research component is not from accepted PR CI",
        ));
    }
    // DeployResearch accepts only the independent three-file Research archive.
    // Native bundles cannot enter Research-only deploy. Only the current
    // typed archive and complete Ready roster are accepted.
    if artifact.name != format!("okx-research-component-{}", run.head_sha) {
        return Err(HostControlError::ArtifactVerification(
            "standalone research artifact name does not bind to PR head",
        ));
    }
    // Only this exact attempt's Ready jobs can authorize a Research-only
    // installation. A Draft CI conclusion is insufficient.
    let jobs = github
        .workflow_run_attempt_jobs(run_id, run.run_attempt)
        .await?;
    if !valid_hex(expected_source_tree, 40)
        || github.repository_commit_tree(&run.head_sha).await? != expected_source_tree
        || github.repository_commit_tree("main").await? != expected_source_tree
    {
        return Err(HostControlError::ArtifactSourceTreeMismatch);
    }
    let zip_bytes = github.download_artifact_zip(artifact_id).await?;
    let archive_ready = Instant::now();
    let (record, worker) =
        verify_research_ready_archive(&run, &artifact, &jobs, &zip_bytes, expected_source_tree)?;
    verify_active_control_identity()?;
    let verified = Instant::now();
    let (status, image_cleanup, staged) =
        activate_verified_research_image(supervisor, &record, &worker)?;
    Ok(DeployResearchReceipt {
        installed: true,
        provenance: record,
        agent_lifecycle_changed: false,
        engine_installation: "not_observed",
        activation: "requires_research_edge_attestation",
        research_process: status,
        image_cleanup,
        timing_ms: ResearchDeployTiming {
            fetch_accepted_archive: (archive_ready - started).as_millis(),
            verify_research_component: (verified - archive_ready).as_millis(),
            stage_and_publish_pointer: (staged - verified).as_millis(),
            control_total: (staged - started).as_millis(),
        },
    })
}

/// Important: the Win32 mutex is thread-affine. Keep this complete critical
/// section inside a synchronous function;
/// no Tokio `.await` may be introduced while the guard exists. The async
/// caller finishes all GitHub verification before entering this function.
fn activate_verified_research_image(
    supervisor: &mut ResearchSupervisor,
    record: &InstalledResearch,
    worker: &[u8],
) -> HostControlResult<(
    okx_host_protocol::ResearchRuntimeStatus,
    ResearchImageCleanup,
    Instant,
)> {
    let root = Path::new(okx_host_launcher::RUNTIME_ROOT);
    let _pointer_guard = ResearchPointerGuard::acquire(root)?;
    let staged = prepare_research_transition(root, record, worker)?;
    let expected_generation = supervisor.process_generation();
    let status = supervisor.transition_image(
        staged.previous_sha(),
        expected_generation,
        &record.worker_sha256,
        || commit_research_transition(root, &staged),
    )?;
    let cleanup = observe_image_cleanup(prune_research_images_locked(
        root,
        Some(&record.worker_sha256),
    ));
    Ok((status, cleanup, Instant::now()))
}

fn is_reparse(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn validate_existing_ancestors(root: &Path) -> HostControlResult<()> {
    for ancestor in root.ancestors().skip(1) {
        let metadata = fs::symlink_metadata(ancestor)?;
        if !metadata.is_dir() || is_reparse(&metadata) {
            return Err(HostControlError::ArtifactVerification(
                "research stage ancestor is not a plain directory",
            ));
        }
    }
    Ok(())
}

fn plain_directory(path: &Path) -> HostControlResult<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && !is_reparse(&m) => Ok(()),
        Ok(_) => Err(HostControlError::ArtifactVerification(
            "research stage path is not a plain directory",
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(path)?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

fn existing_plain_directory(path: &Path) -> HostControlResult<()> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_dir() || is_reparse(&m) {
        return Err(HostControlError::ArtifactVerification(
            "research image path is not a plain directory",
        ));
    }
    Ok(())
}

fn validate_research_record(record: &InstalledResearch) -> HostControlResult<()> {
    if record.schema != "okx.host-control.installed-research/v1"
        || record.repository_id != REPOSITORY_ID
        || record.run_id == 0
        || record.artifact_id == 0
        || !valid_hex(&record.source_head_sha, 40)
        || !valid_hex(&record.source_tree, 40)
        || !valid_hex(&record.worker_sha256, 64)
        || record.protocol_version != 1
        || record.storage_version != 1
    {
        return Err(HostControlError::ArtifactVerification(
            "invalid saved research provenance",
        ));
    }
    Ok(())
}

fn read_research_pointer(root: &Path, name: &str) -> HostControlResult<Option<InstalledResearch>> {
    let path = root.join(name);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() && !is_reparse(&m) => m,
        Ok(_) => {
            return Err(HostControlError::ArtifactVerification(
                "research pointer is not a plain file",
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if metadata.len() == 0 || metadata.len() > MAX_RESEARCH_POINTER_BYTES {
        return Err(HostControlError::ArtifactVerification(
            "research pointer size invalid",
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(&path)?;
    let opened = file.metadata()?;
    if !opened.is_file() || is_reparse(&opened) || opened.len() > MAX_RESEARCH_POINTER_BYTES {
        return Err(HostControlError::ArtifactVerification(
            "research pointer changed during read",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_RESEARCH_POINTER_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RESEARCH_POINTER_BYTES {
        return Err(HostControlError::ArtifactVerification(
            "research pointer size invalid",
        ));
    }
    let record: InstalledResearch = serde_json::from_slice(&bytes)?;
    validate_research_record(&record)?;
    Ok(Some(record))
}

fn verify_staged_research(root: &Path, record: &InstalledResearch) -> HostControlResult<()> {
    validate_research_record(record)?;
    existing_plain_directory(root)?;
    let research = root.join("research");
    existing_plain_directory(&research)?;
    let versions = research.join("versions");
    existing_plain_directory(&versions)?;
    let version = versions.join(&record.worker_sha256);
    existing_plain_directory(&version)?;
    let binary = version.join("okx-research-service.exe");
    let metadata = fs::symlink_metadata(&binary)?;
    if !metadata.is_file()
        || is_reparse(&metadata)
        || metadata.len() == 0
        || metadata.len() > MAX_COMPONENT_BYTES
        || okx_host_launcher::sha256_file(&binary)? != record.worker_sha256
    {
        return Err(HostControlError::ArtifactHashMismatch);
    }
    Ok(())
}

/// Read the controller-installed pointer with the same size, reparse-point,
/// provenance and binary SHA checks used for deployment. This is the
/// only capability the independent process supervisor needs from staging.
pub(crate) fn resolve_verified_installed_research(
    root: &Path,
) -> HostControlResult<VerifiedResearchImage> {
    validate_existing_ancestors(root)?;
    existing_plain_directory(root)?;
    let installed = read_research_pointer(root, CURRENT_RESEARCH_POINTER)?.ok_or(
        HostControlError::ArtifactVerification("installed research pointer missing"),
    )?;
    verify_staged_research(root, &installed)?;
    let version = root
        .join("research/versions")
        .join(&installed.worker_sha256);
    let binary = version.join("okx-research-service.exe");
    let identity = crate::provenance::OwnerReleaseIdentity::checked(
        installed.repository_id,
        installed.run_id,
        installed.artifact_id,
        &installed.source_head_sha,
        &installed.source_tree,
        &installed.worker_sha256,
    )
    .ok_or(HostControlError::ArtifactVerification(
        "invalid Research release identity",
    ))?;
    Ok(VerifiedResearchImage { binary, identity })
}

/// Cleanup is a separate observation of a committed forward transition.
/// A filesystem refusal must not falsely report that deployment failed or
/// authorize another image selection.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum ResearchImageCleanup {
    Completed {
        removed_images: usize,
        removed_obsolete_pointer: bool,
    },
    Blocked {
        reason_code: &'static str,
    },
}

fn observe_image_cleanup(result: HostControlResult<ResearchImageCleanup>) -> ResearchImageCleanup {
    result.unwrap_or_else(|error| ResearchImageCleanup::Blocked {
        reason_code: error.code(),
    })
}

pub(crate) fn prune_obsolete_research_images(
    root: &Path,
    expected_current: Option<&str>,
) -> ResearchImageCleanup {
    observe_image_cleanup((|| {
        let _guard = ResearchPointerGuard::acquire(root)?;
        prune_research_images_locked(root, expected_current)
    })())
}

/// Only the installed Research pointer grants deletion authority. Validate the
/// complete bounded inventory before the first removal. No recursive deletion,
/// no Engine paths and no use of historical bytes as executable input.
fn prune_research_images_locked(
    root: &Path,
    expected_current: Option<&str>,
) -> HostControlResult<ResearchImageCleanup> {
    match fs::symlink_metadata(root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ResearchImageCleanup::Completed {
                removed_images: 0,
                removed_obsolete_pointer: false,
            });
        }
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    validate_existing_ancestors(root)?;
    existing_plain_directory(root)?;
    let Some(current) = read_research_pointer(root, CURRENT_RESEARCH_POINTER)? else {
        return Ok(ResearchImageCleanup::Completed {
            removed_images: 0,
            removed_obsolete_pointer: false,
        });
    };
    if expected_current.is_some_and(|sha| sha != current.worker_sha256) {
        return Err(HostControlError::ResearchIdentityMismatch);
    }
    verify_staged_research(root, &current)?;
    let versions = root.join("research/versions");
    let mut candidates = Vec::new();
    for entry in fs::read_dir(&versions)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().ok_or(HostControlError::ArtifactVerification(
            "invalid Research image directory name",
        ))?;
        if !valid_hex(name, 64) {
            return Err(HostControlError::ArtifactVerification(
                "invalid Research image directory name",
            ));
        }
        let directory = entry.path();
        existing_plain_directory(&directory)?;
        if name == current.worker_sha256 {
            continue;
        }
        if candidates.len() >= 256 {
            return Err(HostControlError::ArtifactVerification(
                "Research obsolete image inventory limit",
            ));
        }
        let mut contents = fs::read_dir(&directory)?;
        let file = contents.next().transpose()?;
        if contents.next().is_some() {
            return Err(HostControlError::ArtifactVerification(
                "unexpected obsolete Research image contents",
            ));
        }
        let binary = if let Some(file) = file {
            if !matches!(
                file.file_name().to_str(),
                Some("okx-research-service.exe" | "okx-research-worker.exe")
            ) {
                return Err(HostControlError::ArtifactVerification(
                    "unexpected obsolete Research image contents",
                ));
            }
            let path = file.path();
            let metadata = fs::symlink_metadata(&path)?;
            if !metadata.is_file()
                || is_reparse(&metadata)
                || metadata.len() == 0
                || metadata.len() > MAX_COMPONENT_BYTES
                || okx_host_launcher::sha256_file(&path)? != name
            {
                return Err(HostControlError::ArtifactHashMismatch);
            }
            Some(path)
        } else {
            // An empty SHA directory can remain after an interrupted removal.
            None
        };
        candidates.push((directory, binary));
    }
    let obsolete_pointer = root.join("rollback-research.json");
    let remove_pointer = match fs::symlink_metadata(&obsolete_pointer) {
        Ok(metadata)
            if metadata.is_file()
                && !is_reparse(&metadata)
                && metadata.len() <= MAX_RESEARCH_POINTER_BYTES =>
        {
            true
        }
        Ok(_) => {
            return Err(HostControlError::ArtifactVerification(
                "obsolete Research pointer is not a plain bounded file",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if read_research_pointer(root, CURRENT_RESEARCH_POINTER)?.as_ref() != Some(&current) {
        return Err(HostControlError::ResearchIdentityMismatch);
    }
    if remove_pointer {
        fs::remove_file(obsolete_pointer)?;
    }
    let removed_images = candidates.len();
    for (directory, binary) in candidates {
        if let Some(path) = binary {
            fs::remove_file(path)?;
        }
        fs::remove_dir(directory)?;
    }
    Ok(ResearchImageCleanup::Completed {
        removed_images,
        removed_obsolete_pointer: remove_pointer,
    })
}

fn write_research_pointer(
    root: &Path,
    name: &str,
    record: &InstalledResearch,
) -> HostControlResult<()> {
    validate_research_record(record)?;
    let _ = read_research_pointer(root, name)?;
    let pointer = root.join(name);
    let temp = write_stage_file(root, &serde_json::to_vec_pretty(record)?)?;
    let result = crate::provenance::atomic_replace(&temp, &pointer);
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn write_stage_file(directory: &Path, bytes: &[u8]) -> HostControlResult<std::path::PathBuf> {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(|e| std::io::Error::other(e.to_string()))?;
    let path = directory.join(format!(
        ".research-stage-{:032x}.tmp",
        u128::from_le_bytes(nonce)
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&path);
        return Err(error.into());
    }
    Ok(path)
}

fn prepare_research_transition(
    root: &Path,
    record: &InstalledResearch,
    bytes: &[u8],
) -> HostControlResult<StagedResearchTransition> {
    validate_research_record(record)?;
    if sha256_hex(bytes) != record.worker_sha256 {
        return Err(HostControlError::ArtifactHashMismatch);
    }
    // Never traverse an existing link or publish a pointer until the complete
    // immutable version has been persisted and checked.
    validate_existing_ancestors(root)?;
    plain_directory(root)?;
    let research = root.join("research");
    plain_directory(&research)?;
    let versions = research.join("versions");
    plain_directory(&versions)?;
    let version = versions.join(&record.worker_sha256);
    plain_directory(&version)?;
    let binary = version.join("okx-research-service.exe");
    match fs::symlink_metadata(&binary) {
        Ok(m) if m.is_file() && !is_reparse(&m) => {
            if sha256_hex(&fs::read(&binary)?) != record.worker_sha256 {
                return Err(HostControlError::ArtifactHashMismatch);
            }
        }
        Ok(_) => {
            return Err(HostControlError::ArtifactVerification(
                "research binary is not a plain file",
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Interrupted writes leave only an unpublished unique staging file.
            let temp = write_stage_file(&version, bytes)?;
            if let Err(error) = fs::rename(&temp, &binary) {
                let _ = fs::remove_file(&temp);
                if !fs::read(&binary).is_ok_and(|value| sha256_hex(&value) == record.worker_sha256)
                {
                    return Err(error.into());
                }
            }
        }
        Err(e) => return Err(e.into()),
    }
    let current = read_research_pointer(root, CURRENT_RESEARCH_POINTER)?;
    if let Some(old) = &current {
        verify_staged_research(root, old)?;
        if old.worker_sha256 == record.worker_sha256 && old != record {
            return Err(HostControlError::ArtifactVerification(
                "same research bytes with different provenance",
            ));
        }
    }
    Ok(StagedResearchTransition {
        target: record.clone(),
        current,
    })
}

fn commit_research_transition(
    root: &Path,
    staged: &StagedResearchTransition,
) -> HostControlResult<()> {
    if read_research_pointer(root, CURRENT_RESEARCH_POINTER)? != staged.current {
        return Err(HostControlError::ResearchIdentityMismatch);
    }
    verify_staged_research(root, &staged.target)?;
    if staged.current.as_ref() == Some(&staged.target) {
        return Ok(());
    }
    write_research_pointer(root, CURRENT_RESEARCH_POINTER, &staged.target)
}

// Existing test fixtures exercise the original staged-pointer contract without
// running a Host. Production deployment uses the same two phases under the
// independent Research process supervisor.
#[cfg(test)]
fn stage_research(root: &Path, record: &InstalledResearch, bytes: &[u8]) -> HostControlResult<()> {
    let staged = prepare_research_transition(root, record, bytes)?;
    commit_research_transition(root, &staged)
}

pub(super) fn parse_persisted_manifest(bytes: &[u8]) -> HostControlResult<BundleManifest> {
    let value: Value = serde_json::from_slice(bytes)?;
    if value.get("schema").and_then(Value::as_str) == Some(BUNDLE_SCHEMA_V1) {
        return Ok(serde_json::from_value(value)?);
    }
    let m: BundleManifestV2 = serde_json::from_value(value)?;
    if m.schema != "okx.windows.bundle/v2" || m.components.len() != 4 {
        return Err(HostControlError::ArtifactVerification(
            "invalid persisted composition",
        ));
    }
    let mut files = BTreeMap::new();
    for name in COMPONENT_NAMES {
        let c = m
            .components
            .get(name)
            .ok_or(HostControlError::ArtifactVerification(
                "missing persisted component",
            ))?;
        if !component_valid(c)
            || c.run_id != 0
            || c.artifact_id != 0
            || c.source_head_sha != m.source_head_sha
            || c.source_tree != m.source_tree
        {
            return Err(HostControlError::ArtifactVerification(
                "invalid persisted component",
            ));
        }
        files.insert(
            name.to_owned(),
            BundleFile {
                sha256: c.sha256.clone(),
            },
        );
    }
    Ok(BundleManifest {
        schema: BUNDLE_SCHEMA_V1.into(),
        repository_id: m.repository_id,
        source_head_sha: m.source_head_sha,
        source_tree: m.source_tree,
        rust_version: m.rust_version,
        files,
    })
}

pub(super) fn parse_bundle_compatible(zip_bytes: &[u8]) -> HostControlResult<VerifiedBundle> {
    let mut archive = validated_archive(zip_bytes)?;
    let raw = read_entry(&mut archive, "manifest.json", MAX_MANIFEST_BYTES)?;
    let value: Value = serde_json::from_slice(&raw)?;
    if value.get("schema").and_then(Value::as_str) == Some(BUNDLE_SCHEMA_V1) {
        return parse_bundle(zip_bytes);
    }
    let m: BundleManifestV2 = serde_json::from_value(value)?;
    if m.schema != "okx.windows.bundle/v2"
        || m.repository_id != REPOSITORY_ID
        || m.rust_version.trim().is_empty()
        || m.components.len() != 4
        || archive.len() != 6
    {
        return Err(HostControlError::ArtifactVerification(
            "invalid v2 release composition",
        ));
    }
    // Native Agent/Launcher installation still recognizes a complete v2
    // release with all fresh, self-origin components. Mixed-origin v2 archives
    // are never accepted by DeployResearch (standalone Research v1/v2 only).
    let mut files = BTreeMap::new();
    let mut contents = BTreeMap::new();
    for name in COMPONENT_NAMES {
        let c = m
            .components
            .get(name)
            .ok_or(HostControlError::ArtifactVerification("missing component"))?;
        if c.run_id != 0
            || c.artifact_id != 0
            || c.source_head_sha != m.source_head_sha
            || c.source_tree != m.source_tree
        {
            return Err(HostControlError::ArtifactVerification(
                "legacy install requires fresh components",
            ));
        }
        let bytes = read_entry(&mut archive, name, MAX_COMPONENT_BYTES)?;
        validate_component_bytes(c, &bytes)?;
        files.insert(
            name.to_owned(),
            BundleFile {
                sha256: c.sha256.clone(),
            },
        );
        contents.insert(name, bytes);
    }
    let _ = read_entry(&mut archive, "Cargo.lock", 4 * 1024 * 1024)?;
    Ok(VerifiedBundle {
        manifest: BundleManifest {
            schema: BUNDLE_SCHEMA_V1.to_owned(),
            repository_id: m.repository_id,
            source_head_sha: m.source_head_sha,
            source_tree: m.source_tree,
            rust_version: m.rust_version,
            files,
        },
        agent_bytes: contents.remove("okx-agent.exe").unwrap(),
        controller_bytes: contents.remove("okx-host-control.exe").unwrap(),
        launcher_bytes: contents.remove("okx-host-launcher.exe"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::research_supervisor::ResearchSupervisor;

    fn fixture_pe_image() -> Vec<u8> {
        let mut bytes = vec![0u8; 1024];
        bytes[..2].copy_from_slice(b"MZ");
        bytes
    }

    fn standalone_fixture_zip(
        mut manifest: Value,
        extra: &[(&str, &[u8])],
        omit: Option<&str>,
    ) -> Vec<u8> {
        if manifest.is_null() {
            manifest = json!({
                "schema": "okx.windows.research-component/v3",
                "ci_status_policy": "okx.github.actions.research-ready/v3",
                "repository_id": REPOSITORY_ID,
                "source_head_sha": "a".repeat(40),
                "source_tree": "b".repeat(40),
                "rust_version": "rustc 1.100.0",
                "cargo_lock_sha256": sha256_hex(b"lock bytes"),
                "worker": {
                    "sha256": sha256_hex(&fixture_pe_image()),
                    "size": fixture_pe_image().len(),
                    "protocol_version": 1,
                    "storage_version": 1
                }
            });
        }
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, bytes) in [
            ("manifest.json", serde_json::to_vec(&manifest).unwrap()),
            ("Cargo.lock", b"lock bytes".to_vec()),
            ("okx-research-service.exe", fixture_pe_image()),
        ] {
            if omit != Some(name) {
                writer.start_file(name, options).unwrap();
                writer.write_all(&bytes).unwrap();
            }
        }
        for (name, bytes) in extra {
            writer.start_file(*name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn standalone_fixture() -> (Value, Vec<u8>) {
        let bytes = standalone_fixture_zip(Value::Null, &[], None);
        let mut archive = validated_archive(&bytes).unwrap();
        let manifest: Value = serde_json::from_slice(
            &read_entry(&mut archive, "manifest.json", MAX_MANIFEST_BYTES).unwrap(),
        )
        .unwrap();
        (manifest, bytes)
    }

    fn standalone_raw_manifest_zip(manifest: &[u8]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        let pe = fixture_pe_image();
        for (name, bytes) in [
            ("manifest.json", manifest),
            ("Cargo.lock", b"lock bytes".as_slice()),
            ("okx-research-service.exe", pe.as_slice()),
        ] {
            writer.start_file(name, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn parse_standalone(bytes: &[u8]) -> HostControlResult<(InstalledResearch, Vec<u8>)> {
        parse_research_component_archive(bytes, &"a".repeat(40), &"b".repeat(40), 11, 12)
    }

    fn duplicate_named_entry_zip(manifest: Value) -> Vec<u8> {
        // The current ZipWriter refuses duplicate names at creation. Emulate
        // a hostile raw ZIP by replacing a same-length filename in both the
        // local header and central directory after a valid archive is built.
        let mut bytes = standalone_fixture_zip(manifest, &[("other.file", b"duplicate")], None);
        let mut renamed = 0;
        for index in 0..bytes.len().saturating_sub(b"other.file".len()) {
            if &bytes[index..index + b"other.file".len()] == b"other.file" {
                bytes[index..index + b"other.file".len()].copy_from_slice(b"Cargo.lock");
                renamed += 1;
            }
        }
        assert_eq!(renamed, 2);
        bytes
    }

    fn symlink_entry_zip(manifest: Value) -> Vec<u8> {
        let mut bytes = standalone_fixture_zip(manifest, &[], None);
        let start = bytes
            .windows(4)
            .position(|bytes| bytes == b"PK\x01\x02")
            .expect("central directory entry");
        // ZIP central-directory creator OS byte and external Unix mode.
        bytes[start + 5] = 3;
        bytes[start + 38..start + 42].copy_from_slice(&(0o120777_u32 << 16).to_le_bytes());
        bytes
    }

    fn ready_jobs() -> (WorkflowRun, WorkflowArtifact, Vec<WorkflowJob>) {
        let run = WorkflowRun {
            id: 11,
            name: "CI".into(),
            run_attempt: 1,
            path: ".github/workflows/ci.yml@refs/pull/581/merge".into(),
            event: "pull_request".into(),
            status: "completed".into(),
            conclusion: Some("success".into()),
            head_sha: "a".repeat(40),
        };
        let artifact = WorkflowArtifact {
            id: 12,
            name: format!("okx-research-component-{}", run.head_sha),
            expired: false,
            digest: Some(format!("sha256:{}", "d".repeat(64))),
            workflow_run: Some(okx_github::WorkflowArtifactRun {
                id: run.id,
                repository_id: REPOSITORY_ID,
                head_repository_id: REPOSITORY_ID,
                head_sha: run.head_sha.clone(),
            }),
        };
        let jobs = RESEARCH_READY_GATES
            .into_iter()
            .map(|name| WorkflowJob {
                run_id: run.id,
                name: name.into(),
                status: "completed".into(),
                conclusion: Some("success".into()),
                head_sha: run.head_sha.clone(),
            })
            .collect();
        (run, artifact, jobs)
    }

    fn ready_archive_fixture() -> (WorkflowRun, WorkflowArtifact, Vec<WorkflowJob>, Vec<u8>) {
        let (_, zip) = standalone_fixture();
        let (run, mut artifact, jobs) = ready_jobs();
        artifact.digest = Some(format!("sha256:{}", sha256_hex(&zip)));
        (run, artifact, jobs, zip)
    }

    fn verify_ready_fixture(
        run: &WorkflowRun,
        artifact: &WorkflowArtifact,
        jobs: &[WorkflowJob],
        zip: &[u8],
    ) -> HostControlResult<(InstalledResearch, Vec<u8>)> {
        verify_research_ready_archive(run, artifact, jobs, zip, &"b".repeat(40))
    }

    #[test]
    fn deploy_research_pre_activation_path_accepts_only_current_ready_contract() {
        let (run, artifact, jobs, zip) = ready_archive_fixture();
        let (record, worker) = verify_ready_fixture(&run, &artifact, &jobs, &zip).unwrap();
        assert_eq!(record.run_id, run.id);
        assert_eq!(record.artifact_id, artifact.id);
        assert_eq!(record.source_head_sha, run.head_sha);
        assert_eq!(record.source_tree, "b".repeat(40));
        assert_eq!(record.worker_sha256, sha256_hex(&worker));
        assert_eq!(worker, fixture_pe_image());
    }

    #[test]
    fn deploy_research_pre_activation_path_rejects_wrong_ready_policy_or_provenance() {
        {
            let (run, artifact, jobs, zip) = ready_archive_fixture();
            let mut missing = jobs.clone();
            missing.pop();
            assert!(verify_ready_fixture(&run, &artifact, &missing, &zip).is_err());

            let mut failed = jobs.clone();
            failed[0].conclusion = Some("failure".into());
            assert!(verify_ready_fixture(&run, &artifact, &failed, &zip).is_err());

            let mut duplicate = jobs.clone();
            duplicate.push(jobs[0].clone());
            assert!(verify_ready_fixture(&run, &artifact, &duplicate, &zip).is_err());

            let mut stale_attempt = run.clone();
            stale_attempt.run_attempt = 2;
            assert!(verify_ready_fixture(&stale_attempt, &artifact, &jobs, &zip).is_err());

            let mut foreign_job = jobs.clone();
            foreign_job[0].head_sha = "c".repeat(40);
            assert!(verify_ready_fixture(&run, &artifact, &foreign_job, &zip).is_err());

            let mut bad_digest = artifact.clone();
            bad_digest.digest = Some(format!("sha256:{}", "0".repeat(64)));
            assert!(verify_ready_fixture(&run, &bad_digest, &jobs, &zip).is_err());

            let mut corrupt_zip = zip.clone();
            corrupt_zip[0] ^= 1;
            assert!(verify_ready_fixture(&run, &artifact, &jobs, &corrupt_zip).is_err());

            assert!(
                verify_research_ready_archive(&run, &artifact, &jobs, &zip, &"c".repeat(40))
                    .is_err()
            );
        }

        // Recalculate the outer digest to simulate a self-consistent yet
        // malicious archive. Typed v3 policy and the exact three-file shape
        // still must fail before Research activation is reachable.
        let (run, mut artifact, jobs, _) = ready_archive_fixture();
        let (mut manifest, _) = standalone_fixture();
        manifest["ci_status_policy"] = json!("okx.github.actions.research-ready/v2");
        let bad_policy_zip = standalone_fixture_zip(manifest.clone(), &[], None);
        artifact.digest = Some(format!("sha256:{}", sha256_hex(&bad_policy_zip)));
        assert!(verify_ready_fixture(&run, &artifact, &jobs, &bad_policy_zip).is_err());

        manifest["ci_status_policy"] = json!("okx.github.actions.research-ready/v3");
        let extra_native_zip =
            standalone_fixture_zip(manifest, &[("okx-agent.exe", b"native")], None);
        artifact.digest = Some(format!("sha256:{}", sha256_hex(&extra_native_zip)));
        assert!(verify_ready_fixture(&run, &artifact, &jobs, &extra_native_zip).is_err());
    }

    #[test]
    fn research_only_ready_rejects_successful_legacy_and_current_native_jobs() {
        let native_names = [
            "trading-engine-acceptance-windows",
            "trading-engine-build-windows",
            "host-controller-launcher-checks",
            "engine-windows",
            "host-windows",
            "trading-engine-regressions-windows (engine)",
            "trading-engine-regressions-windows (host)",
            "trading-engine-regressions-windows (execution)",
            "trading-engine-regressions-windows (research)",
            // GitHub exposes this unexpanded matrix label when its parent is
            // skipped, so ensure it cannot be accepted if it later succeeds.
            "trading-engine-regressions-windows (${{ matrix.suite }})",
        ];
        {
            let (run, artifact, jobs, zip) = ready_archive_fixture();
            for name in native_names {
                let mut with_native = jobs.clone();
                with_native.push(WorkflowJob {
                    run_id: run.id,
                    name: name.into(),
                    status: "completed".into(),
                    conclusion: Some("success".into()),
                    head_sha: run.head_sha.clone(),
                });
                assert!(
                    verify_ready_fixture(&run, &artifact, &with_native, &zip).is_err(),
                    "accepted successful Native owner {name}"
                );
                with_native.last_mut().unwrap().conclusion = Some("skipped".into());
                assert!(
                    verify_ready_fixture(&run, &artifact, &with_native, &zip).is_ok(),
                    "rejected skipped Native owner {name}"
                );
            }
        }
    }

    #[test]
    fn independent_research_component_strict_three_file_release() {
        let (manifest, zip) = standalone_fixture();
        let (record, worker) = parse_standalone(&zip).unwrap();
        assert_eq!(record.run_id, 11);
        assert_eq!(record.artifact_id, 12);
        assert_eq!(worker, fixture_pe_image());
        assert_eq!(record.worker_sha256, sha256_hex(&worker));
        let bad = [
            standalone_fixture_zip(manifest.clone(), &[("okx-agent.exe", b"not allowed")], None),
            standalone_fixture_zip(manifest.clone(), &[("other/secret", b"extra")], None),
            standalone_fixture_zip(manifest.clone(), &[], Some("Cargo.lock")),
            standalone_fixture_zip(manifest.clone(), &[], Some("okx-research-service.exe")),
            duplicate_named_entry_zip(manifest.clone()),
            symlink_entry_zip(manifest.clone()),
        ];
        for candidate in &bad {
            assert!(parse_standalone(candidate).is_err());
        }
        for key in [
            "source_tree",
            "source_head_sha",
            "schema",
            "cargo_lock_sha256",
        ] {
            let mut changed = manifest.clone();
            changed[key] = json!("invalid");
            assert!(
                parse_standalone(&standalone_fixture_zip(changed, &[], None)).is_err(),
                "accepted invalid {key}"
            );
        }
        let mut changed = manifest.clone();
        changed["worker"]["sha256"] = json!("0".repeat(64));
        assert!(parse_standalone(&standalone_fixture_zip(changed, &[], None)).is_err());
        let mut changed = manifest.clone();
        changed["worker"]["size"] = json!(42);
        assert!(parse_standalone(&standalone_fixture_zip(changed, &[], None)).is_err());
        let mut changed = manifest.clone();
        changed["worker"]["protocol_version"] = json!(2);
        assert!(parse_standalone(&standalone_fixture_zip(changed, &[], None)).is_err());
        let mut changed = manifest;
        changed["unexpected_engine"] = json!(true);
        assert!(parse_standalone(&standalone_fixture_zip(changed, &[], None)).is_err());
    }

    #[test]
    fn obsolete_manifest_and_invalid_current_policy_are_rejected() {
        let (manifest, _) = standalone_fixture();
        for version in [1, 2] {
            let mut obsolete = manifest.clone();
            obsolete["schema"] = json!(format!("okx.windows.research-component/v{version}"));
            obsolete["ci_status_policy"] =
                json!(format!("okx.github.actions.research-ready/v{version}"));
            if version == 1 {
                obsolete.as_object_mut().unwrap().remove("ci_status_policy");
            }
            assert!(parse_standalone(&standalone_fixture_zip(obsolete, &[], None)).is_err());
        }
        for policy in [
            json!(null),
            json!("okx.github.actions.research-ready/v1"),
            json!("okx.github.actions.research-ready/v2"),
            json!(""),
        ] {
            let mut bad = manifest.clone();
            bad["ci_status_policy"] = policy;
            assert!(parse_standalone(&standalone_fixture_zip(bad, &[], None)).is_err());
        }
        let mut missing = manifest.clone();
        missing.as_object_mut().unwrap().remove("ci_status_policy");
        assert!(parse_standalone(&standalone_fixture_zip(missing, &[], None)).is_err());

        let original = serde_json::to_string(&manifest).unwrap();
        for field in [
            "\"ci_status_policy\":\"okx.github.actions.research-ready/v3\"",
            "\"schema\":\"okx.windows.research-component/v3\"",
        ] {
            assert!(original.contains(field));
            let duplicate = original.replacen(field, &format!("{field},{field}"), 1);
            assert!(parse_standalone(&standalone_raw_manifest_zip(duplicate.as_bytes())).is_err());
        }
    }

    #[test]
    fn research_component_requires_this_attempts_real_ready_gates() {
        let (run, artifact, jobs) = ready_jobs();
        validate_research_ready_jobs(&run, &artifact, &jobs).unwrap();
        let (_, zip) = standalone_fixture();
        let mut with_real_digest = artifact.clone();
        with_real_digest.digest = Some(format!("sha256:{}", sha256_hex(&zip)));
        verify_research_zip_digest(&with_real_digest, &zip).unwrap();
        let mut tampered = zip;
        tampered[0] ^= 1;
        assert!(verify_research_zip_digest(&with_real_digest, &tampered).is_err());
        assert!(is_canonical_ci_workflow_path(".github/workflows/ci.yml"));
        assert!(is_canonical_ci_workflow_path(
            ".github/workflows/ci.yml@main"
        ));
        let mut plain = run.clone();
        plain.path = ".github/workflows/ci.yml".into();
        validate_research_ready_jobs(&plain, &artifact, &jobs).unwrap();
        for path in [
            ".github/workflows/ci.yml@",
            ".github/workflows/ci.yml/evil",
            ".github/workflows/Ci.yml",
            ".github/workflows/ci.yml@refs//heads/main",
            ".github/workflows/ci-test.yml@main",
            ".github/workflows/ci.yml@../../evil",
            ".github/workflows/ci.yml@refs/pull/581/merge?attacker=1",
        ] {
            let mut bad = run.clone();
            bad.path = path.into();
            assert!(validate_research_ready_jobs(&bad, &artifact, &jobs).is_err());
        }
        for name in RESEARCH_READY_GATES {
            let missing: Vec<_> = jobs
                .iter()
                .filter(|job| job.name != name)
                .cloned()
                .collect();
            assert!(
                validate_research_ready_jobs(&run, &artifact, &missing).is_err(),
                "Draft/skipped run accepted without {name}"
            );
        }
        let mut previous_attempt = run.clone();
        previous_attempt.run_attempt = 2;
        assert!(validate_research_ready_jobs(&previous_attempt, &artifact, &jobs).is_err());
        previous_attempt.run_attempt = 0;
        assert!(validate_research_ready_jobs(&previous_attempt, &artifact, &jobs).is_err());
        let mut bad_artifact = artifact.clone();
        bad_artifact.digest = None;
        assert!(validate_research_ready_jobs(&run, &bad_artifact, &jobs).is_err());
        bad_artifact.digest = Some("sha256:wrong".into());
        assert!(validate_research_ready_jobs(&run, &bad_artifact, &jobs).is_err());
        bad_artifact = artifact.clone();
        bad_artifact.name = format!("okx-windows-bundle-{}", run.head_sha);
        assert!(validate_research_ready_jobs(&run, &bad_artifact, &jobs).is_err());
        bad_artifact = artifact.clone();
        bad_artifact.workflow_run.as_mut().unwrap().id = run.id + 1;
        assert!(validate_research_ready_jobs(&run, &bad_artifact, &jobs).is_err());
        bad_artifact = artifact.clone();
        bad_artifact
            .workflow_run
            .as_mut()
            .unwrap()
            .head_repository_id = REPOSITORY_ID + 1;
        assert!(validate_research_ready_jobs(&run, &bad_artifact, &jobs).is_err());
        let mut wrong_run = jobs.clone();
        wrong_run[0].run_id += 1;
        assert!(validate_research_ready_jobs(&run, &artifact, &wrong_run).is_err());
        let mut wrong_head = jobs.clone();
        wrong_head[0].head_sha = "c".repeat(40);
        assert!(validate_research_ready_jobs(&run, &artifact, &wrong_head).is_err());
        let mut duplicate = jobs.clone();
        duplicate.push(jobs[0].clone());
        assert!(validate_research_ready_jobs(&run, &artifact, &duplicate).is_err());
        let mut skipped = jobs;
        skipped[0].conclusion = Some("skipped".into());
        assert!(validate_research_ready_jobs(&run, &artifact, &skipped).is_err());
    }

    #[test]
    fn standalone_research_updates_forward_with_engine_entirely_absent() {
        let root = std::env::temp_dir().join(format!(
            "research-no-engine-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let runtime = root.join("runtime");
        let control = root.join("control");
        fs::create_dir_all(&runtime).unwrap();
        fs::create_dir_all(&control).unwrap();
        let (_, zip) = standalone_fixture();
        let (first, worker) = parse_standalone(&zip).unwrap();
        let mut supervisor = ResearchSupervisor::at(control, runtime.clone()).unwrap();
        let staged = prepare_research_transition(&runtime, &first, &worker).unwrap();
        supervisor
            .transition_image(None, 0, &first.worker_sha256, || {
                commit_research_transition(&runtime, &staged)
            })
            .unwrap();
        let next_bytes = b"standalone research update";
        let mut next = fixture_record(next_bytes, 'c');
        next.run_id = 13;
        next.artifact_id = 14;
        let prepared = prepare_research_transition(&runtime, &next, next_bytes).unwrap();
        let generation = supervisor.process_generation();
        supervisor
            .transition_image(
                Some(&first.worker_sha256),
                generation,
                &next.worker_sha256,
                || commit_research_transition(&runtime, &prepared),
            )
            .unwrap();
        assert_eq!(
            read_research_pointer(&runtime, CURRENT_RESEARCH_POINTER).unwrap(),
            Some(next)
        );
        assert!(!runtime.join("rollback-research.json").exists());
        assert!(!runtime.join("okx-agent.exe").exists());
        assert!(!runtime.join("installed-agent.json").exists());
        assert!(!runtime.join("desired-state.json").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn active_controller_self_sha_is_checked_without_engine_files() {
        let root = std::env::temp_dir().join(format!(
            "research-control-self-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let binary = root.join("okx-host-control.exe");
        fs::write(&binary, b"test control image").unwrap();
        let active = root.join("active-controller.json");
        let data = okx_host_launcher::ActiveController {
            schema: "okx.host-launcher.active/v1".into(),
            repository_id: REPOSITORY_ID,
            active: okx_host_launcher::ControllerVersion {
                repository_id: REPOSITORY_ID,
                run_id: 10,
                artifact_id: 20,
                source_head_sha: "a".repeat(40),
                source_tree: "b".repeat(40),
                rust_version: "rustc 1.100.0".into(),
                controller_sha256: sha256_hex(b"test control image"),
            },
            previous: None,
        };
        fs::write(&active, serde_json::to_vec(&data).unwrap()).unwrap();
        verify_active_control_identity_at(&active, &binary).unwrap();
        fs::write(&binary, b"tampered control").unwrap();
        assert!(verify_active_control_identity_at(&active, &binary).is_err());
        fs::write(&binary, b"test control image").unwrap();
        let mut forged = data;
        forged.active.source_head_sha = "invalid".into();
        fs::write(&active, serde_json::to_vec(&forged).unwrap()).unwrap();
        assert!(verify_active_control_identity_at(&active, &binary).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn active_controller_refuses_symlinked_record() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!(
            "research-control-link-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let target = root.join("real.json");
        fs::write(&target, b"{}").unwrap();
        let linked = root.join("active-controller.json");
        symlink(&target, &linked).unwrap();
        assert!(verify_active_control_identity_at(&linked, &target).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn research_pointer_global_mutex_serializes_two_control_sessions() {
        let root = std::env::temp_dir().join(format!(
            "research-global-mutex-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let first = ResearchPointerGuard::acquire(&root).unwrap();
        let competitor_root = root.clone();
        assert_eq!(
            std::thread::spawn(move || {
                ResearchPointerGuard::acquire(&competitor_root)
                    .err()
                    .unwrap()
                    .code()
            })
            .join()
            .unwrap(),
            "RESEARCH_POINTER_LOCK_UNAVAILABLE"
        );
        drop(first);
        assert!(ResearchPointerGuard::acquire(&root).is_ok());
    }

    fn fixture_record(bytes: &[u8], marker: char) -> InstalledResearch {
        InstalledResearch {
            schema: "okx.host-control.installed-research/v1".into(),
            repository_id: REPOSITORY_ID,
            run_id: 1,
            artifact_id: 2,
            source_head_sha: marker.to_string().repeat(40),
            source_tree: "b".repeat(40),
            worker_sha256: sha256_hex(bytes),
            protocol_version: 1,
            storage_version: 1,
        }
    }

    #[test]
    fn research_transition_is_staged_before_promotion_and_fenced_by_generation() {
        let root = std::env::temp_dir().join(format!(
            "research-atomic-stage-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let runtime = root.join("runtime");
        let control = root.join("control");
        fs::create_dir_all(&runtime).unwrap();
        fs::create_dir_all(&control).unwrap();
        let old = fixture_record(b"old research", 'a');
        stage_research(&runtime, &old, b"old research").unwrap();
        let new = fixture_record(b"new research", 'c');
        let prepared = prepare_research_transition(&runtime, &new, b"new research").unwrap();
        assert_eq!(
            read_research_pointer(&runtime, CURRENT_RESEARCH_POINTER).unwrap(),
            Some(old.clone()),
            "staging an immutable image must not activate it"
        );
        let mut owner = ResearchSupervisor::at(control, runtime.clone()).unwrap();
        assert_eq!(
            owner
                .transition_image(prepared.previous_sha(), 1, &new.worker_sha256, || {
                    commit_research_transition(&runtime, &prepared)
                },)
                .unwrap_err()
                .code(),
            "RESEARCH_IDENTITY_MISMATCH"
        );
        assert_eq!(
            read_research_pointer(&runtime, CURRENT_RESEARCH_POINTER).unwrap(),
            Some(old)
        );
        let status = owner
            .transition_image(prepared.previous_sha(), 0, &new.worker_sha256, || {
                commit_research_transition(&runtime, &prepared)
            })
            .unwrap();
        assert_eq!(
            status.phase,
            okx_host_protocol::ResearchRuntimePhase::Stopped
        );
        assert_eq!(
            read_research_pointer(&runtime, CURRENT_RESEARCH_POINTER).unwrap(),
            Some(new)
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_research_promotion_never_restores_previous_image() {
        let root = std::env::temp_dir().join(format!(
            "research-promotion-fault-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let runtime = root.join("runtime");
        let control = root.join("control");
        fs::create_dir_all(&runtime).unwrap();
        fs::create_dir_all(&control).unwrap();
        fs::write(runtime.join("okx-agent.exe"), b"untouched").unwrap();
        let old = fixture_record(b"previous version", 'a');
        stage_research(&runtime, &old, b"previous version").unwrap();
        let new = fixture_record(b"candidate version", 'c');
        let prepared = prepare_research_transition(&runtime, &new, b"candidate version").unwrap();
        let mut owner = ResearchSupervisor::at(control, runtime.clone()).unwrap();
        let error = owner
            .transition_image(prepared.previous_sha(), 0, &new.worker_sha256, || {
                commit_research_transition(&runtime, &prepared)?;
                Err(HostControlError::ArtifactVerification(
                    "injected activation failure",
                ))
            })
            .unwrap_err();
        assert_eq!(error.code(), "ARTIFACT_VERIFICATION_FAILED");
        assert_eq!(
            read_research_pointer(&runtime, CURRENT_RESEARCH_POINTER).unwrap(),
            Some(new)
        );
        assert!(!runtime.join("rollback-research.json").exists());
        assert!(!owner.status_snapshot().unwrap().desired_running);
        assert_eq!(
            fs::read(runtime.join("okx-agent.exe")).unwrap(),
            b"untouched"
        );
        assert_eq!(
            owner.status_snapshot().unwrap().last_error.as_deref(),
            Some(error.code())
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn obsolete_research_images_pruned_without_engine_or_catalog_mutation() {
        let root = std::env::temp_dir().join(format!(
            "research-prune-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("okx-agent.exe"), b"engine").unwrap();
        fs::create_dir(root.join("analytics")).unwrap();
        fs::write(root.join("analytics/sentinel"), b"catalog").unwrap();
        let old = fixture_record(b"old", 'a');
        let current = fixture_record(b"current", 'c');
        stage_research(&root, &old, b"old").unwrap();
        stage_research(&root, &current, b"current").unwrap();
        let old_dir = root.join("research/versions").join(&old.worker_sha256);
        fs::rename(
            old_dir.join("okx-research-service.exe"),
            old_dir.join("okx-research-worker.exe"),
        )
        .unwrap();
        fs::write(root.join("rollback-research.json"), b"obsolete pointer").unwrap();
        fs::write(old_dir.join("unexpected"), b"preserve").unwrap();
        assert!(matches!(
            prune_obsolete_research_images(&root, Some(&current.worker_sha256)),
            ResearchImageCleanup::Blocked { .. }
        ));
        assert!(old_dir.join("okx-research-worker.exe").exists());
        assert!(root.join("rollback-research.json").exists());
        fs::remove_file(old_dir.join("unexpected")).unwrap();
        assert!(matches!(
            prune_obsolete_research_images(&root, Some(&current.worker_sha256)),
            ResearchImageCleanup::Completed {
                removed_images: 1,
                removed_obsolete_pointer: true,
            }
        ));
        assert!(!old_dir.exists());
        assert!(!root.join("rollback-research.json").exists());
        assert_eq!(
            resolve_verified_installed_research(&root)
                .unwrap()
                .identity
                .image_sha256(),
            current.worker_sha256
        );
        assert_eq!(fs::read(root.join("okx-agent.exe")).unwrap(), b"engine");
        assert_eq!(
            fs::read(root.join("analytics/sentinel")).unwrap(),
            b"catalog"
        );
        assert!(matches!(
            prune_obsolete_research_images(&root, Some(&current.worker_sha256)),
            ResearchImageCleanup::Completed {
                removed_images: 0,
                removed_obsolete_pointer: false,
            }
        ));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stale_research_transition_cannot_overwrite_a_newer_image() {
        let root = std::env::temp_dir().join(format!(
            "research-forward-cas-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let old = fixture_record(b"old", 'a');
        let candidate = fixture_record(b"candidate", 'c');
        let newer = fixture_record(b"newer", 'd');
        stage_research(&root, &old, b"old").unwrap();
        let staged = prepare_research_transition(&root, &candidate, b"candidate").unwrap();
        stage_research(&root, &newer, b"newer").unwrap();
        assert_eq!(
            commit_research_transition(&root, &staged)
                .unwrap_err()
                .code(),
            "RESEARCH_IDENTITY_MISMATCH"
        );
        assert_eq!(
            read_research_pointer(&root, CURRENT_RESEARCH_POINTER).unwrap(),
            Some(newer)
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn research_stage_rejects_junction_ancestor_before_writing() {
        let root = std::env::temp_dir().join(format!(
            "research-junction-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let target = root.join("target");
        fs::create_dir(&target).unwrap();
        let junction = root.join("junction");
        let status = std::process::Command::new("cmd.exe")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .status()
            .unwrap();
        assert!(status.success(), "create junction fixture");
        let bytes = b"worker";
        let record = InstalledResearch {
            schema: "okx.host-control.installed-research/v1".into(),
            repository_id: REPOSITORY_ID,
            run_id: 1,
            artifact_id: 2,
            source_head_sha: "a".repeat(40),
            source_tree: "b".repeat(40),
            worker_sha256: sha256_hex(bytes),
            protocol_version: 1,
            storage_version: 1,
        };
        assert!(stage_research(&junction.join("runtime"), &record, bytes).is_err());
        assert!(!target.join("runtime").exists());
        fs::remove_dir(&junction).unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn research_staging_publishes_only_verified_version_and_preserves_agent_state() {
        let root = std::env::temp_dir().join(format!(
            "research-stage-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("okx-agent.exe"), b"agent").unwrap();
        fs::write(root.join("installed-agent.json"), b"agent provenance").unwrap();
        fs::write(root.join("desired-state"), b"unchanged").unwrap();
        let bytes = b"research worker";
        let record = InstalledResearch {
            schema: "okx.host-control.installed-research/v1".into(),
            repository_id: REPOSITORY_ID,
            run_id: 1,
            artifact_id: 2,
            source_head_sha: "a".repeat(40),
            source_tree: "b".repeat(40),
            worker_sha256: sha256_hex(bytes),
            protocol_version: 1,
            storage_version: 1,
        };
        assert!(stage_research(&root, &record, b"tampered").is_err());
        assert!(!root.join("installed-research.json").exists());
        let version = root.join("research/versions").join(&record.worker_sha256);
        fs::create_dir_all(&version).unwrap();
        // Simulated crash residue is unpublished and cannot block an exact retry.
        fs::write(version.join(".research-stage-interrupted.tmp"), b"partial").unwrap();
        fs::write(
            root.join(format!(".installed-research-{}.tmp", std::process::id())),
            b"partial",
        )
        .unwrap();
        stage_research(&root, &record, bytes).unwrap();
        stage_research(&root, &record, bytes).unwrap();
        assert_eq!(
            fs::read(
                root.join("research/versions")
                    .join(&record.worker_sha256)
                    .join("okx-research-service.exe")
            )
            .unwrap(),
            bytes
        );
        assert_eq!(fs::read(root.join("okx-agent.exe")).unwrap(), b"agent");
        assert_eq!(
            fs::read(root.join("installed-agent.json")).unwrap(),
            b"agent provenance"
        );
        assert_eq!(fs::read(root.join("desired-state")).unwrap(), b"unchanged");
        let pointer: Value =
            serde_json::from_slice(&fs::read(root.join("installed-research.json")).unwrap())
                .unwrap();
        assert_eq!(pointer["worker_sha256"], record.worker_sha256);
        assert!(!root.join("rollback-research.json").exists());

        let mut next = record.clone();
        next.worker_sha256 = sha256_hex(b"research worker v2");
        next.run_id = 3;
        next.artifact_id = 4;
        next.source_head_sha = "c".repeat(40);
        stage_research(&root, &next, b"research worker v2").unwrap();
        assert!(!root.join("rollback-research.json").exists());
        stage_research(&root, &next, b"research worker v2").unwrap();
        assert_eq!(
            read_research_pointer(&root, CURRENT_RESEARCH_POINTER).unwrap(),
            Some(next)
        );
        assert_eq!(fs::read(root.join("okx-agent.exe")).unwrap(), b"agent");
        assert_eq!(fs::read(root.join("desired-state")).unwrap(), b"unchanged");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn component_validation_rejects_identity_and_compatibility_mismatches() {
        let bytes = b"worker";
        let mut c = ComponentManifest {
            sha256: sha256_hex(bytes),
            size: bytes.len() as u64,
            source_head_sha: "a".repeat(40),
            source_tree: "b".repeat(40),
            run_id: 1,
            artifact_id: 2,
            protocol_version: 1,
            storage_version: 1,
        };
        assert!(validate_component_bytes(&c, bytes).is_ok());
        c.protocol_version = 2;
        assert!(validate_component_bytes(&c, bytes).is_err());
        c.protocol_version = 1;
        c.storage_version = 2;
        assert!(validate_component_bytes(&c, bytes).is_err());
        c.storage_version = 1;
        c.source_tree = "../invalid".into();
        assert!(validate_component_bytes(&c, bytes).is_err());
    }

    #[test]
    fn fresh_v2_bundle_requires_all_component_bytes_and_compatibility() {
        fn bundle(corrupt: bool, method: zip::CompressionMethod) -> Vec<u8> {
            let mut components = BTreeMap::new();
            for name in COMPONENT_NAMES {
                let bytes = name.as_bytes();
                components.insert(
                    name.to_owned(),
                    ComponentManifest {
                        sha256: sha256_hex(bytes),
                        size: bytes.len() as u64,
                        source_head_sha: "a".repeat(40),
                        source_tree: "b".repeat(40),
                        run_id: 0,
                        artifact_id: 0,
                        protocol_version: 1,
                        storage_version: 1,
                    },
                );
            }
            let manifest = BundleManifestV2 {
                schema: "okx.windows.bundle/v2".into(),
                repository_id: REPOSITORY_ID,
                source_head_sha: "a".repeat(40),
                source_tree: "b".repeat(40),
                rust_version: "rustc test".into(),
                components,
            };
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let options = zip::write::SimpleFileOptions::default().compression_method(method);
            zip.start_file("manifest.json", options).unwrap();
            zip.write_all(&serde_json::to_vec(&manifest).unwrap())
                .unwrap();
            zip.start_file("Cargo.lock", options).unwrap();
            zip.write_all(b"lock").unwrap();
            for name in COMPONENT_NAMES {
                zip.start_file(name, options).unwrap();
                zip.write_all(if corrupt && name == "okx-research-service.exe" {
                    b"bad"
                } else {
                    name.as_bytes()
                })
                .unwrap();
            }
            zip.finish().unwrap().into_inner()
        }
        for method in [
            zip::CompressionMethod::Stored,
            zip::CompressionMethod::Deflated,
        ] {
            assert!(parse_bundle_compatible(&bundle(false, method)).is_ok());
            assert!(parse_bundle_compatible(&bundle(true, method)).is_err());
        }
    }

    #[test]
    fn legacy_bundle_cannot_carry_research_worker() {
        let manifest = BundleManifest {
            schema: BUNDLE_SCHEMA_V1.into(),
            repository_id: REPOSITORY_ID,
            source_head_sha: "a".repeat(40),
            source_tree: "b".repeat(40),
            rust_version: "rustc test".into(),
            files: BTreeMap::new(),
        };
        for name in ["okx-research-service.exe", "okx-research-worker.exe"] {
            let cursor = Cursor::new(Vec::new());
            let mut zip = zip::ZipWriter::new(cursor);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("manifest.json", options).unwrap();
            zip.write_all(&serde_json::to_vec(&manifest).unwrap())
                .unwrap();
            zip.start_file(name, options).unwrap();
            zip.write_all(b"worker").unwrap();
            let bytes = zip.finish().unwrap().into_inner();
            assert!(matches!(
                parse_bundle(&bytes),
                Err(HostControlError::ArtifactVerification(_))
            ));
        }
    }
}
