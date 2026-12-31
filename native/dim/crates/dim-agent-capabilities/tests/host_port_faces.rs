use dim_agent_capabilities::agent_loop::prompt_suggestion::PromptSuggestionSettingsError;
use dim_agent_capabilities::file_storage::{FileStorage, FileStoragePlugin};
use dim_agent_capabilities::host::{
    HostError, HostErrorKind, HostFuture, ModelPortError, cancelled_on,
};
use dim_agent_capabilities::host_platform::ExecShellSettingsService;
use dim_agent_capabilities::host_platform::execution_settings::ExecutionSettingsError;
use dim_agent_capabilities::host_platform::toolchain::{
    InstalledToolchain, ToolchainSourceReply, ToolchainView, Toolchains,
};
use dim_agent_capabilities::model_provider::service::{
    AdoptStartupAdopted, AdoptStartupFn, AdoptStartupReply, AdoptStartupRequest,
    ProviderOperations, ProviderService, ResolveRequest, RetainStartupRequest, SelectableReply,
    SelectableRequest, StartupInput, StartupTarget,
};
use dim_agent_types::{ModalityModelSnapshot, ModelId, ModelProtocol, ModelSelection};
use futures_util::FutureExt;
use rutis::Ctx;
use rutis::host::{CtxHost, FiberState, Key};
use rutis_bridge::session::{Error, HostDispatch, Value as RpcValue, host_key};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn face(root: &Ctx, name: &str) -> Arc<dyn HostDispatch> {
    root.get_at::<dyn HostDispatch>(&host_key(name))
        .unwrap_or_else(|| panic!("{name} is a data face"))
}

async fn call(port: &Arc<dyn HostDispatch>, method: &str, request: Value) -> Result<Value, Error> {
    match port.invoke(method, RpcValue::List(vec![request.into()]))? {
        RpcValue::Reference(reply) if reply.is_future() => Ok(reply.wait_async().await?.json()?),
        value => Ok(value.json()?),
    }
}

async fn wire<T: DeserializeOwned>(root: &Ctx, name: &str, method: &str) -> T {
    let reply = call(&face(root, name), method, json!({}))
        .await
        .unwrap_or_else(|error| panic!("{name}.{method}: {error}"));
    serde_json::from_value(reply).unwrap_or_else(|error| panic!("{name}.{method}: {error}"))
}

async fn call_args(
    port: &Arc<dyn HostDispatch>,
    method: &str,
    args: Vec<RpcValue>,
) -> Result<Value, Error> {
    match port.invoke(method, RpcValue::List(args))? {
        RpcValue::Reference(reply) if reply.is_future() => Ok(reply.wait_async().await?.json()?),
        value => Ok(value.json()?),
    }
}

fn never_callback() -> RpcValue {
    let pending = RpcValue::future(std::future::pending::<Result<RpcValue, Error>>());
    RpcValue::callback(move |_| Ok(pending.clone()))
}

async fn wire_without_request<T: DeserializeOwned>(root: &Ctx, name: &str, method: &str) -> T {
    let reply = match face(root, name)
        .invoke(method, serde_json::json!([{}]).into())
        .unwrap_or_else(|error| panic!("{name}.{method}: {error}"))
    {
        RpcValue::Reference(reply) if reply.is_future() => reply
            .wait_async()
            .await
            .unwrap_or_else(|error| panic!("{name}.{method}: {error}"))
            .json()
            .unwrap_or_else(|error| panic!("{name}.{method}: {error}")),
        value => value
            .json()
            .unwrap_or_else(|error| panic!("{name}.{method}: {error}")),
    };
    serde_json::from_value(reply).unwrap_or_else(|error| panic!("{name}.{method}: {error}"))
}

#[tokio::test]
async fn the_installed_runtimes_answer_the_same_through_the_binding_and_the_face() {
    let root = Ctx::root().unwrap();
    let installed = vec![
        InstalledToolchain {
            bin: "/home/runtimes/node-v22/bin".into(),
            root: "/home/runtimes/node-v22".into(),
        },
        InstalledToolchain {
            bin: "/home/runtimes/python/bin".into(),
            root: "/home/runtimes/python".into(),
        },
    ];
    dim_agent_capabilities::host_platform::toolchain::provide(&root, &Toolchains::fixed(installed))
        .unwrap();
    let binding = root.get::<Toolchains>().unwrap();
    let listed = wire_without_request::<ToolchainSourceReply>(&root, "toolchains", "list").await;
    assert_eq!(
        binding.list(dim_agent_capabilities::Empty {}).unwrap(),
        listed
    );
    assert_eq!(
        listed,
        ToolchainSourceReply {
            toolchains: vec![
                ToolchainView {
                    bin: "/home/runtimes/node-v22/bin".into(),
                    root: "/home/runtimes/node-v22".into(),
                },
                ToolchainView {
                    bin: "/home/runtimes/python/bin".into(),
                    root: "/home/runtimes/python".into(),
                },
            ],
        }
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_runtime_whose_path_cannot_cross_is_left_out_and_the_others_still_list() {
    use std::os::unix::ffi::OsStringExt;
    let root = Ctx::root().unwrap();
    let odd = std::ffi::OsString::from_vec(vec![b'/', b'r', 0xff, b'n']);
    let installed = vec![
        InstalledToolchain {
            bin: "/home/runtimes/node/bin".into(),
            root: "/home/runtimes/node".into(),
        },
        InstalledToolchain {
            bin: odd.into(),
            root: "/home/runtimes/odd".into(),
        },
    ];
    dim_agent_capabilities::host_platform::toolchain::provide(&root, &Toolchains::fixed(installed))
        .unwrap();
    let listed = root
        .get::<Toolchains>()
        .unwrap()
        .list(dim_agent_capabilities::Empty {})
        .unwrap();
    assert_eq!(
        listed.toolchains,
        [ToolchainView {
            bin: "/home/runtimes/node/bin".into(),
            root: "/home/runtimes/node".into(),
        }],
        "one unrepresentable entry does not remove the runtimes a child can use"
    );
}

#[tokio::test]
async fn toolchain_runtime_registration_withdraws_when_caller_ctx_disposes() {
    use dim_agent_capabilities::host_platform::toolchain::{
        RegisterToolchainRequest, WithdrawToolchainRequest,
    };
    use rutis::Plugin;

    struct RegisterOnce {
        host: Arc<Toolchains>,
    }
    impl Plugin for RegisterOnce {
        type Deps = ();
        fn name(&self) -> &str {
            "RegisterOnce"
        }
        async fn apply(&self, ctx: &Ctx, (): ()) -> rutis::Result {
            let kits = std::env::temp_dir().join("compat");
            self.host
                .register_runtime(
                    ctx,
                    RegisterToolchainRequest {
                        plugin: "compat:kit-a".into(),
                        bin: kits.join("kit-a/bin").display().to_string(),
                        root: kits.join("kit-a").display().to_string(),
                    },
                )
                .unwrap();
            self.host
                .register_runtime(
                    ctx,
                    RegisterToolchainRequest {
                        plugin: "compat:kit-b".into(),
                        bin: kits.join("kit-b/bin").display().to_string(),
                        root: kits.join("kit-b").display().to_string(),
                    },
                )
                .unwrap();
            Ok(())
        }
    }

    let root = Ctx::root_with(tokio::runtime::Handle::current());
    let base = vec![InstalledToolchain {
        bin: "/home/runtimes/node/bin".into(),
        root: "/home/runtimes/node".into(),
    }];
    dim_agent_capabilities::host_platform::toolchain::provide(&root, &Toolchains::fixed(base))
        .unwrap();
    let host = root.get::<Toolchains>().unwrap();

    let view = root.plugin(RegisterOnce { host: host.clone() });
    (&view).await.unwrap();
    let listed = host.list(dim_agent_capabilities::Empty {}).unwrap();
    assert_eq!(listed.toolchains.len(), 3, "{:?}", listed.toolchains);

    host.withdraw_runtime(
        &root,
        WithdrawToolchainRequest {
            plugin: "compat:kit-a".into(),
        },
    )
    .unwrap();
    assert_eq!(
        host.list(dim_agent_capabilities::Empty {})
            .unwrap()
            .toolchains
            .len(),
        3,
        "another caller ctx cannot withdraw entries owned by a different ctx"
    );

    view.dispose().await.unwrap();
    let after = host.list(dim_agent_capabilities::Empty {}).unwrap();
    assert_eq!(
        after.toolchains,
        [ToolchainView {
            bin: "/home/runtimes/node/bin".into(),
            root: "/home/runtimes/node".into(),
        }],
        "disposing caller ctx withdraws all its runtime toolchains"
    );
    root.shutdown().await.unwrap();
}

struct SelectableOwner;

impl ProviderOperations for SelectableOwner {
    fn resolve(
        &self,
        request: ResolveRequest,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, ModelSelection> {
        let id = request.explicit.unwrap_or(ModelId {
            provider_id: "provider".into(),
            model_id: "default".into(),
        });
        Box::pin(async move {
            Ok(ModelSelection {
                provider_id: id.provider_id,
                model_id: id.model_id,
                capability_snapshot: None,
                config: None,
                metadata: None,
            })
        })
    }

    fn preferences(
        &self,
        _request: dim_agent_capabilities::model_provider::service::PreferencesRequest,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, ModelSelection> {
        Box::pin(async { Err(HostError::failed("not offered")) })
    }

    fn selectable(
        &self,
        _request: SelectableRequest,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, SelectableReply> {
        Box::pin(async {
            Ok(SelectableReply {
                models: Vec::new(),
                default: None,
                modality: vec![ModalityModelSnapshot {
                    target: ModelId {
                        provider_id: "provider".into(),
                        model_id: "media".into(),
                    },
                    operations: vec!["image.generate".into()],
                    protocol: ModelProtocol::OpenaiCompatible,
                }],
            })
        })
    }

    fn invoke(
        &self,
        _request: dim_agent_capabilities::model_provider::service::InvokeRequest,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, dim_agent_capabilities::model_provider::service::InvokeReply> {
        Box::pin(async { Err(HostError::failed("not offered")) })
    }

    fn adopt_startup(
        &self,
        request: AdoptStartupRequest,
        adopt: AdoptStartupFn,
        _cancel: CancellationToken,
    ) -> rutis::host::BoxFuture<'_, Result<AdoptStartupReply, ModelPortError>> {
        Box::pin(async move {
            let model = ModelSelection {
                provider_id: request.target.provider.unwrap_or_else(|| "direct".into()),
                model_id: request
                    .target
                    .model_id
                    .unwrap_or_else(|| "default-startup".into()),
                capability_snapshot: None,
                config: None,
                metadata: None,
            };
            let adopted = adopt(model.clone()).await?;
            Ok(AdoptStartupReply {
                model,
                auto_compact_window_elevation: None,
                adopted,
            })
        })
    }

    fn retain_startup(
        &self,
        _request: RetainStartupRequest,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn adopt_startup_matches_between_binding_and_wire_and_retires_three_step_methods() {
    let root = Ctx::root().unwrap();
    root.provide(ProviderService::new(Arc::new(SelectableOwner)))
        .unwrap();
    let binding = root.get::<ProviderService>().unwrap();
    let port = face(&root, "providerService");
    let request = AdoptStartupRequest {
        target: StartupTarget {
            provider: Some("provider".into()),
            model_id: Some("startup-model".into()),
        },
        cwd: "/work".into(),
        preferences: Default::default(),
        input: StartupInput::default(),
        current: None,
        selection_scope: None,
    };
    let native = binding
        .adopt_startup(request.clone(), |model| {
            Box::pin(async move {
                assert_eq!(model.model_id, "startup-model");
                Ok(AdoptStartupAdopted {
                    session_id: "sess-1".into(),
                    generation: None,
                })
            })
        })
        .await
        .unwrap();
    let callback = RpcValue::callback(|args| {
        let model: ModelSelection = serde_json::from_value(args.list()?[0].clone().json()?)
            .map_err(|error| Error::value(error.to_string()))?;
        assert_eq!(model.model_id, "startup-model");
        Ok(json!({"sessionId": "sess-1"}).into())
    });
    let wired: AdoptStartupReply = serde_json::from_value(
        call_args(
            &port,
            "adoptStartup",
            vec![serde_json::to_value(&request).unwrap().into(), callback],
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(wired.model, native.model);
    assert_eq!(wired.adopted, native.adopted);

    let failing_callback = RpcValue::callback(|_| {
        Err(rutis_bridge::exports::failure(
            "ModelPortError",
            "invalid_request",
            "adopt rejected".to_string(),
            None,
        ))
    });
    let error = call_args(
        &port,
        "adoptStartup",
        vec![
            serde_json::to_value(&request).unwrap().into(),
            failing_callback,
        ],
    )
    .await
    .expect_err("a failing adopt callback fails adoptStartup");
    assert_eq!(error.code(), Some("invalid_request"));

    for retired in ["prepareStartup", "releaseStartup"] {
        assert!(
            call(&port, retired, json!({})).await.is_err(),
            "{retired} is retired from providerService"
        );
    }
    let stale_retain = call(
        &port,
        "retainStartup",
        json!({
            "sessionId": "sess-1",
            "model": native.model,
            "admissionId": "old-id"
        }),
    )
    .await
    .expect_err("retainStartup rejects retired admissionId");
    assert_eq!(stale_retain.code(), Some("bad-argument"));
}

#[tokio::test]
async fn the_provider_snapshot_answers_its_documented_request() {
    let root = Ctx::root().unwrap();
    root.provide(ProviderService::new(Arc::new(SelectableOwner)))
        .unwrap();
    let binding = root.get::<ProviderService>().unwrap();
    let empty = wire::<SelectableReply>(&root, "providerService", "selectable").await;
    assert!(empty.models.is_empty());
    assert_eq!(
        binding
            .selectable(SelectableRequest {})
            .now_or_never()
            .expect("a ready native read needs no bridge task")
            .unwrap(),
        empty
    );
    assert_eq!(empty.modality.len(), 1);
    let refused = call(
        &face(&root, "providerService"),
        "selectable",
        json!({"unexpected": true}),
    )
    .await
    .expect_err("an unknown request field is refused");
    assert_eq!(refused.code(), Some("bad-argument"));
}

#[tokio::test]
async fn the_model_selection_answers_the_same_through_the_binding_and_the_face() {
    let root = Ctx::root().unwrap();
    root.provide(ProviderService::new(Arc::new(SelectableOwner)))
        .unwrap();
    let binding = root.get::<ProviderService>().unwrap();
    let request = ResolveRequest {
        explicit: Some(ModelId {
            provider_id: "provider".into(),
            model_id: "chosen".into(),
        }),
        cwd: Some("/work".into()),
        reasoning_effort: None,
    };
    let reply = call(
        &face(&root, "providerService"),
        "resolve",
        serde_json::to_value(&request).unwrap(),
    )
    .await
    .unwrap();
    let selected: ModelSelection = serde_json::from_value(reply).unwrap();
    assert_eq!(
        binding
            .resolve(request)
            .now_or_never()
            .expect("a ready native read needs no bridge task")
            .unwrap(),
        selected
    );
    assert_eq!(selected.model_id, "chosen");
}

struct FailingOwner;

impl ProviderOperations for FailingOwner {
    fn resolve(
        &self,
        _request: ResolveRequest,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, ModelSelection> {
        Box::pin(async { Err(HostError::Cancelled("the owner closed".into())) })
    }

    fn preferences(
        &self,
        _request: dim_agent_capabilities::model_provider::service::PreferencesRequest,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, ModelSelection> {
        Box::pin(async { Err(HostError::failed("not offered")) })
    }

    fn selectable(
        &self,
        _request: SelectableRequest,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, SelectableReply> {
        Box::pin(async { Err(HostError::classified(HostErrorKind::Other, "storage")) })
    }

    fn invoke(
        &self,
        _request: dim_agent_capabilities::model_provider::service::InvokeRequest,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, dim_agent_capabilities::model_provider::service::InvokeReply> {
        Box::pin(async { Err(HostError::failed("not offered")) })
    }
}

#[tokio::test]
async fn a_host_failure_keeps_the_code_its_caller_acts_on() {
    let root = Ctx::root().unwrap();
    root.provide(ProviderService::new(Arc::new(FailingOwner)))
        .unwrap();
    let cancelled = call(&face(&root, "providerService"), "resolve", json!({}))
        .await
        .expect_err("the owner fails");
    assert_eq!(cancelled.code(), Some("cancelled"));
    let failed = call(&face(&root, "providerService"), "selectable", json!({}))
        .await
        .expect_err("the owner fails");
    assert_eq!(failed.code(), Some("failed"));
    let binding = root.get::<ProviderService>().unwrap();
    let cancelled = binding.resolve(ResolveRequest::default()).await;
    assert!(
        matches!(cancelled, Err(ModelPortError::Cancelled { .. })),
        "{cancelled:?}"
    );
    let failed = binding.selectable(SelectableRequest {}).await;
    assert!(
        matches!(failed, Err(ModelPortError::Failed { .. })),
        "{failed:?}"
    );
}

#[test]
fn the_port_errors_cross_as_code_and_message() {
    let cancelled = serde_json::to_value(ModelPortError::Cancelled {
        message: "stop".into(),
    })
    .unwrap();
    assert_eq!(cancelled, json!({"code": "cancelled", "message": "stop"}));
    let closed = serde_json::to_value(ModelPortError::OwnerClosed {
        message: "reload".into(),
    })
    .unwrap();
    assert_eq!(closed, json!({"code": "owner_closed", "message": "reload"}));
    let failed = serde_json::to_value(ExecutionSettingsError::Failed {
        message: "no document".into(),
    })
    .unwrap();
    assert_eq!(failed, json!({"code": "failed", "message": "no document"}));
    let failed = serde_json::to_value(PromptSuggestionSettingsError::Failed {
        message: "no document".into(),
    })
    .unwrap();
    assert_eq!(failed, json!({"code": "failed", "message": "no document"}));
}

#[tokio::test]
async fn read_faces_obey_pre_cancel_non_cooperative_cancel_and_drop_cancel() {
    use dim_agent_capabilities::{
        agent_loop::prompt_suggestion::{
            PromptSuggestionConfig, PromptSuggestionSettings, PromptSuggestionSettingsRead,
        },
        host::{HostFuture, cancelled_on},
        host_platform::execution_settings::{ExecutionSettings, ExecutionSettingsRead, Switches},
        permission::{PermissionRules, PermissionRulesError, ReadCommandRules},
        prompt::settings::{PromptSettings, PromptSettingsError, PromptSettingsRead},
    };
    use dim_agent_types::CommandRule;
    use std::time::Duration;

    struct Hung<T>(
        tokio::sync::mpsc::UnboundedSender<CancellationToken>,
        std::marker::PhantomData<T>,
    );
    impl<T> Hung<T> {
        fn new(tx: tokio::sync::mpsc::UnboundedSender<CancellationToken>) -> Arc<Self> {
            Arc::new(Self(tx, std::marker::PhantomData))
        }
        fn hang(&self, cancel: CancellationToken) -> HostFuture<'_, T> {
            self.0.send(cancel).unwrap();
            Box::pin(async {
                std::future::pending::<()>().await;
                unreachable!()
            })
        }
    }
    impl ReadCommandRules for Hung<Vec<CommandRule>> {
        fn rules(&self, cancel: CancellationToken) -> HostFuture<'_, Vec<CommandRule>> {
            self.hang(cancel)
        }
    }
    impl ExecutionSettingsRead for Hung<Switches> {
        fn read(&self, cancel: CancellationToken) -> HostFuture<'_, Switches> {
            self.hang(cancel)
        }
    }
    impl PromptSettingsRead for Hung<Option<String>> {
        fn base(&self, cancel: CancellationToken) -> HostFuture<'_, Option<String>> {
            self.hang(cancel)
        }
        fn summary(&self, cancel: CancellationToken) -> HostFuture<'_, Option<String>> {
            self.hang(cancel)
        }
        fn skills(&self, cancel: CancellationToken) -> HostFuture<'_, Option<String>> {
            self.hang(cancel)
        }
    }
    impl PromptSuggestionSettingsRead for Hung<PromptSuggestionConfig> {
        fn read(&self, cancel: CancellationToken) -> HostFuture<'_, PromptSuggestionConfig> {
            self.hang(cancel)
        }
    }

    async fn check<T, E, F, Fut>(
        label: &str,
        reads: &mut tokio::sync::mpsc::UnboundedReceiver<CancellationToken>,
        is_cancelled: fn(&Result<T, E>) -> bool,
        invoke: F,
    ) where
        T: std::fmt::Debug + Send + 'static,
        E: std::fmt::Debug + Send + 'static,
        F: Fn(CancellationToken) -> Fut,
        Fut: std::future::Future<Output = Result<T, E>> + Send + 'static,
    {
        let precancelled = CancellationToken::new();
        precancelled.cancel();
        let outcome = tokio::time::timeout(Duration::from_secs(1), invoke(precancelled))
            .await
            .unwrap_or_else(|_| panic!("{label}: pre-cancelled read hung"));
        assert!(is_cancelled(&outcome), "{label}: {outcome:?}");
        assert!(
            reads.try_recv().is_err(),
            "{label}: pre-cancelled read entered the owner"
        );

        let caller = CancellationToken::new();
        let task = tokio::spawn(invoke(caller.clone()));
        let owner_cancel = tokio::time::timeout(Duration::from_secs(1), reads.recv())
            .await
            .unwrap_or_else(|_| panic!("{label}: owner did not start"))
            .unwrap();
        assert!(!owner_cancel.is_cancelled(), "{label}");
        caller.cancel();
        let outcome = tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap_or_else(|_| panic!("{label}: cancelling non-cooperative owner hung"))
            .unwrap();
        assert!(is_cancelled(&outcome), "{label}: {outcome:?}");
        assert!(
            owner_cancel.is_cancelled(),
            "{label}: owner token was not cancelled"
        );

        let caller = CancellationToken::new();
        let mut inflight = Box::pin(invoke(caller));
        tokio::select! {
            _ = &mut inflight => panic!("{label}: hung owner unexpectedly returned"),
            owner_cancel = reads.recv() => {
                let owner_cancel = owner_cancel.unwrap();
                assert!(!owner_cancel.is_cancelled(), "{label}");
                drop(inflight);
                assert!(
                    owner_cancel.is_cancelled(),
                    "{label}: dropping read future did not cancel owner token"
                );
            }
        }
    }

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let rules = Arc::new(PermissionRules::new(Hung::new(tx)));
    check(
        "permissionRules.rules",
        &mut rx,
        |r| matches!(r, Err(PermissionRulesError::Cancelled { .. })),
        |c| {
            let rules = rules.clone();
            async move { rules.rules(cancelled_on(&c)).await }
        },
    )
    .await;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let execution = Arc::new(ExecutionSettings::new(Hung::new(tx)));
    check(
        "executionSettings.read",
        &mut rx,
        |r| matches!(r, Err(ExecutionSettingsError::Cancelled { .. })),
        |c| {
            let execution = execution.clone();
            async move { execution.read(cancelled_on(&c)).await }
        },
    )
    .await;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let prompt = Arc::new(PromptSettings::new(Hung::new(tx)));
    check(
        "promptSettings.base",
        &mut rx,
        |r| matches!(r, Err(PromptSettingsError::Cancelled { .. })),
        |c| {
            let prompt = prompt.clone();
            async move { prompt.base(cancelled_on(&c)).await }
        },
    )
    .await;
    check(
        "promptSettings.summary",
        &mut rx,
        |r| matches!(r, Err(PromptSettingsError::Cancelled { .. })),
        |c| {
            let prompt = prompt.clone();
            async move { prompt.summary(cancelled_on(&c)).await }
        },
    )
    .await;
    check(
        "promptSettings.skills",
        &mut rx,
        |r| matches!(r, Err(PromptSettingsError::Cancelled { .. })),
        |c| {
            let prompt = prompt.clone();
            async move { prompt.skills(cancelled_on(&c)).await }
        },
    )
    .await;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let suggestion = Arc::new(PromptSuggestionSettings::new(Hung::new(tx)));
    check(
        "promptSuggestionSettings.read",
        &mut rx,
        |r| matches!(r, Err(PromptSuggestionSettingsError::Cancelled { .. })),
        |c| {
            let suggestion = suggestion.clone();
            async move { suggestion.read(cancelled_on(&c)).await }
        },
    )
    .await;
}

struct PromptRead {
    started: Option<tokio::sync::mpsc::UnboundedSender<CancellationToken>>,
    failure: Option<HostError>,
}
impl PromptRead {
    fn read(
        &self,
        cancel: CancellationToken,
    ) -> dim_agent_capabilities::host::HostFuture<'_, Option<String>> {
        Box::pin(async move {
            if let Some(started) = &self.started {
                started.send(cancel).unwrap();
                std::future::pending::<()>().await;
            }
            match &self.failure {
                Some(error) => Err(error.clone()),
                None => Ok(None),
            }
        })
    }
}
impl dim_agent_capabilities::prompt::settings::PromptSettingsRead for PromptRead {
    fn base(
        &self,
        cancel: CancellationToken,
    ) -> dim_agent_capabilities::host::HostFuture<'_, Option<String>> {
        self.read(cancel)
    }
    fn summary(
        &self,
        cancel: CancellationToken,
    ) -> dim_agent_capabilities::host::HostFuture<'_, Option<String>> {
        self.read(cancel)
    }
    fn skills(
        &self,
        cancel: CancellationToken,
    ) -> dim_agent_capabilities::host::HostFuture<'_, Option<String>> {
        self.read(cancel)
    }
}
#[tokio::test]
async fn prompt_override_ports_forward_missing_text_and_owner_failures() {
    use dim_agent_capabilities::prompt::settings::{PromptSettings, PromptSettingsError};
    for failure in [None, Some(HostError::failed("prompts settings: closed"))] {
        let owner = PromptSettings::new(Arc::new(PromptRead {
            started: None,
            failure: failure.clone(),
        }));
        let cancel = CancellationToken::new();
        let reads = [
            (owner.base(cancelled_on(&cancel)).await, "base"),
            (owner.skills(cancelled_on(&cancel)).await, "skills"),
            (owner.summary(cancelled_on(&cancel)).await, "summary"),
        ];
        for (got, port) in reads {
            match (&failure, got) {
                (Some(error), Err(PromptSettingsError::Failed { message })) => {
                    assert_eq!(message, error.to_string(), "{port}");
                }
                (None, Ok(text)) => assert!(text.text.is_none(), "{port}"),
                (failure, got) => panic!("{port} answered {got:?} with failure {failure:?}"),
            }
        }
    }
}

#[tokio::test]
async fn the_exec_shell_preference_answers_through_the_face() {
    let dir = std::env::temp_dir().join(format!("dim-exec-shell-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let root = Ctx::root().unwrap();
    let plugin = root.plugin(FileStoragePlugin::new(vec![dir.clone()]));
    let mut status = plugin.watch();
    while status.borrow().state != FiberState::Active {
        assert_ne!(
            status.borrow().state,
            FiberState::Failed,
            "{:?}",
            *status.borrow()
        );
        status.changed().await.unwrap();
    }
    let storage = root.get::<FileStorage>().unwrap();
    let host = ExecShellSettingsService::new(
        Some((storage, 0, "exec-shell.json".into())),
        std::env::vars_os().collect(),
    );
    let binding = host.clone();
    root.provide_at(Key::<ExecShellSettingsService>::of(), Arc::new(host))
        .unwrap();

    let methods = face(&root, "execShellSettings")
        .methods()
        .expect("a data face");
    assert_eq!(methods["read"], "async");
    assert_eq!(methods["update"], "async");

    let never = || -> dim_agent_capabilities::host::CancelledFn {
        let token = CancellationToken::new();
        Arc::new(move || {
            let token = token.clone();
            Box::pin(async move {
                token.cancelled().await;
                Ok(())
            }) as rutis::host::BoxFuture<'static, Result<(), rutis::Error>>
        })
    };
    let read = binding
        .read(dim_agent_capabilities::Empty {}, never())
        .await
        .unwrap();
    let wire_read = call_args(
        &face(&root, "execShellSettings"),
        "read",
        vec![serde_json::json!({}).into(), never_callback()],
    )
    .await
    .unwrap();
    assert_eq!(
        wire_read,
        serde_json::to_value(&read).unwrap(),
        "the binding and the wire answer the same"
    );
    assert_eq!(read.revision, "absent");
    assert!(read.config_error.is_none());
    let shell = read
        .shells
        .first()
        .expect("a detected shell")
        .executable_path
        .clone();

    let updated = binding
        .update(
            dim_agent_capabilities::host_platform::UpdateExecShellSettings {
                expected_revision: "absent".into(),
                executable_path: Some(shell.clone()),
            },
            never(),
        )
        .await
        .unwrap();
    assert_eq!(updated.executable_path.as_deref(), Some(shell.as_str()));
    assert_ne!(updated.revision, "absent");

    let request = json!({"expectedRevision": "absent", "executablePath": shell});
    let wire_conflict = call_args(
        &face(&root, "execShellSettings"),
        "update",
        vec![RpcValue::Data(request.clone()), never_callback()],
    )
    .await
    .unwrap_err();
    let text = format!("{wire_conflict:?}");
    assert!(text.contains("conflict"), "{text}");
    let conflict = binding
        .update(
            dim_agent_capabilities::host_platform::UpdateExecShellSettings {
                expected_revision: "absent".into(),
                executable_path: Some(shell.clone()),
            },
            never(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        conflict,
        dim_agent_capabilities::host_platform::ExecShellSettingsError::Conflict
    ));
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let invalid_root = Ctx::root().unwrap();
        let invalid_storage = root.get::<FileStorage>().unwrap();
        let invalid_host = ExecShellSettingsService::new(
            Some((
                invalid_storage,
                0,
                std::path::PathBuf::from(std::ffi::OsString::from_vec(vec![b'e', 0xff])),
            )),
            std::env::vars_os().collect(),
        );
        let invalid_binding = invalid_host.clone();
        invalid_root
            .provide_at(
                Key::<ExecShellSettingsService>::of(),
                Arc::new(invalid_host),
            )
            .unwrap();
        assert!(matches!(
            invalid_binding
                .read(dim_agent_capabilities::Empty {}, never())
                .await,
            Err(dim_agent_capabilities::host_platform::ExecShellSettingsError::Invalid { .. })
        ));
        assert!(matches!(
            invalid_binding
                .update(
                    dim_agent_capabilities::host_platform::UpdateExecShellSettings {
                        expected_revision: "absent".into(),
                        executable_path: Some(shell),
                    },
                    never(),
                )
                .await,
            Err(dim_agent_capabilities::host_platform::ExecShellSettingsError::Invalid { .. })
        ));
        let wire_invalid = call_args(
            &face(&invalid_root, "execShellSettings"),
            "read",
            vec![serde_json::json!({}).into(), never_callback()],
        )
        .await
        .unwrap_err();
        let wire_text = format!("{wire_invalid:?}");
        assert!(wire_text.contains("invalid"), "{wire_text}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
