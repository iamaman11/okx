use super::*;

const HOST_READY_GATES: [&str; 6] = [
    "plan",
    "dependency-audit",
    "architecture-checks",
    "control-build",
    "control-tests",
    "ci",
];
const HOST_SKIPPED_GATES: [&str; 8] = [
    "draft-checks",
    "engine-finance",
    "engine-isolation",
    "windows-build",
    "research-tests",
    "research-ipc",
    "research-lint",
    "research-build",
];
const RUST_VERSION: &str = "rustc 1.100.0 (0ef1bc386 2026-11-09)";
const MAX_LOCK_BYTES: u64 = 4 * 1024 * 1024;
const CONTROLLER: &str = "okx-host-control.exe";
const LAUNCHER: &str = "okx-host-launcher.exe";

#[derive(Deserialize)]
enum HostSchema {
    #[serde(rename = "okx.windows.host-component/v2")]
    V2,
}

#[derive(Deserialize)]
enum HostReadyPolicy {
    #[serde(rename = "okx.github.actions.host-ready/v3")]
    V3,
}

#[derive(Deserialize)]
enum HostScope {
    #[serde(rename = "host_only")]
    HostOnly,
}

#[derive(Deserialize)]
enum ActivationPolicy {
    #[serde(rename = "accepted_main_ready")]
    AcceptedMainReady,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostBinary {
    sha256: String,
    size: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostBinaries {
    #[serde(rename = "okx-host-control.exe")]
    controller: HostBinary,
    #[serde(rename = "okx-host-launcher.exe")]
    launcher: HostBinary,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostManifest {
    #[serde(rename = "schema")]
    _schema: HostSchema,
    #[serde(rename = "ci_status_policy")]
    _policy: HostReadyPolicy,
    repository_id: u64,
    source_head_sha: String,
    source_tree: String,
    rust_version: String,
    cargo_lock_sha256: String,
    #[serde(rename = "artifact_scope")]
    _scope: HostScope,
    release_is_complete: bool,
    #[serde(rename = "activation_policy")]
    _activation_policy: ActivationPolicy,
    components: HostBinaries,
}

fn validate_host_ready_jobs(
    run: &WorkflowRun,
    artifact: &WorkflowArtifact,
    jobs: &[WorkflowJob],
) -> HostControlResult<()> {
    validate_component_ready_jobs(
        run,
        artifact,
        jobs,
        "okx-host-component-",
        &HOST_READY_GATES,
    )?;
    let skipped = |job: &WorkflowJob| {
        job.status == "completed" && job.conclusion.as_deref() == Some("skipped")
    };
    for name in HOST_SKIPPED_GATES {
        if !jobs.iter().any(|job| job.name == name && skipped(job)) {
            return Err(HostControlError::ArtifactVerification(
                "host component must prove independent owner CI",
            ));
        }
    }
    let mut regressions = jobs
        .iter()
        .filter(|job| job.name.starts_with("windows-tests"))
        .peekable();
    if regressions.peek().is_none() || !regressions.all(skipped) {
        return Err(HostControlError::ArtifactVerification(
            "host component must not execute Engine regressions",
        ));
    }
    Ok(())
}

fn validate_binary(bytes: &[u8], declared: &HostBinary) -> HostControlResult<()> {
    if bytes.len() < 1024
        || !bytes.starts_with(b"MZ")
        || bytes.len() as u64 != declared.size
        || sha256_hex(bytes) != declared.sha256
    {
        return Err(HostControlError::ArtifactHashMismatch);
    }
    Ok(())
}

fn verify_archive(
    run: &WorkflowRun,
    artifact: &WorkflowArtifact,
    jobs: &[WorkflowJob],
    bytes: &[u8],
    expected_tree: &str,
) -> HostControlResult<(ControllerUpdateCandidate, Vec<u8>)> {
    validate_host_ready_jobs(run, artifact, jobs)?;
    verify_component_zip_digest(artifact, bytes)?;
    let mut archive = validated_archive(bytes)?;
    if archive.len() != 4 {
        return Err(HostControlError::ArtifactVerification(
            "host component must contain exactly four files",
        ));
    }
    let mut names = std::collections::BTreeSet::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        let name = entry.name()?;
        let name = name.as_ref();
        if !matches!(name, "manifest.json" | "Cargo.lock" | CONTROLLER | LAUNCHER)
            || entry.is_dir()
            || entry.unix_mode().is_some_and(|mode| {
                let kind = mode & 0o170000;
                kind != 0 && kind != 0o100000
            })
            || !names.insert(name.to_owned())
        {
            return Err(HostControlError::ArtifactVerification(
                "host component has an unexpected, duplicate or linked entry",
            ));
        }
    }
    let manifest: HostManifest = serde_json::from_slice(&read_entry(
        &mut archive,
        "manifest.json",
        MAX_MANIFEST_BYTES,
    )?)?;
    if manifest.repository_id != REPOSITORY_ID
        || manifest.source_head_sha != run.head_sha
        || !valid_hex(expected_tree, 40)
        || manifest.source_tree != expected_tree
        || manifest.rust_version != RUST_VERSION
        || manifest.release_is_complete
    {
        return Err(HostControlError::ArtifactVerification(
            "host component identity mismatch",
        ));
    }
    let lock = read_entry(&mut archive, "Cargo.lock", MAX_LOCK_BYTES)?;
    if lock.is_empty() || sha256_hex(&lock) != manifest.cargo_lock_sha256 {
        return Err(HostControlError::ArtifactHashMismatch);
    }
    let controller = read_entry(&mut archive, CONTROLLER, MAX_CONTROLLER_BYTES)?;
    validate_binary(&controller, &manifest.components.controller)?;
    let launcher = read_entry(&mut archive, LAUNCHER, MAX_LAUNCHER_BYTES)?;
    validate_binary(&launcher, &manifest.components.launcher)?;

    // The Launcher is verified as build evidence, not installed. Only the
    // existing Controller update slot receives a candidate from this route.
    Ok((
        ControllerUpdateCandidate {
            run_id: run.id,
            artifact_id: artifact.id,
            source_head_sha: manifest.source_head_sha,
            source_tree: manifest.source_tree,
            rust_version: manifest.rust_version,
            controller_sha256: manifest.components.controller.sha256,
        },
        controller,
    ))
}

pub(super) async fn stage(
    github: &GitHubClient,
    run: &WorkflowRun,
    artifact: &WorkflowArtifact,
    expected_tree: &str,
) -> HostControlResult<okx_host_launcher::StageUpdateReceipt> {
    let jobs = ReleaseGitHub::new(github)
        .workflow_run_attempt_jobs(run.id, run.run_attempt)
        .await?;
    validate_host_ready_jobs(run, artifact, &jobs)?;
    if !valid_hex(expected_tree, 40)
        || ReleaseGitHub::new(github)
            .repository_commit_tree(&run.head_sha)
            .await?
            != expected_tree
        || ReleaseGitHub::new(github)
            .repository_commit_tree("main")
            .await?
            != expected_tree
    {
        return Err(HostControlError::ArtifactSourceTreeMismatch);
    }
    let bytes = ReleaseGitHub::new(github)
        .download_artifact_zip(artifact.id)
        .await?;
    let (candidate, controller) = verify_archive(run, artifact, &jobs, &bytes, expected_tree)?;
    if ReleaseGitHub::new(github)
        .repository_commit_tree("main")
        .await?
        != expected_tree
    {
        return Err(HostControlError::ArtifactSourceTreeMismatch);
    }
    controller_update::stage(candidate, &controller)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> (WorkflowRun, WorkflowArtifact, Vec<WorkflowJob>, Vec<u8>) {
        let run = WorkflowRun {
            id: 11,
            name: "CI".into(),
            run_attempt: 1,
            path: ".github/workflows/ci.yml".into(),
            event: "pull_request".into(),
            status: "completed".into(),
            conclusion: Some("success".into()),
            head_sha: "a".repeat(40),
        };
        let mut controller = vec![0; 1024];
        controller[..2].copy_from_slice(b"MZ");
        let mut launcher = controller.clone();
        launcher.push(1);
        let lock = b"# fixture";
        let manifest = serde_json::to_vec(&json!({
            "schema": "okx.windows.host-component/v2",
            "ci_status_policy": "okx.github.actions.host-ready/v3",
            "repository_id": REPOSITORY_ID,
            "source_head_sha": run.head_sha,
            "source_tree": "b".repeat(40),
            "rust_version": RUST_VERSION,
            "cargo_lock_sha256": sha256_hex(lock),
            "artifact_scope": "host_only",
            "release_is_complete": false,
            "activation_policy": "accepted_main_ready",
            "components": {
                "okx-host-control.exe": {"sha256": sha256_hex(&controller), "size": controller.len()},
                "okx-host-launcher.exe": {"sha256": sha256_hex(&launcher), "size": launcher.len()}
            }
        }))
        .unwrap();
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in [
            ("manifest.json", manifest.as_slice()),
            ("Cargo.lock", lock.as_slice()),
            (CONTROLLER, controller.as_slice()),
            (LAUNCHER, launcher.as_slice()),
        ] {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data).unwrap();
        }
        let bytes = writer.finish().unwrap().into_inner();
        let artifact = WorkflowArtifact {
            id: 12,
            name: format!("okx-host-component-{}", run.head_sha),
            expired: false,
            digest: Some(format!("sha256:{}", sha256_hex(&bytes))),
            workflow_run: Some(release_github::WorkflowArtifactRun {
                id: run.id,
                repository_id: REPOSITORY_ID,
                head_repository_id: REPOSITORY_ID,
                head_sha: run.head_sha.clone(),
            }),
        };
        let jobs = HOST_READY_GATES
            .into_iter()
            .map(|name| (name, "success"))
            .chain(HOST_SKIPPED_GATES.into_iter().map(|name| (name, "skipped")))
            .chain([("windows-tests", "skipped")])
            .map(|(name, conclusion)| WorkflowJob {
                run_id: run.id,
                name: name.into(),
                status: "completed".into(),
                conclusion: Some(conclusion.into()),
                head_sha: run.head_sha.clone(),
            })
            .collect();
        (run, artifact, jobs, bytes)
    }

    #[test]
    fn host_component_only_stages_exact_ready_controller_bytes() {
        let (run, artifact, jobs, bytes) = fixture();
        let (candidate, binary) =
            verify_archive(&run, &artifact, &jobs, &bytes, &"b".repeat(40)).unwrap();
        assert_eq!(candidate.source_tree, "b".repeat(40));
        assert_eq!(candidate.controller_sha256, sha256_hex(&binary));
        assert_eq!(binary.len(), 1024);
        assert!(verify_archive(&run, &artifact, &jobs, &bytes, &"c".repeat(40)).is_err());

        let mut tampered = bytes;
        tampered.push(0);
        assert!(verify_archive(&run, &artifact, &jobs, &tampered, &"b".repeat(40)).is_err());
    }

    #[test]
    fn host_component_rejects_missing_gates_reruns_and_native_jobs() {
        let (run, artifact, jobs, _) = fixture();
        for index in 0..jobs.len() {
            let mut missing = jobs.clone();
            missing.remove(index);
            assert!(validate_host_ready_jobs(&run, &artifact, &missing).is_err());
        }
        let mut rerun = run.clone();
        rerun.run_attempt = 2;
        assert!(validate_host_ready_jobs(&rerun, &artifact, &jobs).is_err());
        let mut full = jobs.clone();
        full.iter_mut()
            .find(|job| job.name == "engine-finance")
            .unwrap()
            .conclusion = Some("success".into());
        assert!(validate_host_ready_jobs(&run, &artifact, &full).is_err());
        let mut duplicate = jobs.clone();
        duplicate.push(jobs[0].clone());
        assert!(validate_host_ready_jobs(&run, &artifact, &duplicate).is_err());
    }
}
