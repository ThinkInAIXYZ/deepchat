use super::*;

#[derive(Debug, Clone)]
pub struct HostPlatformConfig {
    pub execution: Key<ExecutionSettings>,
    pub toolchain: Key<Toolchains>,
    pub exec_shell_file: Option<(usize, PathBuf)>,
    pub home: Option<PathBuf>,
}

pub struct HostPlatformPlugin {
    config: HostPlatformConfig,
    storage: Option<Key<FileStorage>>,
    execution: Option<Key<ExecutionSettings>>,
    toolchain: Option<Key<Toolchains>>,
    product_home: Option<PathBuf>,
    child_home: Option<PathBuf>,
    protected_files: Vec<PathBuf>,
    strict_boundary: bool,
    target: crate::environment::MountTarget,
    plugin_name: String,
}
impl HostPlatformPlugin {
    pub fn new(names: &Names<'_>, config: HostPlatformConfig) -> rutis::Result<Self> {
        let storage = uses_storage(&config)
            .then(|| names.key::<FileStorage>())
            .transpose()?;
        let execution = Some(config.execution.clone());
        let toolchain = Some(config.toolchain.clone());
        Ok(Self {
            config,
            storage,
            execution,
            toolchain,
            product_home: None,
            child_home: None,
            protected_files: Vec::new(),
            strict_boundary: false,
            target: crate::environment::MountTarget::Local,
            plugin_name: "HostPlatform".into(),
        })
    }

    pub fn standalone(target: crate::environment::MountTarget, home: Option<PathBuf>) -> Self {
        let plugin_name = target.plugin_name("HostPlatform");
        Self {
            config: HostPlatformConfig {
                execution: Key::<ExecutionSettings>::of(),
                toolchain: Key::<Toolchains>::of(),
                exec_shell_file: None,
                home,
            },
            storage: None,
            execution: None,
            toolchain: None,
            product_home: None,
            child_home: None,
            protected_files: Vec::new(),
            strict_boundary: false,
            target,
            plugin_name,
        }
    }

    pub fn with_product_home(mut self, home: Option<PathBuf>) -> Self {
        self.product_home = home;
        self
    }

    pub fn with_child_home(mut self, home: Option<PathBuf>) -> Self {
        self.child_home = home;
        self
    }

    pub fn with_protected_files(mut self, files: Vec<PathBuf>) -> Self {
        self.protected_files = files;
        self
    }

    pub fn with_strict_boundary(mut self, strict: bool) -> Self {
        self.strict_boundary = strict;
        self
    }

    pub fn with_mount_target(mut self, target: crate::environment::MountTarget) -> Self {
        self.plugin_name = target.plugin_name("HostPlatform");
        self.target = target;
        self
    }
}
pub(super) fn uses_storage(config: &HostPlatformConfig) -> bool {
    config.exec_shell_file.is_some()
}
impl DynPlugin for HostPlatformPlugin {
    fn name(&self) -> &str {
        &self.plugin_name
    }
    fn injects(&self) -> Vec<TypeKey> {
        self.storage
            .iter()
            .map(|storage| storage.erase())
            .chain(self.execution.iter().map(|execution| execution.erase()))
            .chain(self.toolchain.iter().map(|toolchain| toolchain.erase()))
            .collect()
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let storage = match &self.storage {
                Some(storage) => Some(ctx.require_at(storage)?),
                None => None,
            };
            let shell_file = self
                .config
                .exec_shell_file
                .clone()
                .zip(storage.clone())
                .map(|((root, relative), storage)| (storage, root, relative));
            let config = match &shell_file {
                Some((storage, root, relative)) => read_config(storage, *root, relative).await,
                None => Ok(None),
            };
            let env: Vec<_> = std::env::vars_os().collect();
            let shell = resolve_shell(config.clone(), &env).await;
            if self.target.is_local() {
                ctx.provide_at(
                    Key::<ExecShellSettingsService>::of(),
                    Arc::new(ExecShellSettingsService::new(
                        shell_file.clone(),
                        env.clone(),
                    )),
                )?;
            }
            let mut platform = HostPlatform::current(shell)
                .map_err(|error| rutis::Error::from(ErrorKind::PluginFailed(error.into())))?;
            if let Some(home) = &self.config.home {
                platform.home = home.clone();
            }
            if !self.target.is_local()
                && let Ok(canonical) = std::fs::canonicalize(&platform.home)
            {
                platform.home = canonical;
            }
            let child_home = self
                .child_home
                .as_ref()
                .or_else(|| self.config.home.as_ref().map(|_| &platform.home));
            if let Some(child_home) = child_home {
                let keys: &[&str] = if cfg!(windows) {
                    &["USERPROFILE", "HOME"]
                } else {
                    &["HOME"]
                };
                platform
                    .env
                    .retain(|(name, _)| !keys.iter().any(|key| name.eq_ignore_ascii_case(key)));
                for key in keys {
                    platform
                        .env
                        .push((OsString::from(key), child_home.as_os_str().to_os_string()));
                }
            }
            platform.product_home = self.product_home.clone();
            platform.protected_files = self.protected_files.clone();
            platform.strict_boundary = self.strict_boundary;
            platform.shell_file = shell_file;
            let execution = match &self.execution {
                Some(key) => ctx.require_at(key)?,
                None => Arc::new(ExecutionSettings::fixed(Switches::unsandboxed())),
            };
            platform.execution = Some(execution);
            let toolchain = match &self.toolchain {
                Some(key) => ctx.require_at(key)?,
                None => Arc::new(Toolchains::fixed(Vec::new())),
            };
            platform.toolchain = Some(toolchain);
            platform.shell.lock().await.config = config;
            platform.command_shutdown = ctx.cancellation_token().child_token();
            let platform = Arc::new(platform);
            let _ = tokio::task::spawn_blocking(temp_scope::sweep_stale_session_temps).await;
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                let probe_platform = platform.clone();
                let cancel = ctx.cancellation_token().child_token();
                let _ = tokio::task::spawn_blocking(move || {
                    probe_platform.warm_sandbox_backend(&cancel);
                })
                .await;
            }
            let owner = platform.clone();
            ctx.effect(move || async move {
                {
                    let _admission = owner.commands.lock().unwrap();
                    owner.command_shutdown.cancel();
                }
                owner.command_workers.close();
                owner.command_workers.wait().await;
                owner.commands.lock().unwrap().clear();
                owner.session_temps.close().await;
                Ok(())
            })?;
            crate::environment::provide_targeted_marked_service(
                ctx,
                &self.target,
                crate::environment::SERVICE_HOST_PLATFORM,
                platform,
            )?;
            Ok(Effect::Done)
        })
    }
}

pub struct SessionTempScopePlugin {
    platform: Key<HostPlatform>,
    identity: Key<dim_agent_runtime::SessionScope>,
    lifecycle: Key<dim_agent_runtime::SessionLifecycle>,
}

impl SessionTempScopePlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            platform: names.key()?,
            identity: names.key()?,
            lifecycle: names.key()?,
        })
    }
}

impl DynPlugin for SessionTempScopePlugin {
    fn name(&self) -> &str {
        "HostPlatformSession"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.identity.erase(), self.lifecycle.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let identity = ctx.require_at(&self.identity)?;
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            if let Some(platform) = ctx.get_at(&self.platform) {
                let session_id = identity.session_id().clone();
                ctx.effect(move || async move {
                    use futures_util::FutureExt;
                    if lifecycle.closing().now_or_never().is_some() && !lifecycle.unloading() {
                        let _ = platform
                            .release_temp_scope(TempScopeRequest {
                                temp_scope: session_id,
                            })
                            .await;
                    }
                    Ok(())
                })?;
            }
            Ok(Effect::Done)
        })
    }
}
