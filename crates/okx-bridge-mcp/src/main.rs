use std::{convert::Infallible, net::SocketAddr};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{
    Method, Request, Response, StatusCode,
    body::Incoming,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use okx_bridge_mcp::{Bridge, BridgeError, mcp_initialize_result, mcp_tools};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Number, Value};
use tokio::net::TcpListener;

type Body = Full<Bytes>;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
enum RpcId {
    String(String),
    Number(Number),
    Null,
}

fn present_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<RpcId>, D::Error> {
    RpcId::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
enum RpcVersion {
    #[serde(rename = "2.0")]
    V2,
}

#[derive(Deserialize)]
struct RpcRequest {
    #[serde(rename = "jsonrpc")]
    _version: RpcVersion,
    #[serde(default, deserialize_with = "present_id")]
    id: Option<RpcId>,
    method: String,
    #[serde(default)]
    params: Value,
}

fn empty_object() -> Value {
    Value::Object(Default::default())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolCallParams {
    name: String,
    #[serde(default = "empty_object")]
    arguments: Value,
    #[serde(default, rename = "_meta")]
    _meta: Option<Value>,
}

#[derive(Serialize)]
struct RpcResponse<T> {
    jsonrpc: &'static str,
    id: RpcId,
    #[serde(flatten)]
    outcome: RpcOutcome<T>,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum RpcOutcome<T> {
    Result(T),
    Error(RpcError),
}

#[derive(Serialize)]
struct RpcError {
    code: i64,
    message: &'static str,
}

#[derive(Serialize)]
struct Health {
    status: &'static str,
    service: &'static str,
    transport: &'static str,
    credential_storage: &'static str,
}

#[derive(Serialize)]
struct ToolList {
    tools: Value,
}

#[derive(Serialize)]
struct TextContent {
    #[serde(rename = "type")]
    kind: &'static str,
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolResult<T> {
    content: [TextContent; 1],
    structured_content: T,
    is_error: bool,
}

#[derive(Serialize)]
struct ToolFailure {
    error: ToolFailureDetails,
}

#[derive(Serialize)]
struct ToolFailureDetails {
    code: &'static str,
    message: &'static str,
}

// Transport internals can contain arbitrary GitHub/JSON/crypto diagnostics.
// The public MCP error carries a finite, non-secret explanation instead.
fn public_tool_error(error: &BridgeError) -> &'static str {
    match error {
        BridgeError::MissingGithubCredential => "authorization required",
        BridgeError::Github(_) => "GitHub transport failed",
        BridgeError::Protocol(_)
        | BridgeError::HostProtocol(_)
        | BridgeError::Json(_)
        | BridgeError::UnexpectedResponse => {
            "invalid owner protocol response"
        }
        BridgeError::Base64(_) | BridgeError::Crypto(_) | BridgeError::AgentIdentityInvalid => {
            "invalid mailbox identity or encrypted response"
        }
        BridgeError::AgentIdentityMissing => "agent mailbox identity not found",
        BridgeError::Timeout => "bounded transport wait expired",
        BridgeError::Random(_) => "randomness source failed",
        BridgeError::UnknownTool(_) => "unknown tool",
        BridgeError::InvalidToolArguments(_) => "invalid tool arguments",
    }
}

fn tool_failure(id: RpcId, message: &'static str) -> Response<Body> {
    jsonrpc_result(
        id,
        ToolResult {
            content: [TextContent {
                kind: "text",
                text: message.to_owned(),
            }],
            structured_content: ToolFailure {
                error: ToolFailureDetails {
                    code: "OKX_BRIDGE_ERROR",
                    message,
                },
            },
            is_error: true,
        },
    )
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let port = std::env::var("PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(8080);
    let address = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = TcpListener::bind(address).await?;

    loop {
        let (stream, _) = listener.accept().await?;
        tokio::spawn(async move {
            let io = TokioIo::new(stream);
            if let Err(error) = http1::Builder::new()
                .serve_connection(io, service_fn(handle))
                .await
            {
                eprintln!("okx-bridge connection failed: {error}");
            }
        });
    }
}

async fn handle(request: Request<Incoming>) -> Result<Response<Body>, Infallible> {
    let response = match (request.method(), request.uri().path()) {
        (&Method::GET, "/health") => json_response(
            StatusCode::OK,
            Health {
                status: "ok",
                service: "okx-bridge",
                transport: "hidden",
                credential_storage: "client_vault",
            },
        ),
        (&Method::POST, "/mcp") => {
            let bearer = bearer_token(&request);
            match request.collect().await {
                Ok(collected) => match serde_json::from_slice::<Value>(&collected.to_bytes()) {
                    Ok(message) => handle_mcp(message, bearer).await,
                    Err(_) => jsonrpc_error(RpcId::Null, -32700, "parse error"),
                },
                Err(_) => jsonrpc_error(RpcId::Null, -32603, "request body failed"),
            }
        }
        (&Method::GET, "/mcp") => response(
            StatusCode::METHOD_NOT_ALLOWED,
            "text/plain; charset=utf-8",
            "MCP endpoint accepts POST requests",
        ),
        _ => response(
            StatusCode::NOT_FOUND,
            "text/plain; charset=utf-8",
            "not found",
        ),
    };
    Ok(response)
}

async fn handle_mcp(message: Value, bearer: Option<String>) -> Response<Body> {
    // Preserve a valid ID on an invalid envelope, but never echo an object,
    // array or boolean as a JSON-RPC ID. Explicit null differs from absence.
    let invalid_id = message
        .get("id")
        .and_then(|id| serde_json::from_value(id.clone()).ok())
        .unwrap_or(RpcId::Null);
    if !message.is_object() || message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return jsonrpc_error(invalid_id, -32600, "invalid request");
    }
    let Ok(request) = serde_json::from_value::<RpcRequest>(message) else {
        return jsonrpc_error(invalid_id, -32600, "invalid request");
    };
    let Some(id) = request.id else {
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(Full::new(Bytes::new()))
            .expect("valid 204 response");
    };

    match request.method.as_str() {
        "initialize" => jsonrpc_result(id, mcp_initialize_result()),
        "ping" => jsonrpc_result(id, empty_object()),
        "tools/list" => jsonrpc_result(id, ToolList { tools: mcp_tools() }),
        "tools/call" => {
            let Some(token) = bearer else {
                return unauthorized(id);
            };
            let bridge = match Bridge::from_bearer(token) {
                Ok(bridge) => bridge,
                Err(_) => return unauthorized(id),
            };
            if !request.params.is_object() {
                return jsonrpc_error(id, -32602, "invalid tools/call params");
            }
            let Ok(params) = serde_json::from_value::<ToolCallParams>(request.params) else {
                return jsonrpc_error(id, -32602, "invalid tools/call params");
            };
            if !params.arguments.is_object() {
                return jsonrpc_error(id, -32602, "tool arguments must be an object");
            }
            match bridge.execute_tool(&params.name, params.arguments).await {
                Ok(value) => match serde_json::to_string(&value) {
                    Ok(text) => jsonrpc_result(
                        id,
                        ToolResult {
                            content: [TextContent { kind: "text", text }],
                            structured_content: value,
                            is_error: false,
                        },
                    ),
                    Err(_) => jsonrpc_error(id, -32603, "serialization failed"),
                },
                Err(error) => tool_failure(id, public_tool_error(&error)),
            }
        }
        _ => jsonrpc_error(id, -32601, "method not found"),
    }
}

fn bearer_token(request: &Request<Incoming>) -> Option<String> {
    let value = request.headers().get(AUTHORIZATION)?.to_str().ok()?;
    let token = value.strip_prefix("Bearer ")?;
    if token.is_empty() {
        return None;
    }
    Some(token.to_owned())
}

fn unauthorized(id: RpcId) -> Response<Body> {
    rpc_error_response(
        StatusCode::UNAUTHORIZED,
        id,
        -32001,
        "authorization required",
    )
}

fn jsonrpc_result<T: Serialize>(id: RpcId, result: T) -> Response<Body> {
    json_response(
        StatusCode::OK,
        RpcResponse {
            jsonrpc: "2.0",
            id,
            outcome: RpcOutcome::Result(result),
        },
    )
}

fn jsonrpc_error(id: RpcId, code: i64, message: &'static str) -> Response<Body> {
    rpc_error_response(StatusCode::OK, id, code, message)
}

fn rpc_error_response(
    status: StatusCode,
    id: RpcId,
    code: i64,
    message: &'static str,
) -> Response<Body> {
    json_response(
        status,
        RpcResponse::<()> {
            jsonrpc: "2.0",
            id,
            outcome: RpcOutcome::Error(RpcError { code, message }),
        },
    )
}

fn json_response<T: Serialize>(status: StatusCode, value: T) -> Response<Body> {
    match serde_json::to_vec(&value) {
        Ok(body) => response(status, "application/json", body),
        Err(_) => response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "application/json",
            r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"serialization failed"}}"#,
        ),
    }
}

fn response(
    status: StatusCode,
    content_type: &'static str,
    body: impl Into<Bytes>,
) -> Response<Body> {
    let mut response = Response::builder()
        .status(status)
        .body(Full::new(body.into()))
        .expect("valid response");
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_protocol_errors_are_redacted_like_engine_protocol_errors() {
        let error = BridgeError::HostProtocol(
            okx_host_protocol::HostProtocolError::UnsupportedSchema("private-fixture".into()),
        );
        assert_eq!(public_tool_error(&error), "invalid owner protocol response");
    }
    use serde_json::json;

    async fn body(reply: Response<Body>) -> Value {
        serde_json::from_slice(&reply.into_body().collect().await.unwrap().to_bytes()).unwrap()
    }

    #[tokio::test]
    async fn rpc_ids_and_notifications_are_distinct() {
        let notification = handle_mcp(json!({"jsonrpc":"2.0","method":"ping"}), None).await;
        assert_eq!(notification.status(), StatusCode::NO_CONTENT);
        for id in [Value::Null, json!(7), json!("client")] {
            let reply = handle_mcp(json!({"jsonrpc":"2.0","method":"ping","id":id}), None).await;
            assert_eq!(
                body(reply).await,
                json!({"jsonrpc":"2.0","id":id,"result":{}})
            );
        }
        for id in [json!(true), json!([]), json!({})] {
            let reply = handle_mcp(json!({"jsonrpc":"2.0","method":"ping","id":id}), None).await;
            let value = body(reply).await;
            assert_eq!(value["id"], Value::Null);
            assert_eq!(value["error"]["code"], -32600);
        }
        for malformed in [
            json!(["2.0", 7, "ping", null]),
            json!({"jsonrpc":{"2.0":null},"method":"ping","id":7}),
        ] {
            let reply = handle_mcp(malformed, None).await;
            assert_eq!(body(reply).await["error"]["code"], -32600);
        }
        let reply = handle_mcp(json!({"jsonrpc":"1.0","method":"ping","id":7}), None).await;
        assert_eq!(
            body(reply).await,
            json!({
                "jsonrpc":"2.0","id":7,"error":{"code":-32600,"message":"invalid request"}
            })
        );
    }

    #[tokio::test]
    async fn tool_params_reject_malformed_shapes_before_network() {
        for params in [
            json!(["control_status"]),
            json!({"name":"control_status","arguments":null}),
            json!({"name":"control_status","arguments":[]}),
            json!({"name":true}),
            json!({"name":"control_status","unknown":true}),
        ] {
            let reply = handle_mcp(
                json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":params}),
                Some("fixture".into()),
            )
            .await;
            assert_eq!(body(reply).await["error"]["code"], -32602);
        }
    }

    #[tokio::test]
    async fn public_tool_failures_do_not_echo_arbitrary_input() {
        let reply = handle_mcp(
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"private-input-marker"}}),
            Some("fixture".into()),
        )
        .await;
        let value = body(reply).await;
        assert_eq!(
            value,
            json!({
                "jsonrpc":"2.0","id":1,"result":{
                    "content":[{"type":"text","text":"unknown tool"}],
                    "structuredContent":{"error":{"code":"OKX_BRIDGE_ERROR","message":"unknown tool"}},
                    "isError":true
                }
            })
        );
        assert!(!value.to_string().contains("private-input-marker"));
    }

    #[test]
    fn initialize_is_current_streamable_http_mcp_shape() {
        let result = mcp_initialize_result();
        assert_eq!(result["protocolVersion"], "2025-06-18");
        assert_eq!(result["serverInfo"]["name"], "okx-bridge");
    }

    #[test]
    fn bearer_parser_requires_exact_scheme_and_nonempty_value() {
        fn parse(value: &str) -> Option<String> {
            let value = value.strip_prefix("Bearer ")?;
            (!value.is_empty()).then(|| value.to_owned())
        }

        assert_eq!(
            parse("Bearer github_pat_example").as_deref(),
            Some("github_pat_example")
        );
        assert_eq!(parse("bearer nope"), None);
        assert_eq!(parse("Bearer "), None);
    }
}
