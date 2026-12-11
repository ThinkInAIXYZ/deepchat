//! Desktop-only profile overrides. Dim still owns the Agent and its Sessions.
use crate::desktop_protocol::ChatModel;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

const MAX_SETTINGS_BYTES: usize = 1024 * 1024;
const UNAVAILABLE: &str = "Could not access the native agent settings.";

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AgentSettings {
    pub(crate) disabled: bool,
    pub(crate) profile: Option<AgentProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) default_model: Option<ChatModel>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AgentProfile {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) system_prompt: String,
}

impl AgentProfile {
    pub(crate) fn validated(
        name: &str,
        description: &str,
        system_prompt: &str,
    ) -> Result<Self, &'static str> {
        let name = name.trim();
        let description = description.trim();
        if name.is_empty() || name.chars().count() > 80 || !single_line(name) {
            return Err("Enter a one-line agent name of 1 to 80 characters.");
        }
        if description.chars().count() > 256 || !single_line(description) {
            return Err("Enter a one-line description of at most 256 characters.");
        }
        if system_prompt.len() > 32 * 1024 || system_prompt.contains('\0') {
            return Err("Enter a system prompt of at most 32 KB without NUL characters.");
        }
        Ok(Self {
            name: name.into(),
            description: description.into(),
            system_prompt: system_prompt.into(),
        })
    }
}

fn single_line(text: &str) -> bool {
    !text
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}

pub(crate) type Settings = BTreeMap<String, AgentSettings>;

pub(crate) fn load(path: &Path) -> Result<Settings, &'static str> {
    let parent = path.parent().ok_or(UNAVAILABLE)?;
    let directory = fs::symlink_metadata(parent).map_err(|_| UNAVAILABLE)?;
    if !directory.is_dir() || directory.mode() & 0o077 != 0 {
        return Err(UNAVAILABLE);
    }
    let expected = match fs::symlink_metadata(path) {
        Ok(metadata) if private_file(&metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Settings::new()),
        _ => return Err(UNAVAILABLE),
    };
    let file = File::open(path).map_err(|_| UNAVAILABLE)?;
    let actual = file.metadata().map_err(|_| UNAVAILABLE)?;
    if !private_file(&actual) || (expected.dev(), expected.ino()) != (actual.dev(), actual.ino()) {
        return Err(UNAVAILABLE);
    }
    let mut bytes = Vec::new();
    file.take((MAX_SETTINGS_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| UNAVAILABLE)?;
    if bytes.len() > MAX_SETTINGS_BYTES {
        return Err(UNAVAILABLE);
    }
    let settings: Settings = serde_json::from_slice(&bytes).map_err(|_| UNAVAILABLE)?;
    for settings in settings.values() {
        if let Some(profile) = &settings.profile {
            AgentProfile::validated(&profile.name, &profile.description, &profile.system_prompt)
                .map_err(|_| UNAVAILABLE)?;
        }
    }
    Ok(settings)
}

fn private_file(metadata: &fs::Metadata) -> bool {
    metadata.is_file() && metadata.mode() & 0o077 == 0 && metadata.nlink() == 1
}

pub(crate) fn save(path: &Path, settings: &Settings) -> Result<(), &'static str> {
    let bytes = serde_json::to_vec(settings).map_err(|_| UNAVAILABLE)?;
    if bytes.len() > MAX_SETTINGS_BYTES {
        return Err("Native agent settings have reached their size limit.");
    }
    let parent = path.parent().ok_or(UNAVAILABLE)?;
    let temporary = parent.join(format!(
        ".native-agent-settings-{}.tmp",
        uuid::Uuid::new_v4()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(|_| UNAVAILABLE)?;
    let result = file
        .write_all(&bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result.map_err(|_| UNAVAILABLE)
}
