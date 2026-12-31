use super::{ShellStatus, native, parse_preference, resolve_shell};
use crate::file_storage::{Bytes, FileError, FileStorage, ReadRequest, RootRef, UpdateRequest};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, serde::Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ExecShellSettingsError {
    #[error("{message}")]
    Invalid { message: String },
    #[error("Execution shell preference changed; reload before saving")]
    Conflict,
    #[error("Execution shell settings are unavailable on this host")]
    Unavailable,
    #[error("{message}")]
    Storage { message: String },
}

impl From<FileError> for ExecShellSettingsError {
    fn from(error: FileError) -> Self {
        match error {
            FileError::Rejected { ref reason, .. } if reason == "conflict" => Self::Conflict,
            error => Self::Storage {
                message: error.to_string(),
            },
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateExecShellSettings {
    pub expected_revision: String,
    #[serde(default, deserialize_with = "optional_string_present")]
    pub executable_path: Option<String>,
}

fn optional_string_present<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    String::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecShellSettings {
    pub revision: String,
    pub executable_path: Option<String>,
    pub shells: Vec<ShellChoice>,
    pub config_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellChoice {
    pub executable_path: String,
    pub name: String,
}

fn revision(bytes: Option<&[u8]>) -> String {
    bytes.map_or_else(
        || "absent".into(),
        |bytes| format!("sha256:{:x}", Sha256::digest(bytes)),
    )
}

fn optional_bytes(
    result: Result<crate::file_storage::ReadReply, FileError>,
) -> Result<Option<Vec<u8>>, ExecShellSettingsError> {
    let reply = result?;
    match reply.data {
        None => Ok(None),
        Some(data) => Ok(Some(data.decode()?)),
    }
}

fn settings_path(base: &str, relative: &Path) -> Result<String, ExecShellSettingsError> {
    PathBuf::from(base)
        .join(relative)
        .into_os_string()
        .into_string()
        .map_err(|_| ExecShellSettingsError::Invalid {
            message: "Execution shell settings path must be valid UTF-8".into(),
        })
}

#[derive(Clone)]
pub struct ExecShellSettingsService {
    storage: Option<(Arc<FileStorage>, usize, PathBuf)>,
    env: Vec<(OsString, OsString)>,
}

impl ExecShellSettingsService {
    pub fn new(
        storage: Option<(Arc<FileStorage>, usize, PathBuf)>,
        env: Vec<(OsString, OsString)>,
    ) -> Self {
        Self { storage, env }
    }

    async fn shell_settings_snapshot(
        &self,
        bytes: Option<&[u8]>,
    ) -> Result<ExecShellSettings, ExecShellSettingsError> {
        let parsed = bytes.map_or(Ok(None), parse_preference);
        let config_error = parsed.as_ref().err().cloned();
        #[cfg(unix)]
        let detected = {
            let env = self.env.clone();
            tokio::task::spawn_blocking(move || native::detect(&env))
                .await
                .map_err(|_| ExecShellSettingsError::Unavailable)?
        };
        #[cfg(windows)]
        let detected = native::detect(&self.env).await;
        Ok(ExecShellSettings {
            revision: revision(bytes),
            executable_path: parsed.unwrap_or(None),
            config_error,
            shells: detected
                .shells
                .into_iter()
                .map(|shell| ShellChoice {
                    executable_path: shell.path.to_string_lossy().into_owned(),
                    name: shell.edition.name().into(),
                })
                .collect(),
        })
    }

    fn cancelled(cancelled: crate::host::CancelledFn) -> (CancellationToken, CancelWaiter) {
        let token = CancellationToken::new();
        let waiter = token.clone();
        let handle = tokio::spawn(async move {
            let _ = cancelled().await;
            waiter.cancel();
        });
        (token, CancelWaiter(handle))
    }
}

struct CancelWaiter(tokio::task::JoinHandle<()>);

impl Drop for CancelWaiter {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[rutis::service(name = "execShellSettings")]
impl ExecShellSettingsService {
    pub async fn read(
        &self,
        _request: crate::host::port_faces::Empty,
        cancelled: crate::host::CancelledFn,
    ) -> Result<ExecShellSettings, ExecShellSettingsError> {
        let (storage, root, relative) = self
            .storage
            .as_ref()
            .ok_or(ExecShellSettingsError::Unavailable)?;
        let (_cancel, _waiter) = Self::cancelled(cancelled);
        let base = storage.root_path(RootRef { root: *root }).await?;
        let path = settings_path(&base.path, relative)?;
        let bytes = optional_bytes(
            storage
                .read(ReadRequest {
                    path,
                    offset: None,
                    length: None,
                })
                .await,
        );
        match bytes {
            Ok(bytes) => self.shell_settings_snapshot(bytes.as_deref()).await,
            Err(error) => Err(error),
        }
    }

    pub async fn update(
        &self,
        request: UpdateExecShellSettings,
        cancelled: crate::host::CancelledFn,
    ) -> Result<ExecShellSettings, ExecShellSettingsError> {
        let (storage, root, relative) = self
            .storage
            .as_ref()
            .ok_or(ExecShellSettingsError::Unavailable)?;
        let document = match request.executable_path {
            Some(path) => serde_json::json!({"version": 1, "executablePath": path}),
            None => serde_json::json!({"version": 1}),
        };
        let bytes =
            serde_json::to_vec_pretty(&document).map_err(|_| ExecShellSettingsError::Invalid {
                message: "Invalid execution shell preference".into(),
            })?;
        match resolve_shell(Ok(Some(bytes.clone())), &self.env).await {
            ShellStatus::Available(_) => {}
            ShellStatus::Unavailable { reason, .. } => {
                return Err(ExecShellSettingsError::Invalid { message: reason });
            }
        }
        let (cancel, _waiter) = Self::cancelled(cancelled);
        let base = storage.root_path(RootRef { root: *root }).await?;
        let path = settings_path(&base.path, relative)?;
        let expected = request.expected_revision;
        let written = bytes.clone();
        FileStorage::update_with_cancel(storage, &cancel, UpdateRequest { path }, move |current| {
            let expected = expected.clone();
            let bytes = bytes.clone();
            Box::pin(async move {
                let current = match current {
                    None => None,
                    Some(data) => Some(
                        data.decode()
                            .map_err(|error| FileError::rejected("invalid", error.to_string()))?,
                    ),
                };
                if revision(current.as_deref()) != expected {
                    return Err(FileError::rejected(
                        "conflict",
                        "execution shell preference changed",
                    ));
                }
                Ok(Some(Bytes::new(bytes)))
            })
        })
        .await?;
        self.shell_settings_snapshot(Some(&written)).await
    }
}
