//! CONTROL-only GitHub release admission and immutable archive retrieval.
//! Shared GitHub transport owns only authenticated requests and transport errors.
use crate::{HostControlError, HostControlResult};
use okx_github::{
    GitHubClient, GitHubError, REPOSITORY_ID, classify_response_error, read_response_body,
};
use reqwest::{RequestBuilder, Response};
use serde::{Deserialize, de::DeserializeOwned};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// The accepted 11 MB Windows ReleaseSet exceeded the generic 60s request
/// deadline on three installations. Give only this immutable GET a bounded
/// longer total deadline, preserving every existing provenance/hash check.
const GITHUB_ARTIFACT_REQUEST_TIMEOUT: Duration = Duration::from_secs(180);
/// Same direct GitHub transport; each exact byte range has its own deadline.
const GITHUB_ARTIFACT_RANGE_BYTES: usize = 2 * 1024 * 1024;
const GITHUB_ARTIFACT_TOTAL_DEADLINE: Duration = Duration::from_secs(15 * 60);
const MAX_GITHUB_WORKFLOW_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_GITHUB_ARTIFACT_ZIP_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WorkflowRun {
    pub(super) id: u64,
    pub(super) name: String,
    /// A rerun may have different check results than its previous attempt.
    pub(super) run_attempt: u64,
    pub(super) path: String,
    pub(super) event: String,
    pub(super) status: String,
    pub(super) conclusion: Option<String>,
    pub(super) head_sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WorkflowArtifact {
    pub(super) id: u64,
    pub(super) name: String,
    pub(super) expired: bool,
    /// GitHub's artifact SHA-256 digest. Absent for old artifacts only.
    pub(super) digest: Option<String>,
    pub(super) workflow_run: Option<WorkflowArtifactRun>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WorkflowArtifactRun {
    pub(super) id: u64,
    pub(super) repository_id: u64,
    pub(super) head_repository_id: u64,
    pub(super) head_sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WorkflowJob {
    pub(super) run_id: u64,
    pub(super) name: String,
    pub(super) status: String,
    pub(super) conclusion: Option<String>,
    pub(super) head_sha: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub(super) struct PublishedReleaseAsset {
    id: u64,
    name: String,
    state: String,
    size: u64,
    digest: String,
}

#[derive(Deserialize)]
struct PublishedRelease {
    id: u64,
    tag_name: String,
    target_commitish: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<PublishedReleaseAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PublishedEngineRelease {
    id: u64,
    pub(super) archive: PublishedReleaseAsset,
    pub(super) origin: PublishedReleaseAsset,
    pub(super) sums: PublishedReleaseAsset,
}

pub(super) struct ReleaseGitHub<'a> {
    client: &'a GitHubClient,
}

impl<'a> ReleaseGitHub<'a> {
    pub(super) fn new(client: &'a GitHubClient) -> Self {
        Self { client }
    }

    async fn get_json<T: DeserializeOwned>(
        &self,
        segments: &[&str],
        query: &[(&str, &str)],
        phase: &'static str,
    ) -> HostControlResult<T> {
        let request = self.client.repository_get(segments)?.query(query);
        let response = self.client.send_checked(request).await?;
        decode_workflow_json(response, phase).await
    }

    pub(super) async fn repository_commit_tree(
        &self,
        reference: &str,
    ) -> HostControlResult<String> {
        let sha = if reference == "main" {
            self.main_sha().await?
        } else if is_commit_sha(reference) {
            reference.to_owned()
        } else {
            return Err(untrusted_run());
        };
        let commit: RepositoryCommit = self
            .get_json(&["git", "commits", &sha], &[], "repository_commit_tree")
            .await?;
        validated_commit_tree(&sha, commit)
    }

    async fn main_sha(&self) -> HostControlResult<String> {
        let reference: RepositoryReference = self
            .get_json(&["git", "ref", "heads", "main"], &[], "repository_main_ref")
            .await?;
        if reference.object.kind != "commit" || !is_commit_sha(&reference.object.sha) {
            return Err(untrusted_run());
        }
        Ok(reference.object.sha)
    }

    pub(super) async fn current_accepted_component_main(
        &self,
        head: &str,
        tree: &str,
    ) -> HostControlResult<String> {
        if !is_commit_sha(head) || !is_commit_sha(tree) {
            return Err(untrusted_run());
        }
        let main = self.main_sha().await?;
        let pulls: Vec<AcceptedNativePull> = self
            .get_json(
                &["commits", head, "pulls"],
                &[("per_page", "100")],
                "component_accepted_pull",
            )
            .await?;
        if accepted_native_merge(head, &pulls) != Some(main.as_str())
            || self.repository_commit_tree(head).await? != tree
            || self.repository_commit_tree(&main).await? != tree
        {
            return Err(HostControlError::ArtifactSourceTreeMismatch);
        }
        Ok(main)
    }

    /// Resolve the exact accepted squash tree, not the divergent PR head.
    pub(super) async fn accepted_component_merge(
        &self,
        head: &str,
        tree: &str,
    ) -> HostControlResult<String> {
        if !is_commit_sha(head) || !is_commit_sha(tree) {
            return Err(untrusted_run());
        }
        let pulls: Vec<AcceptedNativePull> = self
            .get_json(
                &["commits", head, "pulls"],
                &[("per_page", "100")],
                "finance_component_accepted_pull",
            )
            .await?;
        let merged = accepted_native_merge(head, &pulls)
            .ok_or(HostControlError::ArtifactSourceTreeMismatch)?;
        let (head_tree, merged_tree) = tokio::try_join!(
            self.repository_commit_tree(head),
            self.repository_commit_tree(merged),
        )?;
        if head_tree != tree || merged_tree != tree {
            return Err(HostControlError::ArtifactSourceTreeMismatch);
        }
        Ok(merged.to_owned())
    }

    pub(super) async fn prove_control_only_delta(
        &self,
        engine_merge: &str,
        controller_merge: &str,
    ) -> HostControlResult<()> {
        if !is_commit_sha(engine_merge) || !is_commit_sha(controller_merge) {
            return Err(untrusted_run());
        }
        let comparison: RepositoryComparison = self
            .get_json(
                &["compare", &format!("{engine_merge}...{controller_merge}")],
                &[],
                "finance_component_source_comparison",
            )
            .await?;
        if !control_only_finance_descendant(engine_merge, controller_merge, &comparison) {
            return Err(HostControlError::ArtifactSourceTreeMismatch);
        }
        Ok(())
    }

    /// Research retains its own immutable accepted source after unrelated
    /// CI/CONTROL edits. Require the exact merged PR tree and a complete,
    /// bounded descendant proof; never relabel the archive as current main.
    pub(super) async fn accepted_research_main(
        &self,
        head: &str,
        tree: &str,
    ) -> HostControlResult<String> {
        if !is_commit_sha(head) || !is_commit_sha(tree) {
            return Err(untrusted_run());
        }
        let main = self.main_sha().await?;
        let pulls: Vec<AcceptedNativePull> = self
            .get_json(
                &["commits", head, "pulls"],
                &[("per_page", "100")],
                "research_component_accepted_pull",
            )
            .await?;
        let merged = accepted_native_merge(head, &pulls)
            .ok_or(HostControlError::ArtifactSourceTreeMismatch)?;
        if self.repository_commit_tree(head).await? != tree
            || self.repository_commit_tree(merged).await? != tree
        {
            return Err(HostControlError::ArtifactSourceTreeMismatch);
        }
        if merged != main {
            let comparison: RepositoryComparison = self
                .get_json(
                    &["compare", &format!("{merged}...{main}")],
                    &[],
                    "research_component_main_comparison",
                )
                .await?;
            if !bounded_descendant(merged, &comparison, safe_research_component_delta)
                || comparison.commits.last().map(|commit| commit.sha.as_str())
                    != Some(main.as_str())
            {
                return Err(HostControlError::ArtifactSourceTreeMismatch);
            }
        }
        Ok(main)
    }

    pub(super) async fn published_engine_release(
        &self,
        accepted_main: &str,
    ) -> HostControlResult<PublishedEngineRelease> {
        if !is_commit_sha(accepted_main) {
            return Err(untrusted_run());
        }
        let tag = format!("engine-component-{accepted_main}");
        let release: PublishedRelease = self
            .get_json(&["releases", "tags", &tag], &[], "engine_published_release")
            .await?;
        let verified = validated_engine_release(release, &tag, accepted_main)?;
        let reference: RepositoryReference = self
            .get_json(&["git", "ref", "tags", &tag], &[], "engine_release_tag")
            .await?;
        let mut object = reference.object;
        for _ in 0..5 {
            if !is_commit_sha(&object.sha) {
                break;
            }
            if object.kind == "commit" && object.sha == accepted_main {
                return Ok(verified);
            }
            if object.kind != "tag" {
                break;
            }
            let annotated: RepositoryReference = self
                .get_json(
                    &["git", "tags", &object.sha],
                    &[],
                    "engine_release_tag_peel",
                )
                .await?;
            object = annotated.object;
        }
        Err(HostControlError::ArtifactSourceTreeMismatch)
    }

    pub(super) async fn download_release_asset(
        &self,
        asset: &PublishedReleaseAsset,
        max_bytes: usize,
    ) -> HostControlResult<Vec<u8>> {
        if asset.id == 0 || asset.size == 0 || asset.size > max_bytes as u64 {
            return Err(untrusted_run());
        }
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::ACCEPT,
            reqwest::header::HeaderValue::from_static("application/octet-stream"),
        );
        let request = self
            .client
            .repository_get(&["releases", "assets", &asset.id.to_string()])?
            .headers(headers)
            .timeout(GITHUB_ARTIFACT_REQUEST_TIMEOUT);
        let response = self.client.send_checked(request).await?;
        let bytes = read_response_body(response, "engine_release_asset", max_bytes).await?;
        if bytes.len() as u64 != asset.size
            || asset.digest != format!("sha256:{}", super::sha256_hex(&bytes))
        {
            return Err(HostControlError::ArtifactHashMismatch);
        }
        Ok(bytes)
    }

    /// The tested tree must be identical to its accepted squash merge tree.
    /// The complete subsequent delta must stay within the existing allowlist.
    pub(super) async fn native_base_on_research_only_main(
        &self,
        accepted_head: &str,
        accepted_tree: &str,
    ) -> HostControlResult<bool> {
        if !is_commit_sha(accepted_head) || !is_commit_sha(accepted_tree) {
            return Err(untrusted_run());
        }
        if self.repository_commit_tree(accepted_head).await? != accepted_tree {
            return Ok(false);
        }
        let main_sha = self.main_sha().await?;
        if self.repository_commit_tree(&main_sha).await? == accepted_tree {
            return Ok(true);
        }
        let pulls: Vec<AcceptedNativePull> = self
            .get_json(
                &["commits", accepted_head, "pulls"],
                &[("per_page", "100")],
                "native_base_accepted_pull",
            )
            .await?;
        let Some(merged_sha) = accepted_native_merge(accepted_head, &pulls) else {
            return Ok(false);
        };
        if self.repository_commit_tree(merged_sha).await? != accepted_tree {
            return Ok(false);
        }
        let comparison: RepositoryComparison = self
            .get_json(
                &["compare", &format!("{merged_sha}...{main_sha}")],
                &[],
                "native_base_main_comparison",
            )
            .await?;
        Ok(research_only_descendant(merged_sha, &comparison))
    }

    pub(super) async fn workflow_run(&self, run_id: u64) -> HostControlResult<WorkflowRun> {
        let run: RawWorkflowRun = self
            .get_json(
                &["actions", "runs", &run_id.to_string()],
                &[],
                "workflow_run",
            )
            .await?;
        if run.id != run_id {
            return Err(untrusted_run());
        }
        Ok(WorkflowRun {
            id: run.id,
            name: run.name,
            run_attempt: run.run_attempt,
            path: run.path,
            event: run.event,
            status: run.status,
            conclusion: run.conclusion,
            head_sha: run.head_sha,
        })
    }

    pub(super) async fn workflow_artifact(
        &self,
        run_id: u64,
        artifact_id: u64,
    ) -> HostControlResult<WorkflowArtifact> {
        let response: RawArtifactsResponse = self
            .get_json(
                &["actions", "runs", &run_id.to_string(), "artifacts"],
                &[("per_page", "100")],
                "workflow_artifact",
            )
            .await?;
        let artifact = response
            .artifacts
            .into_iter()
            .find(|artifact| artifact.id == artifact_id)
            .ok_or(HostControlError::ArtifactVerification(
                "GitHub workflow artifact is missing",
            ))?;
        Ok(WorkflowArtifact {
            id: artifact.id,
            name: artifact.name,
            expired: artifact.expired,
            digest: artifact.digest,
            workflow_run: artifact.workflow_run.map(|run| WorkflowArtifactRun {
                id: run.id,
                repository_id: run.repository_id,
                head_repository_id: run.head_repository_id,
                head_sha: run.head_sha,
            }),
        })
    }

    pub(super) async fn workflow_run_attempt_jobs(
        &self,
        run_id: u64,
        run_attempt: u64,
    ) -> HostControlResult<Vec<WorkflowJob>> {
        if run_id == 0 || run_attempt == 0 {
            return Err(untrusted_run());
        }
        let body: RawWorkflowJobs = self
            .get_json(
                &[
                    "actions",
                    "runs",
                    &run_id.to_string(),
                    "attempts",
                    &run_attempt.to_string(),
                    "jobs",
                ],
                &[("per_page", "100")],
                "workflow_attempt_jobs",
            )
            .await?;
        validated_workflow_jobs(body, run_id)
    }

    pub(super) async fn download_artifact_zip(
        &self,
        artifact_id: u64,
    ) -> HostControlResult<Vec<u8>> {
        download_artifact_zip_in_parts(
            || {
                self.client.repository_get(&[
                    "actions",
                    "artifacts",
                    &artifact_id.to_string(),
                    "zip",
                ])
            },
            GITHUB_ARTIFACT_RANGE_BYTES,
            MAX_GITHUB_ARTIFACT_ZIP_BYTES,
        )
        .await
    }
}

fn validated_engine_release(
    release: PublishedRelease,
    tag: &str,
    accepted_main: &str,
) -> HostControlResult<PublishedEngineRelease> {
    if release.id == 0
        || release.tag_name != tag
        || release.target_commitish != accepted_main
        || release.draft
        || release.prerelease
        || release.assets.len() != 3
    {
        return Err(untrusted_run());
    }
    let mut ids = BTreeSet::new();
    let mut assets = std::collections::BTreeMap::new();
    for asset in release.assets {
        let digest = asset.digest.strip_prefix("sha256:");
        if asset.id == 0
            || asset.size == 0
            || asset.state != "uploaded"
            || digest.is_none_or(|value| !super::valid_hex(value, 64))
            || !ids.insert(asset.id)
            || assets.insert(asset.name.clone(), asset).is_some()
        {
            return Err(untrusted_run());
        }
    }
    Ok(PublishedEngineRelease {
        id: release.id,
        archive: assets
            .remove("okx-engine-component.zip")
            .ok_or_else(untrusted_run)?,
        origin: assets
            .remove("published-engine-origin.json")
            .ok_or_else(untrusted_run)?,
        sums: assets.remove("SHA256SUMS.txt").ok_or_else(untrusted_run)?,
    })
}

fn untrusted_run() -> HostControlError {
    HostControlError::ArtifactVerification(
        "GitHub workflow run does not satisfy trusted release policy",
    )
}

fn invalid_range() -> HostControlError {
    HostControlError::ArtifactVerification("GitHub artifact range evidence is invalid")
}

/// Only the three trusted release HTTP stages use the structured evidence.
/// It never logs a response body, bearer token, redirected URL or signed query.
async fn decode_workflow_json<T: DeserializeOwned>(
    response: Response,
    phase: &'static str,
) -> HostControlResult<T> {
    let bytes = read_response_body(response, phase, MAX_GITHUB_WORKFLOW_JSON_BYTES).await?;
    Ok(serde_json::from_slice(&bytes)
        .map_err(|source| GitHubError::JsonAtPhase { phase, source })?)
}

fn parse_artifact_content_range(value: &str) -> Option<(usize, usize, usize)> {
    let (span, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    if ![start, end, total]
        .iter()
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    let start = start.parse::<usize>().ok()?;
    let end = end.parse::<usize>().ok()?;
    let total = total.parse::<usize>().ok()?;
    (total > 0 && start <= end && end < total).then_some((start, end, total))
}

/// One bounded immutable artifact download; never a retry of an exchange or
/// CONTROL mutation. Existing reqwest direct-only redirects preserve Range,
/// but strip credentials on the cross-origin signed artifact redirect.
/// All original bundle/provenance SHA checks still run in the caller.
async fn download_artifact_zip_in_parts(
    request: impl Fn() -> Result<RequestBuilder, GitHubError>,
    part_bytes: usize,
    max_bytes: usize,
) -> HostControlResult<Vec<u8>> {
    if part_bytes == 0 || part_bytes > max_bytes {
        return Err(invalid_range());
    }

    let started = Instant::now();
    let mut zip = Vec::new();
    let mut total_bytes = None;
    let mut expected_etag = None;
    loop {
        let remaining = GITHUB_ARTIFACT_TOTAL_DEADLINE
            .checked_sub(started.elapsed())
            .filter(|duration| !duration.is_zero())
            .ok_or(HostControlError::CommandTimedOut(
                "GitHub artifact ranged download",
            ))?;
        let offset = zip.len();
        let end = offset.checked_add(part_bytes - 1).ok_or(invalid_range())?;
        let response = request()?
            .header(reqwest::header::RANGE, format!("bytes={offset}-{end}"))
            .timeout(GITHUB_ARTIFACT_REQUEST_TIMEOUT.min(remaining))
            .send()
            .await
            .map_err(GitHubError::Http)?;

        if !response.status().is_success() {
            return Err(GitHubError::Response(classify_response_error(&response)).into());
        }
        if response.status() != reqwest::StatusCode::PARTIAL_CONTENT
            || response
                .headers()
                .contains_key(reqwest::header::CONTENT_ENCODING)
        {
            return Err(invalid_range());
        }
        let (start, last, total) = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_artifact_content_range)
            .ok_or(invalid_range())?;
        if total > max_bytes {
            return Err(GitHubError::BodyTooLarge {
                phase: "download_artifact_zip",
                max_bytes,
                received_bytes: offset,
                content_length: Some(total as u64),
            }
            .into());
        }
        if offset >= total {
            return Err(invalid_range());
        }
        let expected_last = offset + (total - offset).min(part_bytes) - 1;
        if start != offset
            || last != expected_last
            || total_bytes.is_some_and(|previous| previous != total)
            || response.content_length() != Some((last - start + 1) as u64)
        {
            return Err(invalid_range());
        }
        let etag = response.headers().get(reqwest::header::ETAG).cloned();
        if offset > 0 && etag != expected_etag {
            return Err(invalid_range());
        }
        if offset == 0 {
            total_bytes = Some(total);
            expected_etag = etag;
            zip.reserve(total);
        }
        let part = read_response_body(response, "download_artifact_zip", part_bytes).await?;
        if part.len() != last - start + 1 {
            return Err(invalid_range());
        }
        zip.extend_from_slice(&part);
        if zip.len() == total {
            return Ok(zip);
        }
    }
}

#[derive(Deserialize)]
struct RepositoryCommit {
    sha: String,
    tree: RepositoryCommitTree,
}

#[derive(Deserialize)]
struct RepositoryReference {
    object: RepositoryReferenceObject,
}

#[derive(Deserialize)]
struct RepositoryReferenceObject {
    #[serde(rename = "type")]
    kind: String,
    sha: String,
}

#[derive(Deserialize)]
struct RepositoryCommitTree {
    sha: String,
}

#[derive(Deserialize)]
struct AcceptedNativePull {
    number: u64,
    state: String,
    merged_at: Option<String>,
    merge_commit_sha: Option<String>,
    head: NativePullHead,
    base: NativePullBase,
}

#[derive(Deserialize)]
struct NativePullHead {
    sha: String,
    repo: Option<NativePullRepository>,
}

#[derive(Deserialize)]
struct NativePullBase {
    #[serde(rename = "ref")]
    branch: String,
    repo: Option<NativePullRepository>,
}

#[derive(Deserialize)]
struct NativePullRepository {
    id: u64,
}

/// The association endpoint may return unrelated, open or unmerged PRs.
/// Only an unambiguous exact-head, same-repository merged main PR can
/// identify an accepted squash commit. Its tree and ancestry are verified
/// independently by the caller.
fn accepted_native_merge<'a>(head: &str, pulls: &'a [AcceptedNativePull]) -> Option<&'a str> {
    if !is_commit_sha(head) || pulls.is_empty() || pulls.len() >= 100 {
        return None;
    }
    let mut matching = pulls.iter().filter(|pull| {
        pull.number != 0
            && pull.state == "closed"
            && pull.merged_at.as_ref().is_some_and(|time| !time.is_empty())
            && pull.head.sha == head
            && pull.base.branch == "main"
            && pull
                .head
                .repo
                .as_ref()
                .is_some_and(|repo| repo.id == REPOSITORY_ID)
            && pull
                .base
                .repo
                .as_ref()
                .is_some_and(|repo| repo.id == REPOSITORY_ID)
    });
    let candidate = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    candidate
        .merge_commit_sha
        .as_deref()
        .filter(|sha| is_commit_sha(sha))
}

#[derive(Deserialize)]
struct RepositoryComparison {
    status: String,
    ahead_by: u64,
    behind_by: u64,
    total_commits: u64,
    base_commit: RepositoryCommitRef,
    merge_base_commit: RepositoryCommitRef,
    commits: Vec<RepositoryCommitRef>,
    files: Vec<RepositoryChangedFile>,
}

#[derive(Deserialize)]
struct RepositoryCommitRef {
    sha: String,
}

#[derive(Deserialize)]
struct RepositoryChangedFile {
    filename: String,
    status: String,
    #[serde(default)]
    previous_filename: Option<String>,
}

/// Narrower than the CI Research classifier: changes to Worker IPC, entry
/// point, dependency manifests or shared Native contracts require a new full
/// Native base, even if their PR selected a Research-only workflow.
fn safe_delta_path(path: &str) -> bool {
    path.len() <= 512
        && !path.contains('\\')
        && path.split('/').all(|part| {
            !part.is_empty()
                && !matches!(part, "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        })
}

fn documentation_delta(path: &str) -> bool {
    path == "README.md" || (path.starts_with("docs/") && path.ends_with(".md"))
}

fn safe_research_delta(path: &str) -> bool {
    if !safe_delta_path(path) {
        return false;
    }
    if documentation_delta(path) {
        return true;
    }
    if !path.ends_with(".rs") {
        return false;
    }
    if path.starts_with("crates/okx-research/src/")
        || path.starts_with("crates/okx-strategy-core/src/")
    {
        return true;
    }
    path.starts_with("crates/okx-research-service/src/")
        && path != "crates/okx-research-service/src/main.rs"
        && path != "crates/okx-research-service/src/ipc.rs"
        && !path.starts_with("crates/okx-research-service/src/ipc/")
}

// The Research shipping Cargo closure has no CONTROL implementation
// dependency. Manifests, shared protocols, build scripts and unknown paths
// are deliberately excluded. Only the named CI cache infrastructure is
// independent of an already accepted Research executable.
fn safe_research_component_delta(path: &str) -> bool {
    safe_delta_path(path)
        && (documentation_delta(path)
            || (path.starts_with("crates/okx-host-controller/src/")
                && path.ends_with(".rs")
                && !path.ends_with("/build.rs"))
            || matches!(
                path,
                ".github/workflows/ci.yml"
                    | "scripts/research-trusted-cargo-freshness.cjs"
                    | "scripts/test-research-trusted-cargo-freshness.cjs"
                    | "scripts/test-ci-main-routing.cjs"
            ))
}

/// Only the CONTROL executable's Rust sources may differ. Shared protocol,
/// dependencies, toolchain, build scripts, CI and Engine code stay identical.
fn safe_control_finance_delta(path: &str) -> bool {
    safe_delta_path(path)
        && path.starts_with("crates/okx-host-controller/src/")
        && path.ends_with(".rs")
        && !path.ends_with("/build.rs")
}

fn control_only_finance_descendant(
    engine_merge: &str,
    controller_merge: &str,
    comparison: &RepositoryComparison,
) -> bool {
    is_commit_sha(controller_merge)
        && bounded_descendant(engine_merge, comparison, safe_control_finance_delta)
        && comparison.commits.last().map(|commit| commit.sha.as_str())
            == Some(controller_merge)
}

fn research_only_descendant(head: &str, c: &RepositoryComparison) -> bool {
    bounded_descendant(head, c, safe_research_delta)
}

fn bounded_descendant(
    head: &str,
    c: &RepositoryComparison,
    allowed_path: fn(&str) -> bool,
) -> bool {
    if !is_commit_sha(head)
        || c.status != "ahead"
        || c.base_commit.sha != head
        || c.merge_base_commit.sha != head
        || c.behind_by != 0
        || !(1..=250).contains(&c.ahead_by)
        || c.total_commits != c.ahead_by
        || c.commits.len() != c.total_commits as usize
        || c.files.is_empty()
        // GitHub compare caps the *entire* changed-file list at 300 entries.
        || c.files.len() >= 300
        || c.commits.iter().any(|commit| !is_commit_sha(&commit.sha))
    {
        return false;
    }
    let mut paths = BTreeSet::new();
    c.files.iter().all(|file| {
        matches!(file.status.as_str(), "added" | "modified" | "removed")
            && file.previous_filename.is_none()
            && allowed_path(&file.filename)
            && paths.insert(&file.filename)
    })
}

fn is_commit_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validated_commit_tree(reference: &str, commit: RepositoryCommit) -> HostControlResult<String> {
    if !is_commit_sha(&commit.sha) || !is_commit_sha(&commit.tree.sha) || reference != commit.sha {
        return Err(untrusted_run());
    }
    Ok(commit.tree.sha)
}

#[derive(Debug, Deserialize)]
struct RawWorkflowRun {
    id: u64,
    name: String,
    #[serde(default)]
    run_attempt: u64,
    #[serde(default)]
    path: String,
    event: String,
    status: String,
    conclusion: Option<String>,
    head_sha: String,
}

#[derive(Debug, Deserialize)]
struct RawArtifactsResponse {
    artifacts: Vec<RawWorkflowArtifact>,
}

#[derive(Debug, Deserialize)]
struct RawWorkflowArtifact {
    id: u64,
    name: String,
    expired: bool,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    workflow_run: Option<RawWorkflowArtifactRun>,
}

#[derive(Debug, Deserialize)]
struct RawWorkflowArtifactRun {
    id: u64,
    #[serde(default)]
    repository_id: u64,
    #[serde(default)]
    head_repository_id: u64,
    #[serde(default)]
    head_sha: String,
}

#[derive(Debug, Deserialize)]
struct RawWorkflowJobs {
    total_count: usize,
    jobs: Vec<RawWorkflowJob>,
}

#[derive(Debug, Deserialize)]
struct RawWorkflowJob {
    run_id: u64,
    name: String,
    status: String,
    conclusion: Option<String>,
    head_sha: String,
}

fn validated_workflow_jobs(
    body: RawWorkflowJobs,
    expected_run_id: u64,
) -> HostControlResult<Vec<WorkflowJob>> {
    if body.total_count == 0 || body.total_count > 100 || body.jobs.len() != body.total_count {
        return Err(untrusted_run());
    }
    let mut names = std::collections::BTreeSet::new();
    let mut jobs = Vec::with_capacity(body.jobs.len());
    for job in body.jobs {
        if job.run_id != expected_run_id
            || job.name.trim().is_empty()
            || job.name.len() > 256
            || !is_commit_sha(&job.head_sha)
            || !names.insert(job.name.clone())
        {
            return Err(untrusted_run());
        }
        jobs.push(WorkflowJob {
            run_id: job.run_id,
            name: job.name,
            status: job.status,
            conclusion: job.conclusion,
            head_sha: job.head_sha,
        });
    }
    Ok(jobs)
}

#[cfg(test)]
mod release_attempt_jobs_tests {
    use super::*;

    #[test]
    fn accepts_exact_typed_current_attempt_jobs() {
        let json = serde_json::json!({
            "total_count": 2,
            "jobs": [
                {"run_id":11, "name": "classify", "status": "completed", "conclusion": "success", "head_sha": "a".repeat(40)},
                {"run_id":11, "name": "research-service-tests-windows", "status": "completed", "conclusion": "success", "head_sha": "a".repeat(40)}
            ]
        });
        let jobs = validated_workflow_jobs(serde_json::from_value(json).unwrap(), 11).unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].name, "classify");
    }

    #[test]
    fn rejects_truncated_duplicate_and_malformed_jobs() {
        let valid = serde_json::json!({
            "total_count": 1,
            "jobs": [{"run_id":11,"name":"classify", "status":"completed", "conclusion":"success", "head_sha":"a".repeat(40)}]
        });
        for total in [0, 2, 101] {
            let mut candidate = valid.clone();
            candidate["total_count"] = serde_json::json!(total);
            assert!(
                validated_workflow_jobs(serde_json::from_value(candidate).unwrap(), 11).is_err()
            );
        }
        let mut candidate = valid.clone();
        candidate["total_count"] = serde_json::json!(2);
        candidate["jobs"]
            .as_array_mut()
            .unwrap()
            .push(valid["jobs"][0].clone());
        assert!(validated_workflow_jobs(serde_json::from_value(candidate).unwrap(), 11).is_err());
        let mut candidate = valid;
        candidate["jobs"][0]["head_sha"] = serde_json::json!("not-sha");
        assert!(validated_workflow_jobs(serde_json::from_value(candidate).unwrap(), 11).is_err());
        let mut candidate = serde_json::json!({
            "total_count":1,
            "jobs":[{"run_id":12,"name":"classify","status":"completed","conclusion":"success","head_sha":"a".repeat(40)}]
        });
        assert!(
            validated_workflow_jobs(serde_json::from_value(candidate.clone()).unwrap(), 11)
                .is_err()
        );
        candidate["jobs"][0]["run_id"] = serde_json::json!(11);
        assert!(validated_workflow_jobs(serde_json::from_value(candidate).unwrap(), 11).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use okx_github::{GITHUB_REQUEST_TIMEOUT, GitHubFailureClass};
    use reqwest::Client;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn published_engine_release_requires_exact_uploaded_asset_set() {
        let main = "a".repeat(40);
        let tag = format!("engine-component-{main}");
        let fixture = || PublishedRelease {
            id: 11,
            tag_name: tag.clone(),
            target_commitish: main.clone(),
            draft: false,
            prerelease: false,
            assets: [
                "okx-engine-component.zip",
                "published-engine-origin.json",
                "SHA256SUMS.txt",
            ]
            .into_iter()
            .enumerate()
            .map(|(index, name)| PublishedReleaseAsset {
                id: index as u64 + 1,
                name: name.into(),
                state: "uploaded".into(),
                size: 12,
                digest: format!("sha256:{}", "b".repeat(64)),
            })
            .collect(),
        };
        let verified = validated_engine_release(fixture(), &tag, &main).unwrap();
        assert_eq!(verified.archive.id, 1);
        assert_eq!(verified.origin.id, 2);
        assert_eq!(verified.sums.id, 3);

        for index in 0..8 {
            let mut release = fixture();
            match index {
                0 => release.draft = true,
                1 => release.prerelease = true,
                2 => release.target_commitish = "c".repeat(40),
                3 => release.tag_name = "foreign-tag".into(),
                4 => release.assets[0].state = "starter".into(),
                5 => release.assets[0].digest = "invalid".into(),
                6 => release.assets[1].id = release.assets[0].id,
                7 => release.assets[1].name = "okx-research-component.zip".into(),
                _ => unreachable!(),
            }
            assert!(validated_engine_release(release, &tag, &main).is_err());
        }
        let mut missing = fixture();
        missing.assets.pop();
        assert!(validated_engine_release(missing, &tag, &main).is_err());
    }

    #[test]
    fn repository_tree_requires_exact_commit_identity_and_valid_tree() {
        let head = "a".repeat(40);
        let tree = "b".repeat(40);
        let parse = |sha: &str, tree: &str| -> RepositoryCommit {
            serde_json::from_value(serde_json::json!({
                "sha": sha, "tree": {"sha": tree}
            }))
            .expect("commit response")
        };
        assert_eq!(
            validated_commit_tree(&head, parse(&head, &tree)).unwrap(),
            tree
        );
        assert!(validated_commit_tree("main", parse(&head, &tree)).is_err());
        assert!(validated_commit_tree(&head, parse(&tree, &tree)).is_err());
        assert!(validated_commit_tree(&head, parse(&head, "invalid")).is_err());
        assert!(!is_commit_sha("main/../../other-repository"));
    }

    #[test]
    fn native_merge_requires_unambiguous_exact_accepted_main_pull() {
        let head = "a".repeat(40);
        let merge = "b".repeat(40);
        let valid = serde_json::json!({
            "number": 792,
            "state": "closed",
            "merged_at": "2026-12-05T00:33:51Z",
            "merge_commit_sha": merge,
            "head": {"sha": head, "repo": {"id": REPOSITORY_ID}},
            "base": {"ref": "main", "repo": {"id": REPOSITORY_ID}}
        });
        let accepts = |value| {
            let pulls: Vec<AcceptedNativePull> = serde_json::from_value(value).unwrap();
            accepted_native_merge(&head, &pulls).map(str::to_owned)
        };
        assert_eq!(
            accepts(serde_json::json!([valid.clone()])),
            Some(merge.clone())
        );
        for (field, value) in [
            ("number", serde_json::json!(0)),
            ("state", serde_json::json!("open")),
            ("merged_at", serde_json::Value::Null),
            ("merge_commit_sha", serde_json::json!("main")),
            (
                "head",
                serde_json::json!({"sha": merge, "repo": {"id": REPOSITORY_ID}}),
            ),
            ("head", serde_json::json!({"sha": head, "repo": {"id": 1}})),
            (
                "base",
                serde_json::json!({"ref": "dev", "repo": {"id": REPOSITORY_ID}}),
            ),
            (
                "base",
                serde_json::json!({"ref": "main", "repo": {"id": 1}}),
            ),
        ] {
            let mut pull = valid.clone();
            pull[field] = value;
            assert_eq!(accepts(serde_json::json!([pull])), None, "{field}");
        }
        assert_eq!(
            accepts(serde_json::json!([valid.clone(), valid.clone()])),
            None
        );
        assert_eq!(accepts(serde_json::json!([])), None);
        assert_eq!(accepts(serde_json::json!(vec![valid; 100])), None);
    }

    #[test]
    fn research_only_native_base_descendant_accepts_exact_bounded_changes() {
        let head = "a".repeat(40);
        let next = "b".repeat(40);
        let parse = |files: serde_json::Value| -> RepositoryComparison {
            serde_json::from_value(serde_json::json!({
                "status": "ahead", "ahead_by": 2, "behind_by": 0,
                "total_commits": 2,
                "base_commit": {"sha": head},
                "merge_base_commit": {"sha": head},
                "commits": [{"sha": next}, {"sha": "c".repeat(40)}],
                "files": files
            }))
            .unwrap()
        };
        let accepted = parse(serde_json::json!([
            {"filename": "crates/okx-research-service/src/analytics/source_io.rs", "status": "modified"},
            {"filename": "crates/okx-strategy-core/src/operators.rs", "status": "added"},
            {"filename": "docs/acceptance/537/proof.md", "status": "modified"}
        ]));
        assert!(research_only_descendant(&head, &accepted));
        assert!(safe_research_delta("crates/okx-research/src/query_plan.rs"));
        assert!(safe_research_delta(
            "crates/okx-research-service/src/source_api.rs"
        ));
        assert!(safe_research_delta("README.md"));

        for path in [
            "crates/okx-trading-engine/src/main.rs",
            "crates/okx-github/src/lib.rs",
            "crates/okx-host-controller/src/artifact.rs",
            "crates/okx-ipc-contracts/src/lib.rs",
            "crates/okx-research-service/Cargo.toml",
            "crates/okx-research-service/src/main.rs",
            "crates/okx-research-service/src/ipc.rs",
            "crates/okx-research-service/src/ipc/message.rs",
            ".github/workflows/ci.yml",
            "scripts/check_ci_native_scope.py",
            "cloudflare/okx-mcp/src/mcp.ts",
            "crates/okx-research-service/src/../ipc.rs",
            "crates//okx-research-service/src/source_api.rs",
            "crates\\okx-research-service\\src\\source_api.rs",
        ] {
            assert!(!safe_research_delta(path), "unsafe path accepted: {path}");
            let candidate = parse(serde_json::json!([{"filename": path, "status": "modified"}]));
            assert!(!research_only_descendant(&head, &candidate));
        }
    }

    #[test]
    fn research_only_native_base_descendant_rejects_incomplete_compare() {
        let head = "a".repeat(40);
        let valid = serde_json::json!({
            "status": "ahead", "ahead_by": 1, "behind_by": 0,
            "total_commits": 1,
            "base_commit": {"sha": head},
            "merge_base_commit": {"sha": head},
            "commits": [{"sha": "b".repeat(40)}],
            "files": [{"filename": "crates/okx-research-service/src/source_api.rs", "status": "modified"}]
        });
        let accepts = |value| {
            research_only_descendant(
                &head,
                &serde_json::from_value::<RepositoryComparison>(value).unwrap(),
            )
        };
        assert!(accepts(valid.clone()));
        let cases = [
            ("status", serde_json::json!("diverged")),
            ("status", serde_json::json!("identical")),
            ("ahead_by", serde_json::json!(251)),
            ("behind_by", serde_json::json!(1)),
            ("total_commits", serde_json::json!(250)),
            ("base_commit", serde_json::json!({"sha": "b".repeat(40)})),
            (
                "merge_base_commit",
                serde_json::json!({"sha": "b".repeat(40)}),
            ),
            ("commits", serde_json::json!([])),
            ("files", serde_json::json!([])),
            (
                "files",
                serde_json::json!([
                    {"filename": "crates/okx-research-service/src/source_api.rs", "status": "renamed", "previous_filename": "crates/okx-trading-engine/src/main.rs"}
                ]),
            ),
            (
                "files",
                serde_json::json!([
                    {"filename": "crates/okx-research-service/src/source_api.rs", "status": "modified"},
                    {"filename": "crates/okx-research-service/src/source_api.rs", "status": "modified"}
                ]),
            ),
        ];
        for (field, value) in cases {
            let mut comparison = valid.clone();
            comparison[field] = value;
            assert!(!accepts(comparison), "fail-open comparison field: {field}");
        }
        let mut truncated = valid;
        truncated["files"] = serde_json::json!(
            (0..300)
                .map(|index| serde_json::json!({
                    "filename": format!("crates/okx-research-service/src/test_{index}.rs"),
                    "status": "added"
                }))
                .collect::<Vec<_>>()
        );
        assert!(!accepts(truncated));
    }

    #[test]
    fn finance_compatibility_requires_complete_control_only_accepted_delta() {
        let engine = "a".repeat(40);
        let controller = "b".repeat(40);
        let valid = serde_json::json!({
            "status": "ahead", "ahead_by": 1, "behind_by": 0,
            "total_commits": 1,
            "base_commit": {"sha": engine},
            "merge_base_commit": {"sha": engine},
            "commits": [{"sha": controller}],
            "files": [
                {"filename": "crates/okx-host-controller/src/artifact/release_github.rs", "status": "modified"},
                {"filename": "crates/okx-host-controller/src/lifecycle_executor/finance_release.rs", "status": "modified"}
            ]
        });
        let accepts = |value| {
            let comparison = serde_json::from_value(value).unwrap();
            control_only_finance_descendant(&engine, &controller, &comparison)
        };
        assert!(accepts(valid.clone()));
        for path in [
            "crates/okx-agent/src/runtime.rs",
            "crates/okx-host-protocol/src/lib.rs",
            "crates/okx-native-protocol/src/lib.rs",
            "crates/okx-host-launcher/src/lib.rs",
            "crates/okx-host-controller/Cargo.toml",
            "crates/okx-host-controller/src/build.rs",
            "Cargo.lock",
            "rust-toolchain.toml",
            ".github/workflows/ci.yml",
            "crates/okx-host-controller/src/../Cargo.toml",
        ] {
            let mut changed = valid.clone();
            changed["files"][0]["filename"] = serde_json::json!(path);
            assert!(!accepts(changed), "{path}");
        }
        for (key, value) in [
            ("status", serde_json::json!("diverged")),
            ("behind_by", serde_json::json!(1)),
            ("total_commits", serde_json::json!(2)),
            ("commits", serde_json::json!([{"sha": "c".repeat(40)}])),
            ("files", serde_json::json!([])),
        ] {
            let mut changed = valid.clone();
            changed[key] = value;
            assert!(!accepts(changed), "{key}");
        }
        let mut renamed = valid.clone();
        renamed["files"][0]["status"] = serde_json::json!("renamed");
        renamed["files"][0]["previous_filename"] = serde_json::json!("Cargo.lock");
        assert!(!accepts(renamed));
        let mut truncated = valid;
        truncated["files"] = serde_json::json!(vec![
            serde_json::json!({"filename": "crates/okx-host-controller/src/lib.rs", "status": "modified"});
            300
        ]);
        assert!(!accepts(truncated));
    }

    #[test]
    fn accepted_research_source_allows_only_verified_unrelated_deltas() {
        let head = "a".repeat(40);
        let valid = serde_json::json!({
            "status": "ahead", "ahead_by": 1, "behind_by": 0,
            "total_commits": 1,
            "base_commit": {"sha": head},
            "merge_base_commit": {"sha": head},
            "commits": [{"sha": "b".repeat(40)}],
            "files": [
                {"filename": ".github/workflows/ci.yml", "status": "modified"},
                {"filename": "scripts/research-trusted-cargo-freshness.cjs", "status": "modified"},
                {"filename": "scripts/test-research-trusted-cargo-freshness.cjs", "status": "modified"},
                {"filename": "scripts/test-ci-main-routing.cjs", "status": "modified"},
                {"filename": "crates/okx-host-controller/src/artifact/release_github.rs", "status": "modified"}
            ]
        });
        let accepts = |value| {
            bounded_descendant(
                &head,
                &serde_json::from_value::<RepositoryComparison>(value).unwrap(),
                safe_research_component_delta,
            )
        };
        assert!(accepts(valid.clone()));
        for path in [
            "crates/okx-research-service/src/analytics/benchmark.rs",
            "crates/okx-research-domain/src/lib.rs",
            "crates/okx-research-protocol/src/lib.rs",
            "crates/okx-strategy-core/src/lib.rs",
            "crates/okx-analysis/src/lib.rs",
            "crates/okx-research/src/lib.rs",
            "crates/okx-host-protocol/src/lib.rs",
            "crates/okx-host-controller/Cargo.toml",
            "crates/okx-host-controller/src/build.rs",
            "Cargo.lock",
            "Cargo.toml",
            "rust-toolchain.toml",
            ".cargo/config.toml",
            "scripts/prepare-research-release.ps1",
            "scripts/unknown.cjs",
            "crates/okx-host-controller/src/../Cargo.toml",
        ] {
            let mut changed = valid.clone();
            changed["files"][0]["filename"] = serde_json::json!(path);
            assert!(!accepts(changed), "unexpected accepted delta: {path}");
        }
        let mut diverged = valid.clone();
        diverged["behind_by"] = serde_json::json!(1);
        assert!(!accepts(diverged));
        let mut incomplete = valid.clone();
        incomplete["total_commits"] = serde_json::json!(2);
        assert!(!accepts(incomplete));
        let mut renamed = valid;
        renamed["files"][0]["status"] = serde_json::json!("renamed");
        renamed["files"][0]["previous_filename"] = serde_json::json!("Cargo.lock");
        assert!(!accepts(renamed));
    }

    /// One local HTTP response, no credentials/network dependencies or daemon.
    /// The spawned server owns a single connection and always exits.
    fn one_response(reply: &'static [u8], hold_open: Duration) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("ephemeral TCP listener");
        let address = listener.local_addr().expect("listener address");
        let join = thread::spawn(move || {
            let (mut socket, _) = listener.accept().expect("single client connection");
            let mut request = [0_u8; 2048];
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("read timeout");
            let _ = socket.read(&mut request);
            socket.write_all(reply).expect("send fixture");
            socket.flush().expect("flush response");
            if !hold_open.is_zero() {
                thread::sleep(hold_open);
            }
        });
        (format!("http://{address}"), join)
    }

    /// Exact finite test-only server; no added daemon/scheduler.
    fn range_responses(replies: &'static [&'static [u8]]) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("ephemeral range server");
        let address = listener.local_addr().expect("range address");
        let join = thread::spawn(move || {
            for (index, reply) in replies.iter().enumerate() {
                let (mut socket, _) = listener.accept().expect("range connection");
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .expect("range read timeout");
                let mut request = [0_u8; 2048];
                let received = socket.read(&mut request).expect("range request");
                let request = String::from_utf8_lossy(&request[..received]).to_ascii_lowercase();
                let expected = format!("range: bytes={}-{}", index * 3, index * 3 + 2);
                assert!(request.contains(&expected), "incorrect contiguous range");
                socket.write_all(reply).expect("range response");
                socket.flush().expect("range flush");
            }
        });
        (format!("http://{address}"), join)
    }

    #[tokio::test]
    async fn artifact_range_reads_exact_contiguous_immutable_zip() {
        static REPLIES: &[&[u8]] = &[
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-2/6\r\nContent-Length: 3\r\nETag: \"same\"\r\nConnection: close\r\n\r\nABC",
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\nETag: \"same\"\r\nConnection: close\r\n\r\nDEF",
        ];
        let (url, server) = range_responses(REPLIES);
        let http = Client::builder().no_proxy().build().expect("client");
        let zip =
            download_artifact_zip_in_parts(|| Ok(http.get(&url).bearer_auth("test-only")), 3, 12)
                .await
                .expect("complete ranged ZIP");
        assert_eq!(zip, b"ABCDEF");
        server.join().expect("server exit");
    }

    #[tokio::test]
    async fn artifact_range_refuses_server_ignoring_range() {
        let (url, server) = one_response(
            b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nZIP",
            Duration::ZERO,
        );
        let http = Client::builder().no_proxy().build().expect("client");
        let result =
            download_artifact_zip_in_parts(|| Ok(http.get(&url).bearer_auth("test-only")), 3, 12)
                .await;
        assert!(matches!(
            result,
            Err(HostControlError::ArtifactVerification(_))
        ));
        server.join().expect("server exit");
    }

    #[tokio::test]
    async fn artifact_range_rejects_oversized_claim_before_body_read() {
        let (url, server) = one_response(
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-2/1024\r\nContent-Length: 3\r\nConnection: close\r\n\r\nABC",
            Duration::ZERO,
        );
        let http = Client::builder().no_proxy().build().expect("client");
        let result =
            download_artifact_zip_in_parts(|| Ok(http.get(&url).bearer_auth("test-only")), 3, 12)
                .await;
        assert!(matches!(
            result,
            Err(HostControlError::Github(GitHubError::BodyTooLarge { .. }))
        ));
        server.join().expect("server exit");
    }

    #[test]
    fn malformed_artifact_range_proof_is_never_accepted() {
        assert_eq!(parse_artifact_content_range("bytes 0-2/6"), Some((0, 2, 6)));
        for value in [
            "bytes */6",
            "bytes 2-1/6",
            "bytes 0-6/6",
            "bytes 0-1/*",
            "bytes 0-1/0",
            "bytes +0-1/6",
            "bytes 0-1/ 6",
            "bytes 0-1/6?sig=x",
        ] {
            assert_eq!(parse_artifact_content_range(value), None, "{value}");
        }
    }

    #[test]
    fn artifact_get_has_independent_bounded_total_deadline() {
        assert_eq!(GITHUB_REQUEST_TIMEOUT, Duration::from_secs(60));
        assert_eq!(GITHUB_ARTIFACT_REQUEST_TIMEOUT, Duration::from_secs(180));
        assert!(GITHUB_ARTIFACT_REQUEST_TIMEOUT > GITHUB_REQUEST_TIMEOUT);
        assert_eq!(MAX_GITHUB_ARTIFACT_ZIP_BYTES, 256 * 1024 * 1024);
        assert_eq!(GITHUB_ARTIFACT_RANGE_BYTES, 2 * 1024 * 1024);
        assert_eq!(GITHUB_ARTIFACT_TOTAL_DEADLINE, Duration::from_secs(900));
    }

    #[test]
    fn malformed_workflow_json_is_not_a_transport_failure() {
        let source =
            serde_json::from_slice::<RawWorkflowRun>(br#"{"id":"incomplete"}"#).unwrap_err();
        let failure = GitHubError::JsonAtPhase {
            phase: "workflow_run",
            source,
        };
        assert_eq!(failure.failure_class(), GitHubFailureClass::Decode);
        assert!(failure.to_string().contains("workflow_run"));
    }
}
