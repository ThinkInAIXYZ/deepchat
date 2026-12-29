use crate::host::{CancelledFn, HostError, HostFuture, read_until_cancelled};
use dim_agent_runtime::PublicService;
use rutis::host::BoxFuture;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub const SOURCE: &str = "execution";

fn default_true() -> bool {
    true
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Switches {
    #[serde(default = "default_true")]
    pub sandbox: bool,
    #[serde(default = "default_true")]
    pub network: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub strict: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
}

impl Default for Switches {
    fn default() -> Self {
        Self {
            sandbox: true,
            network: true,
            strict: false,
            env: Vec::new(),
        }
    }
}

impl Switches {
    pub fn unsandboxed() -> Self {
        Self {
            sandbox: false,
            network: true,
            strict: false,
            env: Vec::new(),
        }
    }
}

#[derive(Debug, serde::Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ExecutionSettingsError {
    #[error("{message}")]
    Failed { message: String },
    #[error("{message}")]
    Cancelled { message: String },
}

impl From<HostError> for ExecutionSettingsError {
    fn from(error: HostError) -> Self {
        match error {
            HostError::Cancelled(message) => Self::Cancelled { message },
            HostError::Failed { message, .. } => Self::Failed { message },
        }
    }
}

pub trait ExecutionSettingsRead: Send + Sync + 'static {
    fn read(&self, cancel: CancellationToken) -> HostFuture<'_, Switches>;
}

pub struct ExecutionSettings(Arc<dyn ExecutionSettingsRead>);

impl ExecutionSettings {
    pub fn new(read: Arc<dyn ExecutionSettingsRead>) -> Self {
        Self(read)
    }

    pub fn from_settings(
        settings: Arc<crate::settings::Settings>,
        source: crate::settings::SourceId,
    ) -> Self {
        Self::from_read(move |cancel| {
            let settings = settings.clone();
            let source = source.clone();
            Box::pin(async move {
                let document = settings
                    .read(
                        crate::settings::ReadSettings {
                            source,
                            scope: crate::settings::SettingsScope::User,
                        },
                        crate::host::cancelled_on(&cancel),
                    )
                    .await
                    .map_err(|error| match error {
                        crate::settings::SettingsFaceError::Cancelled => {
                            HostError::Cancelled(error.to_string())
                        }
                        error => HostError::failed(error.to_string()),
                    })?;
                serde_json::from_value(document)
                    .map_err(|error| HostError::failed(error.to_string()))
            })
        })
    }

    pub fn fixed(switches: Switches) -> Self {
        struct Fixed(Switches);
        impl ExecutionSettingsRead for Fixed {
            fn read(&self, _: CancellationToken) -> HostFuture<'_, Switches> {
                let switches = self.0.clone();
                Box::pin(async move { Ok(switches) })
            }
        }
        Self(Arc::new(Fixed(switches)))
    }

    pub fn from_read<F>(read: F) -> Self
    where
        F: Fn(
                CancellationToken,
            )
                -> BoxFuture<'static, std::result::Result<Switches, crate::host::HostError>>
            + Send
            + Sync
            + 'static,
    {
        struct Read<F>(F);
        impl<F> ExecutionSettingsRead for Read<F>
        where
            F: Fn(
                    CancellationToken,
                )
                    -> BoxFuture<'static, std::result::Result<Switches, crate::host::HostError>>
                + Send
                + Sync
                + 'static,
        {
            fn read(&self, cancel: CancellationToken) -> HostFuture<'_, Switches> {
                (self.0)(cancel)
            }
        }
        Self(Arc::new(Read(read)))
    }
}

impl PublicService for ExecutionSettings {}

#[rutis::service(name = "executionSettings")]
impl ExecutionSettings {
    pub async fn read(
        &self,
        cancelled: CancelledFn,
    ) -> std::result::Result<Switches, ExecutionSettingsError> {
        read_until_cancelled(
            cancelled,
            || HostError::Cancelled("execution settings read cancelled".into()),
            |cancel| self.0.read(cancel),
        )
        .await
        .map_err(ExecutionSettingsError::from)
    }
}
