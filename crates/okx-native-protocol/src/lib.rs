//! Narrow typed native process/storage boundary. No Engine business logic or writers.
pub mod account_catalog_proto;
pub mod accounts;
pub mod storage_receipts;

use serde::{Deserialize, Serialize};

/// Authenticated by inherited parent/child pipe handles, NOT a remote API.
pub const NATIVE_CHILD_CONTROL_SCHEMA_V1: &str = "okx.native-child-control/v2";
pub const NATIVE_CHILD_CONTROL_PREFIX: &str = "@okx-child-control:";
pub const NATIVE_CHILD_CONTROL_MAX_BYTES: usize = 4096;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum NativeChildOperation {
    Shutdown { drain_timeout_ms: u64 },
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeChildRequest {
    pub schema: String,
    pub request_id: String,
    pub operation: NativeChildOperation,
}
impl NativeChildRequest {
    pub fn valid(&self) -> bool {
        self.schema == NATIVE_CHILD_CONTROL_SCHEMA_V1
            && self.request_id.len() == 64
            && self.request_id.bytes().all(|b| b.is_ascii_hexdigit())
            && matches!(
                self.operation,
                NativeChildOperation::Shutdown {
                    drain_timeout_ms: 10000
                }
            )
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeChildReply {
    pub schema: String,
    pub request_id: String,
    pub outcome: String,
}
impl NativeChildReply {
    pub fn valid_for(&self, request_id: &str) -> bool {
        self.schema == NATIVE_CHILD_CONTROL_SCHEMA_V1
            && self.request_id == request_id
            && matches!(self.outcome.as_str(), "DRAINED" | "RECOVERY_REQUIRED")
    }
}

/// Shared wire identity checks; operation-specific errors belong to the owner.
pub fn valid_request_id(value: &str) -> bool {
    (16..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

pub fn valid_source_tree(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}
