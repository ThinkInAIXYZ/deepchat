use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use dim_agent_types::ToolDefinition;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};

const MAX_NAME_CHARS: usize = 64;
const FIXED_CHARS: usize = 4 + 1 + 2 + 12;
const TOOL_RESERVE_CHARS: usize = 24;
const SERVER_RESERVE_CHARS: usize = 20;
const _: () = assert!(SERVER_RESERVE_CHARS + TOOL_RESERVE_CHARS <= MAX_NAME_CHARS - FIXED_CHARS);

fn sanitize(part: &str, fallback: &str) -> String {
    let mut out = String::new();
    for ch in part.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn truncate(label: &str, len: usize) -> String {
    label.chars().take(len).collect()
}

fn digest(id: &str, original: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update((id.len() as u64).to_be_bytes());
    hash.update(id.as_bytes());
    hash.update(original.as_bytes());
    hash.finalize().into()
}

pub fn mint(display_server: &str, id: &str, original: &str) -> String {
    let server = sanitize(display_server, "server");
    let tool = sanitize(original, "tool");
    let budget = MAX_NAME_CHARS - FIXED_CHARS;
    let server_len = server.chars().count();
    let tool_len = tool.chars().count();
    let excess = (server_len + tool_len).saturating_sub(budget);
    let from_server = server_len.saturating_sub(SERVER_RESERVE_CHARS).min(excess);
    let from_tool = tool_len
        .saturating_sub(TOOL_RESERVE_CHARS)
        .min(excess - from_server);
    let server_keep = server_len - from_server;
    let tool_keep = tool_len - from_tool;
    debug_assert!(server_keep + tool_keep <= budget);
    let hex: String = digest(id, original)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!(
        "mcp_{}_{}_h{}",
        truncate(&server, server_keep),
        truncate(&tool, tool_keep),
        &hex[..12]
    )
}

pub fn legacy(id: &str, original: &str) -> String {
    let label: String = format!("{id}_{original}")
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .take(15)
        .collect();
    format!(
        "mcp_{label}_{}",
        URL_SAFE_NO_PAD.encode(digest(id, original))
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LegacyAlias {
    None,
    Unique(String),
    Ambiguous(String),
}

impl LegacyAlias {
    pub(crate) fn spelling(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Unique(spelling) | Self::Ambiguous(spelling) => Some(spelling),
        }
    }

    pub(crate) fn unique(&self) -> Option<&str> {
        match self {
            Self::Unique(spelling) => Some(spelling),
            Self::None | Self::Ambiguous(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LegacyOrigin {
    Bound {
        source_key: Option<String>,
        tool_name: String,
    },
    Undetermined,
}

#[derive(Default)]
pub(crate) struct LegacyOrigins {
    records: Mutex<HashMap<(String, String), LegacyOrigin>>,
}

impl LegacyOrigins {
    pub(crate) fn get(&self, server: &str, original: &str) -> Option<LegacyOrigin> {
        self.records
            .lock()
            .unwrap()
            .get(&(server.to_owned(), original.to_owned()))
            .cloned()
    }

    pub(crate) fn restore(
        &self,
        restored: impl IntoIterator<Item = ((String, String), LegacyOrigin)>,
    ) {
        let mut records = self.records.lock().unwrap();
        records.clear();
        for (identity, origin) in restored {
            records.insert(identity, origin);
        }
    }
}

impl LegacyOrigin {
    pub(crate) fn owns(&self, source_key: Option<&str>, tool_name: &str) -> bool {
        match self {
            Self::Bound {
                source_key: bound,
                tool_name: recorded,
            } => {
                recorded == tool_name
                    && match (bound.as_deref(), source_key) {
                        (Some(bound), Some(current)) => bound == current,
                        _ => true,
                    }
            }
            Self::Undetermined => false,
        }
    }
}

pub(crate) fn identity(definition: &ToolDefinition) -> Option<(&str, &str)> {
    let metadata = definition.metadata.as_ref()?;
    Some((
        metadata.mcp_server_id.as_deref()?,
        metadata.mcp_original_tool_name.as_deref()?,
    ))
}

pub(crate) fn legacy_alias<'a>(
    definition: &ToolDefinition,
    owners: impl IntoIterator<Item = (Option<&'a str>, &'a str)>,
    origin: Option<&LegacyOrigin>,
) -> LegacyAlias {
    let Some((server, original)) = identity(definition) else {
        return LegacyAlias::None;
    };
    let alias = legacy(server, original);
    let owners: HashSet<(Option<&str>, &str)> = owners.into_iter().collect();
    if owners.len() != 1 {
        return LegacyAlias::Ambiguous(alias);
    }
    let (source_key, tool_name) = owners.into_iter().next().expect("one owner");
    match origin {
        Some(origin) if origin.owns(source_key, tool_name) => LegacyAlias::Unique(alias),
        Some(_) => LegacyAlias::Ambiguous(alias),
        None => LegacyAlias::Unique(alias),
    }
}

pub(crate) fn is_legacy_spelling(name: &str) -> bool {
    let bytes = name.as_bytes();
    let len = bytes.len();
    if !(49..=63).contains(&len) || !bytes.starts_with(b"mcp_") {
        return false;
    }
    if bytes[len - 14] == b'_'
        && bytes[len - 13] == b'h'
        && bytes[len - 12..]
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
    {
        return false;
    }
    if bytes[len - 44] != b'_' {
        return false;
    }
    if !bytes[4..len - 44]
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
    {
        return false;
    }
    matches!(
        URL_SAFE_NO_PAD.decode(&bytes[len - 43..]),
        Ok(decoded) if decoded.len() == 32
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minted_names_fit_the_charset_and_ceiling() {
        let name = mint("docs", "docs", "read_page");
        assert!(name.len() <= MAX_NAME_CHARS, "{name}");
        assert!(
            name.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'),
            "{name}"
        );
        assert!(name.starts_with("mcp_docs_read_page_h"), "{name}");
    }

    #[test]
    fn the_suffix_marker_is_not_hexadecimal() {
        let name = mint("docs", "docs", "read_page");
        let tail = name.rsplit_once('_').unwrap().1;
        assert_eq!(tail.len(), 13, "{tail}");
        assert!(tail.starts_with('h'), "{tail}");
        assert!(
            !tail
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
    }

    #[test]
    fn truncation_keeps_the_tool_readable() {
        let server = "s".repeat(80);
        let tool = "t".repeat(60);
        let name = mint(&server, "id", &tool);
        assert!(name.len() <= MAX_NAME_CHARS, "{name}");
        assert!(name.contains(&"t".repeat(TOOL_RESERVE_CHARS)), "{name}");
    }

    #[test]
    fn a_short_tool_leaves_room_for_the_server() {
        let server = "s".repeat(80);
        let name = mint(&server, "id", "ab");
        assert!(name.len() <= MAX_NAME_CHARS, "{name}");
        assert!(
            name.contains(&"s".repeat(SERVER_RESERVE_CHARS + 1)),
            "{name}"
        );
    }

    #[test]
    fn identical_tools_on_distinct_bindings_differ() {
        let one = mint(
            "srv",
            "temporary:aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa:srv",
            "tool",
        );
        let two = mint(
            "srv",
            "temporary:bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb:srv",
            "tool",
        );
        assert_ne!(one, two);
        assert!(one.starts_with("mcp_srv_tool_h"), "{one}");
    }

    #[test]
    fn unsanitary_names_are_cleaned() {
        let name = mint("my server!", "docs", "read/page 页");
        assert!(name.len() <= MAX_NAME_CHARS, "{name}");
        assert!(
            name.chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'),
            "{name}"
        );
        let fallback = mint("", "docs", "");
        assert!(fallback.starts_with("mcp_server_tool_h"), "{fallback}");
    }

    #[test]
    fn legacy_names_match_the_previous_scheme() {
        let name = legacy("docs", "read_page");
        assert!(name.starts_with("mcp_docs_read_page_"), "{name}");
        assert_eq!(
            name.len(),
            "mcp_".len() + "docs_read_page".len() + 1 + 43,
            "{name}"
        );
        let temporary = legacy("temporary:aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa:srv", "tool");
        assert!(temporary.starts_with("mcp_temporary_aaaaa_"), "{temporary}");
    }

    #[test]
    fn legacy_spellings_match_the_shape_predicate() {
        for (id, original) in [
            ("docs", "lookup/item"),
            ("docs", "chart"),
            ("docs", "read_page"),
        ] {
            let name = legacy(id, original);
            assert!(is_legacy_spelling(&name), "{name}");
        }
        let minimal = format!("mcp_a_{}", URL_SAFE_NO_PAD.encode([0u8; 32]));
        assert_eq!(minimal.len(), 49, "{minimal}");
        assert!(is_legacy_spelling(&minimal), "{minimal}");
    }

    #[test]
    fn minted_names_never_match_the_shape_predicate() {
        let collision = mint("my_server", "my_server", "get_organization_member_state");
        assert_eq!(collision.len(), 57, "{collision}");
        assert!(collision.contains('_'), "{collision}");
        assert!(!is_legacy_spelling(&collision), "{collision}");
        let canonical_collision = "mcp_my_server_get_organization_member_state_h000000000000";
        assert!(
            !is_legacy_spelling(canonical_collision),
            "{canonical_collision}"
        );
        for name in [
            mint("docs", "docs", "read_page"),
            mint("docs", "docs", "lookup/item"),
        ] {
            assert!(!is_legacy_spelling(&name), "{name}");
        }
    }

    #[test]
    fn off_shape_names_do_not_match_the_predicate() {
        let digest = URL_SAFE_NO_PAD.encode([0u8; 32]);
        let off: Vec<String> = vec![
            format!("mcp_a_{}", &digest[..42]),
            format!("mcp_{}_{digest}", "a".repeat(16)),
            format!("Mcp_a_{digest}"),
            format!("mcp_ab-c_{digest}"),
            format!("mcp_a_+{}", &digest[1..]),
            format!("mcp_a{}", "-".repeat(43)),
        ];
        for name in off {
            assert!(!is_legacy_spelling(&name), "{name}");
        }
        let mut noncanonical = format!("mcp_a_{digest}");
        assert!(noncanonical.ends_with('A'), "{noncanonical}");
        noncanonical.replace_range(noncanonical.len() - 1.., "B");
        assert!(!is_legacy_spelling(&noncanonical), "{noncanonical}");
    }

    #[test]
    fn rebuilding_origins_replaces_the_branchs_previous_records() {
        let origins = LegacyOrigins::default();
        let kept = ("docs".to_owned(), "lookup/item".to_owned());
        let dropped = ("rival".to_owned(), "lookup/item".to_owned());
        origins.restore([
            (
                kept.clone(),
                LegacyOrigin::Bound {
                    source_key: Some("mcp:docs".into()),
                    tool_name: "mcp_docs_lookup_item_h111111111111".into(),
                },
            ),
            (dropped.clone(), LegacyOrigin::Undetermined),
        ]);
        origins.restore([(
            kept.clone(),
            LegacyOrigin::Bound {
                source_key: Some("mcp:docs".into()),
                tool_name: "mcp_docs_lookup_item_h222222222222".into(),
            },
        )]);
        assert_eq!(
            origins.get(&dropped.0, &dropped.1),
            None,
            "a rebuilt set keeps no record the chain no longer names"
        );
        assert_eq!(
            origins.get(&kept.0, &kept.1),
            Some(LegacyOrigin::Bound {
                source_key: Some("mcp:docs".into()),
                tool_name: "mcp_docs_lookup_item_h222222222222".into(),
            }),
            "the rebuilt set carries the first declaration the chain names"
        );
    }
}
