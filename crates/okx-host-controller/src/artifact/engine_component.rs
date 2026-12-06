//! Independent Engine archive admission; CONTROL remains the only installer.
use super::*;

const ENGINE_READY_GATES: [&str; 10] = [
    "plan",
    "dependency-audit",
    "architecture-checks",
    "portable-tests",
    "engine-finance",
    "engine-isolation",
    "windows-tests (engine)",
    "windows-tests (execution)",
    "windows-build",
    "ci",
];
const ENGINE_SKIPPED_GATES: [&str; 8] = [
    "draft-checks",
    "control-build",
    "control-tests",
    "research-tests",
    "research-ipc",
    "research-lint",
    "research-build",
    "cloudflare-mcp",
];
const RUST_VERSION: &str = "rustc 1.100.0 (0ef1bc386 2026-11-09)";
const ENGINE: &str = "okx-agent.exe";
const MAX_LOCK_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Deserialize)]
enum EngineSchema {
    #[serde(rename = "okx.windows.engine-component/v3")]
    V3,
}

#[derive(Deserialize)]
enum EngineReadyPolicy {
    #[serde(rename = "okx.github.actions.engine-ready/v1")]
    V1,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EngineBinary {
    sha256: String,
    size: u64,
    protocol_version: u32,
    storage_version: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EngineManifest {
    #[serde(rename = "schema")]
    _schema: EngineSchema,
    #[serde(rename = "ci_status_policy")]
    _policy: EngineReadyPolicy,
    repository_id: u64,
    source_head_sha: String,
    source_tree: String,
    rust_version: String,
    cargo_lock_sha256: String,
    engine: EngineBinary,
}

fn validate_engine_ready_jobs(
    run: &WorkflowRun,
    artifact: &WorkflowArtifact,
    jobs: &[WorkflowJob],
) -> HostControlResult<()> {
    validate_component_ready_jobs(
        run,
        artifact,
        jobs,
        "okx-engine-component-",
        &ENGINE_READY_GATES,
    )?;
    let skipped = |job: &WorkflowJob| {
        job.status == "completed" && job.conclusion.as_deref() == Some("skipped")
    };
    for name in ENGINE_SKIPPED_GATES {
        if !jobs.iter().any(|job| job.name == name && skipped(job)) {
            return Err(HostControlError::ArtifactVerification(
                "engine component must prove independent owner CI",
            ));
        }
    }
    if jobs.iter().any(|job| {
        job.name.starts_with("windows-tests")
            && !ENGINE_READY_GATES.contains(&job.name.as_str())
            && !skipped(job)
    }) {
        return Err(HostControlError::ArtifactVerification(
            "engine component contains a foreign Windows test owner",
        ));
    }
    Ok(())
}

fn verify_archive(
    run: &WorkflowRun,
    artifact: &WorkflowArtifact,
    jobs: &[WorkflowJob],
    bytes: &[u8],
    expected_tree: &str,
) -> HostControlResult<(InstalledAgentProvenance, Vec<u8>)> {
    validate_engine_ready_jobs(run, artifact, jobs)?;
    verify_component_zip_digest(artifact, bytes)?;
    let mut archive = validated_archive(bytes)?;
    if archive.len() != 3 {
        return Err(HostControlError::ArtifactVerification(
            "engine component must contain exactly three files",
        ));
    }
    let mut names = std::collections::BTreeSet::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        let name = entry.name()?;
        let name = name.as_ref();
        if !matches!(name, "manifest.json" | "Cargo.lock" | ENGINE)
            || entry.is_dir()
            || entry.unix_mode().is_some_and(|mode| {
                let kind = mode & 0o170000;
                kind != 0 && kind != 0o100000
            })
            || !names.insert(name.to_owned())
        {
            return Err(HostControlError::ArtifactVerification(
                "engine component has an unexpected, duplicate or linked entry",
            ));
        }
    }
    let manifest: EngineManifest = serde_json::from_slice(&read_entry(
        &mut archive,
        "manifest.json",
        MAX_MANIFEST_BYTES,
    )?)?;
    if manifest.repository_id != REPOSITORY_ID
        || manifest.source_head_sha != run.head_sha
        || !valid_hex(expected_tree, 40)
        || manifest.source_tree != expected_tree
        || manifest.rust_version != RUST_VERSION
        || manifest.engine.protocol_version != 1
        || manifest.engine.storage_version != 1
    {
        return Err(HostControlError::ArtifactVerification(
            "engine component identity or contract mismatch",
        ));
    }
    let lock = read_entry(&mut archive, "Cargo.lock", MAX_LOCK_BYTES)?;
    if lock.is_empty() || sha256_hex(&lock) != manifest.cargo_lock_sha256 {
        return Err(HostControlError::ArtifactHashMismatch);
    }
    let binary = read_entry(&mut archive, ENGINE, MAX_AGENT_BYTES)?;
    if binary.len() < 1024
        || !binary.starts_with(b"MZ")
        || binary.len() as u64 != manifest.engine.size
        || sha256_hex(&binary) != manifest.engine.sha256
    {
        return Err(HostControlError::ArtifactHashMismatch);
    }
    Ok((
        InstalledAgentProvenance::verified(
            run.id,
            artifact.id,
            manifest.source_head_sha,
            manifest.source_tree,
            manifest.rust_version,
            manifest.engine.sha256,
        ),
        binary,
    ))
}

pub(super) async fn verify(
    github: &GitHubClient,
    run: &WorkflowRun,
    artifact: &WorkflowArtifact,
    expected_tree: &str,
) -> HostControlResult<(InstalledAgentProvenance, Vec<u8>)> {
    let source = ReleaseGitHub::new(github);
    let jobs = source
        .workflow_run_attempt_jobs(run.id, run.run_attempt)
        .await?;
    validate_engine_ready_jobs(run, artifact, &jobs)?;
    if !valid_hex(expected_tree, 40)
        || source.repository_commit_tree(&run.head_sha).await? != expected_tree
        || source.repository_commit_tree("main").await? != expected_tree
    {
        return Err(HostControlError::ArtifactSourceTreeMismatch);
    }
    let bytes = source.download_artifact_zip(artifact.id).await?;
    let verified = verify_archive(run, artifact, &jobs, &bytes, expected_tree)?;
    if source.repository_commit_tree("main").await? != expected_tree {
        return Err(HostControlError::ArtifactSourceTreeMismatch);
    }
    Ok(verified)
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
        let mut engine = vec![0; 1024];
        engine[..2].copy_from_slice(b"MZ");
        let lock = b"# fixture";
        let manifest = serde_json::to_vec(&json!({
            "schema": "okx.windows.engine-component/v3",
            "ci_status_policy": "okx.github.actions.engine-ready/v1",
            "repository_id": REPOSITORY_ID,
            "source_head_sha": run.head_sha,
            "source_tree": "b".repeat(40),
            "rust_version": RUST_VERSION,
            "cargo_lock_sha256": sha256_hex(lock),
            "engine": {"sha256": sha256_hex(&engine), "size": engine.len(),
                "protocol_version": 1, "storage_version": 1}
        }))
        .unwrap();
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in [
            ("manifest.json", manifest.as_slice()),
            ("Cargo.lock", lock.as_slice()),
            (ENGINE, engine.as_slice()),
        ] {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data).unwrap();
        }
        let bytes = writer.finish().unwrap().into_inner();
        let artifact = WorkflowArtifact {
            id: 12,
            name: format!("okx-engine-component-{}", run.head_sha),
            expired: false,
            digest: Some(format!("sha256:{}", sha256_hex(&bytes))),
            workflow_run: Some(release_github::WorkflowArtifactRun {
                id: run.id,
                repository_id: REPOSITORY_ID,
                head_repository_id: REPOSITORY_ID,
                head_sha: run.head_sha.clone(),
            }),
        };
        let jobs = ENGINE_READY_GATES
            .into_iter()
            .map(|name| (name, "success"))
            .chain(ENGINE_SKIPPED_GATES.into_iter().map(|name| (name, "skipped")))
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
    fn engine_component_admits_only_exact_ready_bytes() {
        let (run, artifact, jobs, bytes) = fixture();
        let (record, binary) =
            verify_archive(&run, &artifact, &jobs, &bytes, &"b".repeat(40)).unwrap();
        assert_eq!(record.source_tree, "b".repeat(40));
        assert_eq!(record.agent_sha256, sha256_hex(&binary));
        assert_eq!(record.artifact_id, artifact.id);
        assert!(verify_archive(&run, &artifact, &jobs, &bytes, &"c".repeat(40)).is_err());

        let mut tampered = bytes;
        tampered.push(0);
        assert!(verify_archive(&run, &artifact, &jobs, &tampered, &"b".repeat(40)).is_err());
    }

    #[test]
    fn engine_component_rejects_missing_gates_reruns_and_foreign_owner_jobs() {
        let (run, artifact, jobs, _) = fixture();
        for index in 0..jobs.len() {
            let mut missing = jobs.clone();
            missing.remove(index);
            assert!(validate_engine_ready_jobs(&run, &artifact, &missing).is_err());
        }
        let mut rerun = run.clone();
        rerun.run_attempt = 2;
        assert!(validate_engine_ready_jobs(&rerun, &artifact, &jobs).is_err());
        let mut foreign = jobs.clone();
        foreign
            .iter_mut()
            .find(|job| job.name == "research-build")
            .unwrap()
            .conclusion = Some("success".into());
        assert!(validate_engine_ready_jobs(&run, &artifact, &foreign).is_err());
        let mut duplicate = jobs.clone();
        duplicate.push(jobs[0].clone());
        assert!(validate_engine_ready_jobs(&run, &artifact, &duplicate).is_err());
    }
}
