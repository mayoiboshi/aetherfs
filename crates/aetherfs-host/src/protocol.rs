use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const ENV_HOST_SOCK: &str = "AETHERFS_HOST_SOCK";
pub const ENV_HOST_TOKEN: &str = "AETHERFS_HOST_TOKEN";
pub const ENV_MANAGED: &str = "AETHERFS_MANAGED";

pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostRequest {
    pub token: String,
    pub op: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostResponse {
    pub ok: bool,
    pub exit_code: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<HostErrorPayload>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostErrorPayload {
    pub code: String,
    pub category: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_command: Option<String>,
}

impl HostResponse {
    pub fn ok(data: Value) -> Self {
        Self {
            ok: true,
            exit_code: 0,
            data: Some(data),
            error: None,
        }
    }

    pub fn error(
        exit_code: i32,
        code: impl Into<String>,
        category: impl Into<String>,
        message: impl Into<String>,
        recovery: Option<String>,
        next_command: Option<String>,
    ) -> Self {
        Self {
            ok: false,
            exit_code,
            data: None,
            error: Some(HostErrorPayload {
                code: code.into(),
                category: category.into(),
                message: message.into(),
                recovery,
                next_command,
            }),
        }
    }

    pub fn policy(
        code: impl Into<String>,
        message: impl Into<String>,
        recovery: impl Into<String>,
    ) -> Self {
        Self::error(
            3,
            code,
            "policy",
            message,
            Some(recovery.into()),
            None,
        )
    }
}
