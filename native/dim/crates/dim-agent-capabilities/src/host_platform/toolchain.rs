use rutis::Ctx;
use rutis::host::{CtxHost, InstanceId, Key};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledToolchain {
    pub bin: PathBuf,
    pub root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolchainView {
    pub bin: String,
    pub root: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolchainSourceReply {
    pub toolchains: Vec<ToolchainView>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegisterToolchainRequest {
    pub plugin: String,
    pub bin: String,
    pub root: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WithdrawToolchainRequest {
    pub plugin: String,
}

#[derive(Debug, serde::Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ToolchainSourceError {
    #[error("{message}")]
    Invalid { message: String },
    #[error("{message}")]
    Failed { message: String },
}

pub type InstalledToolchains = Arc<dyn Fn() -> Vec<InstalledToolchain> + Send + Sync>;

#[derive(Clone)]
pub struct Toolchains {
    base: InstalledToolchains,
    runtime: Arc<Mutex<BTreeMap<(String, String), InstalledToolchain>>>,
    disposers: Arc<Mutex<HashSet<InstanceId>>>,
}

impl Toolchains {
    pub fn new(toolchains: InstalledToolchains) -> Self {
        Self {
            base: toolchains,
            runtime: Arc::default(),
            disposers: Arc::default(),
        }
    }

    pub fn fixed(toolchains: Vec<InstalledToolchain>) -> Self {
        Self::new(Arc::new(move || toolchains.clone()))
    }

    fn ensure_disposer(&self, caller: &Ctx) -> std::result::Result<(), ToolchainSourceError> {
        let owner = caller.instance();
        if !self.disposers.lock().unwrap().insert(owner) {
            return Ok(());
        }
        let owner_key = owner.to_string();
        let runtime = self.runtime.clone();
        let disposers = self.disposers.clone();
        if let Err(error) = caller.effect(move || async move {
            runtime
                .lock()
                .unwrap()
                .retain(|(_, entry), _| entry != &owner_key);
            disposers.lock().unwrap().remove(&owner);
            Ok(())
        }) {
            self.disposers.lock().unwrap().remove(&owner);
            return Err(ToolchainSourceError::Failed {
                message: error.to_string(),
            });
        }
        Ok(())
    }
}

#[rutis::service]
impl Toolchains {
    pub fn list(
        &self,
        _request: crate::host::port_faces::Empty,
    ) -> std::result::Result<ToolchainSourceReply, ToolchainSourceError> {
        let mut toolchains: Vec<ToolchainView> = (self.base)().iter().filter_map(view).collect();
        toolchains.extend(self.runtime.lock().unwrap().values().filter_map(view));
        Ok(ToolchainSourceReply { toolchains })
    }

    pub fn register_runtime(
        &self,
        caller: &Ctx,
        request: RegisterToolchainRequest,
    ) -> std::result::Result<(), ToolchainSourceError> {
        if request.plugin.trim().is_empty() {
            return Err(ToolchainSourceError::Invalid {
                message: "empty plugin toolchain name".into(),
            });
        }
        let bin = PathBuf::from(&request.bin);
        let root = PathBuf::from(&request.root);
        if !bin.is_absolute() || !root.is_absolute() {
            return Err(ToolchainSourceError::Invalid {
                message: "toolchain bin and root paths must be absolute".into(),
            });
        }
        self.ensure_disposer(caller)?;
        self.runtime.lock().unwrap().insert(
            (request.plugin, caller.instance().to_string()),
            InstalledToolchain { bin, root },
        );
        Ok(())
    }

    pub fn withdraw_runtime(
        &self,
        caller: &Ctx,
        request: WithdrawToolchainRequest,
    ) -> std::result::Result<(), ToolchainSourceError> {
        self.runtime
            .lock()
            .unwrap()
            .remove(&(request.plugin, caller.instance().to_string()));
        Ok(())
    }
}

pub fn provide(ctx: &Ctx, host: &Toolchains) -> rutis::Result<()> {
    let host = Arc::new(host.clone());
    ctx.provide_at(Key::<Toolchains>::of(), host)?;
    Ok(())
}

fn view(toolchain: &InstalledToolchain) -> Option<ToolchainView> {
    fn text(path: &Path) -> Option<String> {
        path.to_str().map(str::to_owned)
    }
    let bin = text(&toolchain.bin)?;
    let root = text(&toolchain.root)?;
    Some(ToolchainView { bin, root })
}
