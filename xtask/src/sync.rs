use crate::util::{
    atomic_write, copy_dir_recursive, download_bytes_with_limit, http_client, read_command,
    run_status, sha256_file,
};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;
use walkdir::WalkDir;

fn tts_model_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(?:tts-1(?:-hd)?(?:-\d+)?|gpt-4o-mini-tts(?:-\d{4}-\d{2}-\d{2})?)$").unwrap()
    })
}

const DEFAULT_PROVIDER_DB_URL: &str = "https://raw.githubusercontent.com/ThinkInAIXYZ/PublicProviderConf/refs/heads/dev/dist/all.json";
const MAX_PROVIDER_DB_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

const ACP_REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
const ACP_REGISTRY_ICON_PREFIX: &str = "https://cdn.agentclientprotocol.com/registry/";

const REASONING_EFFORT_VALUES: &[&str] =
    &["none", "minimal", "low", "medium", "high", "xhigh", "max"];
const VERBOSITY_VALUES: &[&str] = &["low", "medium", "high"];
const REASONING_MODE_VALUES: &[&str] = &["budget", "effort", "level", "fixed", "mixed"];
const REASONING_VISIBILITY_VALUES: &[&str] = &[
    "hidden",
    "summary",
    "full",
    "mixed",
    "omitted",
    "summarized",
];
const TOOL_MODE_VALUES: &[&str] = &["agent", "code", "minimal"];

fn sanitize_string_array(value: Option<&Value>) -> Option<Vec<Value>> {
    match value? {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(vec![Value::String(trimmed.to_string())])
            }
        }
        Value::Array(arr) => {
            let vals: Vec<Value> = arr
                .iter()
                .filter_map(|item| {
                    item.as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| Value::String(s.to_string()))
                })
                .collect();
            if vals.is_empty() { None } else { Some(vals) }
        }
        _ => None,
    }
}

fn sanitize_reasoning_budget(value: Option<&Value>) -> Option<Value> {
    let obj = value?.as_object()?;
    let mut budget = Map::new();
    for key in ["default", "min", "max", "auto", "off"] {
        if let Some(num) = obj.get(key).and_then(|v| v.as_f64())
            && num.is_finite()
        {
            budget.insert(key.to_string(), obj[key].clone());
        }
    }
    if let Some(unit) = obj.get("unit").and_then(|v| v.as_str()) {
        budget.insert("unit".to_string(), Value::String(unit.to_string()));
    }
    if budget.is_empty() {
        None
    } else {
        Some(Value::Object(budget))
    }
}

fn sanitize_reasoning_options(value: Option<&Value>, allowed: &[&str]) -> Option<Vec<String>> {
    let arr = value?.as_array()?;
    let vals: Vec<String> = arr
        .iter()
        .filter_map(|item| {
            item.as_str()
                .filter(|s| allowed.contains(s))
                .map(|s| s.to_string())
        })
        .collect();
    if vals.is_empty() { None } else { Some(vals) }
}

fn sanitize_extra_reasoning(value: Option<&Value>) -> Option<Map<String, Value>> {
    let obj = value?.as_object()?;
    let mut reasoning = Map::new();
    if let Some(b) = obj.get("supported").and_then(|v| v.as_bool()) {
        reasoning.insert("supported".into(), Value::Bool(b));
    }
    if let Some(b) = obj.get("default_enabled").and_then(|v| v.as_bool()) {
        reasoning.insert("default_enabled".into(), Value::Bool(b));
    }
    if let Some(mode) = obj.get("mode").and_then(|v| v.as_str())
        && REASONING_MODE_VALUES.contains(&mode)
    {
        reasoning.insert("mode".into(), Value::String(mode.to_string()));
    }
    if let Some(budget) = sanitize_reasoning_budget(obj.get("budget")) {
        reasoning.insert("budget".into(), budget);
    }
    if let Some(b) = obj
        .get("budget_exclusive_with_effort")
        .and_then(|v| v.as_bool())
    {
        reasoning.insert("budget_exclusive_with_effort".into(), Value::Bool(b));
    }
    if let Some(effort) = obj.get("effort").and_then(|v| v.as_str())
        && REASONING_EFFORT_VALUES.contains(&effort)
    {
        reasoning.insert("effort".into(), Value::String(effort.to_string()));
    }
    if let Some(opts) =
        sanitize_reasoning_options(obj.get("effort_options"), REASONING_EFFORT_VALUES)
    {
        reasoning.insert(
            "effort_options".into(),
            Value::Array(opts.into_iter().map(Value::String).collect()),
        );
    }
    if let Some(v) = obj.get("verbosity").and_then(|v| v.as_str())
        && VERBOSITY_VALUES.contains(&v)
    {
        reasoning.insert("verbosity".into(), Value::String(v.to_string()));
    }
    if let Some(opts) = sanitize_reasoning_options(obj.get("verbosity_options"), VERBOSITY_VALUES) {
        reasoning.insert(
            "verbosity_options".into(),
            Value::Array(opts.into_iter().map(Value::String).collect()),
        );
    }
    if let Some(level) = obj.get("level").and_then(|v| v.as_str()) {
        reasoning.insert("level".into(), Value::String(level.to_string()));
    }
    if let Some(opts) = sanitize_string_array(obj.get("level_options")) {
        reasoning.insert("level_options".into(), Value::Array(opts));
    }
    if let Some(b) = obj.get("interleaved").and_then(|v| v.as_bool()) {
        reasoning.insert("interleaved".into(), Value::Bool(b));
    }
    if let Some(b) = obj.get("summaries").and_then(|v| v.as_bool()) {
        reasoning.insert("summaries".into(), Value::Bool(b));
    }
    if let Some(vis) = obj.get("visibility").and_then(|v| v.as_str())
        && REASONING_VISIBILITY_VALUES.contains(&vis)
    {
        reasoning.insert("visibility".into(), Value::String(vis.to_string()));
    }
    if let Some(cont) = sanitize_string_array(obj.get("continuation")) {
        reasoning.insert("continuation".into(), Value::Array(cont));
    }
    if let Some(notes) = sanitize_string_array(obj.get("notes")) {
        reasoning.insert("notes".into(), Value::Array(notes));
    }
    if reasoning.is_empty() {
        None
    } else {
        Some(reasoning)
    }
}

fn infer_tts_model_type_from_id(model_id: &str) -> Option<&'static str> {
    let lower = model_id.trim().to_ascii_lowercase();
    let leaf = lower.rsplit('/').next().unwrap_or("");
    if tts_model_re().is_match(leaf) {
        Some("tts")
    } else {
        None
    }
}

/// Exact Rust port of `sanitizeAggregateJson` from `scripts/fetch-provider-db.mjs`.
pub fn sanitize_aggregate_json(json_val: &Value) -> Option<Value> {
    let root = json_val.as_object()?;
    let providers = root.get("providers")?.as_object()?;
    let provider_re = Regex::new(r"^[a-z0-9][a-z0-9-_]*$").unwrap();
    let model_re = Regex::new(r"^[a-zA-Z0-9][a-zA-Z0-9\-_.:/]*$").unwrap();

    let mut out = Map::new();
    if let Some(updated_at) = root.get("updated_at").and_then(|v| v.as_str())
        && chrono::DateTime::parse_from_rfc3339(updated_at).is_ok()
    {
        out.insert("updated_at".into(), Value::String(updated_at.to_string()));
    }

    let mut out_providers = Map::new();
    for (key, p_val) in providers {
        let Some(p) = p_val.as_object() else {
            continue;
        };
        let pid = p.get("id").and_then(|v| v.as_str()).unwrap_or(key.as_str());
        if pid != pid.to_ascii_lowercase() || !provider_re.is_match(pid) || pid != key {
            continue;
        }
        let models = p
            .get("models")
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice())
            .unwrap_or(&[]);

        let mut sanitized_models = Vec::new();
        for m_val in models {
            let Some(m) = m_val.as_object() else {
                continue;
            };
            let Some(mid) = m.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            if !model_re.is_match(mid) {
                continue;
            }

            let mut limit = m
                .get("limit")
                .and_then(|v| v.as_object())
                .and_then(|rlimit| {
                    let mut l = Map::new();
                    if let Some(ctx) = rlimit.get("context").and_then(|v| v.as_f64())
                        && ctx.is_finite()
                        && ctx >= 0.0
                    {
                        l.insert("context".into(), rlimit["context"].clone());
                    }
                    if let Some(out_lim) = rlimit.get("output").and_then(|v| v.as_f64())
                        && out_lim.is_finite()
                        && out_lim >= 0.0
                    {
                        l.insert("output".into(), rlimit["output"].clone());
                    }
                    if l.is_empty() { None } else { Some(l) }
                });

            let mut modalities =
                m.get("modalities")
                    .and_then(|v| v.as_object())
                    .and_then(|rmods| {
                        let mut mods = Map::new();
                        if let Some(inp) = rmods.get("input").and_then(|v| v.as_array()) {
                            let arr: Vec<Value> = inp
                                .iter()
                                .filter_map(|v| v.as_str().map(|s| Value::String(s.to_string())))
                                .collect();
                            mods.insert("input".into(), Value::Array(arr));
                        }
                        if let Some(out_arr) = rmods.get("output").and_then(|v| v.as_array()) {
                            let arr: Vec<Value> = out_arr
                                .iter()
                                .filter_map(|v| v.as_str().map(|s| Value::String(s.to_string())))
                                .collect();
                            mods.insert("output".into(), Value::Array(arr));
                        }
                        if mods.is_empty() { None } else { Some(mods) }
                    });

            let reasoning = match m.get("reasoning") {
                Some(Value::Bool(b)) => {
                    let mut rs = Map::new();
                    rs.insert("supported".into(), Value::Bool(*b));
                    Some(Value::Object(rs))
                }
                Some(Value::Object(r)) => {
                    let mut rs = Map::new();
                    if let Some(b) = r.get("supported").and_then(|v| v.as_bool()) {
                        rs.insert("supported".into(), Value::Bool(b));
                    }
                    if let Some(b) = r.get("default").and_then(|v| v.as_bool()) {
                        rs.insert("default".into(), Value::Bool(b));
                    }
                    if let Some(bd_obj) = r.get("budget").and_then(|v| v.as_object()) {
                        let mut bd = Map::new();
                        for k in ["default", "min", "max"] {
                            if let Some(n) = bd_obj.get(k).and_then(|v| v.as_f64())
                                && n.is_finite()
                            {
                                bd.insert(k.into(), bd_obj[k].clone());
                            }
                        }
                        if !bd.is_empty() {
                            rs.insert("budget".into(), Value::Object(bd));
                        }
                    }
                    if let Some(effort) = r.get("effort").and_then(|v| v.as_str())
                        && REASONING_EFFORT_VALUES.contains(&effort)
                    {
                        rs.insert("effort".into(), Value::String(effort.to_string()));
                    }
                    if let Some(verbosity) = r.get("verbosity").and_then(|v| v.as_str())
                        && VERBOSITY_VALUES.contains(&verbosity)
                    {
                        rs.insert("verbosity".into(), Value::String(verbosity.to_string()));
                    }
                    if rs.is_empty() {
                        None
                    } else {
                        Some(Value::Object(rs))
                    }
                }
                _ => None,
            };

            let mut extra_reasoning = sanitize_extra_reasoning(
                m.get("extra_capabilities")
                    .and_then(|ec| ec.get("reasoning")),
            );
            let has_effort_options = extra_reasoning
                .as_ref()
                .and_then(|r| r.get("effort_options"))
                .and_then(|v| v.as_array())
                .is_some_and(|a| !a.is_empty());
            let mode_allows_effort = extra_reasoning
                .as_ref()
                .and_then(|r| r.get("mode"))
                .and_then(|v| v.as_str())
                .is_none_or(|mode| mode == "effort" || mode == "mixed");

            if let Some(raw_opts) = m.get("reasoning_options").and_then(|v| v.as_array()) {
                if !has_effort_options && mode_allows_effort {
                    let mut dedup_opts = Vec::new();
                    let mut seen = BTreeSet::new();
                    for opt in raw_opts {
                        if opt.get("type").and_then(|v| v.as_str()) == Some("effort")
                            && let Some(vals) = sanitize_reasoning_options(
                                opt.get("values"),
                                REASONING_EFFORT_VALUES,
                            )
                        {
                            for v in vals {
                                if seen.insert(v.clone()) {
                                    dedup_opts.push(Value::String(v));
                                }
                            }
                        }
                    }
                    if !dedup_opts.is_empty() {
                        extra_reasoning
                            .get_or_insert_with(Map::new)
                            .insert("effort_options".into(), Value::Array(dedup_opts));
                    }
                }

                let obj_opts: Vec<&Map<String, Value>> =
                    raw_opts.iter().filter_map(|o| o.as_object()).collect();
                let effort_opt = obj_opts
                    .iter()
                    .find(|o| o.get("type").and_then(|v| v.as_str()) == Some("effort"));
                let exclusive = obj_opts.iter().any(|opt| {
                    let Some(opt_type) = opt.get("type").and_then(|v| v.as_str()) else {
                        return false;
                    };
                    if opt_type != "budget" && opt_type != "budget_tokens" {
                        return false;
                    }
                    let Some(eff) = effort_opt else {
                        return false;
                    };
                    let eff_excl = eff
                        .get("exclusive_with")
                        .and_then(|v| v.as_array())
                        .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(opt_type)));
                    let opt_excl = opt
                        .get("exclusive_with")
                        .and_then(|v| v.as_array())
                        .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("effort")));
                    eff_excl || opt_excl
                });
                if exclusive {
                    extra_reasoning
                        .get_or_insert_with(Map::new)
                        .insert("budget_exclusive_with_effort".into(), Value::Bool(true));
                }
            }

            let extra_capabilities = extra_reasoning.map(|er| {
                let mut ec = Map::new();
                ec.insert("reasoning".into(), Value::Object(er));
                Value::Object(ec)
            });

            let search = m.get("search").and_then(|v| v.as_object()).and_then(|s| {
                let mut so = Map::new();
                for key in ["supported", "default", "forced_search"] {
                    if let Some(b) = s.get(key).and_then(|v| v.as_bool()) {
                        so.insert(key.into(), Value::Bool(b));
                    }
                }
                if let Some(st) = s.get("search_strategy").and_then(|v| v.as_str()) {
                    so.insert("search_strategy".into(), Value::String(st.to_string()));
                }
                if so.is_empty() {
                    None
                } else {
                    Some(Value::Object(so))
                }
            });

            let mut model_type = m.get("type").and_then(|v| v.as_str()).and_then(|t| {
                let norm: String = t
                    .to_ascii_lowercase()
                    .chars()
                    .filter(|c| *c != '_' && *c != '-')
                    .collect();
                match norm.as_str() {
                    "chat" => Some("chat"),
                    "embedding" => Some("embedding"),
                    "rerank" => Some("rerank"),
                    "imagegeneration" | "imagegen" => Some("imageGeneration"),
                    "videogeneration" | "videogen" => Some("videoGeneration"),
                    "tts" => Some("tts"),
                    _ => None,
                }
            });
            if model_type.is_none() {
                model_type = infer_tts_model_type_from_id(mid);
            }

            if pid == "aihubmix" {
                if mid == "gpt-5.3-codex"
                    && let Some(ref mut l) = limit
                    && l.get("output")
                        .and_then(|v| v.as_f64())
                        .is_some_and(|n| n > 128_000.0)
                {
                    l.insert("output".into(), json!(128000));
                }
                if mid == "cohere-rerank-v4.0-fast" || mid == "cohere-rerank-v4.0-pro" {
                    let mods = modalities.get_or_insert_with(Map::new);
                    mods.insert("input".into(), json!(["text"]));
                    let l = limit.get_or_insert_with(Map::new);
                    l.insert("context".into(), json!(32768));
                }
            }

            let mut item = Map::new();
            item.insert("id".into(), Value::String(mid.to_string()));
            if let Some(s) = m.get("name").and_then(|v| v.as_str()) {
                item.insert("name".into(), Value::String(s.to_string()));
            }
            if let Some(s) = m.get("display_name").and_then(|v| v.as_str()) {
                item.insert("display_name".into(), Value::String(s.to_string()));
            }
            if let Some(mods) = modalities {
                item.insert("modalities".into(), Value::Object(mods));
            }
            if let Some(l) = limit {
                item.insert("limit".into(), Value::Object(l));
            }
            if let Some(b) = m.get("temperature").and_then(|v| v.as_bool()) {
                item.insert("temperature".into(), Value::Bool(b));
            }
            if let Some(b) = m.get("tool_call").and_then(|v| v.as_bool()) {
                item.insert("tool_call".into(), Value::Bool(b));
            }
            if let Some(tm) = m.get("default_tool_mode").and_then(|v| v.as_str())
                && TOOL_MODE_VALUES.contains(&tm)
            {
                item.insert("default_tool_mode".into(), Value::String(tm.to_string()));
            }
            if let Some(rs) = reasoning {
                item.insert("reasoning".into(), rs);
            }
            if let Some(ec) = extra_capabilities {
                item.insert("extra_capabilities".into(), ec);
            }
            if let Some(s) = search {
                item.insert("search".into(), s);
            }
            if let Some(b) = m.get("attachment").and_then(|v| v.as_bool()) {
                item.insert("attachment".into(), Value::Bool(b));
            }
            if let Some(b) = m.get("open_weights").and_then(|v| v.as_bool()) {
                item.insert("open_weights".into(), Value::Bool(b));
            }
            if let Some(s) = m.get("knowledge").and_then(|v| v.as_str()) {
                item.insert("knowledge".into(), Value::String(s.to_string()));
            }
            if let Some(s) = m.get("release_date").and_then(|v| v.as_str()) {
                item.insert("release_date".into(), Value::String(s.to_string()));
            }
            if let Some(s) = m.get("last_updated").and_then(|v| v.as_str()) {
                item.insert("last_updated".into(), Value::String(s.to_string()));
            }
            if let Some(mt) = model_type {
                item.insert("type".into(), Value::String(mt.to_string()));
            }
            sanitized_models.push(Value::Object(item));
        }

        if sanitized_models.is_empty() {
            continue;
        }

        let mut prov_obj = Map::new();
        prov_obj.insert("id".into(), Value::String(pid.to_string()));
        if let Some(s) = p.get("name").and_then(|v| v.as_str()) {
            prov_obj.insert("name".into(), Value::String(s.to_string()));
        }
        if let Some(s) = p.get("display_name").and_then(|v| v.as_str()) {
            prov_obj.insert("display_name".into(), Value::String(s.to_string()));
        }
        if let Some(s) = p.get("api").and_then(|v| v.as_str()) {
            prov_obj.insert("api".into(), Value::String(s.to_string()));
        }
        if let Some(s) = p.get("doc").and_then(|v| v.as_str()) {
            prov_obj.insert("doc".into(), Value::String(s.to_string()));
        }
        if let Some(env_arr) = p.get("env").and_then(|v| v.as_array()) {
            let filtered: Vec<Value> = env_arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| Value::String(s.to_string())))
                .collect();
            prov_obj.insert("env".into(), Value::Array(filtered));
        }
        prov_obj.insert("models".into(), Value::Array(sanitized_models));
        out_providers.insert(pid.to_string(), Value::Object(prov_obj));
    }

    if out_providers.is_empty() {
        return None;
    }
    out.insert("providers".into(), Value::Object(out_providers));
    Some(Value::Object(out))
}

pub fn sync_providers(repo_root: &Path) -> Result<()> {
    let out_dir = repo_root.join("resources/model-db");
    let out_file = out_dir.join("providers.json");
    fs::create_dir_all(&out_dir)?;

    println!("[sync-providers] Fetching {DEFAULT_PROVIDER_DB_URL}");
    let client = http_client(20, "DeepChat xtask provider-db fetcher")?;
    let bytes = match download_bytes_with_limit(
        &client,
        DEFAULT_PROVIDER_DB_URL,
        MAX_PROVIDER_DB_PAYLOAD_BYTES,
    ) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("[sync-providers] Fetch failed: {err}");
            if out_file.is_file() {
                eprintln!("[sync-providers] Using existing providers.json snapshot");
                return Ok(());
            }
            return Err(err).context("No existing providers.json snapshot found");
        }
    };

    let parsed: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(err) => {
            eprintln!("[sync-providers] Invalid JSON: {err}");
            if out_file.is_file() {
                return Ok(());
            }
            return Err(err.into());
        }
    };

    let Some(mut sanitized) = sanitize_aggregate_json(&parsed) else {
        if out_file.is_file() {
            eprintln!("[sync-providers] No valid providers after sanitization; keeping snapshot");
            return Ok(());
        }
        bail!("No valid providers after sanitization");
    };

    // Preserve snapshot stability if payload unchanged (ignoring fetched_at)
    if let Ok(prev_raw) = fs::read_to_string(&out_file)
        && let Ok(mut prev_val) = serde_json::from_str::<Value>(&prev_raw)
        && let Some(prev_obj) = prev_val.as_object_mut()
    {
        let had_fetched_at = prev_obj
            .remove("fetched_at")
            .and_then(|v| v.as_f64())
            .is_some_and(|n| n.is_finite());
        if had_fetched_at && prev_val == sanitized {
            println!(
                "[sync-providers] Snapshot unchanged; keeping {}",
                out_file.display()
            );
            return Ok(());
        }
    }

    if let Some(obj) = sanitized.as_object_mut() {
        obj.insert("fetched_at".into(), json!(Utc::now().timestamp_millis()));
    }
    let rendered = serde_json::to_string_pretty(&sanitized)?;
    atomic_write(&out_file, rendered.as_bytes())?;
    println!("[sync-providers] Saved to {}", out_file.display());
    Ok(())
}

fn is_cacheable_acp_icon(icon: &str) -> bool {
    icon.starts_with(ACP_REGISTRY_ICON_PREFIX) && icon.ends_with(".svg")
}

fn sanitize_acp_agent_id(agent_id: &str) -> Result<String> {
    let trimmed = agent_id.trim();
    let re = Regex::new(r"^[A-Za-z0-9._-]+$").unwrap();
    if trimmed.is_empty() || !re.is_match(trimmed) {
        bail!("Unsafe ACP agent id for icon cache: {agent_id}");
    }
    Ok(trimmed.to_string())
}

fn has_local_acp_snapshot(output_path: &Path, icon_dir: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(output_path) else {
        return false;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    let Ok(entries) = fs::read_dir(icon_dir) else {
        return false;
    };
    let local: BTreeSet<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let agents = parsed
        .get("agents")
        .and_then(|v| v.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    for agent in agents {
        if let (Some(id), Some(icon)) = (
            agent.get("id").and_then(|v| v.as_str()),
            agent.get("icon").and_then(|v| v.as_str()),
        ) && is_cacheable_acp_icon(icon)
        {
            let Ok(safe_id) = sanitize_acp_agent_id(id) else {
                return false;
            };
            if !local.contains(&format!("{safe_id}.svg")) {
                return false;
            }
        }
    }
    true
}

pub fn sync_acp(repo_root: &Path) -> Result<()> {
    let output_dir = repo_root.join("resources/acp-registry");
    let output_path = output_dir.join("registry.json");
    let icon_output_dir = output_dir.join("icons");
    let icon_tmp_dir = output_dir.join(".icons-tmp");

    let work = || -> Result<()> {
        println!("[sync-acp] Fetching {ACP_REGISTRY_URL}");
        let client = http_client(30, "DeepChat build registry fetcher")?;
        let text_bytes = download_bytes_with_limit(&client, ACP_REGISTRY_URL, 8 * 1024 * 1024)?;
        let parsed: Value = serde_json::from_slice(&text_bytes)?;

        if icon_tmp_dir.exists() {
            fs::remove_dir_all(&icon_tmp_dir)?;
        }
        fs::create_dir_all(&icon_tmp_dir)?;

        let mut icon_count = 0usize;
        if let Some(agents) = parsed.get("agents").and_then(|v| v.as_array()) {
            for agent in agents {
                if let (Some(id), Some(icon_url)) = (
                    agent.get("id").and_then(|v| v.as_str()),
                    agent.get("icon").and_then(|v| v.as_str()),
                ) && is_cacheable_acp_icon(icon_url)
                {
                    let safe_id = sanitize_acp_agent_id(id)?;
                    let svg = download_bytes_with_limit(&client, icon_url, 2 * 1024 * 1024)?;
                    fs::write(icon_tmp_dir.join(format!("{safe_id}.svg")), svg)?;
                    icon_count += 1;
                }
            }
        }

        let mut manifest_text = serde_json::to_string_pretty(&parsed)?;
        manifest_text.push('\n');
        atomic_write(&output_path, manifest_text.as_bytes())?;
        if icon_output_dir.exists() {
            fs::remove_dir_all(&icon_output_dir)?;
        }
        fs::rename(&icon_tmp_dir, &icon_output_dir)?;

        println!("[sync-acp] wrote {}", output_path.display());
        println!(
            "[sync-acp] wrote {icon_count} icons to {}",
            icon_output_dir.display()
        );
        Ok(())
    };

    if let Err(err) = work() {
        let _ = fs::remove_dir_all(&icon_tmp_dir);
        if has_local_acp_snapshot(&output_path, &icon_output_dir) {
            eprintln!("[sync-acp] failed: {err}");
            eprintln!("[sync-acp] using existing local snapshot");
            return Ok(());
        }
        return Err(err);
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DimUpstreamManifest {
    pub repo: String,
    pub commit: String,
    pub version: String,
    pub synced_at: String,
    pub crates: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stripped_tests: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_fixtures: Vec<String>,
    #[serde(default)]
    pub patches: Vec<String>,
    #[serde(default)]
    pub sha256: BTreeMap<String, String>,
}

/// Computes deterministic sorted relative-path SHA-256 digests for all files under `native/dim/`
/// excluding `UPSTREAM.json` itself (and build/VCS artifacts `target/`, `.DS_Store`, `.git`).
pub fn compute_dim_tree_digests(dim_root: &Path) -> Result<BTreeMap<String, String>> {
    let mut digests = BTreeMap::new();
    if !dim_root.is_dir() {
        return Ok(digests);
    }

    for entry in WalkDir::new(dim_root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !matches!(name.as_ref(), "target" | ".DS_Store" | ".git")
        })
    {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(dim_root)?
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "UPSTREAM.json" {
            continue;
        }
        digests.insert(rel, sha256_file(entry.path())?);
    }
    Ok(digests)
}

fn list_dim_patches(dim_root: &Path) -> Result<Vec<String>> {
    let patches_dir = dim_root.join("patches");
    if !patches_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut patches = Vec::new();
    for entry in fs::read_dir(&patches_dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".patch") && entry.file_type()?.is_file() {
            patches.push(format!("patches/{name}"));
        }
    }
    patches.sort();
    Ok(patches)
}

pub fn verify_dim_upstream(dim_root: &Path) -> Result<DimUpstreamManifest> {
    let manifest_path = dim_root.join("UPSTREAM.json");
    let raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("missing {}", manifest_path.display()))?;
    let manifest: DimUpstreamManifest = serde_json::from_str(&raw)
        .with_context(|| format!("invalid JSON in {}", manifest_path.display()))?;

    if manifest.crates.is_empty() {
        bail!("UPSTREAM.json crates allowlist must not be empty");
    }

    let actual_digests = compute_dim_tree_digests(dim_root)?;
    let mut diffs = Vec::new();

    for (path, expected_hash) in &manifest.sha256 {
        match actual_digests.get(path) {
            None => diffs.push(format!("Missing vendored file: {path}")),
            Some(actual) if actual != expected_hash => {
                diffs.push(format!(
                    "Modified vendored file (unrecorded edit?): {path} (expected {expected_hash}, got {actual})"
                ));
            }
            Some(_) => {}
        }
    }
    for path in actual_digests.keys() {
        if !manifest.sha256.contains_key(path) {
            diffs.push(format!("Unexpected untracked file in native/dim: {path}"));
        }
    }

    let actual_patches = list_dim_patches(dim_root)?;
    let mut expected_patches = manifest.patches.clone();
    expected_patches.sort();
    if actual_patches != expected_patches {
        diffs.push(format!(
            "Patch list mismatch: UPSTREAM.json lists {:?}, directory contains {:?}",
            expected_patches, actual_patches
        ));
    }

    if !diffs.is_empty() {
        bail!(
            "native/dim integrity verification failed:\n{}",
            diffs
                .iter()
                .map(|d| format!("  - {d}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    Ok(manifest)
}

fn parse_workspace_version_from_cargo_toml(cargo_toml: &Path) -> Option<String> {
    let text = fs::read_to_string(cargo_toml).ok()?;
    let re = Regex::new(r#"(?m)^\s*version\s*=\s*"([^"]+)""#).unwrap();
    re.captures(&text).map(|c| c[1].to_string())
}

pub fn sync_dim(repo_root: &Path, rev: Option<&str>, check: bool) -> Result<()> {
    let dim_root = repo_root.join("native/dim");
    if check {
        let manifest = verify_dim_upstream(&dim_root)?;
        println!(
            "[sync-dim] Verified {} vendored file(s) across {} crate(s) at {} ({}).",
            manifest.sha256.len(),
            manifest.crates.len(),
            &manifest.commit[..manifest.commit.len().min(12)],
            manifest.version
        );
        return Ok(());
    }

    let rev = rev.ok_or_else(|| anyhow!("--rev <sha|tag> is required unless --check is set"))?;
    let manifest_path = dim_root.join("UPSTREAM.json");
    let raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("missing {}", manifest_path.display()))?;
    let existing: DimUpstreamManifest = serde_json::from_str(&raw)?;
    if existing.crates.is_empty() {
        bail!("UPSTREAM.json crates allowlist must not be empty");
    }

    let staging = tempfile::Builder::new()
        .prefix("deepchat-dim-sync-")
        .tempdir()?;
    let clone_dir = staging.path().join("upstream");
    fs::create_dir_all(&clone_dir)?;

    let env = BTreeMap::new();
    run_status("git", &["init", "-q"], &clone_dir, &env)?;
    run_status(
        "git",
        &["remote", "add", "origin", &existing.repo],
        &clone_dir,
        &env,
    )?;
    run_status(
        "git",
        &["fetch", "--depth", "1", "origin", rev],
        &clone_dir,
        &env,
    )?;
    run_status("git", &["checkout", "-q", "FETCH_HEAD"], &clone_dir, &env)?;
    let resolved_commit = read_command("git", &["rev-parse", "HEAD"], &clone_dir)?;

    let version = parse_workspace_version_from_cargo_toml(&clone_dir.join("Cargo.toml"))
        .unwrap_or_else(|| existing.version.clone());

    let crates_dest = dim_root.join("crates");
    if crates_dest.exists() {
        fs::remove_dir_all(&crates_dest)?;
    }
    fs::create_dir_all(&crates_dest)?;

    for crate_name in &existing.crates {
        let src = clone_dir.join("crates").join(crate_name);
        if !src.is_dir() {
            bail!(
                "Allowlisted crate `{crate_name}` not found in upstream {} at {resolved_commit}",
                existing.repo
            );
        }
        copy_dir_recursive(
            &src,
            &crates_dest.join(crate_name),
            &["target", ".DS_Store", ".git"],
        )?;
        if existing.stripped_tests.iter().any(|c| c == crate_name) {
            let tests_dir = crates_dest.join(crate_name).join("tests");
            if tests_dir.is_dir() {
                fs::remove_dir_all(&tests_dir)?;
            }
        }
    }

    for fixture_rel in &existing.extra_fixtures {
        let src = clone_dir.join(fixture_rel);
        if !src.is_file() {
            bail!(
                "Extra fixture `{fixture_rel}` not found in upstream {} at {resolved_commit}",
                existing.repo
            );
        }
        let dest = dim_root.join(fixture_rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&src, &dest)?;
    }

    for legal in ["LICENSE", "NOTICE"] {
        let src = clone_dir.join(legal);
        if src.is_file() {
            fs::copy(&src, dim_root.join(legal))?;
        }
    }

    let patches = list_dim_patches(&dim_root)?;
    for patch_rel in &patches {
        let patch_abs = dim_root.join(patch_rel);
        run_status(
            "git",
            &[
                "apply",
                "--directory=native/dim",
                &patch_abs.to_string_lossy(),
            ],
            repo_root,
            &env,
        )?;
    }

    let sha256 = compute_dim_tree_digests(&dim_root)?;
    let updated = DimUpstreamManifest {
        repo: existing.repo,
        commit: resolved_commit.clone(),
        version: version.clone(),
        synced_at: Utc::now().to_rfc3339(),
        crates: existing.crates,
        stripped_tests: existing.stripped_tests,
        extra_fixtures: existing.extra_fixtures,
        patches,
        sha256,
    };
    let mut rendered = serde_json::to_string_pretty(&updated)?;
    rendered.push('\n');
    atomic_write(&manifest_path, rendered.as_bytes())?;

    println!(
        "[sync-dim] Synced {} crate(s) ({} files) to {resolved_commit} ({version}).",
        updated.crates.len(),
        updated.sha256.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn corrects_aihubmix_limits_and_rerank_capabilities() {
        let input = json!({
            "providers": {
                "aihubmix": {
                    "id": "aihubmix",
                    "models": [
                        {
                            "id": "gpt-5.3-codex",
                            "limit": { "context": 400000, "output": 400000 },
                            "modalities": { "input": ["text", "image"] }
                        },
                        {
                            "id": "cohere-rerank-v4.0-fast",
                            "type": "rerank",
                            "limit": { "context": 8192, "output": 8192 },
                            "modalities": { "input": ["text", "image"] }
                        },
                        {
                            "id": "cohere-rerank-v4.0-pro",
                            "type": "rerank",
                            "limit": { "context": 8192, "output": 8192 },
                            "modalities": { "input": ["text", "image"] }
                        }
                    ]
                },
                "other": {
                    "id": "other",
                    "models": [
                        {
                            "id": "gpt-5.3-codex",
                            "limit": { "context": 400000, "output": 400000 }
                        }
                    ]
                }
            }
        });

        let sanitized = sanitize_aggregate_json(&input).unwrap();
        let aihub = sanitized["providers"]["aihubmix"]["models"]
            .as_array()
            .unwrap();
        assert_eq!(aihub[0]["limit"]["output"], 128000);
        assert_eq!(aihub[1]["limit"]["context"], 32768);
        assert_eq!(aihub[1]["modalities"]["input"], json!(["text"]));
        assert_eq!(aihub[2]["limit"]["context"], 32768);
        assert_eq!(
            sanitized["providers"]["other"]["models"][0]["limit"]["output"],
            400000
        );
    }

    #[test]
    fn preserves_media_types_omits_pricing_and_classifies_tts_ids() {
        let input = json!({
            "providers": {
                "openai": {
                    "id": "openai",
                    "models": [
                        { "id": "tts-1", "cost": { "input": 1, "output": 2 } },
                        { "id": "tts-1-hd-1106" },
                        { "id": "gpt-4o-mini-tts" },
                        { "id": "openai/tts-1-hd" },
                        { "id": "openai/tts-1", "type": "chat" },
                        { "id": "future-speech", "type": "tts", "default_tool_mode": "code" },
                        { "id": "future-video", "type": "video_generation", "default_tool_mode": "unsupported" }
                    ]
                }
            }
        });
        let sanitized = sanitize_aggregate_json(&input).unwrap();
        let models = sanitized["providers"]["openai"]["models"]
            .as_array()
            .unwrap();
        assert!(models[0].get("cost").is_none());
        assert_eq!(models[0]["type"], "tts");
        assert_eq!(models[1]["type"], "tts");
        assert_eq!(models[2]["type"], "tts");
        assert_eq!(models[3]["type"], "tts");
        assert_eq!(models[4]["type"], "chat");
        assert_eq!(models[5]["default_tool_mode"], "code");
        assert_eq!(models[6]["type"], "videoGeneration");
        assert!(models[6].get("default_tool_mode").is_none());
    }

    #[test]
    fn preserves_reasoning_budget_exclusivity_and_explicit_portraits() {
        for budget_kind in ["budget", "budget_tokens"] {
            let input = json!({
                "providers": {
                    "demo": {
                        "id": "demo",
                        "models": [
                            {
                                "id": "m0",
                                "reasoning_options": [
                                    { "type": "effort", "exclusive_with": [budget_kind] },
                                    { "type": budget_kind }
                                ],
                                "extra_capabilities": {
                                    "reasoning": { "mode": "effort", "effort_options": ["low"] }
                                }
                            },
                            {
                                "id": "m1",
                                "reasoning_options": [
                                    { "type": "effort" },
                                    { "type": budget_kind, "exclusive_with": ["effort"] }
                                ]
                            },
                            {
                                "id": "m2",
                                "reasoning_options": [
                                    { "type": "effort", "values": ["low", "invalid", 1, "low"] }
                                ]
                            },
                            {
                                "id": "m3",
                                "extra_capabilities": { "reasoning": { "mode": "level", "level_options": ["high"] } },
                                "reasoning_options": [
                                    { "type": "effort", "values": ["low"] }
                                ]
                            }
                        ]
                    }
                }
            });
            let sanitized = sanitize_aggregate_json(&input).unwrap();
            let models = sanitized["providers"]["demo"]["models"].as_array().unwrap();
            assert_eq!(
                models[0]["extra_capabilities"]["reasoning"]["budget_exclusive_with_effort"],
                true
            );
            assert_eq!(
                models[1]["extra_capabilities"]["reasoning"]["budget_exclusive_with_effort"],
                true
            );
            assert_eq!(
                models[2]["extra_capabilities"]["reasoning"]["effort_options"],
                json!(["low"])
            );
            assert!(
                models[3]["extra_capabilities"]["reasoning"]
                    .get("effort_options")
                    .is_none()
            );
        }
    }

    #[test]
    fn verifies_dim_upstream_manifest_and_detects_tampering() {
        let tmp = TempDir::new().unwrap();
        let dim_root = tmp.path().join("native/dim");
        fs::create_dir_all(dim_root.join("crates/dim-agent-types/src")).unwrap();
        fs::create_dir_all(dim_root.join("patches")).unwrap();
        fs::write(dim_root.join("LICENSE"), "MIT License\n").unwrap();
        fs::write(
            dim_root.join("crates/dim-agent-types/src/lib.rs"),
            "pub fn ok() {}\n",
        )
        .unwrap();

        let digests = compute_dim_tree_digests(&dim_root).unwrap();
        let manifest = DimUpstreamManifest {
            repo: "https://github.com/arcships/dim".into(),
            commit: "a2fd489757799c47a45984e0e28ba1e5d5bafa78".into(),
            version: "0.1.0-alpha.44".into(),
            synced_at: "2026-12-29T00:00:00Z".into(),
            crates: vec!["dim-agent-types".into()],
            stripped_tests: vec![],
            extra_fixtures: vec![],
            patches: vec![],
            sha256: digests,
        };
        fs::write(
            dim_root.join("UPSTREAM.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        verify_dim_upstream(&dim_root).unwrap();

        // Tamper with a vendored file
        fs::write(
            dim_root.join("crates/dim-agent-types/src/lib.rs"),
            "pub fn tampered() {}\n",
        )
        .unwrap();
        let err = verify_dim_upstream(&dim_root).unwrap_err().to_string();
        assert!(err.contains("Modified vendored file"), "{err}");
    }

    fn collect_json_packages(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Array(items) => {
                for item in items {
                    collect_json_packages(item, out);
                }
            }
            Value::Object(map) => {
                for (key, child) in map {
                    if key == "package"
                        && let Some(pkg) = child.as_str()
                    {
                        out.push(pkg.to_string());
                    }
                    collect_json_packages(child, out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn validates_bundled_acp_registry_and_icons() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let registry_path = repo_root.join("resources/acp-registry/registry.json");
        let icon_dir = repo_root.join("resources/acp-registry/icons");

        let raw = fs::read_to_string(&registry_path).expect("read bundled registry.json");
        let manifest: Value = serde_json::from_str(&raw).expect("parse bundled registry.json");
        let agents = manifest
            .get("agents")
            .and_then(|v| v.as_array())
            .expect("registry.json must contain an agents array");
        assert!(!agents.is_empty(), "bundled ACP registry must not be empty");

        let mut packages = Vec::new();
        collect_json_packages(&manifest, &mut packages);
        assert!(
            !agents
                .iter()
                .any(|a| a.get("id").and_then(|v| v.as_str()) == Some("agoragentic-acp")),
            "withdrawn agoragentic-acp launcher must not appear in bundled registry"
        );
        assert!(
            !packages.iter().any(|p| p.starts_with("agoragentic-mcp@")),
            "withdrawn agoragentic-mcp install package must not appear in bundled registry"
        );
        assert!(
            !icon_dir.join("agoragentic-acp.svg").exists(),
            "withdrawn agoragentic-acp.svg icon must not exist"
        );

        assert!(
            has_local_acp_snapshot(&registry_path, &icon_dir),
            "every cacheable ACP SVG icon referenced by registry.json must exist under resources/acp-registry/icons/"
        );
    }
}
