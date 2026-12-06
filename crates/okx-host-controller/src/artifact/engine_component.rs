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

fn validate_engine_ready_jobs(run: &WorkflowRun, jobs: &[WorkflowJob]) -> HostControlResult<()> {
    validate_ready_run_jobs(run, jobs, &ENGINE_READY_GATES)?;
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

pub(super) fn is_independent_ready(run: &WorkflowRun, jobs: &[WorkflowJob]) -> bool {
    validate_engine_ready_jobs(run, jobs).is_ok()
}

#[derive(Deserialize)]
enum PublishedEngineSchema {
    #[serde(rename = "okx.published-engine-origin/v1")]
    V1,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublishedEngineOrigin {
    #[serde(rename = "schema")]
    _schema: PublishedEngineSchema,
    repository_id: u64,
    source_head_sha: String,
    source_tree: String,
    merged_main_sha: String,
    run_id: u64,
    run_attempt: u64,
    artifact_id: u64,
    archive_sha256: String,
    engine_sha256: String,
    engine_size: u64,
    cargo_lock_sha256: String,
}

fn verify_archive(
    run: &WorkflowRun,
    jobs: &[WorkflowJob],
    origin: &PublishedEngineOrigin,
    bytes: &[u8],
    expected_tree: &str,
    accepted_main: &str,
    artifact_id: u64,
) -> HostControlResult<(InstalledAgentProvenance, Vec<u8>)> {
    validate_engine_ready_jobs(run, jobs)?;
    if origin.repository_id != REPOSITORY_ID
        || origin.source_head_sha != run.head_sha
        || origin.source_tree != expected_tree
        || origin.merged_main_sha != accepted_main
        || !valid_hex(accepted_main, 40)
        || origin.run_id != run.id
        || origin.run_attempt != run.run_attempt
        || origin.artifact_id != artifact_id
        || artifact_id == 0
        || !valid_hex(&origin.archive_sha256, 64)
        || sha256_hex(bytes) != origin.archive_sha256
    {
        return Err(HostControlError::ArtifactVerification(
            "published Engine origin does not bind the exact Ready archive",
        ));
    }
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
    if lock.is_empty()
        || sha256_hex(&lock) != manifest.cargo_lock_sha256
        || manifest.cargo_lock_sha256 != origin.cargo_lock_sha256
    {
        return Err(HostControlError::ArtifactHashMismatch);
    }
    let binary = read_entry(&mut archive, ENGINE, MAX_AGENT_BYTES)?;
    if binary.len() < 1024
        || !binary.starts_with(b"MZ")
        || binary.len() as u64 != manifest.engine.size
        || sha256_hex(&binary) != manifest.engine.sha256
        || manifest.engine.sha256 != origin.engine_sha256
        || manifest.engine.size != origin.engine_size
    {
        return Err(HostControlError::ArtifactHashMismatch);
    }
    Ok((
        InstalledAgentProvenance::verified(
            run.id,
            artifact_id,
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
    jobs: &[WorkflowJob],
    artifact_id: u64,
    expected_tree: &str,
) -> HostControlResult<(InstalledAgentProvenance, Vec<u8>)> {
    validate_engine_ready_jobs(run, jobs)?;
    let source = ReleaseGitHub::new(github);
    let accepted_main = source
        .current_accepted_component_main(&run.head_sha, expected_tree)
        .await?;
    // The published Release is the only standalone installation source.
    // The original Actions ZIP may have expired or disappeared entirely.
    let release = source.published_engine_release(&accepted_main).await?;
    let origin_bytes = source
        .download_release_asset(&release.origin, MAX_MANIFEST_BYTES as usize)
        .await?;
    let origin: PublishedEngineOrigin = serde_json::from_slice(&origin_bytes)?;
    let bytes = source
        .download_release_asset(&release.archive, 256 * 1024 * 1024)
        .await?;
    let sums = source.download_release_asset(&release.sums, 4096).await?;
    let expected_sums = format!(
        "{}  okx-engine-component.zip\n{}  published-engine-origin.json\n",
        sha256_hex(&bytes),
        sha256_hex(&origin_bytes),
    );
    if sums != expected_sums.as_bytes() {
        return Err(HostControlError::ArtifactHashMismatch);
    }
    let verified = verify_archive(
        run,
        jobs,
        &origin,
        &bytes,
        expected_tree,
        &accepted_main,
        artifact_id,
    )?;
    // Re-read the complete metadata and actual tag identity after download.
    if source.published_engine_release(&accepted_main).await? != release
        || source
            .current_accepted_component_main(&run.head_sha, expected_tree)
            .await?
            != accepted_main
    {
        return Err(HostControlError::ArtifactSourceTreeMismatch);
    }
    Ok(verified)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> (
        WorkflowRun,
        PublishedEngineOrigin,
        Vec<WorkflowJob>,
        Vec<u8>,
    ) {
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
        let origin = PublishedEngineOrigin {
            _schema: PublishedEngineSchema::V1,
            repository_id: REPOSITORY_ID,
            source_head_sha: run.head_sha.clone(),
            source_tree: "b".repeat(40),
            merged_main_sha: "c".repeat(40),
            run_id: run.id,
            run_attempt: 1,
            artifact_id: 12,
            archive_sha256: sha256_hex(&bytes),
            engine_sha256: sha256_hex(&engine),
            engine_size: engine.len() as u64,
            cargo_lock_sha256: sha256_hex(lock),
        };
        let jobs = ENGINE_READY_GATES
            .into_iter()
            .map(|name| (name, "success"))
            .chain(
                ENGINE_SKIPPED_GATES
                    .into_iter()
                    .map(|name| (name, "skipped")),
            )
            .map(|(name, conclusion)| WorkflowJob {
                run_id: run.id,
                name: name.into(),
                status: "completed".into(),
                conclusion: Some(conclusion.into()),
                head_sha: run.head_sha.clone(),
            })
            .collect();
        (run, origin, jobs, bytes)
    }

    #[test]
    fn engine_component_admits_only_exact_published_ready_bytes() {
        let (run, origin, jobs, bytes) = fixture();
        let tree = "b".repeat(40);
        let main = "c".repeat(40);
        let (record, binary) =
            verify_archive(&run, &jobs, &origin, &bytes, &tree, &main, 12).unwrap();
        assert_eq!(record.source_tree, tree);
        assert_eq!(record.agent_sha256, sha256_hex(&binary));
        assert_eq!(record.artifact_id, origin.artifact_id);
        assert!(verify_archive(&run, &jobs, &origin, &bytes, &"d".repeat(40), &main, 12).is_err());
        assert!(verify_archive(&run, &jobs, &origin, &bytes, &tree, &main, 13).is_err());
        assert!(verify_archive(&run, &jobs, &origin, &bytes, &tree, &"d".repeat(40), 12).is_err());

        let mut tampered = bytes;
        tampered.push(0);
        assert!(verify_archive(&run, &jobs, &origin, &tampered, &tree, &main, 12).is_err());
    }

    #[test]
    fn engine_component_rejects_missing_gates_reruns_and_foreign_owner_jobs() {
        let (run, _, jobs, _) = fixture();
        for index in 0..jobs.len() {
            let mut missing = jobs.clone();
            missing.remove(index);
            assert!(validate_engine_ready_jobs(&run, &missing).is_err());
        }
        let mut rerun = run.clone();
        rerun.run_attempt = 2;
        assert!(validate_engine_ready_jobs(&rerun, &jobs).is_err());
        let mut foreign = jobs.clone();
        foreign
            .iter_mut()
            .find(|job| job.name == "research-build")
            .unwrap()
            .conclusion = Some("success".into());
        assert!(validate_engine_ready_jobs(&run, &foreign).is_err());
        let mut duplicate = jobs.clone();
        duplicate.push(jobs[0].clone());
        assert!(validate_engine_ready_jobs(&run, &duplicate).is_err());
    }
}
