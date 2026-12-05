use std::str::FromStr;
pub mod telemetry;

pub use telemetry::{
    ISSUE_POLL_TELEMETRY_SCHEMA_V1, IssuePollTelemetryStatus, IssuePollTelemetryStore,
    IssueResponseSizeTelemetry,
};

use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use jiff::{SignedDuration, Timestamp};
use reqwest::{Client, RequestBuilder, Response, header::HeaderMap};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use thiserror::Error;
use zeroize::Zeroizing;

pub const GITHUB_API_BASE: &str = "https://api.github.com";
pub const REPOSITORY: &str = "iamaman11/okx";
pub const REPOSITORY_ID: u64 = 1_388_071_566;
pub const OWNER_USER_ID: u64 = 44_100_369;

const COMMENTS_PER_PAGE: u32 = 100;
const MAX_COMMENT_PAGES: u32 = 10;
// Only the initial, read-only terminal-ledger reconstruction may scan older pages.
// Regular cursor-based polling keeps its strict 10-page limit. A larger history
// still fails closed before any old request can be executed.
const MAX_BOOTSTRAP_COMMENT_PAGES: u32 = 100;
pub const MAX_COMMENT_BODY_BYTES: usize = 64 * 1024;
pub const ISSUE_CURSOR_SCHEMA_V1: &str = "okx.github.issue-cursor/v1";
pub const GITHUB_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const GITHUB_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The accepted 11 MB Windows ReleaseSet exceeded the generic 60s request
/// deadline on three installations. Give only this immutable GET a bounded
/// longer total deadline, preserving every existing provenance/hash check.
pub const GITHUB_ARTIFACT_REQUEST_TIMEOUT: Duration = Duration::from_secs(180);
/// Same direct GitHub transport; each exact byte range has its own deadline.
const GITHUB_ARTIFACT_RANGE_BYTES: usize = 2 * 1024 * 1024;
const GITHUB_ARTIFACT_TOTAL_DEADLINE: Duration = Duration::from_secs(15 * 60);
const MAX_GITHUB_WORKFLOW_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_GITHUB_ARTIFACT_ZIP_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GitHubFailureClass {
    Authentication,
    PrimaryRateLimit,
    SecondaryRateLimit,
    PermissionOrResource,
    TransientServer,
    Network,
    Timeout,
    Decode,
    UnexpectedResponse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubResponseError {
    pub class: GitHubFailureClass,
    pub status: u16,
    pub rate_limit_limit: Option<u64>,
    pub rate_limit_remaining: Option<u64>,
    pub rate_limit_reset: Option<u64>,
    pub retry_after_seconds: Option<u64>,
    pub request_id: Option<String>,
}

impl std::fmt::Display for GitHubResponseError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "class={:?} status={} remaining={:?} reset={:?} retry_after={:?} request_id={:?}",
            self.class,
            self.status,
            self.rate_limit_remaining,
            self.rate_limit_reset,
            self.retry_after_seconds,
            self.request_id
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct GitHubBackoff {
    failure_count: u32,
    next_retry_at: Option<Instant>,
    last_class: Option<GitHubFailureClass>,
}

impl GitHubBackoff {
    pub fn ready(&self) -> bool {
        self.next_retry_at
            .is_none_or(|deadline| Instant::now() >= deadline)
    }

    pub fn remaining(&self) -> Option<Duration> {
        self.next_retry_at
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
            .filter(|duration| !duration.is_zero())
    }

    pub const fn last_class(&self) -> Option<GitHubFailureClass> {
        self.last_class
    }

    pub fn on_success(&mut self) {
        self.failure_count = 0;
        self.next_retry_at = None;
        self.last_class = None;
    }

    pub fn on_error(&mut self, error: &GitHubError) -> Duration {
        let class = error.failure_class();
        let delay = retry_delay_for(error, self.failure_count, unix_now_seconds());
        self.failure_count = self.failure_count.saturating_add(1);
        self.next_retry_at = Some(Instant::now() + delay);
        self.last_class = Some(class);
        delay
    }
}

#[derive(Debug, Error)]
#[error(
    "GitHub response body read failed: phase={phase} status={status} host={host} \
content_type={content_type:?} content_encoding={content_encoding:?} \
content_length={content_length:?} request_id={request_id:?} \
received_bytes={received_bytes} timeout={timeout} body={body} decode={decode}"
)]
pub struct GitHubBodyReadDiagnostic {
    phase: &'static str,
    status: u16,
    host: String,
    content_type: Option<String>,
    content_encoding: Option<String>,
    content_length: Option<u64>,
    request_id: Option<String>,
    received_bytes: usize,
    timeout: bool,
    body: bool,
    decode: bool,
}

#[derive(Debug, Error)]
pub enum GitHubError {
    #[error("GitHub HTTP transport error: {0}")]
    Http(#[from] reqwest::Error),

    #[error("GitHub response rejected: {0}")]
    Response(GitHubResponseError),

    #[error("GitHub response JSON decode error: {0}")]
    Decode(serde_json::Error),

    #[error("GitHub response JSON decode failed at {phase}: {source}")]
    JsonAtPhase {
        phase: &'static str,
        #[source]
        source: serde_json::Error,
    },

    #[error(transparent)]
    BodyRead(Box<GitHubBodyReadDiagnostic>),

    #[error(
        "GitHub response body exceeded limit: phase={phase} max_bytes={max_bytes} \
received_bytes={received_bytes} content_length={content_length:?}"
    )]
    BodyTooLarge {
        phase: &'static str,
        max_bytes: usize,
        received_bytes: usize,
        content_length: Option<u64>,
    },

    #[error("GitHub artifact ranged download rejected inconsistent HTTP evidence")]
    ArtifactRangeInvalid,

    #[error("GitHub artifact ranged download exceeded total deadline")]
    ArtifactDownloadDeadlineExceeded,

    #[error("GitHub repository identity mismatch")]
    RepositoryIdentityMismatch,

    #[error("GitHub issue number must be non-zero")]
    InvalidIssueNumber,

    #[error("GitHub issue history exceeded the bounded scan limit")]
    HistoryLimitExceeded,

    #[error("GitHub issue comment exceeds the bounded payload limit")]
    CommentTooLarge,

    #[error("GitHub workflow run does not satisfy the trusted artifact policy")]
    UntrustedWorkflowRun,

    #[error("GitHub workflow artifact does not satisfy the trusted artifact policy")]
    UntrustedArtifact,

    #[error("GitHub issue cursor JSON is invalid: {0}")]
    CursorJson(serde_json::Error),

    #[error("GitHub issue cursor does not match the pinned repository/issue")]
    CursorStateMismatch,

    #[error("GitHub issue cursor I/O error: {0}")]
    CursorIo(#[from] std::io::Error),

    #[error("GitHub issue poll telemetry JSON is invalid: {0}")]
    TelemetryJson(serde_json::Error),

    #[error("GitHub issue poll telemetry does not match the pinned repository/issue")]
    TelemetryStateMismatch,

    #[error("GitHub issue poll telemetry timestamp is invalid: {0}")]
    TelemetryTimestamp(jiff::Error),

    #[error("GitHub issue poll telemetry I/O error: {0}")]
    TelemetryIo(String),
}

impl GitHubError {
    pub fn failure_class(&self) -> GitHubFailureClass {
        match self {
            Self::Http(error) => classify_http_failure(error.is_timeout()),
            Self::BodyRead(details) => classify_http_failure(details.timeout),
            Self::Response(error) => error.class,
            Self::Decode(_) | Self::JsonAtPhase { .. } => GitHubFailureClass::Decode,
            Self::BodyTooLarge { .. } | Self::ArtifactRangeInvalid => {
                GitHubFailureClass::UnexpectedResponse
            }
            Self::ArtifactDownloadDeadlineExceeded => GitHubFailureClass::Timeout,
            Self::RepositoryIdentityMismatch => GitHubFailureClass::UnexpectedResponse,
            Self::InvalidIssueNumber
            | Self::HistoryLimitExceeded
            | Self::CommentTooLarge
            | Self::UntrustedWorkflowRun
            | Self::UntrustedArtifact
            | Self::CursorJson(_)
            | Self::CursorStateMismatch
            | Self::CursorIo(_)
            | Self::TelemetryJson(_)
            | Self::TelemetryStateMismatch
            | Self::TelemetryTimestamp(_)
            | Self::TelemetryIo(_) => GitHubFailureClass::UnexpectedResponse,
        }
    }

    pub const fn response_error(&self) -> Option<&GitHubResponseError> {
        match self {
            Self::Response(error) => Some(error),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowRun {
    pub id: u64,
    pub name: String,
    /// A rerun may have different check results than its previous attempt.
    pub run_attempt: u64,
    pub path: String,
    pub event: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub head_sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowArtifact {
    pub id: u64,
    pub name: String,
    pub expired: bool,
    /// GitHub's artifact SHA-256 digest. Absent for old artifacts only.
    pub digest: Option<String>,
    pub workflow_run: Option<WorkflowArtifactRun>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowArtifactRun {
    pub id: u64,
    pub repository_id: u64,
    pub head_repository_id: u64,
    pub head_sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowJob {
    pub run_id: u64,
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub head_sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct IssueCommentCursor {
    pub created_at: String,
    pub id: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueComment {
    pub id: u64,
    pub body: String,
    pub user_id: u64,
    pub created_at: String,
}

impl IssueComment {
    pub fn cursor(&self) -> IssueCommentCursor {
        IssueCommentCursor {
            created_at: self.created_at.clone(),
            id: self.id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IssueCheckpoint {
    pub cursor: Option<IssueCommentCursor>,
    pub terminal_request_ids: BTreeSet<String>,
    pub ledger_initialized: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedIssueCursor {
    schema: String,
    repository_id: u64,
    issue_number: u64,
    cursor: IssueCommentCursor,
    #[serde(default)]
    terminal_request_ids: BTreeSet<String>,
    #[serde(default)]
    ledger_initialized: bool,
}

#[derive(Debug, Clone)]
pub struct IssueCursorStore {
    path: PathBuf,
    issue_number: u64,
}

impl IssueCursorStore {
    pub fn new(path: impl Into<PathBuf>, issue_number: u64) -> Result<Self, GitHubError> {
        validate_issue_number(issue_number)?;
        Ok(Self {
            path: path.into(),
            issue_number,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<Option<IssueCommentCursor>, GitHubError> {
        Ok(self.load_checkpoint()?.cursor)
    }

    pub fn load_checkpoint(&self) -> Result<IssueCheckpoint, GitHubError> {
        if !self.path.exists() {
            return Ok(IssueCheckpoint::default());
        }

        let bytes = fs::read(&self.path)?;
        let persisted: PersistedIssueCursor =
            serde_json::from_slice(&bytes).map_err(GitHubError::CursorJson)?;

        if persisted.schema != ISSUE_CURSOR_SCHEMA_V1
            || persisted.repository_id != REPOSITORY_ID
            || persisted.issue_number != self.issue_number
        {
            return Err(GitHubError::CursorStateMismatch);
        }

        Ok(IssueCheckpoint {
            cursor: Some(persisted.cursor),
            terminal_request_ids: persisted.terminal_request_ids,
            ledger_initialized: persisted.ledger_initialized,
        })
    }

    pub fn save(&self, cursor: &IssueCommentCursor) -> Result<(), GitHubError> {
        let checkpoint = self.load_checkpoint()?;
        self.save_checkpoint(
            cursor,
            &checkpoint.terminal_request_ids,
            checkpoint.ledger_initialized,
        )
    }

    pub fn save_checkpoint(
        &self,
        cursor: &IssueCommentCursor,
        terminal_request_ids: &BTreeSet<String>,
        ledger_initialized: bool,
    ) -> Result<(), GitHubError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }

        let persisted = PersistedIssueCursor {
            schema: ISSUE_CURSOR_SCHEMA_V1.to_owned(),
            repository_id: REPOSITORY_ID,
            issue_number: self.issue_number,
            cursor: cursor.clone(),
            terminal_request_ids: terminal_request_ids.clone(),
            ledger_initialized,
        };
        let bytes = serde_json::to_vec(&persisted).map_err(GitHubError::CursorJson)?;

        let tmp = self.path.with_extension("tmp");
        let mut file = File::create(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;

        if self.path.exists() {
            fs::remove_file(&self.path)?;
        }
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CommentRequestKey {
    issue_number: u64,
    since: Option<String>,
    page: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct GitHubCommentFetchStats {
    pub ok_responses: u64,
    pub conditional_attempts: u64,
    pub not_modified_responses: u64,
}

#[derive(Debug, Default)]
struct CommentConditionalState {
    validator: Option<(CommentRequestKey, String)>,
    stats: GitHubCommentFetchStats,
}

impl CommentConditionalState {
    fn etag_for(&mut self, key: &CommentRequestKey) -> Option<String> {
        let etag = self
            .validator
            .as_ref()
            .filter(|(stored, _)| stored == key)
            .map(|(_, etag)| etag.clone());
        if etag.is_some() {
            self.stats.conditional_attempts = self.stats.conditional_attempts.saturating_add(1);
        }
        etag
    }

    fn clear(&mut self) {
        self.validator = None;
    }

    fn arm(&mut self, key: CommentRequestKey, etag: String) {
        self.validator = Some((key, etag));
    }

    fn record_ok(&mut self) {
        self.stats.ok_responses = self.stats.ok_responses.saturating_add(1);
    }

    fn record_not_modified(&mut self) {
        self.stats.not_modified_responses = self.stats.not_modified_responses.saturating_add(1);
    }
}

enum CommentPageFetch {
    NotModified,
    Modified {
        comments: Vec<RawIssueComment>,
        etag: Option<String>,
    },
}

pub struct GitHubClient {
    http: Client,
    token: Zeroizing<String>,
    comment_conditional: Mutex<CommentConditionalState>,
}

impl GitHubClient {
    pub fn new(token: Zeroizing<String>, user_agent: &str) -> Result<Self, GitHubError> {
        // The native GitHub control/release channel never inherits a shell or system proxy.
        let http = Client::builder()
            .no_proxy()
            .user_agent(user_agent)
            .connect_timeout(GITHUB_CONNECT_TIMEOUT)
            .timeout(GITHUB_REQUEST_TIMEOUT)
            .build()?;
        Ok(Self {
            http,
            token,
            comment_conditional: Mutex::new(CommentConditionalState::default()),
        })
    }

    async fn send_checked(&self, request: RequestBuilder) -> Result<Response, GitHubError> {
        let response = request.send().await?;
        if response.status().is_success() {
            return Ok(response);
        }
        Err(GitHubError::Response(classify_response_error(&response)))
    }

    pub async fn verify_repository_identity(&self) -> Result<(), GitHubError> {
        let url = format!("{GITHUB_API_BASE}/repos/{REPOSITORY}");
        let response = self
            .send_checked(
                self.http
                    .get(url)
                    .bearer_auth(self.token.as_str())
                    .header("Accept", "application/vnd.github+json"),
            )
            .await?;
        let repository: RepositoryIdentity = decode_json_response(response).await?;

        if repository.id != REPOSITORY_ID
            || repository.owner.id != OWNER_USER_ID
            || repository.full_name != REPOSITORY
        {
            return Err(GitHubError::RepositoryIdentityMismatch);
        }

        Ok(())
    }

    /// Resolve the accepted tree directly from the pinned GitHub repository.
    /// Installed products do not need a Git checkout or a Git executable.
    pub async fn repository_commit_tree(&self, reference: &str) -> Result<String, GitHubError> {
        if reference != "main" && !is_commit_sha(reference) {
            return Err(GitHubError::UntrustedWorkflowRun);
        }
        // The commits REST endpoint includes file patches. Resolve refs first,
        // then read the small Git commit object even for a large product merge.
        let sha = if reference == "main" {
            let url = format!("{GITHUB_API_BASE}/repos/{REPOSITORY}/git/ref/heads/main");
            let response = self
                .send_checked(
                    self.http
                        .get(url)
                        .bearer_auth(self.token.as_str())
                        .header("Accept", "application/vnd.github+json"),
                )
                .await?;
            let reference: RepositoryReference =
                decode_workflow_json(response, "repository_main_ref").await?;
            if reference.object.kind != "commit" || !is_commit_sha(&reference.object.sha) {
                return Err(GitHubError::UntrustedWorkflowRun);
            }
            reference.object.sha
        } else {
            reference.to_owned()
        };
        let url = format!("{GITHUB_API_BASE}/repos/{REPOSITORY}/git/commits/{sha}");
        let response = self
            .send_checked(
                self.http
                    .get(url)
                    .bearer_auth(self.token.as_str())
                    .header("Accept", "application/vnd.github+json"),
            )
            .await?;
        let commit: RepositoryCommit =
            decode_workflow_json(response, "repository_commit_tree").await?;
        validated_commit_tree(&sha, commit)
    }

    /// A full, self-origin Native PR artifact remains admissible after main
    /// advances *only* through files outside the installed Native closure.
    /// A squash merge preserves the tested tree, not the PR head ancestry.
    /// Resolve the exact merged PR on main before comparing immutable commits;
    /// never accept a different tree or a truncated changed-file listing.
    pub async fn native_base_on_research_only_main(
        &self,
        accepted_head: &str,
        accepted_tree: &str,
    ) -> Result<bool, GitHubError> {
        if !is_commit_sha(accepted_head) || !is_commit_sha(accepted_tree) {
            return Err(GitHubError::UntrustedWorkflowRun);
        }
        if self.repository_commit_tree(accepted_head).await? != accepted_tree {
            return Ok(false);
        }
        let url = format!("{GITHUB_API_BASE}/repos/{REPOSITORY}/git/ref/heads/main");
        let response = self
            .send_checked(
                self.http
                    .get(url)
                    .bearer_auth(self.token.as_str())
                    .header("Accept", "application/vnd.github+json"),
            )
            .await?;
        let main: RepositoryReference =
            decode_workflow_json(response, "native_base_main_ref").await?;
        if main.object.kind != "commit" || !is_commit_sha(&main.object.sha) {
            return Err(GitHubError::UntrustedWorkflowRun);
        }
        let main_sha = main.object.sha;
        if self.repository_commit_tree(&main_sha).await? == accepted_tree {
            return Ok(true);
        }

        let url = format!(
            "{GITHUB_API_BASE}/repos/{REPOSITORY}/commits/{accepted_head}/pulls?per_page=100"
        );
        let response = self
            .send_checked(
                self.http
                    .get(url)
                    .bearer_auth(self.token.as_str())
                    .header("Accept", "application/vnd.github+json"),
            )
            .await?;
        let pulls: Vec<AcceptedNativePull> =
            decode_workflow_json(response, "native_base_accepted_pull").await?;
        let Some(merged_sha) = accepted_native_merge(accepted_head, &pulls) else {
            return Ok(false);
        };
        if self.repository_commit_tree(merged_sha).await? != accepted_tree {
            return Ok(false);
        }

        let url =
            format!("{GITHUB_API_BASE}/repos/{REPOSITORY}/compare/{merged_sha}...{main_sha}");
        let response = self
            .send_checked(
                self.http
                    .get(url)
                    .bearer_auth(self.token.as_str())
                    .header("Accept", "application/vnd.github+json"),
            )
            .await?;
        let comparison: RepositoryComparison =
            decode_workflow_json(response, "native_base_main_comparison").await?;
        Ok(research_only_descendant(merged_sha, &comparison))
    }

    pub async fn issue_comments(
        &self,
        issue_number: u64,
    ) -> Result<Vec<IssueComment>, GitHubError> {
        self.issue_comments_after(issue_number, None).await
    }

    pub async fn recent_issue_comments(
        &self,
        issue_number: u64,
    ) -> Result<Vec<IssueComment>, GitHubError> {
        validate_issue_number(issue_number)?;

        let metadata_url = format!("{GITHUB_API_BASE}/repos/{REPOSITORY}/issues/{issue_number}");
        let response = self
            .send_checked(
                self.http
                    .get(metadata_url)
                    .bearer_auth(self.token.as_str())
                    .header("Accept", "application/vnd.github+json"),
            )
            .await?;
        let metadata: RawIssueMetadata = decode_json_response(response).await?;

        if metadata.comments == 0 {
            return Ok(Vec::new());
        }

        let page = tail_page(metadata.comments);
        let mut comments = self.issue_comment_page(issue_number, page).await?;

        // If the counted tail page filled exactly while a new comment raced the
        // metadata read, check exactly one following page. This remains a
        // bounded tail lookup and is never used as replay authority.
        if comments.len() == COMMENTS_PER_PAGE as usize {
            let next = self
                .issue_comment_page(issue_number, page.saturating_add(1))
                .await?;
            if !next.is_empty() {
                comments.extend(next);
                let keep_from = comments.len().saturating_sub(COMMENTS_PER_PAGE as usize);
                comments = comments.split_off(keep_from);
            }
        } else if comments.is_empty() && page > 1 {
            // A manual deletion can shrink the last page between metadata and
            // page fetch. Fall back by one page rather than scanning history.
            comments = self.issue_comment_page(issue_number, page - 1).await?;
        }

        let keep_from = comments.len().saturating_sub(COMMENTS_PER_PAGE as usize);
        Ok(comments[keep_from..].to_vec())
    }

    /// Rebuild the terminal ledger after loss of the local cursor. The caller
    /// must collect all terminal results before executing any pending command.
    pub async fn issue_comments_for_bootstrap(
        &self,
        issue_number: u64,
    ) -> Result<Vec<IssueComment>, GitHubError> {
        self.issue_comments_after_bounded(issue_number, None, MAX_BOOTSTRAP_COMMENT_PAGES)
            .await
    }

    pub async fn issue_comments_after(
        &self,
        issue_number: u64,
        cursor: Option<&IssueCommentCursor>,
    ) -> Result<Vec<IssueComment>, GitHubError> {
        self.issue_comments_after_bounded(issue_number, cursor, MAX_COMMENT_PAGES)
            .await
    }

    async fn issue_comments_after_bounded(
        &self,
        issue_number: u64,
        cursor: Option<&IssueCommentCursor>,
        max_pages: u32,
    ) -> Result<Vec<IssueComment>, GitHubError> {
        validate_issue_number(issue_number)?;

        let since = cursor.map(cursor_overlap_since).transpose()?;
        let mut fresh = Vec::new();
        let mut first_page_etag = None;
        let first_key = CommentRequestKey {
            issue_number,
            since: since.clone(),
            page: 1,
        };

        for page in 1..=max_pages {
            let conditional = cursor.is_some() && page == 1;
            let page_fetch = self
                .fetch_comment_page(issue_number, since.as_deref(), page, conditional)
                .await?;

            let (page_comments, etag) = match page_fetch {
                CommentPageFetch::NotModified => return Ok(Vec::new()),
                CommentPageFetch::Modified { comments, etag } => (comments, etag),
            };

            if conditional {
                first_page_etag = etag;
            }

            let count = page_comments.len();
            fresh.extend(
                page_comments
                    .into_iter()
                    .map(RawIssueComment::into_issue_comment)
                    .filter(|comment| cursor.is_none_or(|current| comment.cursor() > *current)),
            );

            if count < COMMENTS_PER_PAGE as usize {
                fresh.sort_by_key(IssueComment::cursor);
                // A page-1 validator can only prove the whole post-cursor
                // representation unchanged when the previous idle fetch fit
                // entirely on page 1. If page 2+ was required, page 1 could
                // remain unchanged while new comments are appended later.
                if cursor.is_some()
                    && can_arm_comment_validator(page, fresh.is_empty(), first_page_etag.is_some())
                    && let Some(etag) = first_page_etag
                {
                    self.arm_comment_validator(first_key, etag);
                }
                return Ok(fresh);
            }
        }

        Err(GitHubError::HistoryLimitExceeded)
    }

    pub fn comment_fetch_stats(&self) -> GitHubCommentFetchStats {
        self.conditional_state().stats
    }

    async fn issue_comment_page(
        &self,
        issue_number: u64,
        page: u32,
    ) -> Result<Vec<IssueComment>, GitHubError> {
        match self
            .fetch_comment_page(issue_number, None, page, false)
            .await?
        {
            CommentPageFetch::NotModified => unreachable!("unconditional page returned 304"),
            CommentPageFetch::Modified { comments, .. } => Ok(comments
                .into_iter()
                .map(RawIssueComment::into_issue_comment)
                .collect()),
        }
    }

    async fn fetch_comment_page(
        &self,
        issue_number: u64,
        since: Option<&str>,
        page: u32,
        conditional: bool,
    ) -> Result<CommentPageFetch, GitHubError> {
        let url = format!("{GITHUB_API_BASE}/repos/{REPOSITORY}/issues/{issue_number}/comments");
        let mut query = vec![
            ("per_page", COMMENTS_PER_PAGE.to_string()),
            ("page", page.to_string()),
        ];
        if let Some(since) = since {
            query.push(("since", since.to_owned()));
        }

        let key = CommentRequestKey {
            issue_number,
            since: since.map(str::to_owned),
            page,
        };
        let mut request = self
            .http
            .get(url)
            .query(&query)
            .bearer_auth(self.token.as_str())
            .header("Accept", "application/vnd.github+json");

        if conditional && let Some(etag) = self.comment_validator_etag(&key) {
            request = request.header("If-None-Match", etag);
        }

        let response = request.send().await?;
        if response.status().as_u16() == 304 {
            self.record_comment_not_modified();
            return Ok(CommentPageFetch::NotModified);
        }
        if !response.status().is_success() {
            return Err(GitHubError::Response(classify_response_error(&response)));
        }

        // A conditional 200 proves that the cached representation is no
        // longer authoritative. Clear it before parsing so even a decode
        // failure cannot let a stale validator hide a later replay.
        if conditional {
            self.clear_comment_validator();
        }
        self.record_comment_ok();
        let etag = header_text(response.headers(), "etag");
        let comments = decode_json_response(response).await?;
        Ok(CommentPageFetch::Modified { comments, etag })
    }

    fn comment_validator_etag(&self, key: &CommentRequestKey) -> Option<String> {
        self.conditional_state_mut().etag_for(key)
    }

    fn clear_comment_validator(&self) {
        self.conditional_state_mut().clear();
    }

    fn arm_comment_validator(&self, key: CommentRequestKey, etag: String) {
        self.conditional_state_mut().arm(key, etag);
    }

    fn record_comment_ok(&self) {
        self.conditional_state_mut().record_ok();
    }

    fn record_comment_not_modified(&self) {
        self.conditional_state_mut().record_not_modified();
    }

    fn conditional_state(&self) -> std::sync::MutexGuard<'_, CommentConditionalState> {
        self.comment_conditional
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn conditional_state_mut(&self) -> std::sync::MutexGuard<'_, CommentConditionalState> {
        self.conditional_state()
    }

    pub async fn workflow_run(&self, run_id: u64) -> Result<WorkflowRun, GitHubError> {
        let url = format!("{GITHUB_API_BASE}/repos/{REPOSITORY}/actions/runs/{run_id}");
        let response = self
            .send_checked(
                self.http
                    .get(url)
                    .bearer_auth(self.token.as_str())
                    .header("Accept", "application/vnd.github+json"),
            )
            .await?;
        let run: RawWorkflowRun = decode_workflow_json(response, "workflow_run").await?;

        if run.id != run_id {
            return Err(GitHubError::UntrustedWorkflowRun);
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

    pub async fn workflow_artifact(
        &self,
        run_id: u64,
        artifact_id: u64,
    ) -> Result<WorkflowArtifact, GitHubError> {
        let url = format!(
            "{GITHUB_API_BASE}/repos/{REPOSITORY}/actions/runs/{run_id}/artifacts?per_page=100"
        );
        let response = self
            .send_checked(
                self.http
                    .get(url)
                    .bearer_auth(self.token.as_str())
                    .header("Accept", "application/vnd.github+json"),
            )
            .await?;
        let response: RawArtifactsResponse =
            decode_workflow_json(response, "workflow_artifact").await?;

        let artifact = response
            .artifacts
            .into_iter()
            .find(|artifact| artifact.id == artifact_id)
            .ok_or(GitHubError::UntrustedArtifact)?;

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

    /// Return one bounded, exact workflow *attempt* job set. Fail closed on
    /// pagination, duplicates and malformed job identity rather than silently
    /// accepting a successful Draft-only or previous-attempt run.
    pub async fn workflow_run_attempt_jobs(
        &self,
        run_id: u64,
        run_attempt: u64,
    ) -> Result<Vec<WorkflowJob>, GitHubError> {
        if run_id == 0 || run_attempt == 0 {
            return Err(GitHubError::UntrustedWorkflowRun);
        }
        let url = format!(
            "{GITHUB_API_BASE}/repos/{REPOSITORY}/actions/runs/{run_id}/attempts/{run_attempt}/jobs?per_page=100"
        );
        let response = self
            .send_checked(
                self.http
                    .get(url)
                    .bearer_auth(self.token.as_str())
                    .header("Accept", "application/vnd.github+json"),
            )
            .await?;
        let body: RawWorkflowJobs = decode_workflow_json(response, "workflow_attempt_jobs").await?;
        validated_workflow_jobs(body, run_id)
    }

    pub async fn download_artifact_zip(&self, artifact_id: u64) -> Result<Vec<u8>, GitHubError> {
        let url =
            format!("{GITHUB_API_BASE}/repos/{REPOSITORY}/actions/artifacts/{artifact_id}/zip");
        download_artifact_zip_in_parts(
            &self.http,
            &url,
            self.token.as_str(),
            GITHUB_ARTIFACT_RANGE_BYTES,
            MAX_GITHUB_ARTIFACT_ZIP_BYTES,
        )
        .await
    }

    pub async fn post_issue_comment(
        &self,
        issue_number: u64,
        body: &str,
    ) -> Result<(), GitHubError> {
        validate_issue_number(issue_number)?;

        if body.len() > MAX_COMMENT_BODY_BYTES {
            return Err(GitHubError::CommentTooLarge);
        }

        let url = format!("{GITHUB_API_BASE}/repos/{REPOSITORY}/issues/{issue_number}/comments");
        self.send_checked(
            self.http
                .post(url)
                .bearer_auth(self.token.as_str())
                .header("Accept", "application/vnd.github+json")
                .json(&serde_json::json!({ "body": body })),
        )
        .await?;

        Ok(())
    }
}

/// Only the three trusted release HTTP stages use the structured evidence.
/// It never logs a response body, bearer token, redirected URL or signed query.
async fn decode_workflow_json<T: DeserializeOwned>(
    response: Response,
    phase: &'static str,
) -> Result<T, GitHubError> {
    let bytes = read_response_body(response, phase, MAX_GITHUB_WORKFLOW_JSON_BYTES).await?;
    serde_json::from_slice(&bytes).map_err(|source| GitHubError::JsonAtPhase { phase, source })
}

fn safe_response_host(url: &reqwest::Url) -> String {
    url.host_str()
        .filter(|host| host.len() <= 128)
        .unwrap_or("unavailable")
        .to_owned()
}

fn safe_metadata_header(headers: &HeaderMap, name: &'static str) -> Option<String> {
    let value = headers.get(name)?.to_str().ok()?.trim();
    (!value.is_empty()
        && value.len() <= 96
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'/' | b'.' | b'-' | b'_' | b'+' | b';' | b'=' | b' ' | b':'
                )
        }))
    .then(|| value.to_owned())
}

async fn read_response_body(
    mut response: Response,
    phase: &'static str,
    max_bytes: usize,
) -> Result<Vec<u8>, GitHubError> {
    let status = response.status().as_u16();
    let host = safe_response_host(response.url());
    let content_type = safe_metadata_header(response.headers(), "content-type");
    let content_encoding = safe_metadata_header(response.headers(), "content-encoding");
    let request_id = safe_metadata_header(response.headers(), "x-github-request-id");
    let content_length = response.content_length();
    if content_length.is_some_and(|length| length > max_bytes as u64) {
        return Err(GitHubError::BodyTooLarge {
            phase,
            max_bytes,
            received_bytes: 0,
            content_length,
        });
    }

    let mut body = Vec::with_capacity(content_length.unwrap_or(0).min(max_bytes as u64) as usize);
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        GitHubError::BodyRead(Box::new(GitHubBodyReadDiagnostic {
            phase,
            status,
            host: host.clone(),
            content_type: content_type.clone(),
            content_encoding: content_encoding.clone(),
            content_length,
            request_id: request_id.clone(),
            received_bytes: body.len(),
            timeout: error.is_timeout(),
            body: error.is_body(),
            decode: error.is_decode(),
        }))
    })? {
        if chunk.len() > max_bytes.saturating_sub(body.len()) {
            return Err(GitHubError::BodyTooLarge {
                phase,
                max_bytes,
                received_bytes: body.len(),
                content_length,
            });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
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
    http: &Client,
    url: &str,
    token: &str,
    part_bytes: usize,
    max_bytes: usize,
) -> Result<Vec<u8>, GitHubError> {
    if part_bytes == 0 || part_bytes > max_bytes {
        return Err(GitHubError::ArtifactRangeInvalid);
    }

    let started = Instant::now();
    let mut zip = Vec::new();
    let mut total_bytes = None;
    let mut expected_etag = None;
    loop {
        let remaining = GITHUB_ARTIFACT_TOTAL_DEADLINE
            .checked_sub(started.elapsed())
            .filter(|duration| !duration.is_zero())
            .ok_or(GitHubError::ArtifactDownloadDeadlineExceeded)?;
        let offset = zip.len();
        let end = offset
            .checked_add(part_bytes - 1)
            .ok_or(GitHubError::ArtifactRangeInvalid)?;
        let response = http
            .get(url)
            .bearer_auth(token)
            .header("Accept", "application/vnd.github+json")
            .header(reqwest::header::RANGE, format!("bytes={offset}-{end}"))
            .timeout(GITHUB_ARTIFACT_REQUEST_TIMEOUT.min(remaining))
            .send()
            .await?;

        if !response.status().is_success() {
            return Err(GitHubError::Response(classify_response_error(&response)));
        }
        if response.status() != reqwest::StatusCode::PARTIAL_CONTENT
            || response
                .headers()
                .contains_key(reqwest::header::CONTENT_ENCODING)
        {
            return Err(GitHubError::ArtifactRangeInvalid);
        }
        let (start, last, total) = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_artifact_content_range)
            .ok_or(GitHubError::ArtifactRangeInvalid)?;
        if total > max_bytes {
            return Err(GitHubError::BodyTooLarge {
                phase: "download_artifact_zip",
                max_bytes,
                received_bytes: offset,
                content_length: Some(total as u64),
            });
        }
        if offset >= total {
            return Err(GitHubError::ArtifactRangeInvalid);
        }
        let expected_last = offset + (total - offset).min(part_bytes) - 1;
        if start != offset
            || last != expected_last
            || total_bytes.is_some_and(|previous| previous != total)
            || response.content_length() != Some((last - start + 1) as u64)
        {
            return Err(GitHubError::ArtifactRangeInvalid);
        }
        let etag = response.headers().get(reqwest::header::ETAG).cloned();
        if offset > 0 && etag != expected_etag {
            return Err(GitHubError::ArtifactRangeInvalid);
        }
        if offset == 0 {
            total_bytes = Some(total);
            expected_etag = etag;
            zip.reserve(total);
        }
        let part = read_response_body(response, "download_artifact_zip", part_bytes).await?;
        if part.len() != last - start + 1 {
            return Err(GitHubError::ArtifactRangeInvalid);
        }
        zip.extend_from_slice(&part);
        if zip.len() == total {
            return Ok(zip);
        }
    }
}

async fn decode_json_response<T: DeserializeOwned>(response: Response) -> Result<T, GitHubError> {
    let bytes = response.bytes().await.map_err(GitHubError::Http)?;
    decode_json_bytes(&bytes)
}

fn decode_json_bytes<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, GitHubError> {
    serde_json::from_slice(bytes).map_err(GitHubError::Decode)
}

const fn classify_http_failure(is_timeout: bool) -> GitHubFailureClass {
    if is_timeout {
        GitHubFailureClass::Timeout
    } else {
        GitHubFailureClass::Network
    }
}

fn classify_response_error(response: &Response) -> GitHubResponseError {
    let status = response.status().as_u16();
    let headers = response.headers();
    let rate_limit_limit = header_u64(headers, "x-ratelimit-limit");
    let rate_limit_remaining = header_u64(headers, "x-ratelimit-remaining");
    let rate_limit_reset = header_u64(headers, "x-ratelimit-reset");
    let retry_after_seconds = header_u64(headers, "retry-after");
    let request_id = header_text(headers, "x-github-request-id");

    let class = classify_status(status, rate_limit_remaining, retry_after_seconds);

    GitHubResponseError {
        class,
        status,
        rate_limit_limit,
        rate_limit_remaining,
        rate_limit_reset,
        retry_after_seconds,
        request_id,
    }
}

fn classify_status(
    status: u16,
    rate_limit_remaining: Option<u64>,
    retry_after_seconds: Option<u64>,
) -> GitHubFailureClass {
    match status {
        401 => GitHubFailureClass::Authentication,
        403 | 429 if retry_after_seconds.is_some() => GitHubFailureClass::SecondaryRateLimit,
        403 | 429 if rate_limit_remaining == Some(0) => GitHubFailureClass::PrimaryRateLimit,
        429 => GitHubFailureClass::SecondaryRateLimit,
        403 | 404 => GitHubFailureClass::PermissionOrResource,
        500..=599 => GitHubFailureClass::TransientServer,
        400..=499 => GitHubFailureClass::PermissionOrResource,
        _ => GitHubFailureClass::UnexpectedResponse,
    }
}

fn header_u64(headers: &HeaderMap, name: &'static str) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

fn header_text(headers: &HeaderMap, name: &'static str) -> Option<String> {
    let value = headers.get(name)?.to_str().ok()?.trim();
    (!value.is_empty()).then(|| value.chars().take(128).collect())
}

fn retry_delay_for(error: &GitHubError, attempt: u32, now_epoch_seconds: u64) -> Duration {
    const TRANSIENT: [u64; 5] = [1, 5, 15, 30, 60];
    const SLOW: [u64; 4] = [60, 120, 300, 300];

    let response = error.response_error();
    if let Some(retry_after) = response.and_then(|value| value.retry_after_seconds) {
        return Duration::from_secs(retry_after.max(1));
    }

    match error.failure_class() {
        GitHubFailureClass::PrimaryRateLimit => {
            let reset = response.and_then(|value| value.rate_limit_reset);
            Duration::from_secs(
                reset
                    .map(|value| value.saturating_sub(now_epoch_seconds).max(1))
                    .unwrap_or(60),
            )
        }
        GitHubFailureClass::SecondaryRateLimit
        | GitHubFailureClass::Authentication
        | GitHubFailureClass::PermissionOrResource
        | GitHubFailureClass::Decode
        | GitHubFailureClass::UnexpectedResponse => {
            Duration::from_secs(SLOW[attempt.min((SLOW.len() - 1) as u32) as usize])
        }
        GitHubFailureClass::TransientServer
        | GitHubFailureClass::Network
        | GitHubFailureClass::Timeout => {
            Duration::from_secs(TRANSIENT[attempt.min((TRANSIENT.len() - 1) as u32) as usize])
        }
    }
}

fn unix_now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn cursor_overlap_since(cursor: &IssueCommentCursor) -> Result<String, GitHubError> {
    let timestamp = Timestamp::from_str(&cursor.created_at)
        .map_err(|_| GitHubError::CursorStateMismatch)?
        .checked_sub(SignedDuration::from_secs(1))
        .map_err(|_| GitHubError::CursorStateMismatch)?;
    Ok(format!("{timestamp:.0}"))
}

fn can_arm_comment_validator(page: u32, fresh_is_empty: bool, etag_present: bool) -> bool {
    page == 1 && fresh_is_empty && etag_present
}

fn tail_page(comment_count: u64) -> u32 {
    let page = ((comment_count.saturating_sub(1)) / u64::from(COMMENTS_PER_PAGE)) + 1;
    page.min(u64::from(u32::MAX)) as u32
}

fn validate_issue_number(issue_number: u64) -> Result<(), GitHubError> {
    if issue_number == 0 {
        Err(GitHubError::InvalidIssueNumber)
    } else {
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
struct RepositoryIdentity {
    id: u64,
    full_name: String,
    owner: RepositoryOwner,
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
fn safe_research_delta(path: &str) -> bool {
    if path.len() > 512
        || path.contains('\\')
        || path.split('/').any(|part| {
            part.is_empty()
                || matches!(part, "." | "..")
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        })
    {
        return false;
    }
    if path == "README.md" || (path.starts_with("docs/") && path.ends_with(".md")) {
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

fn research_only_descendant(head: &str, c: &RepositoryComparison) -> bool {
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
            && safe_research_delta(&file.filename)
            && paths.insert(&file.filename)
    })
}

fn is_commit_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validated_commit_tree(reference: &str, commit: RepositoryCommit) -> Result<String, GitHubError> {
    if !is_commit_sha(&commit.sha) || !is_commit_sha(&commit.tree.sha) || reference != commit.sha {
        return Err(GitHubError::UntrustedWorkflowRun);
    }
    Ok(commit.tree.sha)
}

#[derive(Debug, Deserialize)]
struct RepositoryOwner {
    id: u64,
}

#[derive(Debug, Deserialize)]
struct RawIssueMetadata {
    comments: u64,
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
) -> Result<Vec<WorkflowJob>, GitHubError> {
    if body.total_count == 0 || body.total_count > 100 || body.jobs.len() != body.total_count {
        return Err(GitHubError::UntrustedWorkflowRun);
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
            return Err(GitHubError::UntrustedWorkflowRun);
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

#[derive(Debug, Deserialize)]
struct RawIssueComment {
    id: u64,
    #[serde(default)]
    body: String,
    user: CommentUser,
    created_at: String,
}

impl RawIssueComment {
    fn into_issue_comment(self) -> IssueComment {
        IssueComment {
            id: self.id,
            body: self.body,
            user_id: self.user.id,
            created_at: self.created_at,
        }
    }
}

#[derive(Debug, Deserialize)]
struct CommentUser {
    id: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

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
            (
                "head",
                serde_json::json!({"sha": head, "repo": {"id": 1}}),
            ),
            (
                "base",
                serde_json::json!({"ref": "dev", "repo": {"id": REPOSITORY_ID}}),
            ),
            ("base", serde_json::json!({"ref": "main", "repo": {"id": 1}})),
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

    #[tokio::test]
    async fn truncated_http_body_fails_in_exact_release_stage() {
        let (url, server) = one_response(
            b"HTTP/1.1 200 OK\r\nContent-Length: 128\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}",
            Duration::ZERO,
        );
        let response = reqwest::Client::new()
            .get(url)
            .send()
            .await
            .expect("valid headers");
        let error = read_response_body(response, "workflow_artifact", 1024)
            .await
            .expect_err("early EOF must fail");
        assert!(matches!(
            error,
            GitHubError::BodyRead(ref details)
                if details.phase == "workflow_artifact" && details.status == 200
        ));
        assert_eq!(error.failure_class(), GitHubFailureClass::Network);
        server.join().expect("server exit");
    }

    #[tokio::test]
    async fn stalled_http_body_reports_timeout_and_received_bytes() {
        let (url, server) = one_response(
            b"HTTP/1.1 200 OK\r\nContent-Length: 128\r\nContent-Type: application/zip\r\nConnection: close\r\n\r\nZIP",
            Duration::from_millis(600),
        );
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(200))
            .build()
            .expect("client");
        let response = client.get(url).send().await.expect("valid headers");
        let error = read_response_body(response, "download_artifact_zip", 1024)
            .await
            .expect_err("stall must fail within bounded deadline");
        assert!(matches!(
            error,
            GitHubError::BodyRead(ref details)
                if details.phase == "download_artifact_zip"
                    && details.timeout
                    && details.content_length == Some(128)
        ));
        assert_eq!(error.failure_class(), GitHubFailureClass::Timeout);
        server.join().expect("server exit");
    }

    #[tokio::test]
    async fn declared_body_over_limit_rejected_before_read() {
        let (url, server) = one_response(
            b"HTTP/1.1 200 OK\r\nContent-Length: 1024\r\nConnection: close\r\n\r\n",
            Duration::ZERO,
        );
        let response = reqwest::Client::new()
            .get(url)
            .send()
            .await
            .expect("valid headers");
        let error = read_response_body(response, "download_artifact_zip", 128)
            .await
            .expect_err("declared oversized ZIP must fail");
        assert!(matches!(
            error,
            GitHubError::BodyTooLarge {
                phase: "download_artifact_zip",
                max_bytes: 128,
                received_bytes: 0,
                ..
            }
        ));
        server.join().expect("server exit");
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
        let zip = download_artifact_zip_in_parts(&http, &url, "test-only", 3, 12)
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
        let result = download_artifact_zip_in_parts(&http, &url, "test-only", 3, 12).await;
        assert!(matches!(result, Err(GitHubError::ArtifactRangeInvalid)));
        server.join().expect("server exit");
    }

    #[tokio::test]
    async fn artifact_range_rejects_oversized_claim_before_body_read() {
        let (url, server) = one_response(
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-2/1024\r\nContent-Length: 3\r\nConnection: close\r\n\r\nABC",
            Duration::ZERO,
        );
        let http = Client::builder().no_proxy().build().expect("client");
        let result = download_artifact_zip_in_parts(&http, &url, "test-only", 3, 12).await;
        assert!(matches!(result, Err(GitHubError::BodyTooLarge { .. })));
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

    fn response_error(
        status: u16,
        remaining: Option<u64>,
        reset: Option<u64>,
        retry_after: Option<u64>,
    ) -> GitHubError {
        GitHubError::Response(GitHubResponseError {
            class: classify_status(status, remaining, retry_after),
            status,
            rate_limit_limit: Some(5_000),
            rate_limit_remaining: remaining,
            rate_limit_reset: reset,
            retry_after_seconds: retry_after,
            request_id: Some("REQ_TEST".to_owned()),
        })
    }

    #[test]
    fn request_timeouts_are_bounded_and_classified_transient() {
        assert_eq!(GITHUB_CONNECT_TIMEOUT, Duration::from_secs(10));
        assert_eq!(GITHUB_REQUEST_TIMEOUT, Duration::from_secs(60));
        assert_eq!(classify_http_failure(true), GitHubFailureClass::Timeout);
        assert_eq!(classify_http_failure(false), GitHubFailureClass::Network);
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
    fn release_failure_evidence_never_contains_signed_redirect_query() {
        let signed = reqwest::Url::parse(
            "https://artifact-cache.example.net/private/file?sig=VERY_SECRET&token=HIDDEN",
        )
        .expect("URL");
        assert_eq!(safe_response_host(&signed), "artifact-cache.example.net");
        assert!(!safe_response_host(&signed).contains("VERY_SECRET"));

        let mut headers = HeaderMap::new();
        headers.insert("content-type", "application/zip".parse().unwrap());
        headers.insert("x-github-request-id", "123:ABC".parse().unwrap());
        headers.insert(
            "content-encoding",
            "gzip?token=VERY_SECRET".parse().unwrap(),
        );
        assert_eq!(
            safe_metadata_header(&headers, "content-type").as_deref(),
            Some("application/zip")
        );
        assert_eq!(
            safe_metadata_header(&headers, "x-github-request-id").as_deref(),
            Some("123:ABC")
        );
        assert_eq!(safe_metadata_header(&headers, "content-encoding"), None);
    }

    #[test]
    fn body_read_phase_and_timeout_are_typed_without_claiming_json_failure() {
        let timeout = GitHubError::BodyRead(Box::new(GitHubBodyReadDiagnostic {
            phase: "download_artifact_zip",
            status: 200,
            host: "storage.example.net".to_owned(),
            content_type: Some("application/zip".to_owned()),
            content_encoding: None,
            content_length: Some(11_107_095),
            request_id: None,
            received_bytes: 4_096,
            timeout: true,
            body: true,
            decode: true,
        }));
        assert_eq!(timeout.failure_class(), GitHubFailureClass::Timeout);
        assert!(timeout.to_string().contains("phase=download_artifact_zip"));
        assert!(timeout.to_string().contains("received_bytes=4096"));
        let network = GitHubError::BodyRead(Box::new(GitHubBodyReadDiagnostic {
            phase: "workflow_artifact",
            status: 200,
            host: "api.github.com".to_owned(),
            content_type: Some("application/json".to_owned()),
            content_encoding: None,
            content_length: Some(780),
            request_id: None,
            received_bytes: 42,
            timeout: false,
            body: true,
            decode: true,
        }));
        assert_eq!(network.failure_class(), GitHubFailureClass::Network);
        assert!(network.to_string().contains("phase=workflow_artifact"));
        assert!(!network.to_string().contains("download_artifact_zip"));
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

    #[test]
    fn malformed_json_is_typed_decode_failure_and_uses_slow_backoff() {
        let error = decode_json_bytes::<RawIssueMetadata>(br#"{"comments":"#)
            .expect_err("malformed JSON must fail");
        assert_eq!(error.failure_class(), GitHubFailureClass::Decode);
        assert_eq!(retry_delay_for(&error, 0, 1_000), Duration::from_secs(60));
    }

    #[test]
    fn classifies_auth_permission_and_rate_limit_responses() {
        assert_eq!(
            response_error(401, Some(100), None, None).failure_class(),
            GitHubFailureClass::Authentication
        );
        assert_eq!(
            response_error(403, Some(0), Some(2_000), None).failure_class(),
            GitHubFailureClass::PrimaryRateLimit
        );
        assert_eq!(
            response_error(403, Some(100), None, Some(90)).failure_class(),
            GitHubFailureClass::SecondaryRateLimit
        );
        assert_eq!(
            response_error(429, Some(100), None, None).failure_class(),
            GitHubFailureClass::SecondaryRateLimit
        );
        assert_eq!(
            response_error(403, Some(100), None, None).failure_class(),
            GitHubFailureClass::PermissionOrResource
        );
    }

    #[test]
    fn retry_policy_honors_retry_after_and_primary_reset() {
        let secondary = response_error(429, Some(100), None, Some(73));
        assert_eq!(
            retry_delay_for(&secondary, 0, 1_000),
            Duration::from_secs(73)
        );

        let primary = response_error(403, Some(0), Some(1_120), None);
        assert_eq!(
            retry_delay_for(&primary, 0, 1_000),
            Duration::from_secs(120)
        );
    }

    #[test]
    fn retry_policy_uses_bounded_slow_and_transient_backoff() {
        let permission = response_error(403, Some(100), None, None);
        assert_eq!(
            retry_delay_for(&permission, 0, 1_000),
            Duration::from_secs(60)
        );
        assert_eq!(
            retry_delay_for(&permission, 99, 1_000),
            Duration::from_secs(300)
        );

        let server = response_error(503, Some(100), None, None);
        assert_eq!(server.failure_class(), GitHubFailureClass::TransientServer);
        assert_eq!(retry_delay_for(&server, 0, 1_000), Duration::from_secs(1));
        assert_eq!(retry_delay_for(&server, 99, 1_000), Duration::from_secs(60));
    }

    #[test]
    fn backoff_success_resets_failure_state() {
        let mut backoff = GitHubBackoff::default();
        let error = response_error(401, Some(100), None, None);
        assert_eq!(backoff.on_error(&error), Duration::from_secs(60));
        assert_eq!(
            backoff.last_class(),
            Some(GitHubFailureClass::Authentication)
        );
        assert!(!backoff.ready());

        backoff.on_success();
        assert!(backoff.ready());
        assert_eq!(backoff.remaining(), None);
        assert_eq!(backoff.last_class(), None);
    }

    #[test]
    fn conditional_validator_only_matches_exact_committed_query() {
        let mut state = CommentConditionalState::default();
        let first = CommentRequestKey {
            issue_number: 10,
            since: Some("2026-09-27T12:00:00Z".to_owned()),
            page: 1,
        };
        let moved = CommentRequestKey {
            issue_number: 10,
            since: Some("2026-09-27T12:00:01Z".to_owned()),
            page: 1,
        };

        state.arm(first.clone(), "etag-a".to_owned());
        assert_eq!(state.etag_for(&first).as_deref(), Some("etag-a"));
        assert_eq!(state.stats.conditional_attempts, 1);
        assert_eq!(state.etag_for(&moved), None);
        assert_eq!(state.stats.conditional_attempts, 1);
    }

    #[test]
    fn fresh_200_disarms_validator_until_idle_result_rearms_it() {
        let mut state = CommentConditionalState::default();
        let key = CommentRequestKey {
            issue_number: 10,
            since: Some("2026-09-27T12:00:00Z".to_owned()),
            page: 1,
        };
        state.arm(key.clone(), "etag-a".to_owned());

        // This models the first action after any 200 response. If processing
        // later fails, the same cursor cannot issue a conditional request.
        state.clear();
        assert_eq!(state.etag_for(&key), None);

        // Only a fully observed idle result may arm the representation again.
        state.arm(key.clone(), "etag-b".to_owned());
        assert_eq!(state.etag_for(&key).as_deref(), Some("etag-b"));
    }

    #[test]
    fn validator_only_arms_for_single_page_idle_representation() {
        assert!(can_arm_comment_validator(1, true, true));
        assert!(!can_arm_comment_validator(2, true, true));
        assert!(!can_arm_comment_validator(1, false, true));
        assert!(!can_arm_comment_validator(1, true, false));
    }

    #[test]
    fn comment_fetch_stats_are_bounded_counters() {
        let mut state = CommentConditionalState::default();
        state.record_ok();
        state.record_not_modified();
        assert_eq!(
            state.stats,
            GitHubCommentFetchStats {
                ok_responses: 1,
                conditional_attempts: 0,
                not_modified_responses: 1,
            }
        );
    }

    #[test]
    fn tail_page_is_constant_time_and_one_based() {
        assert_eq!(tail_page(1), 1);
        assert_eq!(tail_page(100), 1);
        assert_eq!(tail_page(101), 2);
        assert_eq!(tail_page(242), 3);
        assert_eq!(tail_page(1_000), 10);
    }

    #[test]
    fn repository_identity_constants_are_pinned() {
        assert_eq!(REPOSITORY, "iamaman11/okx");
        assert_eq!(REPOSITORY_ID, 1_388_071_566);
        assert_eq!(OWNER_USER_ID, 44_100_369);
    }

    #[test]
    fn issue_number_zero_fails_closed() {
        assert!(matches!(
            validate_issue_number(0),
            Err(GitHubError::InvalidIssueNumber)
        ));
    }

    #[test]
    fn cursor_overlap_rewinds_one_second_for_timestamp_ties() {
        let cursor = IssueCommentCursor {
            created_at: "2026-09-27T12:00:00Z".to_owned(),
            id: 10,
        };
        assert_eq!(
            cursor_overlap_since(&cursor).expect("overlap"),
            "2026-09-27T11:59:59Z"
        );
    }

    #[test]
    fn comment_cursor_orders_by_creation_then_id() {
        let older = IssueCommentCursor {
            created_at: "2026-09-27T12:00:00Z".to_owned(),
            id: 10,
        };
        let newer_same_second = IssueCommentCursor {
            created_at: "2026-09-27T12:00:00Z".to_owned(),
            id: 11,
        };
        let newest = IssueCommentCursor {
            created_at: "2026-09-27T12:00:01Z".to_owned(),
            id: 1,
        };

        assert!(older < newer_same_second);
        assert!(newer_same_second < newest);
    }

    #[test]
    fn cursor_store_round_trips_and_rejects_wrong_issue() {
        let root =
            std::env::temp_dir().join(format!("okx-github-cursor-{}-{}", std::process::id(), 47));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("temp root");

        let path = root.join("cursor.json");
        let store = IssueCursorStore::new(&path, 10).expect("store");
        let cursor = IssueCommentCursor {
            created_at: "2026-09-27T12:00:00Z".to_owned(),
            id: 123,
        };
        let terminal_ids = BTreeSet::from([
            "req_0123456789abcdef".to_owned(),
            "req_fedcba9876543210".to_owned(),
        ]);
        store
            .save_checkpoint(&cursor, &terminal_ids, true)
            .expect("save");
        let checkpoint = store.load_checkpoint().expect("load checkpoint");
        assert_eq!(checkpoint.cursor, Some(cursor));
        assert_eq!(checkpoint.terminal_request_ids, terminal_ids);
        assert!(checkpoint.ledger_initialized);

        let wrong = IssueCursorStore::new(&path, 12).expect("wrong store");
        assert!(matches!(
            wrong.load(),
            Err(GitHubError::CursorStateMismatch)
        ));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn legacy_cursor_without_ledger_migrates_as_uninitialized() {
        let root =
            std::env::temp_dir().join(format!("okx-github-legacy-cursor-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("temp root");
        let path = root.join("cursor.json");
        fs::write(
            &path,
            serde_json::json!({
                "schema": ISSUE_CURSOR_SCHEMA_V1,
                "repository_id": REPOSITORY_ID,
                "issue_number": 10,
                "cursor": {
                    "created_at": "2026-09-27T12:00:00Z",
                    "id": 123
                }
            })
            .to_string(),
        )
        .expect("legacy write");

        let store = IssueCursorStore::new(&path, 10).expect("store");
        let checkpoint = store.load_checkpoint().expect("legacy load");
        assert_eq!(
            checkpoint.cursor,
            Some(IssueCommentCursor {
                created_at: "2026-09-27T12:00:00Z".to_owned(),
                id: 123,
            })
        );
        assert!(checkpoint.terminal_request_ids.is_empty());
        assert!(!checkpoint.ledger_initialized);

        let _ = fs::remove_dir_all(root);
    }
}
