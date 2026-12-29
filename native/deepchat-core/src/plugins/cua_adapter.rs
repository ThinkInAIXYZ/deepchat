//! Computer Use (CUA / Freefall) MCP contract validation, argument normalization,
//! snapshot/element-token projection, action evidence normalization, and degraded
//! reason code handling.
//!
//! Applies to DeepChat's computer-use plugin MCP servers (`cua-driver` and `freefall`)
//! so the model receives bounded, validated structured handles and never treats
//! unverified or malformed action/verification output as confirmed success.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub const CUA_PLUGIN_ID: &str = "com.deepchat.plugins.cua";
pub const FREEFALL_PLUGIN_ID: &str = "com.deepchat.plugins.freefall";

const CUA_SNAPSHOT_TARGET_TOOLS: &[&str] = &[
    "click",
    "double_click",
    "right_click",
    "type_text",
    "press_key",
    "set_value",
    "scroll",
];

const CUA_ACTION_RESULT_TOOLS: &[&str] = &[
    "click",
    "double_click",
    "right_click",
    "scroll",
    "drag",
    "mouse_drag",
    "parallel_mouse_drag",
    "move_cursor",
    "mouse_button_down",
    "mouse_button_up",
    "type_text",
    "press_key",
    "hotkey",
    "set_value",
    "set_window_frame",
    "invoke_menu",
    "browser_click",
    "browser_pointer",
    "browser_type",
];

const CUA_ACTION_EFFECTS: &[&str] = &[
    "confirmed",
    "partial",
    "unverifiable",
    "suspected_noop",
    "refused",
];

const CUA_ACTION_ROUTES: &[&str] = &[
    "accessibility",
    "synthetic_events",
    "global_input",
    "system_api",
    "dom",
    "trusted_input",
];

const CUA_ACTION_DELIVERY_MODES: &[&str] =
    &["background", "foreground", "not_applicable", "unknown"];

const CUA_ACTION_EVIDENCE_KINDS: &[&str] = &["value_readback", "window_change"];

const CUA_ACTION_ESCALATION_TARGETS: &[&str] = &["pixel", "foreground", "page", "session"];

const CUA_ACTION_ESCALATION_REASONS: &[&str] = &[
    "route_unavailable",
    "delivery_failed",
    "effect_unconfirmed",
    "suspected_noop",
    "permission_required",
];

const CUA_VERIFICATION_STATUSES: &[&str] = &["satisfied", "unsatisfied", "unknown"];

const CUA_VERIFICATION_UNKNOWN_REASONS: &[&str] = &[
    "invalid_predicate",
    "unsupported_predicate",
    "untrusted_source",
    "multi_match",
    "target_missing",
    "observation_unavailable",
    "stability_unproven",
];

const CUA_WINDOW_ESCALATION_TARGETS: &[&str] = &["px", "foreground"];

const CUA_MAX_PROJECTED_ELEMENT_TOKENS: usize = 256;
const CUA_MAX_PROJECTED_ELEMENT_TOKEN_CHARS: usize = 256;
const CUA_MAX_ACTION_EVIDENCE_ITEMS: usize = 16;
const CUA_MAX_VERIFICATION_PREDICATES: usize = 8;
const CUA_MAX_OBSERVED_JSON_CHARS: usize = 2000;
const MAX_SAFE_INTEGER: u64 = (1u64 << 53) - 1;
const UINT32_MAX: u64 = u32::MAX as u64;

pub const CUA_INVALID_ACTION_RESULT_PROJECTION: &str = concat!(
    "## CUA contract validation\n",
    "result=\"invalid_action_result\"\n",
    "Do not infer action success; inspect fresh state or report the runtime contract failure."
);

pub const CUA_INVALID_VERIFICATION_RESULT_PROJECTION: &str = concat!(
    "## CUA contract validation\n",
    "result=\"invalid_verify_state_result\"\n",
    "Do not treat the requested postcondition as verified; inspect fresh state or report the runtime contract failure."
);

/// Closed vocabulary of degraded window-observation reason codes emitted by CUA runtimes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CuaDegradedReasonCode {
    AxTreeEmpty,
    AxWindowUnresolved,
    MsaaFallbackPartial,
    X11PropertyFallbackPartial,
    AtspiTreeEmpty,
}

impl CuaDegradedReasonCode {
    pub const ALL: &'static [Self] = &[
        Self::AxTreeEmpty,
        Self::AxWindowUnresolved,
        Self::MsaaFallbackPartial,
        Self::X11PropertyFallbackPartial,
        Self::AtspiTreeEmpty,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AxTreeEmpty => "ax_tree_empty",
            Self::AxWindowUnresolved => "ax_window_unresolved",
            Self::MsaaFallbackPartial => "msaa_fallback_partial",
            Self::X11PropertyFallbackPartial => "x11_property_fallback_partial",
            Self::AtspiTreeEmpty => "atspi_tree_empty",
        }
    }

    /// Parses either an exact reason code (`"ax_tree_empty"`) or a prefixed diagnostic
    /// (`"ax_tree_empty: accessibility tree returned 0 nodes"`).
    pub fn parse_from_str(raw: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|code| {
            let s = code.as_str();
            raw == s
                || raw
                    .strip_prefix(s)
                    .is_some_and(|rest| rest.starts_with(':'))
        })
    }
}

/// Validated Computer Use MCP tool catalog entry (matches `computer-use-tool-catalog-contract.mjs`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComputerUseToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
}

impl ComputerUseToolSpec {
    /// Converts this validated entry into the standard MCP tool JSON shape expected by `McpService`.
    pub fn to_mcp_tool_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
            "annotations": {
                "readOnlyHint": self.read_only,
                "destructiveHint": self.destructive,
                "idempotentHint": self.idempotent,
            }
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComputerUseToolCatalog {
    pub version: String,
    pub tools: Vec<ComputerUseToolSpec>,
}

pub fn is_computer_use_plugin_id(plugin_id: &str) -> bool {
    matches!(plugin_id, CUA_PLUGIN_ID | FREEFALL_PLUGIN_ID)
}

pub fn is_computer_use_server(plugin_id: Option<&str>, server_id: &str) -> bool {
    plugin_id.is_some_and(is_computer_use_plugin_id)
        || matches!(server_id, "cua-driver" | "freefall")
}

pub fn is_snapshot_target_tool(tool_name: &str) -> bool {
    CUA_SNAPSHOT_TARGET_TOOLS.contains(&tool_name)
}

pub fn is_action_result_tool(tool_name: &str) -> bool {
    CUA_ACTION_RESULT_TOOLS.contains(&tool_name)
}

fn read_non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

fn read_closed_str<'a>(value: Option<&'a Value>, allowed: &[&str]) -> Option<&'a str> {
    value
        .and_then(Value::as_str)
        .filter(|s| allowed.contains(s))
}

fn read_non_negative_safe_int(value: Option<&Value>, maximum: u64) -> Option<u64> {
    let val = value?;
    if let Some(u) = val.as_u64() {
        return (u <= maximum).then_some(u);
    }
    if let Some(i) = val.as_i64() {
        if i >= 0 && (i as u64) <= maximum {
            return Some(i as u64);
        }
        return None;
    }
    if let Some(f) = val.as_f64()
        && f.is_finite()
        && f >= 0.0
        && f.fract() == 0.0
        && f <= (maximum as f64)
    {
        let u = f as u64;
        if u <= maximum && (u as f64) == f {
            return Some(u);
        }
    }
    None
}

fn is_valid_tool_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn is_valid_refusal_code(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

pub fn is_valid_snapshot_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 9
        && bytes[0] == b's'
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

pub fn is_valid_element_token(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 11 || bytes[9] != b':' {
        return false;
    }
    is_valid_snapshot_id(&s[..9]) && bytes[10..].iter().all(|b| b.is_ascii_digit())
}

fn quote_json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

/// Parses and validates a Computer Use MCP `tool-catalog.json` document against
/// the strict schema contract from `scripts/computer-use-tool-catalog-contract.mjs`.
pub fn parse_computer_use_tool_catalog(
    input: &Value,
    source: &str,
) -> Result<ComputerUseToolCatalog, String> {
    let fail =
        |detail: &str| format!("Invalid Computer Use MCP tool catalog \"{source}\": {detail}");
    let root = input
        .as_object()
        .ok_or_else(|| fail("root must be an object"))?;
    let version = root
        .get("version")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| fail("version must be a non-empty string"))?
        .to_string();
    let raw_tools = root
        .get("tools")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| fail("tools must be a non-empty array"))?;

    let mut names = HashSet::with_capacity(raw_tools.len());
    let mut tools = Vec::with_capacity(raw_tools.len());

    for (index, raw_tool) in raw_tools.iter().enumerate() {
        let location = format!("tools[{index}]");
        let obj = raw_tool
            .as_object()
            .ok_or_else(|| fail(&format!("{location} must be an object")))?;
        let raw_name = obj.get("name").and_then(Value::as_str).unwrap_or("");
        let trimmed_name = raw_name.trim();
        if trimmed_name.is_empty() || trimmed_name != raw_name || !is_valid_tool_name(trimmed_name)
        {
            return Err(fail(&format!(
                "{location}.name must match /^[a-zA-Z0-9_-]+$/"
            )));
        }
        if !names.insert(trimmed_name.to_string()) {
            return Err(fail(&format!("duplicate tool name: {trimmed_name}")));
        }
        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                fail(&format!(
                    "{location}.description must be a non-empty string"
                ))
            })?
            .to_string();

        let schema = obj
            .get("input_schema")
            .or_else(|| obj.get("inputSchema"))
            .and_then(Value::as_object)
            .ok_or_else(|| fail(&format!("{location}.input_schema must be an object")))?;
        if schema.get("type").and_then(Value::as_str) != Some("object")
            || !schema.get("properties").is_some_and(Value::is_object)
        {
            return Err(fail(&format!(
                "{location}.input_schema must declare type \"object\" and object properties"
            )));
        }
        if let Some(required) = schema.get("required") {
            let arr = required.as_array().ok_or_else(|| {
                fail(&format!(
                    "{location}.input_schema.required must contain unique strings"
                ))
            })?;
            let mut seen_req = HashSet::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str().ok_or_else(|| {
                    fail(&format!(
                        "{location}.input_schema.required must contain unique strings"
                    ))
                })?;
                if !seen_req.insert(s) {
                    return Err(fail(&format!(
                        "{location}.input_schema.required must contain unique strings"
                    )));
                }
            }
        }

        let read_only = obj
            .get("read_only")
            .and_then(Value::as_bool)
            .ok_or_else(|| fail(&format!("{location}.read_only must be a boolean")))?;
        let destructive = obj
            .get("destructive")
            .and_then(Value::as_bool)
            .ok_or_else(|| fail(&format!("{location}.destructive must be a boolean")))?;
        let idempotent = obj
            .get("idempotent")
            .and_then(Value::as_bool)
            .ok_or_else(|| fail(&format!("{location}.idempotent must be a boolean")))?;

        tools.push(ComputerUseToolSpec {
            name: trimmed_name.to_string(),
            description,
            input_schema: Value::Object(schema.clone()),
            read_only,
            destructive,
            idempotent,
        });
    }

    Ok(ComputerUseToolCatalog { version, tools })
}

/// Drops empty/whitespace-only `element_token` arguments on snapshot-targeted CUA tools so
/// models passing `element_token: ""` alongside `element_index + snapshot_id` don't confuse
/// the helper runtime.
pub fn normalize_cua_tool_arguments(tool_name: &str, args: &Value) -> Value {
    if !is_snapshot_target_tool(tool_name) {
        return args.clone();
    }
    let Some(map) = args.as_object() else {
        return args.clone();
    };
    let should_strip = map
        .get("element_token")
        .and_then(Value::as_str)
        .is_some_and(|s| s.trim().is_empty());
    if !should_strip {
        return args.clone();
    }
    let mut normalized = map.clone();
    normalized.remove("element_token");
    Value::Object(normalized)
}

/// Validates that any snapshot-targeted CUA tool call providing `element_index` also supplies
/// either a non-empty `element_token` or a non-empty `snapshot_id`.
pub fn validate_cua_snapshot_target_arguments(tool_name: &str, args: &Value) -> Result<(), String> {
    if !is_snapshot_target_tool(tool_name) {
        return Ok(());
    }
    let Some(map) = args.as_object() else {
        return Ok(());
    };
    if !map.contains_key("element_index") {
        return Ok(());
    }
    if read_non_empty_str(map.get("element_token")).is_some()
        || read_non_empty_str(map.get("snapshot_id")).is_some()
    {
        return Ok(());
    }
    Err(format!(
        "snapshot_id_required: {tool_name} cannot use a bare element_index; pass element_token or element_index with snapshot_id from the same latest get_window_state result"
    ))
}

/// Normalizes and validates CUA tool arguments before dispatching to `cua-driver` or `freefall`.
pub fn prepare_cua_tool_arguments(tool_name: &str, args: &Value) -> Result<Value, String> {
    let normalized = normalize_cua_tool_arguments(tool_name, args);
    validate_cua_snapshot_target_arguments(tool_name, &normalized)?;
    Ok(normalized)
}

/// Extracts a known closed-vocabulary degraded reason code from a `degraded_reason` field.
pub fn read_degraded_reason_code(value: &Value) -> Option<CuaDegradedReasonCode> {
    value
        .as_str()
        .and_then(CuaDegradedReasonCode::parse_from_str)
}

/// Validates and normalizes `structuredContent.evidence` into sorted, deduplicated evidence kinds
/// paired with the raw item count (up to `CUA_MAX_ACTION_EVIDENCE_ITEMS`).
pub fn normalize_action_evidence(evidence: &Value) -> Option<(Vec<String>, usize)> {
    let arr = evidence.as_array()?;
    if arr.len() > CUA_MAX_ACTION_EVIDENCE_ITEMS {
        return None;
    }
    let mut kinds = BTreeSet::new();
    for item in arr {
        let obj = item.as_object()?;
        let kind = read_closed_str(obj.get("kind"), CUA_ACTION_EVIDENCE_KINDS)?;
        kinds.insert(kind.to_string());
    }
    Some((kinds.into_iter().collect(), arr.len()))
}

/// Projects validated `snapshot_id`, `element_index -> element_token` handles, degraded state,
/// degraded reason codes, and window escalation recommendations from `get_window_state`.
pub fn build_cua_window_state_projection(
    tool_name: &str,
    structured_content: &Value,
) -> Option<String> {
    if tool_name != "get_window_state" {
        return None;
    }
    let obj = structured_content.as_object()?;

    let snapshot_id =
        read_non_empty_str(obj.get("snapshot_id")).filter(|s| is_valid_snapshot_id(s));

    let mut token_by_index: BTreeMap<u64, String> = BTreeMap::new();
    let mut token_projection_truncated = false;

    if let Some(elements) = obj.get("elements").and_then(Value::as_array) {
        for element in elements {
            let Some(el) = element.as_object() else {
                continue;
            };
            let index = read_non_negative_safe_int(el.get("element_index"), MAX_SAFE_INTEGER);
            let token = read_non_empty_str(el.get("element_token"));
            if let (Some(idx), Some(tok)) = (index, token) {
                if token_by_index.contains_key(&idx) {
                    continue;
                }
                let expected = snapshot_id.map(|sid| format!("{sid}:{idx}"));
                if snapshot_id.is_none()
                    || tok.encode_utf16().count() > CUA_MAX_PROJECTED_ELEMENT_TOKEN_CHARS
                    || !is_valid_element_token(tok)
                    || expected.as_deref() != Some(tok)
                {
                    token_projection_truncated = true;
                    continue;
                }
                if token_by_index.len() >= CUA_MAX_PROJECTED_ELEMENT_TOKENS {
                    token_projection_truncated = true;
                    break;
                }
                token_by_index.insert(idx, tok.to_string());
            }
        }
    }

    let degraded = obj.get("degraded").and_then(Value::as_bool) == Some(true);
    let degraded_reason_code = obj
        .get("degraded_reason")
        .and_then(read_degraded_reason_code);
    let escalation_recommendation = obj
        .get("escalation")
        .and_then(Value::as_object)
        .and_then(|esc| read_closed_str(esc.get("recommended"), CUA_WINDOW_ESCALATION_TARGETS));

    if snapshot_id.is_none()
        && token_by_index.is_empty()
        && !degraded
        && degraded_reason_code.is_none()
        && escalation_recommendation.is_none()
    {
        return None;
    }

    let mut lines = vec![
        "## CUA structured handles".to_string(),
        "Use only handles from this latest snapshot: prefer a non-empty element_token, or pass both its element_index and this snapshot_id.".to_string(),
    ];
    if let Some(sid) = snapshot_id {
        lines.push(format!("snapshot_id={}", quote_json_str(sid)));
    }
    if !token_by_index.is_empty() {
        lines.push("element_tokens (element_index=element_token):".to_string());
        for (idx, tok) in &token_by_index {
            lines.push(format!("{idx}={}", quote_json_str(tok)));
        }
    }
    if token_projection_truncated && (snapshot_id.is_some() || !token_by_index.is_empty()) {
        lines.push("element_tokens.truncated=true".to_string());
        if snapshot_id.is_some() {
            lines.push(
                "For an unlisted element, pass its element_index with this snapshot_id."
                    .to_string(),
            );
        }
    }
    if degraded {
        lines.push("degraded=true".to_string());
    }
    if let Some(code) = degraded_reason_code {
        lines.push(format!(
            "degraded_reason.code={}",
            quote_json_str(code.as_str())
        ));
    }
    if let Some(rec) = escalation_recommendation {
        lines.push(format!("escalation.recommended={}", quote_json_str(rec)));
    }
    Some(lines.join("\n"))
}

/// Projects validated action effect, route, delivery mode/count, normalized evidence kinds,
/// and escalation guidance for CUA action tools.
pub fn build_cua_action_result_projection(
    tool_name: &str,
    structured_content: &Value,
) -> Option<String> {
    if !is_action_result_tool(tool_name) {
        return None;
    }
    let obj = structured_content.as_object()?;

    let effect = read_closed_str(obj.get("effect"), CUA_ACTION_EFFECTS)?;
    let route = read_closed_str(obj.get("route"), CUA_ACTION_ROUTES)?;

    let mut lines = vec![
        "## CUA action result".to_string(),
        format!("effect={}", quote_json_str(effect)),
        format!("route={}", quote_json_str(route)),
    ];

    let mut delivered_count: Option<u64> = None;
    let has_delivery = match obj.get("delivery") {
        None | Some(Value::Null) => false,
        Some(delivery_val) => {
            let delivery = delivery_val.as_object()?;
            let mode = read_closed_str(delivery.get("mode"), CUA_ACTION_DELIVERY_MODES)?;
            lines.push(format!("delivery.mode={}", quote_json_str(mode)));
            if let Some(dc_val) = delivery.get("delivered_count") {
                let dc = read_non_negative_safe_int(Some(dc_val), UINT32_MAX)?;
                delivered_count = Some(dc);
                lines.push(format!("delivery.delivered_count={dc}"));
            }
            true
        }
    };

    let mut evidence_count: Option<usize> = None;
    let has_evidence = match obj.get("evidence") {
        None | Some(Value::Null) => false,
        Some(evidence_val) => {
            let (kinds, count) = normalize_action_evidence(evidence_val)?;
            evidence_count = Some(count);
            let encoded = serde_json::to_string(&kinds).unwrap_or_else(|_| "[]".into());
            lines.push(format!("evidence={encoded}"));
            true
        }
    };

    if (effect == "confirmed" && evidence_count.unwrap_or(0) < 1)
        || (effect == "partial" && delivered_count.is_none())
        || (effect == "refused" && (has_delivery || has_evidence))
    {
        return None;
    }

    match obj.get("escalation") {
        None | Some(Value::Null) => {}
        Some(esc_val) => {
            let esc = esc_val.as_object()?;
            let target = read_closed_str(esc.get("target"), CUA_ACTION_ESCALATION_TARGETS)?;
            let reason = read_closed_str(esc.get("reason"), CUA_ACTION_ESCALATION_REASONS)?;
            lines.push(format!("escalation.target={}", quote_json_str(target)));
            lines.push(format!("escalation.reason={}", quote_json_str(reason)));
        }
    }

    lines
        .push("Action delivery is not task completion; verify the requested postcondition.".into());
    Some(lines.join("\n"))
}

/// Projects validated `verify_state` postcondition verdicts and per-predicate statuses.
pub fn build_cua_verify_state_projection(
    tool_name: &str,
    structured_content: &Value,
) -> Option<String> {
    if tool_name != "verify_state" {
        return None;
    }
    let obj = structured_content.as_object()?;

    let status = read_closed_str(obj.get("status"), CUA_VERIFICATION_STATUSES)?;
    let stable = obj.get("stable").and_then(Value::as_bool)?;
    let elapsed_ms = read_non_negative_safe_int(obj.get("elapsed_ms"), MAX_SAFE_INTEGER)?;
    let samples = read_non_negative_safe_int(obj.get("samples"), MAX_SAFE_INTEGER)?;
    let predicates = obj.get("predicates").and_then(Value::as_array)?;
    if predicates.is_empty() || predicates.len() > CUA_MAX_VERIFICATION_PREDICATES {
        return None;
    }

    let mut predicate_lines = Vec::new();
    for (position, raw_pred) in predicates.iter().enumerate() {
        let pred = raw_pred.as_object()?;
        let index = read_non_negative_safe_int(pred.get("index"), MAX_SAFE_INTEGER)?;
        let pred_status = read_closed_str(pred.get("status"), CUA_VERIFICATION_STATUSES)?;
        let unknown_reason_val = pred.get("unknown_reason")?;
        if index != position as u64 {
            return None;
        }
        predicate_lines.push(format!("{index}.status={}", quote_json_str(pred_status)));
        if !unknown_reason_val.is_null() {
            let unknown_reason =
                read_closed_str(Some(unknown_reason_val), CUA_VERIFICATION_UNKNOWN_REASONS)?;
            predicate_lines.push(format!(
                "{index}.unknown_reason={}",
                quote_json_str(unknown_reason)
            ));
        }
        let observed_json_val = pred.get("observed_json")?;
        if !observed_json_val.is_null() {
            let observed = observed_json_val.as_str()?;
            if observed.encode_utf16().count() > CUA_MAX_OBSERVED_JSON_CHARS {
                return None;
            }
        }
    }

    let mut lines = vec![
        "## CUA verification result".to_string(),
        format!("status={}", quote_json_str(status)),
        format!("stable={stable}"),
        format!("elapsed_ms={elapsed_ms}"),
        format!("samples={samples}"),
        "Only status=\"satisfied\" with stable=true is success; status=\"unknown\" is not success."
            .to_string(),
    ];
    if !predicate_lines.is_empty() {
        lines.push("predicates:".to_string());
        lines.extend(predicate_lines);
    }
    Some(lines.join("\n"))
}

/// Projects validated `structuredContent.refusal.code` blocks (even on `isError: true`).
pub fn build_cua_refusal_projection(structured_content: &Value) -> Option<String> {
    let refusal = structured_content
        .as_object()?
        .get("refusal")?
        .as_object()?;
    let code = refusal.get("code").and_then(Value::as_str)?;
    if !is_valid_refusal_code(code) {
        return None;
    }
    Some(format!(
        "## CUA structured refusal\nrefusal.code={}",
        quote_json_str(code)
    ))
}

/// Projects validated browser chrome coverage recovery guidance from `get_window_state`.
pub fn build_cua_browser_chrome_coverage_projection(
    tool_name: &str,
    structured_content: &Value,
) -> Option<String> {
    if tool_name != "get_window_state" {
        return None;
    }
    let capture_coverage = structured_content
        .as_object()?
        .get("capture_coverage")?
        .as_object()?;
    let browser_chrome = capture_coverage.get("browser_chrome")?.as_object()?;
    let recovery = capture_coverage.get("recovery")?.as_object()?;
    let escalate = recovery.get("escalate")?.as_object()?;

    if browser_chrome.get("status").and_then(Value::as_str)
        != Some("not_observable_in_window_scope")
        || recovery.get("when").and_then(Value::as_str)
            != Some("verified_window_action_ineffective")
        || escalate.get("tool").and_then(Value::as_str) != Some("escalate_session")
        || escalate.get("reason").and_then(Value::as_str) != Some("foreground_ineffective")
        || recovery.get("inspect").and_then(Value::as_str) != Some("get_desktop_state")
        || recovery.get("act_scope").and_then(Value::as_str) != Some("desktop")
        || recovery.get("verify").and_then(Value::as_str) != Some("get_desktop_state")
    {
        return None;
    }

    Some(
        [
            "## CUA browser chrome coverage",
            "browser_chrome.status=\"not_observable_in_window_scope\"",
            "recovery.when=\"verified_window_action_ineffective\"",
            "recovery.escalate.tool=\"escalate_session\"",
            "recovery.escalate.reason=\"foreground_ineffective\"",
            "recovery.inspect=\"get_desktop_state\"",
            "recovery.act_scope=\"desktop\"",
            "recovery.verify=\"get_desktop_state\"",
        ]
        .join("\n"),
    )
}

/// Collects all applicable CUA structured contract projection blocks for a tool response.
pub fn collect_cua_result_projections(
    tool_name: &str,
    structured_content: &Value,
    is_error: bool,
) -> Vec<String> {
    let mut projections = Vec::new();
    if !is_error {
        if let Some(p) = build_cua_window_state_projection(tool_name, structured_content) {
            projections.push(p);
        }
        if let Some(p) = build_cua_browser_chrome_coverage_projection(tool_name, structured_content)
        {
            projections.push(p);
        }
        if let Some(p) = build_cua_action_result_projection(tool_name, structured_content) {
            projections.push(p);
        } else if is_action_result_tool(tool_name) {
            projections.push(CUA_INVALID_ACTION_RESULT_PROJECTION.to_string());
        }
        if let Some(p) = build_cua_verify_state_projection(tool_name, structured_content) {
            projections.push(p);
        } else if tool_name == "verify_state" {
            projections.push(CUA_INVALID_VERIFICATION_RESULT_PROJECTION.to_string());
        }
    }
    if let Some(p) = build_cua_refusal_projection(structured_content) {
        projections.push(p);
    }
    projections
}

/// Appends validated CUA structured projections onto an MCP `tools/call` JSON response payload.
pub fn apply_cua_result_projections(tool_name: &str, mut raw_result: Value) -> Value {
    let structured_content = raw_result
        .get("structuredContent")
        .cloned()
        .unwrap_or(Value::Null);
    let is_error = raw_result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let projections = collect_cua_result_projections(tool_name, &structured_content, is_error);
    if projections.is_empty() {
        return raw_result;
    }

    if let Some(obj) = raw_result.as_object_mut() {
        append_projections_to_result_map(obj, &projections);
    }
    raw_result
}

fn append_projections_to_result_map(obj: &mut Map<String, Value>, projections: &[String]) {
    match obj.get_mut("content") {
        Some(Value::Array(items)) => {
            for p in projections {
                items.push(json!({ "type": "text", "text": p }));
            }
        }
        Some(Value::String(s)) => {
            for p in projections {
                if !s.is_empty() {
                    s.push_str("\n\n");
                }
                s.push_str(p);
            }
        }
        _ => {
            let items: Vec<Value> = projections
                .iter()
                .map(|p| json!({ "type": "text", "text": p }))
                .collect();
            obj.insert("content".into(), Value::Array(items));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_blank_element_token_and_enforces_snapshot_id_contract() {
        let normalized = normalize_cua_tool_arguments(
            "click",
            &json!({ "element_index": 3, "element_token": "   ", "snapshot_id": "s1234abcd" }),
        );
        assert!(normalized.get("element_token").is_none());
        assert!(validate_cua_snapshot_target_arguments("click", &normalized).is_ok());

        // Bare element_index without snapshot_id or element_token must fail fast
        let err = prepare_cua_tool_arguments(
            "click",
            &json!({ "element_index": 3, "element_token": " " }),
        )
        .unwrap_err();
        assert!(err.starts_with("snapshot_id_required:"));
        assert!(err.contains("click"));

        // Non-snapshot tools ignore element_index
        assert!(prepare_cua_tool_arguments("list_windows", &json!({ "element_index": 0 })).is_ok());

        // Valid element_token alone passes
        assert!(
            prepare_cua_tool_arguments(
                "type_text",
                &json!({ "element_index": 2, "element_token": "s0123abcd:2", "text": "hi" })
            )
            .is_ok()
        );
    }

    #[test]
    fn projects_window_state_handles_degraded_codes_and_truncation() {
        let structured = json!({
            "snapshot_id": "s00ff1234",
            "elements": [
                { "element_index": 5, "element_token": "s00ff1234:5" },
                { "element_index": 1, "element_token": "s00ff1234:1" },
                // Mismatched snapshot token must be skipped and mark truncated=true
                { "element_index": 2, "element_token": "s99999999:2" },
                // Duplicate index keeps first
                { "element_index": 1, "element_token": "s00ff1234:99" }
            ],
            "degraded": true,
            "degraded_reason": "ax_tree_empty: accessibility tree returned zero nodes",
            "escalation": { "recommended": "px" }
        });

        let proj = build_cua_window_state_projection("get_window_state", &structured)
            .expect("projection must be generated");
        assert!(proj.contains("snapshot_id=\"s00ff1234\""));
        assert!(proj.contains("1=\"s00ff1234:1\"\n5=\"s00ff1234:5\""));
        assert!(!proj.contains("s99999999:2"));
        assert!(proj.contains("element_tokens.truncated=true"));
        assert!(proj.contains("degraded=true"));
        assert!(proj.contains("degraded_reason.code=\"ax_tree_empty\""));
        assert!(proj.contains("escalation.recommended=\"px\""));
    }

    #[test]
    fn parses_all_degraded_reason_codes_and_rejects_unknown_codes() {
        for (raw, expected) in [
            ("ax_tree_empty", Some(CuaDegradedReasonCode::AxTreeEmpty)),
            (
                "ax_window_unresolved: pid 42",
                Some(CuaDegradedReasonCode::AxWindowUnresolved),
            ),
            (
                "msaa_fallback_partial",
                Some(CuaDegradedReasonCode::MsaaFallbackPartial),
            ),
            (
                "x11_property_fallback_partial: wm_name",
                Some(CuaDegradedReasonCode::X11PropertyFallbackPartial),
            ),
            (
                "atspi_tree_empty: no accessible root",
                Some(CuaDegradedReasonCode::AtspiTreeEmpty),
            ),
            ("ax_tree_empty_extra", None),
            ("unknown_code", None),
        ] {
            assert_eq!(CuaDegradedReasonCode::parse_from_str(raw), expected);
        }
    }

    #[test]
    fn validates_action_results_evidence_invariants_and_invalid_fallback() {
        // Confirmed action with unsorted duplicate evidence kinds normalizes cleanly
        let ok_res = apply_cua_result_projections(
            "click",
            json!({
                "content": [{ "type": "text", "text": "clicked" }],
                "structuredContent": {
                    "effect": "confirmed",
                    "route": "accessibility",
                    "delivery": { "mode": "background", "delivered_count": 1 },
                    "evidence": [
                        { "kind": "window_change" },
                        { "kind": "value_readback" },
                        { "kind": "window_change" }
                    ],
                    "escalation": { "target": "foreground", "reason": "effect_unconfirmed" }
                },
                "isError": false
            }),
        );
        let text = ok_res["content"][1]["text"].as_str().unwrap();
        assert!(text.contains("## CUA action result"));
        assert!(text.contains("effect=\"confirmed\""));
        assert!(text.contains("evidence=[\"value_readback\",\"window_change\"]"));
        assert!(text.contains("delivery.delivered_count=1"));
        assert!(text.contains("escalation.target=\"foreground\""));

        // Confirmed action WITHOUT evidence violates contract -> invalid_action_result
        let bad_confirmed = apply_cua_result_projections(
            "click",
            json!({
                "content": [{ "type": "text", "text": "claimed ok" }],
                "structuredContent": {
                    "effect": "confirmed",
                    "route": "accessibility",
                    "evidence": []
                },
                "isError": false
            }),
        );
        assert_eq!(
            bad_confirmed["content"][1]["text"],
            CUA_INVALID_ACTION_RESULT_PROJECTION
        );

        // Refused action with delivery violates contract -> invalid_action_result,
        // while structured refusal still projects!
        let bad_refused = apply_cua_result_projections(
            "type_text",
            json!({
                "content": [{ "type": "text", "text": "refused" }],
                "structuredContent": {
                    "effect": "refused",
                    "route": "synthetic_events",
                    "delivery": { "mode": "background" },
                    "refusal": { "code": "permission_denied" }
                },
                "isError": false
            }),
        );
        assert_eq!(
            bad_refused["content"][1]["text"],
            CUA_INVALID_ACTION_RESULT_PROJECTION
        );
        assert!(
            bad_refused["content"][2]["text"]
                .as_str()
                .unwrap()
                .contains("refusal.code=\"permission_denied\"")
        );

        // Freefall unverifiable action result passes cleanly
        let freefall_ok = apply_cua_result_projections(
            "click",
            json!({
                "content": [{ "type": "text", "text": "{}" }],
                "structuredContent": {
                    "effect": "unverifiable",
                    "route": "synthetic_events",
                    "delivery": { "status": "posted", "mode": "background", "delivered_count": 1 }
                },
                "isError": false
            }),
        );
        let ff_text = freefall_ok["content"][1]["text"].as_str().unwrap();
        assert!(ff_text.contains("effect=\"unverifiable\""));
        assert!(ff_text.contains("route=\"synthetic_events\""));
    }

    #[test]
    fn validates_verify_state_and_browser_chrome_coverage_and_catalog_contract() {
        let verified = apply_cua_result_projections(
            "verify_state",
            json!({
                "content": [{ "type": "text", "text": "done" }],
                "structuredContent": {
                    "status": "unknown",
                    "stable": false,
                    "elapsed_ms": 250,
                    "samples": 3,
                    "predicates": [
                        {
                            "index": 0,
                            "status": "unknown",
                            "unknown_reason": "stability_unproven",
                            "observed_json": "{}"
                        }
                    ]
                }
            }),
        );
        let vtext = verified["content"][1]["text"].as_str().unwrap();
        assert!(vtext.contains("## CUA verification result"));
        assert!(vtext.contains("0.unknown_reason=\"stability_unproven\""));

        // Invalid verify_state (empty predicates) -> invalid_verify_state_result
        let bad_verify = apply_cua_result_projections(
            "verify_state",
            json!({
                "content": [],
                "structuredContent": {
                    "status": "satisfied",
                    "stable": true,
                    "elapsed_ms": 10,
                    "samples": 1,
                    "predicates": []
                }
            }),
        );
        assert_eq!(
            bad_verify["content"][0]["text"],
            CUA_INVALID_VERIFICATION_RESULT_PROJECTION
        );

        // Browser chrome coverage projection
        let chrome = build_cua_browser_chrome_coverage_projection(
            "get_window_state",
            &json!({
                "capture_coverage": {
                    "browser_chrome": { "status": "not_observable_in_window_scope" },
                    "recovery": {
                        "when": "verified_window_action_ineffective",
                        "escalate": {
                            "tool": "escalate_session",
                            "reason": "foreground_ineffective"
                        },
                        "inspect": "get_desktop_state",
                        "act_scope": "desktop",
                        "verify": "get_desktop_state"
                    }
                }
            }),
        )
        .expect("browser chrome coverage should project");
        assert!(chrome.contains("## CUA browser chrome coverage"));
        assert!(chrome.contains("recovery.escalate.tool=\"escalate_session\""));

        // Tool catalog contract parser
        let catalog = parse_computer_use_tool_catalog(
            &json!({
                "version": "1.0.0",
                "tools": [{
                    "name": "get_window_state",
                    "description": "Inspect window state",
                    "input_schema": {
                        "type": "object",
                        "properties": { "window_id": { "type": "integer" } },
                        "required": ["window_id"]
                    },
                    "read_only": true,
                    "destructive": false,
                    "idempotent": true
                }]
            }),
            "test-catalog.json",
        )
        .unwrap();
        assert_eq!(catalog.version, "1.0.0");
        assert_eq!(catalog.tools.len(), 1);
        assert_eq!(
            catalog.tools[0].to_mcp_tool_json()["name"],
            "get_window_state"
        );

        // Duplicate tool name rejected
        assert!(
            parse_computer_use_tool_catalog(
                &json!({
                    "version": "1.0.0",
                    "tools": [
                        { "name": "click", "description": "a", "input_schema": { "type": "object", "properties": {} }, "read_only": false, "destructive": false, "idempotent": false },
                        { "name": "click", "description": "b", "input_schema": { "type": "object", "properties": {} }, "read_only": false, "destructive": false, "idempotent": false }
                    ]
                }),
                "dup.json"
            )
            .is_err()
        );
    }
}
