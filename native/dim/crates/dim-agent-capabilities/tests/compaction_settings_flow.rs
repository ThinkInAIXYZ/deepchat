use dim_agent_capabilities::context::compaction_settings::{
    COMPACTION_SOURCE, CompactionContextModel, CompactionSettingsBinding, inject_window,
    overlay_window,
};
use dim_agent_capabilities::file_storage::FileStoragePlugin;
use dim_agent_capabilities::host::ResolveContextModel as _;
use dim_agent_capabilities::settings::{Settings, SettingsEngine, SourceDeclaration, SourceId};
use dim_agent_types::ModelRequest;
use rutis::Ctx;
use rutis::host::CtxHost;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

fn snapshot_json() -> Value {
    json!({
        "target": {"providerId": "p", "modelId": "m"},
        "capabilities": {"modalities": ["text"], "toolCalling": true, "streaming": true,
            "structuredOutput": false, "vision": false, "audio": false, "reasoning": false,
            "contextWindow": 128000, "maxOutputTokens": 8192}
    })
}

async fn settings_with(
    document: Option<Value>,
) -> (std::path::PathBuf, Ctx, Arc<Settings>, SourceId) {
    let dir = std::env::temp_dir().join(format!(
        "dim-compaction-settings-cap-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let home = dir.canonicalize().unwrap();
    if let Some(doc) = document {
        std::fs::write(
            home.join("compaction.json"),
            serde_json::to_vec(&doc).unwrap(),
        )
        .unwrap();
    }
    let root = Ctx::root().unwrap();
    let view = root.plugin(FileStoragePlugin::new(vec![home.clone()]));
    dim_agent_runtime::wait_active(
        &root,
        &[view],
        std::time::Duration::from_secs(5),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    let files = root
        .get::<dim_agent_capabilities::file_storage::FileStorage>()
        .unwrap();
    let engine = SettingsEngine::new(
        files,
        home,
        Arc::new(Mutex::new(BTreeMap::new())),
        None,
        root.clone(),
    );
    let settings = Arc::new(dim_agent_capabilities::settings::make_settings(engine));
    let source = settings
        .register(
            &root,
            SourceDeclaration {
                source: COMPACTION_SOURCE.into(),
                user_file: "compaction.json".into(),
                project_file: None,
                schema: json!({
                    "type": "object",
                    "properties": {
                        "default": {"default": "auto"},
                        "models": {"type": "object", "default": {}}
                    }
                }),
                user_only: Vec::new(),
            },
        )
        .unwrap();
    (dir, root, settings, source)
}

fn bare_request(provider: &str, model: &str) -> ModelRequest {
    let json = json!({
        "providerId": provider,
        "modelId": model,
        "messages": []
    });
    serde_json::from_value(json).unwrap()
}

fn inject_window_into(request: &mut ModelRequest, window: u64) {
    *request = inject_window(request, window);
}

#[tokio::test]
async fn selection_drives_the_overlay_in_order() {
    let (dir, root, settings, source) = settings_with(Some(json!({
        "default": "40%",
        "models": {"p/m": "400k", "m": 50000}
    })))
    .await;
    assert_eq!(
        overlay_window(
            &settings,
            &source,
            &bare_request("p", "m"),
            128_000,
            CancellationToken::new()
        )
        .await,
        None,
        "400k is wider than the window and falls back to the model default"
    );
    assert_eq!(
        overlay_window(
            &settings,
            &source,
            &bare_request("other", "m"),
            128_000,
            CancellationToken::new()
        )
        .await,
        Some((50_000, None))
    );
    assert_eq!(
        overlay_window(
            &settings,
            &source,
            &bare_request("other", "missing"),
            128_000,
            CancellationToken::new()
        )
        .await,
        Some((51_200, None))
    );
    dim_agent_capabilities::settings::shutdown_settings(&settings).await;
    root.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn an_explicit_startup_window_exempts_the_request() {
    let (dir, root, settings, source) = settings_with(Some(json!({"default": "40%"}))).await;
    let mut request = bare_request("p", "m");
    inject_window_into(&mut request, 64_000);
    assert_eq!(
        overlay_window(
            &settings,
            &source,
            &request,
            128_000,
            CancellationToken::new()
        )
        .await,
        None,
        "an adopted startup token window is not overridden"
    );
    let mut auto_request = bare_request("p", "m");
    inject_window_into(&mut auto_request, 64_000);
    auto_request
        .metadata
        .as_mut()
        .unwrap()
        .startup
        .as_mut()
        .unwrap()
        .auto_compact_window = None;
    auto_request
        .metadata
        .as_mut()
        .unwrap()
        .startup
        .as_mut()
        .unwrap()
        .auto_compact_window_explicit = true;
    assert_eq!(
        overlay_window(
            &settings,
            &source,
            &auto_request,
            128_000,
            CancellationToken::new()
        )
        .await,
        None,
        "an explicit startup auto is not overridden"
    );
    let mut request = bare_request("p", "m");
    request
        .metadata
        .get_or_insert_with(Default::default)
        .startup
        .get_or_insert_with(Default::default);
    assert!(
        overlay_window(
            &settings,
            &source,
            &request,
            128_000,
            CancellationToken::new()
        )
        .await
        .is_some(),
        "a startup that carries no window does not exempt the request"
    );
    dim_agent_capabilities::settings::shutdown_settings(&settings).await;
    root.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn small_values_raise_to_the_floor_and_read_failures_pass_through() {
    let (dir, root, settings, source) = settings_with(Some(json!({"default": 4000}))).await;
    assert_eq!(
        overlay_window(
            &settings,
            &source,
            &bare_request("p", "m"),
            1_000_000,
            CancellationToken::new()
        )
        .await,
        Some((32_000, Some(4_000))),
        "the floor lifts the small window and reports the raise"
    );
    dim_agent_capabilities::settings::shutdown_settings(&settings).await;
    assert_eq!(
        overlay_window(
            &settings,
            &source,
            &bare_request("p", "m"),
            128_000,
            CancellationToken::new()
        )
        .await,
        None,
        "a storage failure prepares without the overlay"
    );
    root.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn the_decorator_injects_the_shaped_window() {
    let (dir, root, settings, source) = settings_with(Some(json!({"default": 64000}))).await;
    let request = json!({
        "providerId": "p",
        "modelId": "m",
        "messages": [],
        "capabilitySnapshot": snapshot_json(),
        "config": { "maxTokens": 8192.0 }
    });
    let request: ModelRequest = serde_json::from_value(request).unwrap();
    let binding = CompactionSettingsBinding::default();
    binding.set(settings.clone(), source);
    let decorated = CompactionContextModel::new(
        Arc::new(dim_agent_capabilities::context::model::ProductContextModel),
        binding,
    );
    let model = decorated
        .resolve(Arc::new(request), CancellationToken::new())
        .await
        .unwrap();
    let facts_request = json!({
        "providerId": "p",
        "modelId": "m",
        "messages": [],
        "capabilitySnapshot": snapshot_json(),
        "config": { "maxTokens": 8192.0 }
    });
    let facts_request: ModelRequest = serde_json::from_value(facts_request).unwrap();
    let overlaid = dim_agent_capabilities::context::model::window_facts(
        128_000,
        8_192.,
        &inject_window(&facts_request, 64_000),
    );
    assert_eq!(
        model.compaction_budget(),
        overlaid.compaction_budget(),
        "the decorated resolution shapes the budget like a startup window of the same size"
    );
    let plain =
        dim_agent_capabilities::context::model::window_facts(128_000, 8_192., &facts_request);
    assert!(
        model.compaction_budget() < plain.compaction_budget(),
        "the persisted 64k window shapes below the physical budget"
    );
    let undecorated = CompactionContextModel::new(
        Arc::new(dim_agent_capabilities::context::model::ProductContextModel),
        CompactionSettingsBinding::default(),
    );
    let request: ModelRequest = serde_json::from_value(json!({
        "providerId": "p",
        "modelId": "m",
        "messages": [],
        "capabilitySnapshot": snapshot_json(),
        "config": { "maxTokens": 8192.0 }
    }))
    .unwrap();
    let model = undecorated
        .resolve(Arc::new(request.clone()), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(model.compaction_budget(), plain.compaction_budget());
    dim_agent_capabilities::settings::shutdown_settings(&settings).await;
    root.shutdown().await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
