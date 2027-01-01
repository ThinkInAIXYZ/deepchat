use dim_agent_types::*;

pub(crate) fn instruction_source(blocks: &[InputBlock]) -> Option<&str> {
    let InputBlock::Raw { text, .. } = blocks.first()?;
    matches!(
        markup::element(text),
        Some("dim-scheduler" | "dim-workflow")
    )
    .then_some(text)
}

pub fn is_state_or_rule(text: &str) -> bool {
    [
        ("<dim-state ", "</dim-state>"),
        ("<dim-rule ", "</dim-rule>"),
    ]
    .iter()
    .any(|(start, end)| text.starts_with(start) && text.ends_with(end))
}

pub fn raw(text: String, key: Option<String>) -> InputBlock {
    InputBlock::Raw {
        text,
        key,
        retire: false,
    }
}

pub fn retire(text: String, key: String) -> InputBlock {
    InputBlock::Raw {
        text,
        key: Some(key),
        retire: true,
    }
}

pub fn text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub fn attr(value: &str) -> String {
    text(value).replace('"', "&quot;")
}

fn open(name: &str, attrs: &[(&str, &str)]) -> String {
    let mut tag = format!("<{name}");
    for (key, value) in attrs {
        tag.push_str(&format!(" {key}=\"{}\"", attr(value)));
    }
    tag.push('>');
    tag
}

pub fn element(name: &str, attrs: &[(&str, &str)], body: &str) -> String {
    format!("{}\n{body}\n</{name}>", open(name, attrs))
}

pub fn preview(segments: &[&str]) -> String {
    const PREVIEW_MAX_BYTES: usize = 16 * 1024;
    const TRUNCATED: &str = "\n[Preview truncated at 16 KiB.]";

    let escaped = text(&segments.join("\n"));
    if escaped.len() <= PREVIEW_MAX_BYTES {
        return escaped;
    }
    let mut end = PREVIEW_MAX_BYTES - TRUNCATED.len();
    while !escaped.is_char_boundary(end) {
        end -= 1;
    }
    if let Some(amp) = escaped[..end].rfind('&')
        && !escaped[amp..end].contains(';')
    {
        end = amp;
    }
    format!("{}{TRUNCATED}", &escaped[..end])
}
