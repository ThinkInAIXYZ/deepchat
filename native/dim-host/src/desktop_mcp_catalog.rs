use super::ChatResult;
use dim_app_server::{
    mcp::config::{
        BearerAuth, McpPluginServers, McpServerSettings, McpSettings, RemoteTransport, Stdio,
    },
    settings::{SettingsError, SettingsScope, SettingsService},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};
use tokio_util::sync::CancellationToken;

/// Read configured global metadata without expanding credentials or refreshing MCP publication.
/// Plugin run IDs shadow user entries, including when the plugin entry is disabled.
pub(super) async fn list(settings: &SettingsService, cancel: &CancellationToken) -> ChatResult {
    const UNAVAILABLE: &str = "Could not read the MCP server catalog.";
    let user = settings
        .read::<McpSettings>(SettingsScope::User, cancel)
        .await
        .map_err(|_| UNAVAILABLE)?;
    let plugins = settings
        .read::<McpPluginServers>(SettingsScope::User, cancel)
        .await
        .map_err(|_| UNAVAILABLE)?;

    let mut rows: BTreeMap<String, Value> = BTreeMap::new();
    for (id, server) in user.document.entries() {
        rows.insert(id.clone(), server_row(id, "user", server));
    }
    for (plugin, document) in plugins.document.plugins {
        for (id, server) in document.servers.entries() {
            let full_id = format!("{plugin}:{id}");
            rows.insert(full_id.clone(), server_row(&full_id, "plugin", server));
        }
    }
    Ok(Value::Array(rows.into_values().collect()))
}

fn server_row(id: &str, source: &str, server: &McpServerSettings) -> Value {
    let transport = match server {
        McpServerSettings::Stdio { .. } => "stdio",
        McpServerSettings::Remote {
            kind: RemoteTransport::Http,
            ..
        } => "http",
        McpServerSettings::Remote {
            kind: RemoteTransport::Sse,
            ..
        } => "sse",
    };
    json!({
        "id": id,
        "source": source,
        "enabled": server.enabled(),
        "transport": transport,
    })
}

fn valid_server_id(id: &str) -> Result<&str, &'static str> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains(':')
        || trimmed.chars().any(|c| c.is_control())
    {
        return Err("Enter a valid MCP server ID (1–128 characters, without colons).");
    }
    Ok(trimmed)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn save(
    settings: &Arc<SettingsService>,
    id: String,
    transport: String,
    command: Option<String>,
    args: Option<Vec<String>>,
    env: Option<BTreeMap<String, String>>,
    cwd: Option<String>,
    url: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    bearer_token: Option<String>,
    enabled: bool,
    cancel: &CancellationToken,
) -> ChatResult {
    let id = valid_server_id(&id)?.to_owned();
    let transport = transport.trim().to_ascii_lowercase();
    if !matches!(transport.as_str(), "stdio" | "http" | "sse") {
        return Err("Choose stdio, http, or sse transport.");
    }
    for _ in 0..4 {
        let snapshot = settings
            .read::<McpSettings>(SettingsScope::User, cancel)
            .await
            .map_err(|_| "Could not read MCP settings.")?;
        let mut doc = snapshot.document;
        let existing = doc.get(&id).cloned();

        let entry = match transport.as_str() {
            "stdio" => {
                let cmd = command
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control))
                    .ok_or("Enter a command to launch this stdio MCP server.")?
                    .to_owned();
                let args = args.clone().unwrap_or_default();
                if args.len() > 128 || args.iter().any(|a| a.len() > 4096 || a.contains('\0')) {
                    return Err("Arguments are invalid or too long.");
                }
                let mut merged_env = match &existing {
                    Some(McpServerSettings::Stdio { env: prev, .. }) => prev.clone(),
                    _ => BTreeMap::new(),
                };
                if let Some(new_env) = &env {
                    merged_env.clear();
                    for (k, v) in new_env {
                        let key = k.trim();
                        if key.is_empty() || key.len() > 256 || key.contains(['=', '\0', '\r', '\n']) {
                            return Err("Environment variable names must not be empty or contain '='.");
                        }
                        if v.len() > 16384 || v.contains('\0') {
                            return Err("Environment variable value is too long.");
                        }
                        merged_env.insert(key.to_owned(), v.clone());
                    }
                }
                let cwd = cwd
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                if cwd.as_ref().is_some_and(|c| c.len() > 2048 || c.chars().any(char::is_control)) {
                    return Err("Working directory path is invalid.");
                }
                McpServerSettings::Stdio {
                    kind: Some(Stdio::Stdio),
                    command: cmd,
                    args,
                    env: merged_env,
                    cwd,
                    enabled: Some(enabled),
                    timeout: existing.as_ref().and_then(McpServerSettings::timeout),
                    extra: BTreeMap::new(),
                }
            }
            kind_str => {
                let raw_url = url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= 2048)
                    .ok_or("Enter a valid HTTP or HTTPS server URL.")?;
                let parsed = url::Url::parse(raw_url)
                    .map_err(|_| "Enter a valid HTTP or HTTPS server URL.")?;
                if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
                    return Err("Enter a valid HTTP or HTTPS server URL.");
                }
                let mut merged_headers = match &existing {
                    Some(McpServerSettings::Remote { headers: prev, .. }) => prev.clone(),
                    _ => BTreeMap::new(),
                };
                if let Some(new_headers) = &headers {
                    merged_headers.clear();
                    for (k, v) in new_headers {
                        let key = k.trim();
                        if key.is_empty() || key.len() > 256 || key.chars().any(char::is_control) {
                            return Err("Header name is invalid.");
                        }
                        if v.len() > 8192 || v.contains(['\r', '\n', '\0']) {
                            return Err("Header value is invalid.");
                        }
                        merged_headers.insert(key.to_owned(), v.clone());
                    }
                }
                let prev_auth = match &existing {
                    Some(McpServerSettings::Remote { auth, .. }) => auth.clone(),
                    _ => None,
                };
                let auth = match bearer_token.as_deref().map(str::trim) {
                    Some(token) if !token.is_empty() => {
                        if token.len() > 8192 || token.contains(['\r', '\n', '\0']) {
                            return Err("Bearer token is invalid.");
                        }
                        Some(BearerAuth::Bearer {
                            token: token.to_owned(),
                        })
                    }
                    _ => prev_auth,
                };
                McpServerSettings::Remote {
                    kind: if kind_str == "sse" {
                        RemoteTransport::Sse
                    } else {
                        RemoteTransport::Http
                    },
                    url: raw_url.to_owned(),
                    headers: merged_headers,
                    auth,
                    oauth: None,
                    enabled: Some(enabled),
                    timeout: existing.as_ref().and_then(McpServerSettings::timeout),
                    extra: BTreeMap::new(),
                }
            }
        };

        let canonical = entry
            .canonical(&id)
            .map_err(|_| "Invalid MCP server configuration.")?;
        doc.insert(id.clone(), canonical.clone());
        match settings
            .update(SettingsScope::User, &snapshot.revision, doc, cancel)
            .await
        {
            Ok(_) => return Ok(server_row(&id, "user", &canonical)),
            Err(SettingsError::Conflict) => continue,
            Err(_) => return Err("Could not save MCP server configuration."),
        }
    }
    Err("MCP settings changed concurrently. Refresh and try again.")
}

pub(super) async fn set_enabled(
    settings: &Arc<SettingsService>,
    id: String,
    enabled: bool,
    cancel: &CancellationToken,
) -> ChatResult {
    let id = valid_server_id(&id)?.to_owned();
    for _ in 0..4 {
        let snapshot = settings
            .read::<McpSettings>(SettingsScope::User, cancel)
            .await
            .map_err(|_| "Could not read MCP settings.")?;
        let mut doc = snapshot.document;
        let Some(server) = doc.configure_mut(&id) else {
            return Err("MCP server not found.");
        };
        match server {
            McpServerSettings::Stdio { enabled: flag, .. }
            | McpServerSettings::Remote { enabled: flag, .. } => {
                *flag = Some(enabled);
            }
        }
        let updated = server.clone();
        match settings
            .update(SettingsScope::User, &snapshot.revision, doc, cancel)
            .await
        {
            Ok(_) => return Ok(server_row(&id, "user", &updated)),
            Err(SettingsError::Conflict) => continue,
            Err(_) => return Err("Could not update MCP server status."),
        }
    }
    Err("MCP settings changed concurrently. Refresh and try again.")
}

pub(super) async fn delete(
    settings: &Arc<SettingsService>,
    id: String,
    cancel: &CancellationToken,
) -> ChatResult {
    let id = valid_server_id(&id)?.to_owned();
    for _ in 0..4 {
        let snapshot = settings
            .read::<McpSettings>(SettingsScope::User, cancel)
            .await
            .map_err(|_| "Could not read MCP settings.")?;
        let mut doc = snapshot.document;
        if doc.remove(&id).is_none() {
            return Err("MCP server not found.");
        }
        match settings
            .update(SettingsScope::User, &snapshot.revision, doc, cancel)
            .await
        {
            Ok(_) => return Ok(Value::Null),
            Err(SettingsError::Conflict) => continue,
            Err(_) => return Err("Could not delete MCP server."),
        }
    }
    Err("MCP settings changed concurrently. Refresh and try again.")
}
