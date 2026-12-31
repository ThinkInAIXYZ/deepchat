use super::WorkspaceTools;
use crate::{
    host::HostError, permission::session_grants::resolve_grant_path_with_home,
    tool_registry::definition as tool_definition,
};
use dim_agent_types::{
    JsonObject, ToolCall, ToolDefinition, ToolResult,
    grant::{GrantKind, GrantMode},
};
use rutis::host::CtxHost;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

pub const REQUEST_RESOURCE_ACCESS_TOOL: &str = "request_resource_access";

pub fn is_human_required_tool(name: &str) -> bool {
    name == REQUEST_RESOURCE_ACCESS_TOOL
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceAccessRequest {
    pub path: String,
    pub kind: GrantKind,
    pub mode: GrantMode,
    pub reason: String,
}

pub fn parse(input: &JsonObject) -> Result<ResourceAccessRequest, String> {
    let parsed: ResourceAccessRequest =
        serde_json::from_value(Value::Object(input.clone())).map_err(|error| error.to_string())?;
    if parsed.path.trim().is_empty() {
        return Err("path must not be empty".into());
    }
    if parsed.reason.trim().is_empty() {
        return Err("reason must not be empty".into());
    }
    Ok(parsed)
}

pub fn definition() -> ToolDefinition {
    tool_definition(
        REQUEST_RESOURCE_ACCESS_TOOL,
        "Request explicit human approval to grant local filesystem access to a path outside the default sandbox write boundary or inside a protected read-denied directory. Only available in direct interactive sessions. Grants apply to local file tools and local sandboxed commands for this session or workspace; Dim's own product home directory cannot be granted write access. After access is granted, re-run your command or file operation explicitly.",
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["path", "kind", "mode", "reason"],
            "properties": {
                "path": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Local path (absolute, ~-prefixed, or workspace-relative) to request access for."
                },
                "kind": {
                    "type": "string",
                    "enum": ["file", "dir"],
                    "description": "Whether the target is a single file or a directory tree."
                },
                "mode": {
                    "type": "string",
                    "enum": ["read", "write"],
                    "description": "Access level requested. write includes read."
                },
                "reason": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Concise human-readable reason why this path access is needed."
                }
            }
        }),
    )
}

pub(super) async fn execute(
    tools: &WorkspaceTools,
    call: &ToolCall,
    cancel: CancellationToken,
) -> Result<ToolResult, HostError> {
    if cancel.is_cancelled() {
        return Err(HostError::Cancelled("Tool execution cancelled.".into()));
    }
    if tools.member || !tools.interactive {
        return Ok(ToolResult::error(
            "request_resource_access requires a direct interactive human approval channel and is not available to non-interactive sessions or subagents.",
        ));
    }
    let request = match parse(&call.input) {
        Ok(request) => request,
        Err(reason) => {
            return Ok(ToolResult::error(format!(
                "Invalid request_resource_access arguments: {reason}"
            )));
        }
    };
    let local_cwd = tools
        .environments()
        .get()
        .envs
        .get(crate::environment::LOCAL_TARGET)
        .map(|entry| PathBuf::from(&entry.cwd))
        .unwrap_or_else(|| tools.cwd.clone());
    let raw_path = request.path.clone();
    let effective_home = match tools.ctx.get::<crate::file_storage::FileStorage>() {
        Some(storage) => Some(crate::file_storage::effective_resolution_home(&storage).await),
        None => None,
    };
    let resolved = tokio::task::spawn_blocking(move || {
        resolve_grant_path_with_home(&local_cwd, effective_home.as_deref(), &raw_path)
    })
    .await
    .map_err(|error| HostError::failed(format!("grant path task failed: {error}")))?;
    let resolved = match resolved {
        Ok(path) => path,
        Err(reason) => return Ok(ToolResult::error(reason)),
    };
    if request.mode == GrantMode::Write
        && crate::host_platform::is_platform_protected_product_home_grant_write(
            &tools.platform,
            &resolved,
        )
    {
        return Ok(ToolResult::error(format!(
            "Write access to Dim's product home directory cannot be granted: {}",
            resolved.display()
        )));
    }
    let Some(grants_host) = tools.grants.as_ref().and_then(|key| tools.ctx.get_at(key)) else {
        return Ok(ToolResult::error(
            "Session grants storage is unavailable; path access was not persisted.",
        ));
    };
    let active = crate::permission::session_grants::read_grants(&grants_host, cancel).await?;
    let covered = active
        .iter()
        .any(|grant| grant.covers(&resolved, request.kind, request.mode));
    let kind_label = match request.kind {
        GrantKind::File => "file",
        GrantKind::Dir => "dir",
    };
    let mode_label = match request.mode {
        GrantMode::Read => "read",
        GrantMode::Write => "write",
    };
    if !covered {
        return Ok(ToolResult::error(format!(
            "Approval succeeded, but no {mode_label} grant covering {kind_label} {} was persisted. The client must persist the grant via approval.respond(grantScope) or session.grants.add / workspace.grants.add before allowing this request.",
            resolved.display()
        )));
    }
    let exists = tokio::fs::symlink_metadata(&resolved).await.is_ok();
    let parent_exists = match resolved.parent() {
        Some(parent) => tokio::fs::metadata(parent)
            .await
            .is_ok_and(|metadata| metadata.is_dir()),
        None => false,
    };
    let (message, sandbox_missing_target) = if exists {
        (
            format!(
                "Granted {mode_label} access to {kind_label} {}. Re-run your command or file operation to use it.",
                resolved.display()
            ),
            false,
        )
    } else if tools.host.os == crate::host_platform::Os::Linux {
        let msg = match (request.kind, request.mode, parent_exists) {
            (GrantKind::File, GrantMode::Write, true) => format!(
                "Granted write access to file {} for local file tools. Because this file does not exist yet, Linux bubblewrap cannot bind-mount it for sandboxed shell commands until it exists on disk. Create it with the `write` tool first, or request write access to an existing ancestor directory.",
                resolved.display()
            ),
            (GrantKind::File, GrantMode::Write, false) => format!(
                "Granted write access to file {}, but its parent directory does not exist yet. A file grant cannot create missing parent directories, and Linux bubblewrap cannot bind-mount a missing path for sandboxed shell commands. Request directory write access to an existing ancestor directory if you need to create parent directories.",
                resolved.display()
            ),
            (GrantKind::Dir, GrantMode::Write, _) => format!(
                "Granted write access to dir {} for local file tools. Because this directory does not exist yet, Linux bubblewrap cannot bind-mount it for sandboxed shell commands until it exists on disk. Request write access to an existing ancestor directory if a sandboxed shell command needs to create it.",
                resolved.display()
            ),
            (_, GrantMode::Read, _) => format!(
                "Granted read access to {kind_label} {}, but the path does not exist yet; Linux bubblewrap only mounts paths that already exist when a sandboxed command starts.",
                resolved.display()
            ),
        };
        (msg, true)
    } else if !parent_exists {
        (
            format!(
                "Granted {mode_label} access to {kind_label} {}, but its parent directory does not exist yet. This grant covers only the exact target path and does not authorize creating missing parent directories; create the parent directory or request directory access for the existing ancestor.",
                resolved.display()
            ),
            true,
        )
    } else {
        (
            format!(
                "Granted {mode_label} access to {kind_label} {}. Re-run your command or file operation to use it.",
                resolved.display()
            ),
            false,
        )
    };
    let structured = json!({
        "path": resolved.to_string_lossy(),
        "kind": kind_label,
        "mode": mode_label,
        "granted": true,
        "exists": exists,
        "sandboxMissingTarget": sandbox_missing_target,
    })
    .as_object()
    .cloned();
    Ok(ToolResult {
        structured_content: structured,
        ..ToolResult::text(message)
    })
}
