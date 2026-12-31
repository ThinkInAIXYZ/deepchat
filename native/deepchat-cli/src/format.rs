use crate::contracts::CliContract;
use crate::protocol::LocalControlRpcResponse;
use crate::transport::CLI_VERSION;
use chrono::{DateTime, SecondsFormat};
use serde_json::Value;

pub fn format_duration(milliseconds: u64) -> String {
    if milliseconds < 1_000 {
        return format!("{milliseconds}ms");
    }
    let seconds = milliseconds / 1_000;
    let hours = seconds / 3_600;
    let minutes = (seconds % 3_600) / 60;
    let remainder = seconds % 60;
    let mut parts = Vec::with_capacity(3);
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if minutes > 0 {
        parts.push(format!("{minutes}m"));
    }
    parts.push(format!("{remainder}s"));
    parts.join(" ")
}

fn format_mcp_runtime(running: Option<bool>) -> &'static str {
    match running {
        None => "unknown",
        Some(true) => "running",
        Some(false) => "stopped",
    }
}

fn format_iso_millis(timestamp_ms: i64) -> String {
    DateTime::from_timestamp_millis(timestamp_ms)
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_else(|| timestamp_ms.to_string())
}

pub fn sanitize_terminal_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        let cp = ch as u32;
        let is_unsafe_control =
            cp == 0x0d || (cp <= 0x1f && cp != 0x09 && cp != 0x0a) || (0x7f..=0x9f).contains(&cp);
        let is_bidi_control = cp == 0x061c
            || cp == 0x200e
            || cp == 0x200f
            || (0x202a..=0x202e).contains(&cp)
            || (0x2066..=0x2069).contains(&cp);
        if !is_unsafe_control && !is_bidi_control {
            out.push(ch);
        }
    }
    out
}

pub fn format_human_result(
    contract: CliContract,
    value: &Value,
    output_path: Option<&str>,
) -> String {
    match contract {
        CliContract::CliStatus => {
            let running = value["running"].as_bool().unwrap_or(false);
            let pid = value["pid"].as_u64().unwrap_or(0);
            let uptime = value["uptimeMs"].as_u64().unwrap_or(0);
            let endpoint_kind = value["endpointKind"].as_str().unwrap_or("unknown");
            let active_conn = value["activeConnections"].as_u64().unwrap_or(0);
            let pending = value["pendingRequests"].as_u64().unwrap_or(0);
            [
                if running {
                    "DeepChat is running".to_string()
                } else {
                    "DeepChat is stopped".to_string()
                },
                format!("PID: {pid}"),
                format!("Uptime: {}", format_duration(uptime)),
                format!("Endpoint: {endpoint_kind}"),
                format!("Connections: {active_conn}"),
                format!("Pending requests: {pending}"),
            ]
            .join("\n")
        }
        CliContract::CliVersion => {
            let app_version = value["appVersion"].as_str().unwrap_or("");
            let protocol = value["protocolVersion"].as_u64().unwrap_or(0);
            let surface = value["surfaceVersion"].as_u64().unwrap_or(0);
            [
                format!("DeepChat {app_version}"),
                format!("CLI {CLI_VERSION}"),
                format!("Protocol {protocol}, surface {surface}"),
            ]
            .join("\n")
        }
        CliContract::CliCapabilities => {
            let surface = value["surfaceVersion"].as_u64().unwrap_or(0);
            let caps = value["capabilities"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut lines = Vec::with_capacity(caps.len() + 1);
            lines.push(format!("CLI surface {surface} ({} methods)", caps.len()));
            for cap in caps {
                let method = cap["method"].as_str().unwrap_or("");
                let effects = join_str_array(cap.get("possibleEffects"));
                let callers = join_str_array(cap.get("callers"));
                let transport = cap["transport"].as_str().unwrap_or("");
                lines.push(format!("{method}  {effects}  {callers}  {transport}"));
            }
            lines.join("\n")
        }
        CliContract::CliDoctor => {
            let healthy = value["healthy"].as_bool().unwrap_or(false);
            let checks = value["checks"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            let mut lines = Vec::with_capacity(checks.len() + 1);
            lines.push(format!(
                "DeepChat CLI doctor: {}",
                if healthy { "healthy" } else { "unhealthy" }
            ));
            for check in checks {
                let status = check["status"].as_str().unwrap_or("").to_ascii_uppercase();
                let id = check["id"].as_str().unwrap_or("");
                let message = check["message"].as_str().unwrap_or("");
                lines.push(format!("[{status}] {id}: {message}"));
            }
            lines.join("\n")
        }
        CliContract::ArtifactsDescribe => {
            let artifact = &value["artifact"];
            let id = artifact["id"].as_str().unwrap_or("");
            let mime = artifact["mimeType"].as_str().unwrap_or("");
            let size = artifact["size"].as_u64().unwrap_or(0);
            let sha = artifact["sha256"].as_str().unwrap_or("");
            let expires = artifact["expiresAt"].as_i64().unwrap_or(0);
            [
                format!("{id}  {mime}  {size} bytes"),
                format!("SHA-256: {sha}"),
                format!("Expires: {}", format_iso_millis(expires)),
            ]
            .join("\n")
        }
        CliContract::ArtifactsRead => {
            let artifact = &value["artifact"];
            let size = artifact["size"].as_u64().unwrap_or(0);
            let target = output_path.unwrap_or_else(|| artifact["filename"].as_str().unwrap_or(""));
            format!("Saved {size} bytes to {target}")
        }
        CliContract::ArtifactsDelete => "Artifact deleted".to_string(),
        CliContract::SessionsRunDetached => {
            let run_id = value["runId"].as_str().unwrap_or("");
            let status = value["status"].as_str().unwrap_or("");
            let session_id = value["sessionId"].as_str().unwrap_or("");
            [
                format!("Run {run_id} started ({status})"),
                format!("Session: {session_id}"),
                format!("Watch: deepchat run watch --run {run_id}"),
            ]
            .join("\n")
        }
        CliContract::RunsGet => {
            let run_id = value["runId"].as_str().unwrap_or("");
            let status = value["status"].as_str().unwrap_or("");
            let phase = value["phase"].as_str().unwrap_or("");
            let interaction = if phase == "awaiting_interaction" {
                ", awaiting interaction"
            } else {
                ""
            };
            let agent_id = value["agentId"].as_str().unwrap_or("");
            let provider_id = value["providerId"].as_str().unwrap_or("");
            let model_id = value["modelId"].as_str().unwrap_or("");
            let mut lines = vec![
                format!("Run {run_id} ({status}{interaction})"),
                format!("Agent: {agent_id}"),
                format!("Model: {provider_id}/{model_id}"),
            ];
            if let Some(messages) = value["messages"].as_array() {
                for msg in messages {
                    let role = msg["role"].as_str().unwrap_or("");
                    let truncated = if msg["textTruncated"].as_bool().unwrap_or(false) {
                        " (truncated)"
                    } else {
                        ""
                    };
                    let text = msg["text"].as_str().unwrap_or("");
                    lines.push(String::new());
                    lines.push(format!("[{role}]{truncated}"));
                    lines.push(text.to_string());
                }
            }
            if let Some(next_cursor) = value.get("nextCursor")
                && !next_cursor.is_null()
            {
                lines.push(String::new());
                lines.push(format!(
                    "Next cursor: {}",
                    serde_json::to_string(next_cursor).unwrap_or_default()
                ));
            }
            lines.join("\n")
        }
        CliContract::RunsCancel => {
            let run_id = value["runId"].as_str().unwrap_or("");
            let status = value["status"].as_str().unwrap_or("");
            if value["cancelRequested"].as_bool().unwrap_or(false) {
                format!("Cancellation requested for {run_id} ({status})")
            } else {
                format!("Run {run_id} was already {status}")
            }
        }
        CliContract::EventsSubscribe => {
            let run_id = value["runId"].as_str().unwrap_or("");
            let last_cursor = value["lastCursor"].as_str().unwrap_or("");
            format!("Run {run_id} stream ended at {last_cursor}")
        }
        CliContract::ProvidersListPublic => {
            let mut lines = Vec::new();
            if let Some(providers) = value["providers"].as_array() {
                for p in providers {
                    let id = p["id"].as_str().unwrap_or("");
                    let enabled = if p["enabled"].as_bool().unwrap_or(false) {
                        "enabled"
                    } else {
                        "disabled"
                    };
                    let cred = if p["storedCredentialConfigured"].as_bool().unwrap_or(false) {
                        "credential-stored"
                    } else {
                        "no-stored-credential"
                    };
                    let name = p["name"].as_str().unwrap_or("");
                    lines.push(format!("{id}  {enabled}  {cred}  {name}"));
                    if let Some(models) = p["models"].as_array() {
                        for m in models {
                            let mid = m["id"].as_str().unwrap_or("");
                            let men = if m["enabled"].as_bool().unwrap_or(false) {
                                "enabled"
                            } else {
                                "disabled"
                            };
                            let mtype = m["type"].as_str().unwrap_or("chat");
                            lines.push(format!("  {mid}  {men}  {mtype}"));
                        }
                    }
                }
            }
            lines.join("\n")
        }
        CliContract::ProvidersTestPublicConnection => {
            if value["isOk"].as_bool().unwrap_or(false) {
                "Provider connection succeeded".to_string()
            } else {
                let err = value["errorMsg"].as_str().unwrap_or("null");
                format!("Provider connection failed: {err}")
            }
        }
        CliContract::ProvidersAddPublic | CliContract::ProvidersUpdatePublic => {
            let p = &value["provider"];
            let id = p["id"].as_str().unwrap_or("");
            let enabled = if p["enabled"].as_bool().unwrap_or(false) {
                "enabled"
            } else {
                "disabled"
            };
            let name = p["name"].as_str().unwrap_or("");
            format!("{id}  {enabled}  {name}")
        }
        CliContract::ProvidersSetCredential => {
            let action = value["action"].as_str().unwrap_or("");
            let kind = value["kind"].as_str().unwrap_or("");
            let pid = value["providerId"].as_str().unwrap_or("");
            if action == "set" {
                format!("Stored {kind} credential for {pid}")
            } else {
                format!("Cleared {kind} credential for {pid}")
            }
        }
        CliContract::ProvidersRemove => {
            if value["removed"].as_bool().unwrap_or(false) {
                "Provider removed".to_string()
            } else {
                "Provider was not found".to_string()
            }
        }
        CliContract::ModelsListRuntime => value["models"]
            .as_array()
            .map(|models| {
                models
                    .iter()
                    .map(|m| {
                        let id = m["id"].as_str().unwrap_or("");
                        let en = if m["enabled"].as_bool().unwrap_or(false) {
                            "enabled"
                        } else {
                            "disabled"
                        };
                        let name = m["name"].as_str().unwrap_or("");
                        format!("{id}  {en}  {name}")
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default(),
        CliContract::ModelsGetPublicConfig | CliContract::ModelsSetPublicConfig => {
            serde_json::to_string_pretty(&value["config"]).unwrap_or_default()
        }
        CliContract::ModelsSetStatus => {
            let mid = value["modelId"].as_str().unwrap_or("");
            let en = if value["enabled"].as_bool().unwrap_or(false) {
                "enabled"
            } else {
                "disabled"
            };
            format!("{mid} {en}")
        }
        CliContract::ModelsResetConfig => "Model configuration reset".to_string(),
        CliContract::SettingsGetPublic => value["values"]
            .as_object()
            .map(|map| {
                map.iter()
                    .map(|(k, v)| format!("{k} = {}", serde_json::to_string(v).unwrap_or_default()))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default(),
        CliContract::SettingsUpdatePublic => {
            let values = value.get("values").and_then(Value::as_object);
            value["changedKeys"]
                .as_array()
                .map(|keys| {
                    keys.iter()
                        .filter_map(Value::as_str)
                        .map(|k| {
                            let setting = values
                                .and_then(|v| v.get(k))
                                .map(|v| serde_json::to_string(v).unwrap_or_default())
                                .unwrap_or_else(|| "undefined".to_string());
                            format!("{k} = {setting}")
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default()
        }
        CliContract::SkillsListPublic => {
            let mut lines = Vec::new();
            if let Some(skills) = value["skills"].as_array() {
                for s in skills {
                    let name = s["name"].as_str().unwrap_or("");
                    let en = if s["enabled"].as_bool().unwrap_or(false) {
                        "enabled"
                    } else {
                        "disabled"
                    };
                    let managed = s["managedBy"].as_str().unwrap_or("");
                    let source = s["sourceType"].as_str().unwrap_or("");
                    let trunc = if s["metadataTruncated"].as_bool().unwrap_or(false) {
                        "  metadata-truncated"
                    } else {
                        ""
                    };
                    let desc = s["description"].as_str().unwrap_or("");
                    lines.push(format!("{name}  {en}  {managed}  {source}{trunc}  {desc}"));
                }
            }
            if value["truncated"].as_bool().unwrap_or(false) {
                lines.push("Skill list truncated; use --agent to narrow the scope".to_string());
            }
            lines.join("\n")
        }
        CliContract::SkillsInstallPublicUrl | CliContract::SkillsInstallUpload => {
            let name = value["name"].as_str().unwrap_or("");
            let agent = value["agentId"].as_str().unwrap_or("");
            format!("{name} installed for {agent}")
        }
        CliContract::SkillsSetPublicStatus => {
            let name = value["name"].as_str().unwrap_or("");
            let en = if value["enabled"].as_bool().unwrap_or(false) {
                "enabled"
            } else {
                "disabled"
            };
            let agent = value["agentId"].as_str().unwrap_or("");
            format!("{name} {en} for {agent}")
        }
        CliContract::SkillsUninstallPublic => {
            let name = value["name"].as_str().unwrap_or("");
            let agent = value["agentId"].as_str().unwrap_or("");
            format!("{name} removed from {agent}")
        }
        CliContract::McpListPublic => {
            let mut lines = Vec::new();
            if let Some(servers) = value["servers"].as_array() {
                for s in servers {
                    let name = s["name"].as_str().unwrap_or("");
                    let stype = s["type"].as_str().unwrap_or("");
                    let en = if s["enabled"].as_bool().unwrap_or(false) {
                        "enabled"
                    } else {
                        "disabled"
                    };
                    let runtime = match s.get("running").and_then(Value::as_bool) {
                        None => "runtime-unknown",
                        Some(true) => "running",
                        Some(false) => "stopped",
                    };
                    let managed = s["managedBy"].as_str().unwrap_or("");
                    let trunc = if s["metadataTruncated"].as_bool().unwrap_or(false) {
                        "  metadata-truncated"
                    } else {
                        ""
                    };
                    let desc = s["description"].as_str().unwrap_or("");
                    lines.push(format!(
                        "{name}  {stype}  {en}  {runtime}  {managed}{trunc}  {desc}"
                    ));
                }
            }
            if value["truncated"].as_bool().unwrap_or(false) {
                lines.push("MCP server list truncated".to_string());
            }
            lines.join("\n")
        }
        CliContract::McpAddPublic => {
            let s = &value["server"];
            let name = s["name"].as_str().unwrap_or("");
            let en = if s["enabled"].as_bool().unwrap_or(false) {
                "enabled"
            } else {
                "disabled"
            };
            let rt = format_mcp_runtime(s.get("running").and_then(Value::as_bool));
            format!("{name} added; {en}; runtime {rt}")
        }
        CliContract::McpUpdatePublic => {
            let s = &value["server"];
            let name = s["name"].as_str().unwrap_or("");
            let rt = format_mcp_runtime(s.get("running").and_then(Value::as_bool));
            format!("{name} updated; runtime {rt}")
        }
        CliContract::McpRemovePublic => {
            let name = value["serverName"].as_str().unwrap_or("");
            format!("{name} removed")
        }
        CliContract::McpSetPublicStatus => {
            let s = &value["server"];
            let name = s["name"].as_str().unwrap_or("");
            let en = if s["enabled"].as_bool().unwrap_or(false) {
                "enabled"
            } else {
                "disabled"
            };
            let rt = format_mcp_runtime(s.get("running").and_then(Value::as_bool));
            format!("{name} {en}; runtime {rt}")
        }
        CliContract::McpStartPublic => {
            let s = &value["server"];
            let name = s["name"].as_str().unwrap_or("");
            let rt = format_mcp_runtime(s.get("running").and_then(Value::as_bool));
            format!("{name} start requested; runtime {rt}")
        }
        CliContract::McpStopPublic => {
            let s = &value["server"];
            let name = s["name"].as_str().unwrap_or("");
            let rt = format_mcp_runtime(s.get("running").and_then(Value::as_bool));
            format!("{name} stop requested; runtime {rt}")
        }
        CliContract::ModelsInvoke
        | CliContract::AudioTranscribeUpload
        | CliContract::AudioTranscribeArtifact
        | CliContract::OcrExtractUpload
        | CliContract::OcrExtractArtifact => value["text"].as_str().unwrap_or("").to_string(),
        CliContract::OcrGetRuntimeStatus => {
            let avail = &value["availability"];
            let availability = if avail["status"].as_str() == Some("available") {
                format!(
                    "available ({})",
                    avail["lightOcrVersion"].as_str().unwrap_or("")
                )
            } else {
                format!("unavailable ({})", avail["reason"].as_str().unwrap_or(""))
            };
            let platform = value["platform"].as_str().unwrap_or("");
            let arch = value["arch"].as_str().unwrap_or("");
            let runtime = value
                .get("process")
                .and_then(|p| p.get("state"))
                .and_then(Value::as_str)
                .unwrap_or("not started");
            let cache = match value.get("cache").and_then(Value::as_object) {
                Some(c) => format!(
                    "{} entries, {} bytes",
                    c.get("entryCount").and_then(Value::as_u64).unwrap_or(0),
                    c.get("logicalBytes").and_then(Value::as_u64).unwrap_or(0)
                ),
                None => "not initialized".to_string(),
            };
            [
                format!("OCR: {availability}"),
                format!("Platform: {platform}/{arch}"),
                format!("Runtime: {runtime}"),
                format!("Cache: {cache}"),
            ]
            .join("\n")
        }
        CliContract::OcrClearCache => {
            let c = &value["cache"];
            let entries = c["entryCount"].as_u64().unwrap_or(0);
            let bytes = c["logicalBytes"].as_u64().unwrap_or(0);
            format!("OCR cache cleared ({entries} entries, {bytes} bytes)")
        }
        CliContract::ImagesGenerate | CliContract::VideosGenerate | CliContract::SpeechGenerate => {
            let noun = match contract {
                CliContract::ImagesGenerate => "image",
                CliContract::VideosGenerate => "video",
                _ => "audio",
            };
            let arts = value["artifacts"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let duration = value["durationMs"].as_u64().unwrap_or(0);
            let plural = if arts.len() == 1 { "" } else { "s" };
            let mut lines = vec![format!(
                "Generated {} {noun} artifact{plural} in {}",
                arts.len(),
                format_duration(duration)
            )];
            for a in arts {
                let id = a["id"].as_str().unwrap_or("");
                let mime = a["mimeType"].as_str().unwrap_or("");
                let size = a["size"].as_u64().unwrap_or(0);
                let filename = a["filename"].as_str().unwrap_or("");
                lines.push(format!("{id}  {mime}  {size} bytes  {filename}"));
                lines.push(format!(
                    "  Download: deepchat artifact get --id {id} --out {filename}"
                ));
            }
            lines.join("\n")
        }
        CliContract::ToolSearch
        | CliContract::ToolDescribe
        | CliContract::ToolCall
        | CliContract::ToolBatch => serde_json::to_string_pretty(value).unwrap_or_default(),
    }
}

fn join_str_array(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default()
}

pub fn serialize_machine_response(response: &LocalControlRpcResponse) -> String {
    format!("{}\n", serde_json::to_string(response).unwrap_or_default())
}
