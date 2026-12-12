use super::ChatResult;
use dim_app_server::{
    mcp::config::{McpPluginServers, McpServerSettings, McpSettings, RemoteTransport},
    settings::{SettingsScope, SettingsService},
};
use serde_json::json;
use std::collections::BTreeMap;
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

    let mut rows = BTreeMap::new();
    let mut insert = |id: String, source: &str, server: &McpServerSettings| {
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
        rows.insert(id, (source.to_owned(), server.enabled(), transport));
    };
    for (id, server) in user.document.entries() {
        insert(id.clone(), "user", server);
    }
    for (plugin, document) in plugins.document.plugins {
        for (id, server) in document.servers.entries() {
            insert(format!("{plugin}:{id}"), "plugin", server);
        }
    }
    Ok(rows.into_iter().map(|(id, (source, enabled, transport))| {
        json!({ "id": id, "source": source, "enabled": enabled, "transport": transport })
    }).collect())
}
