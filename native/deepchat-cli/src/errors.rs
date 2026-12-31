use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use thiserror::Error;

pub const MAX_CLI_ERROR_MESSAGE_LENGTH: usize = 4_096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CliExitCode {
    Success = 0,
    Usage = 2,
    Unavailable = 3,
    Authorization = 4,
    Approval = 5,
    Domain = 6,
    Cancelled = 7,
    Internal = 8,
}

impl CliExitCode {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalControlErrorCode {
    InvalidRequest,
    UnsupportedVersion,
    AuthenticationFailed,
    PermissionDenied,
    ApprovalDenied,
    ApprovalTimeout,
    NotFound,
    Conflict,
    RateLimited,
    BodyTooLarge,
    ResultTooLarge,
    Unavailable,
    Cancelled,
    Timeout,
    InternalError,
}

impl LocalControlErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::UnsupportedVersion => "unsupported_version",
            Self::AuthenticationFailed => "authentication_failed",
            Self::PermissionDenied => "permission_denied",
            Self::ApprovalDenied => "approval_denied",
            Self::ApprovalTimeout => "approval_timeout",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::RateLimited => "rate_limited",
            Self::BodyTooLarge => "body_too_large",
            Self::ResultTooLarge => "result_too_large",
            Self::Unavailable => "unavailable",
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
            Self::InternalError => "internal_error",
        }
    }
}

impl fmt::Display for LocalControlErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalControlError {
    pub code: LocalControlErrorCode,
    pub message: String,
    pub retriable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<BTreeMap<String, Value>>,
}

impl LocalControlError {
    pub fn validate(&self) -> Result<(), String> {
        if self.message.is_empty() || self.message.chars().count() > MAX_CLI_ERROR_MESSAGE_LENGTH {
            return Err("LocalControlError message length out of bounds".into());
        }
        if let Some(details) = &self.details {
            for key in details.keys() {
                if key.chars().count() > 128 {
                    return Err("LocalControlError detail key exceeds 128 characters".into());
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{0}")]
pub struct CliUsageError(pub String);

impl CliUsageError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{message}")]
pub struct CliClientError {
    pub code: LocalControlErrorCode,
    pub message: String,
    pub exit_code: CliExitCode,
    pub retriable: bool,
}

impl CliClientError {
    pub fn new(
        code: LocalControlErrorCode,
        message: impl Into<String>,
        exit_code: CliExitCode,
        retriable: bool,
    ) -> Self {
        let raw = message.into();
        let bounded = if raw.is_empty() {
            "CLI request failed".to_string()
        } else {
            truncate_chars(&raw, MAX_CLI_ERROR_MESSAGE_LENGTH)
        };
        Self {
            code,
            message: bounded,
            exit_code,
            retriable,
        }
    }
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    match value.char_indices().nth(max_chars) {
        Some((idx, _)) => value[..idx].to_string(),
        None => value.to_string(),
    }
}

pub fn exit_code_for_remote_error(error: &LocalControlError) -> CliExitCode {
    match error.code {
        LocalControlErrorCode::AuthenticationFailed | LocalControlErrorCode::PermissionDenied => {
            CliExitCode::Authorization
        }
        LocalControlErrorCode::ApprovalDenied | LocalControlErrorCode::ApprovalTimeout => {
            CliExitCode::Approval
        }
        LocalControlErrorCode::Cancelled | LocalControlErrorCode::Timeout => CliExitCode::Cancelled,
        LocalControlErrorCode::UnsupportedVersion | LocalControlErrorCode::Unavailable => {
            CliExitCode::Unavailable
        }
        LocalControlErrorCode::InvalidRequest => CliExitCode::Usage,
        LocalControlErrorCode::InternalError => CliExitCode::Internal,
        LocalControlErrorCode::NotFound
        | LocalControlErrorCode::Conflict
        | LocalControlErrorCode::RateLimited
        | LocalControlErrorCode::BodyTooLarge
        | LocalControlErrorCode::ResultTooLarge => CliExitCode::Domain,
    }
}
