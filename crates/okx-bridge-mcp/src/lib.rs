use std::time::{Duration, Instant};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use okx_github::{GitHubClient, IssueCommentCursor, OWNER_USER_ID, REPOSITORY_ID};
use okx_host_protocol::{
    HOST_CONTROL_REQUEST_SCHEMA_V1, HostControlFailure, HostControlOperation, HostControlRequest,
    HostControlResult, HostControlStatus, ResearchRuntimeStatus,
};
use okx_ipc_contracts::{
    AGENT_REQUEST_SCHEMA_V1, AgentFailure, AgentOperation, AgentRequest, AgentResponse,
    AgentResponseStatus, DataQuality, InstrumentTypeFilter, MAILBOX_ENVELOPE_SCHEMA_V1,
    MailboxDirection, MailboxEnvelope,
    crypto::{decrypt, derive_directional_key, encrypt, public_key_from_private, shared_secret},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use zeroize::{Zeroize, Zeroizing};

const DATA_ISSUE: u64 = 10;
const CONTROL_ISSUE: u64 = 12;
const IDENTITY_SCHEMA_V1: &str = "okx.github-mailbox.identity/v1";
const WAIT_BUDGET: Duration = Duration::from_secs(20);
const WAIT_INTERVAL: Duration = Duration::from_secs(1);

pub const SERVER_NAME: &str = "okx-bridge";
pub const SERVER_VERSION: &str = "0.2.0";

#[derive(Debug, Error)]
pub enum BridgeError {
    #[error("missing or invalid OKX bridge GitHub credential")]
    MissingGithubCredential,
    #[error("GitHub transport failed: {0}")]
    Github(#[from] okx_github::GitHubError),
    #[error("protocol validation failed: {0}")]
    Protocol(#[from] okx_ipc_contracts::ProtocolError),
    #[error("CONTROL protocol validation failed: {0}")]
    HostProtocol(#[from] okx_host_protocol::HostProtocolError),
    #[error("JSON failed: {0}")]
    Json(#[from] serde_json::Error),
    #[error("base64 failed: {0}")]
    Base64(#[from] base64::DecodeError),
    #[error("crypto failed: {0}")]
    Crypto(#[from] okx_ipc_contracts::crypto::CryptoError),
    #[error("agent mailbox identity was not found in the bounded tail")]
    AgentIdentityMissing,
    #[error("agent mailbox identity is invalid")]
    AgentIdentityInvalid,
    #[error("bounded transport wait expired")]
    Timeout,
    #[error("randomness source failed: {0}")]
    Random(String),
    #[error("unexpected terminal response")]
    UnexpectedResponse,
    #[error("unknown tool '{0}'")]
    UnknownTool(String),
    #[error("invalid tool arguments: {0}")]
    InvalidToolArguments(String),
}

pub struct Bridge {
    github_token: Zeroizing<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct FindInstrumentsParams {
    asset: String,
    #[serde(default)]
    settle_currency: Option<String>,
    #[serde(default)]
    instrument_type: Option<InstrumentTypeFilter>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct MarketOverviewParams {
    instrument: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PublishedIdentity {
    schema: String,
    repository_id: u64,
    owner_user_id: u64,
    issue_number: u64,
    key_id: String,
    public_key: String,
}

impl Bridge {
    pub fn from_bearer(token: String) -> Result<Self, BridgeError> {
        if token.is_empty()
            || token.len() > 1024
            || token
                .bytes()
                .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
        {
            return Err(BridgeError::MissingGithubCredential);
        }
        Ok(Self {
            github_token: Zeroizing::new(token),
        })
    }

    fn github(&self) -> Result<GitHubClient, BridgeError> {
        Ok(GitHubClient::new(
            Zeroizing::new(self.github_token.as_str().to_owned()),
            "iamaman11-okx-bridge/0.2",
        )?)
    }

    pub async fn execute_tool(&self, name: &str, arguments: Value) -> Result<Value, BridgeError> {
        if !arguments.is_object() {
            return Err(BridgeError::InvalidToolArguments(
                "tool arguments must be an object".into(),
            ));
        }
        match name {
            "find_instruments" => {
                let params: FindInstrumentsParams = serde_json::from_value(arguments)
                    .map_err(|error| BridgeError::InvalidToolArguments(error.to_string()))?;
                let response = self
                    .data_request(AgentOperation::FindInstruments {
                        asset: params.asset,
                        settle_currency: params.settle_currency,
                        instrument_type: params.instrument_type,
                    })
                    .await?;
                Ok(serde_json::to_value(CompactAgentResponse::from(response))?)
            }
            "market_overview" => {
                let params: MarketOverviewParams = serde_json::from_value(arguments)
                    .map_err(|error| BridgeError::InvalidToolArguments(error.to_string()))?;
                let response = self
                    .data_request(AgentOperation::MarketOverview {
                        instrument: params.instrument,
                    })
                    .await?;
                Ok(serde_json::to_value(CompactAgentResponse::from(response))?)
            }
            "control_status" => {
                validate_empty_arguments("control_status", &arguments)?;
                let result = self
                    .control_read_request(HostControlOperation::TransportStatus)
                    .await?;
                Ok(serde_json::to_value(CompactControlResponse {
                    status: result.status,
                    observed_at: result.observed_at,
                    details: result.details,
                    failure: result.failure,
                })?)
            }
            "research_status" => {
                validate_empty_arguments("research_status", &arguments)?;
                let result = self
                    .control_read_request(HostControlOperation::StatusResearch {})
                    .await?;
                Ok(serde_json::to_value(compact_research_response(result)?)?)
            }
            other => Err(BridgeError::UnknownTool(other.to_owned())),
        }
    }

    async fn verify(&self, github: &GitHubClient) -> Result<(), BridgeError> {
        github.verify_repository_identity().await?;
        Ok(())
    }

    async fn discover_agent_identity(
        &self,
        github: &GitHubClient,
    ) -> Result<(String, [u8; 32]), BridgeError> {
        let comments = github.recent_issue_comments(DATA_ISSUE).await?;
        let identity = comments
            .iter()
            .rev()
            .filter(|comment| comment.user_id == OWNER_USER_ID)
            .filter_map(|comment| serde_json::from_str::<PublishedIdentity>(&comment.body).ok())
            .find(|identity| {
                identity.schema == IDENTITY_SCHEMA_V1
                    && identity.repository_id == REPOSITORY_ID
                    && identity.owner_user_id == OWNER_USER_ID
                    && identity.issue_number == DATA_ISSUE
            })
            .ok_or(BridgeError::AgentIdentityMissing)?;

        okx_ipc_contracts::validate_agent_key_id(&identity.key_id)?;
        let public = STANDARD.decode(&identity.public_key)?;
        let public: [u8; 32] = public
            .try_into()
            .map_err(|_| BridgeError::AgentIdentityInvalid)?;
        Ok((identity.key_id, public))
    }

    async fn data_request(&self, operation: AgentOperation) -> Result<AgentResponse, BridgeError> {
        // The native operation owns its input validation. Reject invalid
        // asset/instrument identifiers before opening any GitHub transport.
        operation
            .validate()
            .map_err(|error| BridgeError::InvalidToolArguments(error.to_string()))?;
        let github = self.github()?;
        self.verify(&github).await?;
        let (agent_key_id, agent_public_key) = self.discover_agent_identity(&github).await?;
        let cursor = tail_cursor(&github, DATA_ISSUE).await?;

        let request_id = request_id("req_bridge")?;
        let request = AgentRequest {
            account: None,
            schema: AGENT_REQUEST_SCHEMA_V1.to_owned(),
            request_id: request_id.clone(),
            operation,
        };
        request.validate()?;

        let mut client_private = [0_u8; 32];
        getrandom::fill(&mut client_private)
            .map_err(|error| BridgeError::Random(error.to_string()))?;
        let client_public = public_key_from_private(client_private);
        let shared = shared_secret(client_private, agent_public_key)?;
        let key = derive_directional_key(
            &shared,
            &request_id,
            &agent_key_id,
            MailboxDirection::ClientToAgent,
        )?;
        let mut nonce = [0_u8; 12];
        getrandom::fill(&mut nonce).map_err(|error| BridgeError::Random(error.to_string()))?;

        let mut envelope = MailboxEnvelope {
            schema: MAILBOX_ENVELOPE_SCHEMA_V1.to_owned(),
            request_id: request_id.clone(),
            direction: MailboxDirection::ClientToAgent,
            agent_key_id: agent_key_id.clone(),
            client_ephemeral_public_key: STANDARD.encode(client_public),
            nonce: STANDARD.encode(nonce),
            ciphertext: String::new(),
        };
        let aad = envelope.aad()?;
        envelope.ciphertext = STANDARD.encode(encrypt(
            &key,
            &nonce,
            aad.as_bytes(),
            &serde_json::to_vec(&request)?,
        )?);

        github
            .post_issue_comment(DATA_ISSUE, &serde_json::to_string(&envelope)?)
            .await?;

        let terminal = wait_for_mailbox_response(
            &github,
            cursor,
            &request_id,
            &agent_key_id,
            agent_public_key,
            client_private,
        )
        .await;
        client_private.zeroize();
        terminal
    }

    async fn control_read_request(
        &self,
        operation: HostControlOperation,
    ) -> Result<HostControlResult, BridgeError> {
        if !matches!(
            operation,
            HostControlOperation::TransportStatus | HostControlOperation::StatusResearch {}
        ) {
            return Err(BridgeError::InvalidToolArguments(
                "CONTROL bridge permits read-only commands only".to_owned(),
            ));
        }
        let github = self.github()?;
        self.verify(&github).await?;
        let cursor = tail_cursor(&github, CONTROL_ISSUE).await?;

        let request = HostControlRequest {
            schema: HOST_CONTROL_REQUEST_SCHEMA_V1.to_owned(),
            request_id: request_id("ctl_bridge")?,
            operation,
        };
        request.validate()?;
        github
            .post_issue_comment(CONTROL_ISSUE, &serde_json::to_string(&request)?)
            .await?;

        wait_for_control_result(&github, cursor, &request.request_id, &request.operation).await
    }
}

pub fn mcp_initialize_result() -> Value {
    json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {
            "tools": {
                "listChanged": false
            }
        },
        "serverInfo": {
            "name": SERVER_NAME,
            "version": SERVER_VERSION
        }
    })
}

pub fn mcp_tools() -> Value {
    json!([
        {
            "name": "find_instruments",
            "title": "Find OKX instruments",
            "description": "Legacy Engine-owned market read through the encrypted Windows DATA channel. Requires Engine online; standalone Research market reads use the Cloudflare MCP route.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "asset": {"type": "string", "description": "Uppercase asset code, e.g. ADA"},
                    "settle_currency": {"type": ["string", "null"], "description": "Optional settlement currency, e.g. USDT or USD"},
                    "instrument_type": {"type": ["string", "null"], "enum": ["SWAP", "FUTURES", null]}
                },
                "required": ["asset"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "market_overview",
            "title": "Read OKX market overview",
            "description": "Legacy Engine-owned market overview through the encrypted Windows DATA channel. Requires Engine online; standalone Research market reads use the Cloudflare MCP route.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "instrument": {"type": "string", "description": "Exact OKX instrument id, e.g. ADA-USDT-SWAP"}
                },
                "required": ["instrument"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "control_status",
            "title": "Read OKX Windows runtime status",
            "description": "Read the current controller, launcher and agent transport status. Performs no product or trading mutation.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "research_status",
            "title": "Read independent Research process status",
            "description": "Read CONTROL's verified Research PID, SHA, process generation and independent catalog owner. RUNNING_UNVERIFIED confirms a process, not a live Edge session. Performs no mutation.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        }
    ])
}

fn validate_empty_arguments(name: &str, arguments: &Value) -> Result<(), BridgeError> {
    if !arguments
        .as_object()
        .is_some_and(|object| object.is_empty())
    {
        return Err(BridgeError::InvalidToolArguments(format!(
            "{name} accepts only an empty argument object"
        )));
    }
    Ok(())
}

// Bridge projects transport metadata only. The native owner retains the
// operation-specific payload; opaque wire values are not interpreted here.
#[derive(Serialize)]
struct CompactAgentResponse {
    status: AgentResponseStatus,
    generated_at: String,
    quality: DataQuality,
    result_schema: Option<String>,
    result: Option<Value>,
    failure: Option<AgentFailure>,
    warnings: Vec<String>,
}

impl From<AgentResponse> for CompactAgentResponse {
    fn from(response: AgentResponse) -> Self {
        Self {
            status: response.status,
            generated_at: response.generated_at,
            quality: response.quality,
            result_schema: response.result_schema,
            result: response.result,
            failure: response.failure,
            warnings: response.warnings,
        }
    }
}

#[derive(Serialize)]
struct CompactControlResponse<T> {
    status: HostControlStatus,
    observed_at: String,
    details: Option<T>,
    failure: Option<HostControlFailure>,
}

fn compact_research_response(
    result: HostControlResult,
) -> Result<CompactControlResponse<ResearchRuntimeStatus>, BridgeError> {
    result.validate()?;
    if result.operation != (HostControlOperation::StatusResearch {}) {
        return Err(BridgeError::UnexpectedResponse);
    }
    let details = if result.status == HostControlStatus::Pass {
        let observed: ResearchRuntimeStatus =
            serde_json::from_value(result.details.ok_or(BridgeError::UnexpectedResponse)?)?;
        observed.validate()?;
        Some(observed)
    } else {
        None
    };
    Ok(CompactControlResponse {
        status: result.status,
        observed_at: result.observed_at,
        details,
        failure: result.failure,
    })
}

async fn tail_cursor(
    github: &GitHubClient,
    issue_number: u64,
) -> Result<Option<IssueCommentCursor>, BridgeError> {
    Ok(github
        .recent_issue_comments(issue_number)
        .await?
        .last()
        .map(|comment| comment.cursor()))
}

async fn wait_for_mailbox_response(
    github: &GitHubClient,
    mut cursor: Option<IssueCommentCursor>,
    request_id: &str,
    agent_key_id: &str,
    agent_public_key: [u8; 32],
    client_private_key: [u8; 32],
) -> Result<AgentResponse, BridgeError> {
    let deadline = Instant::now() + WAIT_BUDGET;
    loop {
        let comments = github
            .issue_comments_after(DATA_ISSUE, cursor.as_ref())
            .await?;
        for comment in &comments {
            if comment.user_id != OWNER_USER_ID {
                continue;
            }
            let Ok(envelope) = serde_json::from_str::<MailboxEnvelope>(&comment.body) else {
                continue;
            };
            if envelope.request_id != request_id
                || envelope.direction != MailboxDirection::AgentToClient
                || envelope.agent_key_id != agent_key_id
            {
                continue;
            }

            envelope.validate(MailboxDirection::AgentToClient)?;
            let nonce: [u8; 12] = STANDARD
                .decode(&envelope.nonce)?
                .try_into()
                .map_err(|_| BridgeError::UnexpectedResponse)?;
            let ciphertext = STANDARD.decode(&envelope.ciphertext)?;
            let shared = shared_secret(client_private_key, agent_public_key)?;
            let key = derive_directional_key(
                &shared,
                request_id,
                agent_key_id,
                MailboxDirection::AgentToClient,
            )?;
            let plaintext = decrypt(&key, &nonce, envelope.aad()?.as_bytes(), &ciphertext)?;
            let response: AgentResponse = serde_json::from_slice(&plaintext)?;
            response.validate()?;
            if response.request_id != request_id {
                return Err(BridgeError::UnexpectedResponse);
            }
            return Ok(response);
        }
        if let Some(last) = comments.last() {
            cursor = Some(last.cursor());
        }

        if Instant::now() >= deadline {
            return Err(BridgeError::Timeout);
        }
        tokio::time::sleep(WAIT_INTERVAL).await;
    }
}

// The CONTROL issue contains many legitimate results for distinct requests.
// A matching request ID alone does not establish that the owner executed the
// exact read requested here; bind both identities before accepting the reply.
fn validate_control_read_result(
    result: &HostControlResult,
    request_id: &str,
    operation: &HostControlOperation,
) -> Result<(), BridgeError> {
    result.validate()?;
    if result.request_id != request_id || &result.operation != operation {
        return Err(BridgeError::UnexpectedResponse);
    }
    Ok(())
}

async fn wait_for_control_result(
    github: &GitHubClient,
    mut cursor: Option<IssueCommentCursor>,
    request_id: &str,
    operation: &HostControlOperation,
) -> Result<HostControlResult, BridgeError> {
    let deadline = Instant::now() + WAIT_BUDGET;
    loop {
        let comments = github
            .issue_comments_after(CONTROL_ISSUE, cursor.as_ref())
            .await?;
        for comment in &comments {
            if comment.user_id != OWNER_USER_ID {
                continue;
            }
            let Ok(result) = serde_json::from_str::<HostControlResult>(&comment.body) else {
                continue;
            };
            if result.request_id == request_id {
                validate_control_read_result(&result, request_id, operation)?;
                return Ok(result);
            }
        }
        if let Some(last) = comments.last() {
            cursor = Some(last.cursor());
        }

        if Instant::now() >= deadline {
            return Err(BridgeError::Timeout);
        }
        tokio::time::sleep(WAIT_INTERVAL).await;
    }
}

fn request_id(prefix: &str) -> Result<String, BridgeError> {
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|error| BridgeError::Random(error.to_string()))?;
    let suffix: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{prefix}_{suffix}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ids_are_typed_and_bounded() {
        let data = request_id("req_bridge").expect("request id");
        let control = request_id("ctl_bridge").expect("request id");
        assert!(data.starts_with("req_bridge_"));
        assert!(control.starts_with("ctl_bridge_"));
        assert!((16..=128).contains(&data.len()));
        assert!((16..=128).contains(&control.len()));
    }

    #[test]
    fn bearer_credential_is_never_serialized() {
        let bridge = Bridge::from_bearer("github_pat_example".to_owned()).expect("bridge");
        assert_eq!(bridge.github_token.as_str(), "github_pat_example");
        let debug = format!("{:?}", BridgeError::MissingGithubCredential);
        assert!(!debug.contains("github_pat_example"));
    }

    #[test]
    fn tool_surface_is_read_only_and_bounded() {
        let tools = mcp_tools();
        let tools = tools.as_array().expect("tools");
        assert_eq!(tools.len(), 4);
        assert!(tools.iter().all(|tool| {
            tool.pointer("/annotations/readOnlyHint")
                .and_then(Value::as_bool)
                == Some(true)
        }));
        // Do not misrepresent these two existing DATA-mailbox reads as an
        // independent Research route until the new user entry is installed.
        for name in ["find_instruments", "market_overview"] {
            let tool = tools
                .iter()
                .find(|tool| tool.get("name").and_then(Value::as_str) == Some(name))
                .expect(name);
            let description = tool["description"].as_str().expect("description");
            assert!(description.contains("Legacy Engine-owned"));
            assert!(description.contains("Requires Engine online"));
        }
        let research_status = tools
            .iter()
            .find(|tool| tool.get("name").and_then(Value::as_str) == Some("research_status"))
            .unwrap();
        assert!(
            research_status["description"]
                .as_str()
                .unwrap()
                .contains("CONTROL")
        );
    }

    #[test]
    fn tool_surface_does_not_publish_transport_secrets() {
        let serialized = serde_json::to_string(&mcp_tools()).expect("serialize");
        for forbidden in [
            "ciphertext",
            "nonce",
            "private_key",
            "github_token",
            "client_ephemeral_public_key",
            "provision_research_runtime_token",
            "start_research",
            "stop_research",
        ] {
            assert!(!serialized.contains(forbidden));
        }
    }

    #[tokio::test]
    async fn control_bridge_denies_research_mutations_before_network() {
        let bridge = Bridge::from_bearer("read_only_github_fixture".into()).unwrap();
        let operations = [
            HostControlOperation::ProvisionResearchRuntimeToken {},
            HostControlOperation::StartResearch {
                expected_installed_worker_sha256: "a".repeat(64),
                existing_catalog_scope_sha256: None,
            },
            HostControlOperation::StopResearch {
                expected_active_worker_sha256: "b".repeat(64),
                expected_process_generation: 1,
            },
            HostControlOperation::StartAgent,
            HostControlOperation::StopAgent,
        ];
        for operation in operations {
            assert!(matches!(
                bridge.control_read_request(operation).await,
                Err(BridgeError::InvalidToolArguments(_))
            ));
        }
    }

    #[test]
    fn control_read_result_binds_exact_request_id_and_operation() {
        let request_id = "ctl_bridge_0123456789abcdef";
        let result = HostControlResult {
            schema: okx_host_protocol::HOST_CONTROL_RESULT_SCHEMA_V1.into(),
            request_id: request_id.into(),
            operation: HostControlOperation::TransportStatus,
            status: HostControlStatus::Pass,
            observed_at: "2026-11-30T00:00:00Z".into(),
            details: None,
            failure: None,
        };

        // A plain successful, details-free status is a valid wire response.
        validate_control_read_result(&result, request_id, &HostControlOperation::TransportStatus)
            .expect("the exact read is accepted");
        assert!(matches!(
            validate_control_read_result(
                &result,
                request_id,
                &HostControlOperation::StatusResearch {}
            ),
            Err(BridgeError::UnexpectedResponse)
        ));
        assert!(matches!(
            validate_control_read_result(
                &result,
                "ctl_bridge_ffffffffffffffff",
                &HostControlOperation::TransportStatus
            ),
            Err(BridgeError::UnexpectedResponse)
        ));

        // The same ID and operation cannot conceal an invalid result body.
        let invalid = HostControlResult {
            failure: Some(okx_host_protocol::HostControlFailure {
                code: "UNEXPECTED".into(),
                message: "not a passing result".into(),
            }),
            ..result
        };
        assert!(
            validate_control_read_result(
                &invalid,
                request_id,
                &HostControlOperation::TransportStatus
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn malformed_read_arguments_are_rejected_before_network() {
        let bridge = Bridge::from_bearer("read_only_github_fixture".into()).unwrap();
        for name in ["control_status", "research_status"] {
            for arguments in [Value::Null, json!([]), json!(""), json!({"extra": true})] {
                assert!(matches!(
                    bridge.execute_tool(name, arguments).await,
                    Err(BridgeError::InvalidToolArguments(_))
                ));
            }
        }
        assert!(validate_empty_arguments("control_status", &json!({})).is_ok());
        for (name, arguments) in [
            ("market_overview", json!(["BTC-USDT-SWAP"])),
            ("find_instruments", json!(["BTC", null, null])),
            ("market_overview", json!({"instrument":""})),
            ("find_instruments", json!({"asset":""})),
        ] {
            assert!(matches!(
                bridge.execute_tool(name, arguments).await,
                Err(BridgeError::InvalidToolArguments(_))
            ));
        }
        assert!(matches!(
            bridge
                .execute_tool(
                    "find_instruments",
                    json!({"asset": "BTC", "instrument_type": ["SWAP"]}),
                )
                .await,
            Err(BridgeError::InvalidToolArguments(_))
        ));
    }

    #[test]
    fn instrument_filter_uses_native_protocol_enum() {
        let params: FindInstrumentsParams =
            serde_json::from_value(json!({"asset": "BTC", "instrument_type": "SWAP"})).unwrap();
        assert_eq!(params.instrument_type, Some(InstrumentTypeFilter::Swap));
        assert!(
            serde_json::from_value::<FindInstrumentsParams>(
                json!({"asset": "BTC", "instrument_type": "SPOT"})
            )
            .is_err()
        );
    }

    #[test]
    fn compact_agent_response_preserves_nulls_and_native_payload() {
        let response = AgentResponse {
            schema: okx_ipc_contracts::AGENT_RESPONSE_SCHEMA_V1.into(),
            request_id: "req_bridge_0123456789".into(),
            status: AgentResponseStatus::Completed,
            generated_at: "2026-12-04T00:00:00Z".into(),
            quality: DataQuality::Fresh,
            result_schema: None,
            result: Some(json!({"owner_payload": [1, null]})),
            failure: None,
            warnings: vec![],
        };
        let wire = serde_json::to_value(CompactAgentResponse::from(response)).unwrap();
        assert_eq!(
            wire,
            json!({
                "status": "completed",
                "generated_at": "2026-12-04T00:00:00Z",
                "quality": "FRESH",
                "result_schema": null,
                "result": {"owner_payload": [1, null]},
                "failure": null,
                "warnings": []
            })
        );
    }

    #[test]
    fn compact_research_response_rejects_missing_pass_details_and_wrong_operation() {
        let result = HostControlResult {
            schema: okx_host_protocol::HOST_CONTROL_RESULT_SCHEMA_V1.into(),
            request_id: "ctl_bridge_0123456789abcdef".into(),
            operation: HostControlOperation::StatusResearch {},
            status: HostControlStatus::Pass,
            observed_at: "2026-12-04T00:00:00Z".into(),
            details: None,
            failure: None,
        };
        assert!(compact_research_response(result.clone()).is_err());
        let failed = HostControlResult {
            status: HostControlStatus::Fail,
            failure: Some(HostControlFailure {
                code: "UNAVAILABLE".into(),
                message: "fixture".into(),
            }),
            ..result.clone()
        };
        let wire = serde_json::to_value(compact_research_response(failed).unwrap()).unwrap();
        assert_eq!(
            wire,
            json!({
                "status": "FAIL",
                "observed_at": "2026-12-04T00:00:00Z",
                "details": null,
                "failure": {"code": "UNAVAILABLE", "message": "fixture"}
            })
        );
        let wrong = HostControlResult {
            operation: HostControlOperation::TransportStatus,
            ..result
        };
        assert!(compact_research_response(wrong).is_err());
    }

    #[test]
    fn identity_contract_is_pinned() {
        assert_eq!(IDENTITY_SCHEMA_V1, "okx.github-mailbox.identity/v1");
        assert_eq!(DATA_ISSUE, 10);
        assert_eq!(CONTROL_ISSUE, 12);
    }
}
