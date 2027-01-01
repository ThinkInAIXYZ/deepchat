use crate::config::CodeModeConfig;
use dim_agent_types::{
    JsonSchema, SchemaType, ToolContent, ToolContentBlock, ToolDefinition, ToolResult, ToolSource,
    temporary_mcp_server,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DiscoveryToolType {
    Builtin,
    Extension,
    Mcp,
}

impl DiscoveryToolType {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "builtin" => Ok(Self::Builtin),
            "extension" => Ok(Self::Extension),
            "mcp" => Ok(Self::Mcp),
            other => Err(format!(
                "invalid tool type \"{other}\"; expected one of \"builtin\", \"extension\", \"mcp\""
            )),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum TypeFilter {
    Single(String),
    Multiple(Vec<String>),
}

impl TypeFilter {
    fn resolve(self) -> Result<HashSet<DiscoveryToolType>, String> {
        let mut set = HashSet::new();
        match self {
            Self::Single(value) => {
                set.insert(DiscoveryToolType::parse(&value)?);
            }
            Self::Multiple(values) => {
                for value in values {
                    set.insert(DiscoveryToolType::parse(&value)?);
                }
            }
        }
        Ok(set)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DiscoveryOptions {
    #[serde(rename = "type")]
    pub tool_type: Option<TypeFilter>,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiscoveryToolItem {
    pub name: String,
    #[serde(rename = "type")]
    pub tool_type: DiscoveryToolType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temporary: Option<bool>,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiscoveryPage {
    pub tools: Vec<DiscoveryToolItem>,
    pub total: usize,
    pub returned: usize,
    pub has_more: bool,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SchemaEntry {
    pub name: String,
    pub input_schema: JsonSchema,
}

struct ClassifiedTool<'a> {
    definition: &'a ToolDefinition,
    item: DiscoveryToolItem,
    rank: u8,
}

fn classify(definition: &ToolDefinition) -> ClassifiedTool<'_> {
    if let Some(raw_server) = definition
        .metadata
        .as_ref()
        .and_then(|meta| meta.mcp_server_id.as_deref())
    {
        let (server, temporary, rank) = match temporary_mcp_server(raw_server) {
            Some((_, display)) if !display.is_empty() => (display.to_owned(), true, 2),
            _ => (raw_server.to_owned(), false, 3),
        };
        let original_name = definition
            .metadata
            .as_ref()
            .and_then(|meta| meta.mcp_original_tool_name.clone());
        return ClassifiedTool {
            definition,
            item: DiscoveryToolItem {
                name: definition.name.clone(),
                tool_type: DiscoveryToolType::Mcp,
                server: Some(server),
                original_name,
                temporary: Some(temporary),
                description: definition.description.clone(),
            },
            rank,
        };
    }
    let (tool_type, rank) = match definition.source {
        ToolSource::Builtin => (DiscoveryToolType::Builtin, 0),
        ToolSource::Extension | ToolSource::Static | ToolSource::Dynamic => {
            (DiscoveryToolType::Extension, 1)
        }
    };
    ClassifiedTool {
        definition,
        item: DiscoveryToolItem {
            name: definition.name.clone(),
            tool_type,
            server: None,
            original_name: None,
            temporary: None,
            description: definition.description.clone(),
        },
        rank,
    }
}

fn ordered_tools<'a>(
    definitions: &'a [ToolDefinition],
    type_filter: Option<TypeFilter>,
) -> Result<Vec<ClassifiedTool<'a>>, String> {
    let allowed_types = match type_filter {
        Some(filter) => Some(filter.resolve()?),
        None => None,
    };
    let mut classified: Vec<_> = definitions
        .iter()
        .map(classify)
        .filter(|entry| {
            allowed_types
                .as_ref()
                .is_none_or(|allowed| allowed.is_empty() || allowed.contains(&entry.item.tool_type))
        })
        .collect();
    classified.sort_by(|left, right| {
        left.rank
            .cmp(&right.rank)
            .then_with(|| left.item.server.cmp(&right.item.server))
            .then_with(|| {
                left.item
                    .original_name
                    .as_deref()
                    .unwrap_or(&left.item.name)
                    .cmp(
                        right
                            .item
                            .original_name
                            .as_deref()
                            .unwrap_or(&right.item.name),
                    )
            })
            .then_with(|| left.item.name.cmp(&right.item.name))
    });
    Ok(classified)
}

fn parse_cursor(cursor: Option<&str>) -> Result<usize, String> {
    match cursor {
        None => Ok(0),
        Some(raw) => raw
            .trim()
            .parse::<usize>()
            .map_err(|_| format!("invalid cursor \"{raw}\"")),
    }
}

fn paginate(
    items: Vec<DiscoveryToolItem>,
    cursor: Option<&str>,
    config: &CodeModeConfig,
) -> Result<DiscoveryPage, String> {
    debug_assert!(config.validate().is_ok());
    let offset = parse_cursor(cursor)?;
    let max_tools = config.max_discovery_page_tools;
    let byte_budget = config.max_discovery_page_bytes;
    let total = items.len();
    if offset >= total {
        return Ok(DiscoveryPage {
            tools: Vec::new(),
            total,
            returned: 0,
            has_more: false,
            next_cursor: None,
        });
    }
    let mut page = Vec::new();
    let mut used_bytes = 0usize;
    for item in items.into_iter().skip(offset) {
        if page.len() >= max_tools {
            break;
        }
        let item_bytes = serde_json::to_string(&item)
            .expect("discovery tool item serializes")
            .len()
            + 1;
        if !page.is_empty() && used_bytes.saturating_add(item_bytes) > byte_budget {
            break;
        }
        used_bytes = used_bytes.saturating_add(item_bytes);
        page.push(item);
    }
    let returned = page.len();
    let next_offset = offset + returned;
    let has_more = next_offset < total;
    Ok(DiscoveryPage {
        tools: page,
        total,
        returned,
        has_more,
        next_cursor: has_more.then(|| next_offset.to_string()),
    })
}

pub(crate) fn list_tools(
    definitions: &[ToolDefinition],
    options: DiscoveryOptions,
    config: &CodeModeConfig,
) -> Result<DiscoveryPage, String> {
    let ordered = ordered_tools(definitions, options.tool_type)?;
    let items = ordered.into_iter().map(|entry| entry.item).collect();
    paginate(items, options.cursor.as_deref(), config)
}

fn collect_schema_terms(value: &Value, terms: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Object(props)) = map.get("properties") {
                for (key, prop) in props {
                    terms.push(key.to_ascii_lowercase());
                    terms.extend(tokenize(key));
                    collect_schema_terms(prop, terms);
                }
            }
            if let Some(Value::Array(variants)) = map.get("enum") {
                for variant in variants {
                    if let Value::String(text) = variant {
                        terms.push(text.to_ascii_lowercase());
                        terms.extend(tokenize(text));
                    }
                }
            }
            if let Some(Value::String(text)) = map.get("const") {
                terms.push(text.to_ascii_lowercase());
                terms.extend(tokenize(text));
            }
            for key in ["items", "additionalProperties"] {
                if let Some(nested) = map.get(key) {
                    collect_schema_terms(nested, terms);
                }
            }
            for key in ["anyOf", "oneOf", "allOf"] {
                if let Some(Value::Array(branches)) = map.get(key) {
                    for branch in branches {
                        collect_schema_terms(branch, terms);
                    }
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_schema_terms(item, terms);
            }
        }
        _ => {}
    }
}

fn tokenize(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for ch in text.chars() {
        if !ch.is_alphanumeric() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            prev_lower = false;
            continue;
        }
        if prev_lower && ch.is_uppercase() && !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
        for lowered in ch.to_lowercase() {
            current.push(lowered);
        }
        prev_lower = ch.is_lowercase();
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn score_tool(entry: &ClassifiedTool<'_>, normalized_query: &str, tokens: &[String]) -> u32 {
    let name_lower = entry.item.name.to_lowercase();
    let original_lower = entry
        .item
        .original_name
        .as_deref()
        .map(str::to_lowercase)
        .unwrap_or_default();
    let server_lower = entry
        .item
        .server
        .as_deref()
        .map(str::to_lowercase)
        .unwrap_or_default();
    let desc_lower = entry.item.description.to_lowercase();

    let mut schema_terms = Vec::new();
    if let Ok(schema_value) = serde_json::to_value(&entry.definition.input_schema) {
        collect_schema_terms(&schema_value, &mut schema_terms);
    }
    let schema_joined = schema_terms.join(" ");

    let name_tokens: HashSet<String> = tokenize(&entry.item.name)
        .into_iter()
        .chain(
            entry
                .item
                .original_name
                .as_deref()
                .into_iter()
                .flat_map(tokenize),
        )
        .collect();

    let mut score = 0u32;
    if name_lower == normalized_query
        || (!original_lower.is_empty() && original_lower == normalized_query)
    {
        score += 120;
    }
    if name_lower.contains(normalized_query)
        || (!original_lower.is_empty() && original_lower.contains(normalized_query))
    {
        score += 50;
    }
    if !server_lower.is_empty() && server_lower.contains(normalized_query) {
        score += 35;
    }
    if desc_lower.contains(normalized_query) {
        score += 25;
    }
    if !schema_joined.is_empty() && schema_joined.contains(normalized_query) {
        score += 20;
    }

    let mut matched_tokens = 0usize;
    for token in tokens {
        let mut token_hit = false;
        if name_tokens.contains(token) {
            score += 36;
            token_hit = true;
        } else if name_lower.contains(token)
            || (!original_lower.is_empty() && original_lower.contains(token))
        {
            score += 24;
            token_hit = true;
        }
        if !server_lower.is_empty() && server_lower.contains(token) {
            score += 18;
            token_hit = true;
        }
        if desc_lower.contains(token) {
            score += 10;
            token_hit = true;
        }
        if schema_terms.iter().any(|term| term == token) {
            score += 12;
            token_hit = true;
        } else if !schema_joined.is_empty() && schema_joined.contains(token) {
            score += 8;
            token_hit = true;
        }
        if token_hit {
            matched_tokens += 1;
        }
    }
    if tokens.len() > 1 && matched_tokens == tokens.len() {
        score += 20;
    }
    score
}

pub(crate) fn search_tools(
    definitions: &[ToolDefinition],
    query: &str,
    options: DiscoveryOptions,
    config: &CodeModeConfig,
) -> Result<DiscoveryPage, String> {
    let ordered = ordered_tools(definitions, options.tool_type)?;
    let normalized = query.trim().to_lowercase();
    if normalized.is_empty() {
        let items = ordered.into_iter().map(|entry| entry.item).collect();
        return paginate(items, options.cursor.as_deref(), config);
    }
    let tokens = tokenize(query.trim());
    let mut scored: Vec<(u32, usize, DiscoveryToolItem)> = ordered
        .into_iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let score = score_tool(&entry, &normalized, &tokens);
            (score > 0).then_some((score, index, entry.item))
        })
        .collect();
    scored.sort_by_key(|(score, index, _)| (Reverse(*score), *index));
    let items = scored.into_iter().map(|(_, _, item)| item).collect();
    paginate(items, options.cursor.as_deref(), config)
}

pub(crate) fn schema_entries(
    definitions: &[ToolDefinition],
    names: &[String],
) -> Result<Vec<SchemaEntry>, String> {
    let by_name: HashMap<&str, &ToolDefinition> = definitions
        .iter()
        .map(|tool| (tool.name.as_str(), tool))
        .collect();
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    let mut missing = Vec::new();
    for name in names {
        if !seen.insert(name.as_str()) {
            continue;
        }
        match by_name.get(name.as_str()) {
            Some(tool) => entries.push(SchemaEntry {
                name: tool.name.clone(),
                input_schema: tool.input_schema.clone(),
            }),
            None => missing.push(name.as_str()),
        }
    }
    if !missing.is_empty() {
        let formatted = missing
            .iter()
            .map(|name| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "Unknown tool(s): {formatted}. Call tools.list() or tools.search() to check available tool names."
        ));
    }
    Ok(entries)
}

const CORE_BUILTIN_TOOLS: &[&str] = &[
    "exec",
    "read",
    "edit",
    "write",
    "grep",
    "glob",
    "wait",
    "exec_stop",
];
const CORE_TOOLS_HEADER: &str = "Delegated core builtin tools callable directly via tools.call(name, args) (? = optional; call tools.schema(name) for full details; discover other tools via tools.list()/tools.search()):";
const MAX_SCHEMA_DEPTH: usize = 8;

fn is_core_builtin(tool: &ToolDefinition) -> bool {
    tool.source == ToolSource::Builtin
        && tool
            .metadata
            .as_ref()
            .and_then(|meta| meta.mcp_server_id.as_deref())
            .is_none()
}

fn is_js_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_' || first == '$')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '$')
}

fn format_prop_name(name: &str) -> String {
    if is_js_identifier(name) {
        name.to_owned()
    } else {
        serde_json::to_string(name).expect("property name serializes")
    }
}

fn format_literal(value: &Value) -> String {
    let mut normalized = value.clone();
    normalized.sort_all_objects();
    serde_json::to_string(&normalized).expect("JSON literal serializes")
}

fn format_object_schema(schema: &JsonSchema, depth: usize) -> String {
    let mut required_order = Vec::new();
    let mut required_set = HashSet::new();
    if let Some(required) = &schema.required {
        for name in required {
            if required_set.insert(name.as_str()) {
                required_order.push(name.as_str());
            }
        }
    }
    let props = schema.properties.as_ref();
    if props.is_none_or(|map| map.is_empty()) && required_order.is_empty() {
        if depth == 0 {
            return "{}".into();
        }
        return match schema.extensions.get("additionalProperties") {
            Some(Value::Bool(false)) => "{}".into(),
            Some(value @ Value::Object(_)) => serde_json::from_value::<JsonSchema>(value.clone())
                .ok()
                .map(|sub| format!("{{[key: string]: {}}}", format_schema(&sub, depth + 1)))
                .unwrap_or_else(|| "object".into()),
            _ => "object".into(),
        };
    }

    let mut fields = Vec::new();
    for name in required_order {
        let field_type = props
            .and_then(|map| map.get(name))
            .map(|sub| format_schema(sub, depth + 1))
            .unwrap_or_else(|| "any".into());
        fields.push(format!("{}: {field_type}", format_prop_name(name)));
    }
    if let Some(map) = props {
        for (name, sub) in map {
            if !required_set.contains(name.as_str()) {
                fields.push(format!(
                    "{}?: {}",
                    format_prop_name(name),
                    format_schema(sub, depth + 1)
                ));
            }
        }
    }
    format!("{{{}}}", fields.join(", "))
}

fn format_schema(schema: &JsonSchema, depth: usize) -> String {
    if depth >= MAX_SCHEMA_DEPTH {
        return "any".into();
    }
    if let Some(constant) = schema.extensions.get("const") {
        return format_literal(constant);
    }
    if let Some(values) = &schema.enum_values
        && !values.is_empty()
    {
        return values
            .iter()
            .map(format_literal)
            .collect::<Vec<_>>()
            .join(" | ");
    }
    for keyword in ["anyOf", "oneOf"] {
        if let Some(Value::Array(branches)) = schema.extensions.get(keyword)
            && !branches.is_empty()
        {
            let mut parts = Vec::with_capacity(branches.len());
            for branch in branches {
                if let Ok(sub) = serde_json::from_value::<JsonSchema>(branch.clone()) {
                    let rendered = format_schema(&sub, depth + 1);
                    if !parts.contains(&rendered) {
                        parts.push(rendered);
                    }
                }
            }
            if !parts.is_empty() {
                return parts.join(" | ");
            }
        }
    }
    if schema.schema_type == Some(SchemaType::Object) || schema.properties.is_some() {
        return format_object_schema(schema, depth);
    }
    if schema.schema_type == Some(SchemaType::Array) || schema.items.is_some() {
        let item_type = schema
            .items
            .as_deref()
            .map(|items| format_schema(items, depth + 1))
            .unwrap_or_else(|| "any".into());
        return format!("[{item_type}]");
    }
    match schema.schema_type {
        Some(SchemaType::String) => "string".into(),
        Some(SchemaType::Number) => "number".into(),
        Some(SchemaType::Integer) => "integer".into(),
        Some(SchemaType::Boolean) => "boolean".into(),
        Some(SchemaType::Null) => "null".into(),
        Some(SchemaType::Object) | Some(SchemaType::Array) => unreachable!(),
        None => "any".into(),
    }
}

pub(crate) fn core_tools_body(delegated: &[ToolDefinition]) -> Option<String> {
    let mut lines = Vec::new();
    for &name in CORE_BUILTIN_TOOLS {
        if let Some(tool) = delegated
            .iter()
            .find(|tool| tool.name == name && is_core_builtin(tool))
        {
            lines.push(format!(
                "- tools.call({}, {})",
                serde_json::to_string(&tool.name).expect("tool name serializes"),
                format_schema(&tool.input_schema, 0)
            ));
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(format!("{CORE_TOOLS_HEADER}\n{}", lines.join("\n")))
}

pub(crate) fn delegated_fingerprint(tools: &[ToolDefinition]) -> [u8; 32] {
    let mut ordered: Vec<&ToolDefinition> = tools.iter().collect();
    ordered.sort_by(|left, right| left.name.cmp(&right.name));
    let mut digest = Sha256::new();
    for tool in ordered {
        let mut value = serde_json::to_value(tool).expect("tool definition serializes");
        value.sort_all_objects();
        let bytes = serde_json::to_vec(&value).expect("tool definition serializes to bytes");
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(&bytes);
    }
    digest.finalize().into()
}

pub(crate) fn should_remind_schema(
    definition: &ToolDefinition,
    arguments_json: &str,
    result: &ToolResult,
) -> bool {
    if result.is_error != Some(true) {
        return false;
    }
    if let (Ok(schema_value), Ok(args_value)) = (
        serde_json::to_value(&definition.input_schema),
        serde_json::from_str::<Value>(arguments_json),
    ) && let Ok(validator) = jsonschema::validator_for(&schema_value)
        && !validator.is_valid(&args_value)
    {
        return true;
    }
    let mut text = String::new();
    match &result.content {
        ToolContent::Text(body) => text.push_str(body),
        ToolContent::Blocks(blocks) => {
            for block in blocks {
                if let ToolContentBlock::Text { text: chunk } = block {
                    text.push_str(chunk);
                    text.push('\n');
                }
            }
        }
    }
    let lower = text.to_ascii_lowercase();
    [
        "invalid_params",
        "invalid input",
        "invalid argument",
        "missing field",
        "unknown field",
        "unknown variant",
        "invalid type:",
        "missing required",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}
