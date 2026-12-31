use super::*;
use crate::understand_tests::DeclaredCategories;
use dim_agent_capabilities::{
    file_storage::{FileStoragePlugin, plugin_files::PluginFilesPlugin},
    host::{HostError, HostFuture, ResolveModalityConnection},
    model_provider::service::{
        InvokeReply, InvokeRequest, PreferencesRequest, ProviderOperations, ProviderService,
        ResolveRequest, SelectableReply, SelectableRequest,
    },
};
use dim_agent_runtime::{Names, wait_active};
use dim_agent_types::ModelSelection;
use dim_app_server::settings::SettingsPlugin;

#[derive(Default)]
struct HeldConnection {
    entered: Notify,
    release: Notify,
}

impl ResolveModalityConnection for HeldConnection {
    fn resolve_for_modality(
        &self,
        _: ModalityTarget,
        _: CancellationToken,
    ) -> HostFuture<'_, ModalityConnection> {
        Box::pin(async move {
            self.entered.notify_one();
            self.release.notified().await;
            Err(HostError::failed("connection unavailable"))
        })
    }
}

struct UnusedProvider;

impl ProviderOperations for UnusedProvider {
    fn resolve(&self, _: ResolveRequest, _: CancellationToken) -> HostFuture<'_, ModelSelection> {
        unreachable!("model already selected")
    }
    fn preferences(
        &self,
        _: PreferencesRequest,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelSelection> {
        unreachable!("model already selected")
    }
    fn selectable(
        &self,
        _: SelectableRequest,
        _: CancellationToken,
    ) -> HostFuture<'_, SelectableReply> {
        unreachable!("model already selected")
    }
    fn invoke(&self, _: InvokeRequest, _: CancellationToken) -> HostFuture<'_, InvokeReply> {
        unreachable!("model already selected")
    }
}

#[tokio::test]
async fn a_connection_refusal_during_unload_leaves_the_terminal_write_to_shutdown() {
    let home = std::env::temp_dir().join(format!("dim-modality-close-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&home).unwrap();
    let home = home.canonicalize().unwrap();
    let storage = Ctx::root().unwrap();
    let catalog = dim_app_server::catalog();
    let names = Names::check(&catalog, &[], None);
    let parts = [
        storage.plugin(FileStoragePlugin::new(vec![home.clone()])),
        storage.plugin(PluginFilesPlugin::new(&names, 0).unwrap()),
        storage.plugin(SettingsPlugin::new(&names, 0, vec![]).unwrap()),
    ];
    wait_active(
        &storage,
        &parts,
        Duration::from_secs(10),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    let generation = || {
        Arc::new(Shared::new(
            storage.get::<PluginFiles>().unwrap(),
            storage.get::<Settings>().unwrap(),
            Arc::new(ProviderService::new(Arc::new(UnusedProvider))),
            Ctx::root().unwrap(),
            Arc::new(SystemClock),
            None,
            Arc::new(NoArtifactHook),
        ))
    };
    let shared = generation();
    let connection = Arc::new(HeldConnection::default());
    let _host = shared
        .ctx
        .provide(ModalityConnectionHost(connection.clone()))
        .unwrap();
    let _adapter = shared
        .ctx
        .provide(ModalityAdapterService(Arc::new(DeclaredCategories(&[
            "image",
        ]))))
        .unwrap();

    for (id, closing) in [("mt_live", false), ("mt_closing", true)] {
        let now = shared.now_text();
        let queued = TaskRecord {
            version: task::FORMAT_VERSION,
            task_id: id.into(),
            client_task_id: None,
            session_id: None,
            revision: 0,
            category: "image".into(),
            operation: "generate".into(),
            executor: Executor::Provider {
                provider: ModelId {
                    provider_id: "fixture".into(),
                    model_id: "image".into(),
                },
                adapter: ADAPTER_NAME.into(),
            },
            params: json!({}),
            state: TaskState::Queued,
            remote_handle: None,
            progress: None,
            result: None,
            error: None,
            remote_cancel: None,
            created_at: now.clone(),
            updated_at: now,
            finished_at: None,
        };
        shared
            .files
            .create_directory(NameRequest {
                name: task::task_dir(id),
            })
            .await
            .unwrap();
        let record = task::create(&shared.files, &CancellationToken::new(), queued)
            .await
            .unwrap();
        let slot = Slot::new(1, record);
        shared
            .state
            .lock()
            .unwrap()
            .slots
            .insert(id.into(), slot.clone());
        let drive = shared.drive(slot.clone());
        let refuse = async {
            connection.entered.notified().await;
            assert_eq!(shared.record(&slot).state, TaskState::Running);
            if closing {
                shared.ctx.cancellation_token().cancel();
            }
            assert!(!slot.cancel_requested());
            connection.release.notify_one();
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(drive, refuse)
        })
        .await
        .unwrap();
        let persisted = task::load(&shared.files, &CancellationToken::new(), id)
            .await
            .unwrap()
            .unwrap();
        if closing {
            assert_eq!(persisted.state, TaskState::Running, "{persisted:?}");
            assert!(persisted.remote_handle.is_none());
        } else {
            assert_eq!(persisted.state, TaskState::Failed, "{persisted:?}");
            assert_eq!(persisted.error.unwrap().code, "unavailable");
        }
    }
    shared.shutdown().await;
    let saved = task::load(&shared.files, &CancellationToken::new(), "mt_closing")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.state, TaskState::Interrupted);
    let reopened = generation();
    reopened.recover().await;
    assert_eq!(
        reopened.record(&reopened.slot("mt_closing").unwrap()),
        saved
    );
    assert_eq!(
        reopened.record(&reopened.slot("mt_live").unwrap()).state,
        TaskState::Failed
    );
    reopened.shutdown().await;
    storage.shutdown().await.unwrap();
    std::fs::remove_dir_all(home).unwrap();
}
