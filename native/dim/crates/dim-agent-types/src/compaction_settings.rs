use crate::JS_MAX_SAFE_INTEGER;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum CompactionWindowSpec {
    #[default]
    Auto,
    Tokens(u64),
    Percent(f64),
}

impl CompactionWindowSpec {
    pub fn parse(text: &str) -> Result<CompactionWindowSpec, CompactionWindowSpecError> {
        parse_compaction_window(text)
    }

    pub fn display(&self) -> String {
        match self {
            Self::Auto => "auto".to_owned(),
            Self::Tokens(tokens) => tokens.to_string(),
            Self::Percent(percent) => format_percent(*percent),
        }
    }
}

fn format_percent(percent: f64) -> String {
    if percent == percent.trunc() {
        format!("{}%", percent as u64)
    } else {
        format!("{percent}%")
    }
}

pub const COMPACTION_WINDOW_RULE: &str = "compaction window must be \"auto\", a positive percentage of at most 100% or a positive token count";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactionWindowSpecError;

impl fmt::Display for CompactionWindowSpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(COMPACTION_WINDOW_RULE)
    }
}

impl std::error::Error for CompactionWindowSpecError {}

fn parse_percent_digits(digits: &str) -> Option<f64> {
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if !fraction.is_empty() && !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let shaped = match whole.len() {
        1 => true,
        2 => !whole.starts_with('0'),
        _ => false,
    } || whole == "100" && fraction.bytes().all(|byte| byte == b'0')
        || whole == "0" && !fraction.is_empty() && fraction.bytes().any(|byte| byte != b'0');
    if !shaped || whole.bytes().any(|byte| !byte.is_ascii_digit()) {
        return None;
    }
    digits
        .parse::<f64>()
        .ok()
        .filter(|percent| *percent > 0.0 && *percent <= 100.0)
}

fn parse_compaction_window(text: &str) -> Result<CompactionWindowSpec, CompactionWindowSpecError> {
    if text == "auto" {
        return Ok(CompactionWindowSpec::Auto);
    }
    if let Some(digits) = text.strip_suffix('%') {
        return parse_percent_digits(digits)
            .map(CompactionWindowSpec::Percent)
            .ok_or(CompactionWindowSpecError);
    }
    let (digits, multiplier, limit) = match text.as_bytes().last() {
        Some(b'k' | b'K') => (&text[..text.len() - 1], 1_000, 12),
        Some(b'm' | b'M') => (&text[..text.len() - 1], 1_000_000, 9),
        _ => (text, 1, 15),
    };
    let shaped = !digits.is_empty()
        && digits.len() <= limit
        && !digits.starts_with('0')
        && digits.bytes().all(|byte| byte.is_ascii_digit());
    if !shaped {
        return Err(CompactionWindowSpecError);
    }
    let base = digits.parse::<u64>().ok().filter(|value| *value > 0);
    base.and_then(|value| value.checked_mul(multiplier))
        .filter(|tokens| *tokens <= JS_MAX_SAFE_INTEGER)
        .map(CompactionWindowSpec::Tokens)
        .ok_or(CompactionWindowSpecError)
}

impl Serialize for CompactionWindowSpec {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto => serializer.serialize_str("auto"),
            Self::Percent(percent) => serializer.serialize_str(&format_percent(*percent)),
            Self::Tokens(tokens) => serializer.serialize_u64(*tokens),
        }
    }
}

impl<'de> Deserialize<'de> for CompactionWindowSpec {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Value {
            Tokens(u64),
            Text(String),
        }
        match Value::deserialize(deserializer).map_err(serde::de::Error::custom)? {
            Value::Text(text) => parse_compaction_window(&text).map_err(serde::de::Error::custom),
            Value::Tokens(tokens) if tokens > 0 && tokens <= JS_MAX_SAFE_INTEGER => {
                Ok(CompactionWindowSpec::Tokens(tokens))
            }
            Value::Tokens(_) => Err(serde::de::Error::custom(CompactionWindowSpecError)),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompactionSettings {
    #[serde(default)]
    pub default: CompactionWindowSpec,
    #[serde(default)]
    pub models: BTreeMap<String, CompactionWindowSpec>,
}

impl CompactionSettings {
    pub fn spec_for(&self, provider_id: &str, model_id: &str) -> CompactionWindowSpec {
        self.models
            .get(&format!("{provider_id}/{model_id}"))
            .or_else(|| self.models.get(model_id))
            .copied()
            .unwrap_or(self.default)
    }
}

pub fn compact_window_floor(context_window: u64) -> u64 {
    32_000.min(context_window / 10)
}

pub fn compact_window_percent_tokens(percent: f64, context_window: u64) -> u64 {
    (percent * context_window as f64 / 100.0).floor() as u64
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapedWindow {
    ModelDerived,
    Shaped {
        tokens: u64,
        raised_from: Option<u64>,
    },
}

pub fn shape_compaction_window(spec: CompactionWindowSpec, context_window: u64) -> ShapedWindow {
    let configured = match spec {
        CompactionWindowSpec::Auto => return ShapedWindow::ModelDerived,
        CompactionWindowSpec::Tokens(tokens) => {
            if tokens > context_window {
                return ShapedWindow::ModelDerived;
            }
            tokens
        }
        CompactionWindowSpec::Percent(percent) => {
            compact_window_percent_tokens(percent, context_window)
        }
    };
    let floor = compact_window_floor(context_window);
    if configured < floor {
        ShapedWindow::Shaped {
            tokens: floor,
            raised_from: Some(configured),
        }
    } else {
        ShapedWindow::Shaped {
            tokens: configured,
            raised_from: None,
        }
    }
}
