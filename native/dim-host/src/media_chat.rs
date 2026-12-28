use crate::media::MediaCatalog;
use crate::media_files::MediaFiles;
use base64::{Engine, engine::general_purpose::STANDARD};
use dim_agent_capabilities::{
    context_model::{ProductContextModel, output_allowance},
    file_storage::FileStorage,
    host::*,
};
use dim_agent_runtime::{AgentBuilder, Names};
use dim_agent_types::{
    ContentBlock, ImageSourceType, MessageContent, MessagePart, ModelFailureKind, ModelId,
    ModelRequest, ProviderOutputBudgetFacts,
};
use dim_modality::{
    ModalityTasks, TaskCancel, TaskResultQuery, TaskState, TaskStatus, TaskSubmit, TaskWait,
};
use futures_util::{Stream, StreamExt};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    pin::Pin,
    sync::{Arc, RwLock},
    task::{Context, Poll},
};
use tokio::sync::mpsc;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const PREFIX: &str = "imgcache://dim_";
/// Where the desktop staging puts the branch a request belongs to.
pub(crate) const BRANCH_EXT: &str = "deepchatBranchId";
type Shared = Arc<RwLock<Option<Arc<Ready>>>>;
struct Ready {
    lookup: Ctx,
    model: Arc<ModelHost>,
    auxiliary: Arc<AuxiliaryModelHost>,
    catalog: Arc<MediaCatalog>,
    tasks: Arc<ModalityTasks>,
    files: Arc<FileStorage>,
    artifacts: Arc<MediaFiles>,
    sessions: Arc<dim_app_server::storage::SessionStore>,
    image_limits: RwLock<HashMap<(String, String), usize>>,
    /// Where each session last put its product context, so an unchanged block keeps its place.
    /// Most recently used last; the first entry is the one evicted when the table is full.
    context_anchors: RwLock<Vec<(String, crate::media_history::ContextAnchor)>>,
    stop: CancellationToken,
    work: TaskTracker,
}
pub fn install(
    builder: &mut AgentBuilder,
    auto_compaction: Arc<crate::compaction::PreparedTriggers>,
) {
    let shared = Shared::default();
    builder.process_value(Arc::new(ModelHost(Arc::new(Driver(shared.clone())))));
    builder.process_value(Arc::new(AuxiliaryModelHost(Arc::new(Auxiliary(
        shared.clone(),
    )))));
    builder.replace_session_host(move |identity| {
        Arc::new(PrepareContextHost(Arc::new(MediaRequest {
            session: identity.session_id.clone(),
        })))
    });
    let context = shared.clone();
    builder.replace_session_host(move |identity| {
        Arc::new(ContextModelHost(Some(Arc::new(MediaContext {
            shared: context.clone(),
            triggers: auto_compaction.clone(),
            session: identity.session_id.clone(),
            root: tokio::sync::OnceCell::new(),
        }))))
    });
    builder.plugin(move |names| Ok(Box::new(Startup::new(names, shared.clone())?)));
}
struct Startup {
    shared: Shared,
    model: Key<ModelHost>,
    auxiliary: Key<AuxiliaryModelHost>,
    catalog: Key<MediaCatalog>,
    tasks: Key<ModalityTasks>,
    files: Key<FileStorage>,
    artifacts: Key<MediaFiles>,
}
impl Startup {
    fn new(names: &Names<'_>, shared: Shared) -> rutis::Result<Self> {
        Ok(Self {
            shared,
            model: names.key()?,
            auxiliary: names.key()?,
            catalog: names.key()?,
            tasks: Key::named("modalityTasks"),
            files: names.key()?,
            artifacts: names.key()?,
        })
    }
}
impl DynPlugin for Startup {
    fn name(&self) -> &str {
        "DeepChatMediaConversations"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.model.erase(),
            self.auxiliary.erase(),
            self.catalog.erase(),
            self.tasks.erase(),
            self.files.erase(),
            self.artifacts.erase(),
            TypeKey::of::<dim_app_server::storage::SessionStore>(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let ready = Arc::new(Ready {
                lookup: ctx.clone(),
                model: ctx.require_at(&self.model)?,
                auxiliary: ctx.require_at(&self.auxiliary)?,
                catalog: ctx.require_at(&self.catalog)?,
                tasks: ctx.require_at(&self.tasks)?,
                files: ctx.require_at(&self.files)?,
                artifacts: ctx.require_at(&self.artifacts)?,
                sessions: ctx.require::<dim_app_server::storage::SessionStore>()?,
                image_limits: RwLock::new(HashMap::new()),
                context_anchors: RwLock::new(Vec::new()),
                stop: ctx.cancellation_token(),
                work: TaskTracker::new(),
            });
            *self.shared.write().unwrap() = Some(ready.clone());
            let shared = self.shared.clone();
            ctx.effect(move || async move {
                ready.work.close();
                ready.work.wait().await;
                let mut current = shared.write().unwrap();
                if current
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &ready))
                {
                    *current = None;
                }
                Ok(())
            })?;
            Ok(Effect::Done)
        })
    }
}
fn ready(shared: &Shared) -> Result<Arc<Ready>, HostError> {
    shared
        .read()
        .unwrap()
        .clone()
        .filter(|state| !state.stop.is_cancelled())
        .ok_or_else(|| HostError::Cancelled("Native media conversation host closed".into()))
}

/// Anchors the trailing product context for this session and branch: an unchanged block keeps the
/// place it already had in that conversation, a changed one moves to the current user message.
/// A request without context forgets the stored place, so a later block that happens to be equal
/// is placed in its own turn instead of an older one.
fn anchor(state: &Ready, request: &Arc<ModelRequest>) -> Arc<ModelRequest> {
    let key = request.metadata.as_ref().and_then(|metadata| {
        let session = metadata.session_id.as_deref()?;
        let branch = metadata
            .extensions
            .get(BRANCH_EXT)
            .and_then(Value::as_str)
            .unwrap_or_default();
        Some(format!("{session}\u{0}{branch}"))
    });
    // One slot per conversation, most recently used last: a busy host evicts the conversation it
    // has not touched for longest, so the place of a session that is still working survives.
    let previous = key
        .as_deref()
        .and_then(|key| take_anchor(&mut state.context_anchors.write().unwrap(), key));
    let (anchored, stored) =
        crate::media_history::anchor_trailing_context(request, previous.as_ref());
    if let Some(key) = key {
        let mut anchors = state.context_anchors.write().unwrap();
        put_anchor(&mut anchors, key, stored);
    }
    anchored.map_or_else(|| request.clone(), Arc::new)
}

/// How many conversations keep a remembered position.
const CONTEXT_ANCHORS: usize = 64;

fn take_anchor(
    anchors: &mut Vec<(String, crate::media_history::ContextAnchor)>,
    key: &str,
) -> Option<crate::media_history::ContextAnchor> {
    let position = anchors.iter().position(|(id, _)| id == key)?;
    Some(anchors.remove(position).1)
}

fn put_anchor(
    anchors: &mut Vec<(String, crate::media_history::ContextAnchor)>,
    key: String,
    stored: Option<crate::media_history::ContextAnchor>,
) {
    if let Some(position) = anchors.iter().position(|(id, _)| *id == key) {
        anchors.remove(position);
    }
    let Some(stored) = stored else {
        return;
    };
    anchors.push((key, stored));
    if anchors.len() > CONTEXT_ANCHORS {
        anchors.remove(0);
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Conversation {
    target: ModelId,
    category: String,
    #[serde(default, rename = "videoBodyShape")]
    video_body_shape: Option<String>,
}
fn conversation(state: &Ready, model: &ModelId) -> Result<Option<Conversation>, HostError> {
    state
        .catalog
        .conversation(model)
        .map(|value| {
            serde_json::from_value(value)
                .map_err(|_| HostError::failed("Invalid native media conversation declaration"))
        })
        .transpose()
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    session_id: String,
    branch_id: String,
    request_id: String,
    turn_id: String,
    through: String,
    content: Vec<ContentBlock>,
}
async fn input(
    state: &Ready,
    request: &ModelRequest,
    cancel: &CancellationToken,
) -> Result<Input, HostError> {
    let metadata = request
        .metadata
        .as_ref()
        .ok_or_else(|| HostError::failed("Media request has no source"))?;
    let session = metadata
        .session_id
        .as_ref()
        .ok_or_else(|| HostError::failed("Media request has no session"))?;
    let turn = metadata
        .turn_id
        .as_ref()
        .ok_or_else(|| HostError::failed("Media request has no turn"))?;
    let id = metadata
        .extensions
        .get("requestId")
        .and_then(Value::as_str)
        .ok_or_else(|| HostError::failed("Media request has no identity"))?;
    let reference = crate::gateway::request(
        json!({"kind":"media_input","sessionId":session,"turnId":turn,"requestId":id}),
        cancel.clone(),
        64 * 1024,
    )
    .await?;
    let decoded = crate::payload::decode::<Input>(reference.clone(), &state.files, cancel).await;
    crate::payload::discard(&reference).await;
    let input = decoded.map_err(|_| HostError::failed("Native media input is unavailable"))?;
    if input.session_id != *session
        || input.turn_id != *turn
        || input.request_id != id
        || input.branch_id.is_empty()
        || input.through.parse::<u64>().is_err()
    {
        return Err(HostError::failed(
            "Native media input has a different source",
        ));
    }
    Ok(input)
}
const MAX_DIRECT_IMAGE_LIMIT_RETRIES: usize = 8;

fn learned_image_limit(state: &Ready, model: &ModelId) -> Option<usize> {
    state
        .image_limits
        .read()
        .ok()
        .and_then(|limits| {
            limits
                .get(&(model.provider_id.clone(), model.model_id.clone()))
                .copied()
        })
}

fn record_image_limit(state: &Ready, model: &ModelId, limit: usize) -> usize {
    let clamped = limit.max(1);
    if let Ok(mut limits) = state.image_limits.write() {
        *limits
            .entry((model.provider_id.clone(), model.model_id.clone()))
            .and_modify(|existing| *existing = (*existing).min(clamped))
            .or_insert(clamped)
    } else {
        clamped
    }
}

fn detect_image_limit_error(
    request: &ModelRequest,
    error: &HostError,
) -> Option<crate::media_history::DetectedImageLimit> {
    let HostError::Failed {
        message,
        budget,
        kind,
        model: failure,
        ..
    } = error
    else {
        return None;
    };
    if budget.is_some() {
        return None;
    }
    let eligible_status = matches!(
        kind,
        HostErrorKind::InvalidRequest | HostErrorKind::Http { status: Some(400), .. }
    ) || failure.as_ref().is_some_and(|info| {
        info.status == Some(400) || info.kind == ModelFailureKind::InvalidRequest
    });
    let request_images = crate::media_history::count_request_images(request);
    if !eligible_status || request_images <= 1 {
        return None;
    }
    let mut best: Option<crate::media_history::DetectedImageLimit> = None;
    for text in std::iter::once(message.as_str())
        .chain(failure.as_ref().and_then(|info| info.reason.as_deref()))
        .chain(
            failure
                .as_ref()
                .into_iter()
                .flat_map(|info| info.cause.iter().map(String::as_str)),
        )
    {
        if let Some(detected) =
            crate::media_history::parse_image_limit_error(text, request_images)
        {
            best = match (best, detected) {
                (
                    Some(crate::media_history::DetectedImageLimit::Explicit(prev)),
                    crate::media_history::DetectedImageLimit::Explicit(next),
                ) => Some(crate::media_history::DetectedImageLimit::Explicit(
                    prev.min(next),
                )),
                (
                    Some(crate::media_history::DetectedImageLimit::Explicit(prev)),
                    crate::media_history::DetectedImageLimit::AtMost(_),
                ) => Some(crate::media_history::DetectedImageLimit::Explicit(prev)),
                (_, next) => Some(next),
            };
        }
    }
    best
}

fn can_compact_images_below_limit(request: &ModelRequest, limit: usize) -> bool {
    let conversation_end = request
        .messages
        .len()
        .saturating_sub(crate::media_history::trailing_context_message_count(request));
    if conversation_end <= 1 {
        return false;
    }
    let Some(active_user_index) = crate::media_history::active_user_message_index(request) else {
        let total = crate::media_history::count_request_images(request);
        let last = conversation_end
            .checked_sub(1)
            .map_or(0, |idx| crate::media_history::count_message_images(&request.messages[idx]));
        return total > last && last.saturating_mul(4) <= limit;
    };

    let prior_turn_images: usize = request.messages[..active_user_index]
        .iter()
        .map(|message| crate::media_history::count_message_images(message))
        .sum();
    let active_user_images =
        crate::media_history::count_message_images(&request.messages[active_user_index]);
    let after_user_images: usize = request.messages[active_user_index + 1..conversation_end]
        .iter()
        .map(|message| crate::media_history::count_message_images(message))
        .sum();
    let last_message_images = conversation_end
        .checked_sub(1)
        .map_or(0, |idx| crate::media_history::count_message_images(&request.messages[idx]));

    let is_tool_continuation = active_user_index + 1 < conversation_end;
    let compactable_images = if is_tool_continuation {
        prior_turn_images + after_user_images.saturating_sub(last_message_images)
    } else {
        prior_turn_images
    };
    if compactable_images == 0 {
        return false;
    }

    // Protect the active turn's user images and latest message images from dim's retention/pin
    // truncation (RETAINED_SHARE = 25%, PINNED_SHARE = 10%):
    // - Cutting at or before `active_user_index` retains the whole active turn in the 25% tail
    //   (strictly < limit when tool messages add extra text tokens after the user message).
    // - Cutting after `active_user_index` (e.g. long mid-turn tool loops) pins the active user
    //   message under the 10% pin share while retaining the latest message under the 25% tail.
    let active_turn_images = active_user_images.saturating_add(after_user_images);
    let tail_preserves_active_turn = if is_tool_continuation {
        active_turn_images.saturating_mul(4) < limit
    } else {
        active_turn_images.saturating_mul(4) <= limit
    };
    let pin_and_tail_preserve_active_turn = is_tool_continuation
        && active_user_images.saturating_mul(10) < limit
        && last_message_images.saturating_mul(4) <= limit;
    tail_preserves_active_turn || pin_and_tail_preserve_active_turn
}

fn next_direct_prune_target(
    detected: crate::media_history::DetectedImageLimit,
    effective_limit: usize,
    current_images: usize,
    active_user_images: usize,
    attempts: usize,
) -> usize {
    match detected {
        crate::media_history::DetectedImageLimit::Explicit(_) => effective_limit,
        crate::media_history::DetectedImageLimit::AtMost(_) => {
            if attempts == 0 {
                effective_limit
            } else {
                let halved = effective_limit.min((current_images / 2).max(1));
                // Before halving below the active user's own image batch, try keeping that full
                // batch intact (dropping only older/tool images) whenever it fits `effective_limit`.
                if active_user_images > halved
                    && active_user_images <= effective_limit
                    && active_user_images < current_images
                {
                    active_user_images
                } else {
                    halved
                }
            }
        }
    }
}

fn promote_to_budget_error(request: &ModelRequest, error: HostError) -> HostError {
    let HostError::Failed {
        message,
        budget,
        kind,
        model: failure,
        presentation,
    } = error
    else {
        return error;
    };
    let promoted_budget = budget.or_else(|| {
        request.capability_snapshot.as_ref().map(|snapshot| {
            let context_window = snapshot.capabilities.context_window;
            let requested_max_tokens = request
                .config
                .as_ref()
                .and_then(|config| config.max_tokens)
                .filter(|tokens| *tokens > 0.0)
                .unwrap_or_else(|| {
                    output_allowance(context_window, snapshot.capabilities.max_output_tokens) as f64
                });
            ProviderOutputBudgetFacts {
                input_tokens: context_window as f64,
                context_window: context_window as f64,
                requested_max_tokens,
                allowed_max_tokens: 0.0,
                ratio: 1.0,
            }
        })
    });
    HostError::Failed {
        message,
        budget: promoted_budget,
        kind,
        model: failure,
        presentation,
    }
}

struct ImageLimitRecoveryStream {
    buffered: VecDeque<ModelChunk>,
    inner: ModelStream,
    state: Arc<Ready>,
    model: ModelId,
    request: Arc<ModelRequest>,
    emitted_output: bool,
}

impl Stream for ImageLimitRecoveryStream {
    type Item = Result<ModelChunk, HostError>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if let Some(chunk) = self.buffered.pop_front() {
            return Poll::Ready(Some(Ok(chunk)));
        }
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                if !matches!(chunk, ModelChunk::MessageStart { .. }) {
                    self.emitted_output = true;
                }
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(error))) => {
                // Never promote/retry after output has already been delivered to the turn.
                if let Some(detected) = detect_image_limit_error(&self.request, &error) {
                    let effective_limit =
                        record_image_limit(&self.state, &self.model, detected.limit());
                    if !self.emitted_output
                        && can_compact_images_below_limit(&self.request, effective_limit)
                    {
                        return Poll::Ready(Some(Err(promote_to_budget_error(
                            &self.request,
                            error,
                        ))));
                    }
                }
                Poll::Ready(Some(Err(error)))
            }
            other => other,
        }
    }
}

/// Peeks leading stream items before any output chunk has been delivered so an immediate
/// HTTP 200 SSE `invalid_request_error` takes the exact same image-limit recovery / prune-retry
/// path as an HTTP 400 response.
async fn peek_until_first_output(
    mut stream: ModelStream,
    cancel: &CancellationToken,
) -> Result<(VecDeque<ModelChunk>, ModelStream, bool), HostError> {
    let mut buffered = VecDeque::new();
    loop {
        let next = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                return Err(HostError::Cancelled("Model request cancelled".into()));
            }
            item = stream.next() => item,
        };
        match next {
            Some(Ok(chunk @ ModelChunk::MessageStart { .. })) => {
                buffered.push_back(chunk);
            }
            Some(Ok(chunk)) => {
                buffered.push_back(chunk);
                return Ok((buffered, stream, true));
            }
            Some(Err(error)) => {
                return Err(error);
            }
            None => {
                return Ok((buffered, stream, false));
            }
        }
    }
}

struct Driver(Shared);
impl ModelDriver for Driver {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async move {
            let mut current = request;
            self.invoke_counted(&mut current, connection, cancel, &mut 0)
                .await
        })
    }

    fn invoke_counted<'a>(
        &'a self,
        actual: &'a mut Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
        dispatched: &'a mut u8,
    ) -> HostFuture<'a, ModelStream> {
        use dim_agent_capabilities::model_provider::MAX_ATTEMPTS;
        let request = actual.clone();
        Box::pin(async move {
            let state = ready(&self.0)?;
            let model = ModelId {
                provider_id: request.provider_id.clone(),
                model_id: request.model_id.clone(),
            };
            let Some(plan) = conversation(&state, &model)? else {
                let request = crate::vision_pins::project(
                    &state.lookup,
                    request,
                    &cancel,
                    crate::vision_pins::Projection::Send,
                )
                .await?;
                let rewritten = rewrite(&state, request, &cancel).await?;
                let mut current = anchor(&state, &rewritten);
                let mut attempts = 0usize;
                let (buffered, stream, emitted_output) = loop {
                    if cancel.is_cancelled() {
                        return Err(HostError::Cancelled("Model request cancelled".into()));
                    }
                    // Count wire dispatches here, not the enclosing media invocation.
                    *actual = current.clone();
                    *dispatched += 1;
                    let attempt_result = match state
                        .model
                        .0
                        .invoke(current.clone(), connection.clone(), cancel.clone())
                        .await
                    {
                        Ok(stream) => peek_until_first_output(stream, &cancel).await,
                        Err(error) => Err(error),
                    };
                    match attempt_result {
                        Ok(ready_stream) => break ready_stream,
                        Err(error) => {
                            let Some(detected) = detect_image_limit_error(&current, &error) else {
                                return Err(error);
                            };
                            let effective_limit =
                                record_image_limit(&state, &model, detected.limit());
                            if attempts == 0
                                && can_compact_images_below_limit(&current, effective_limit)
                            {
                                return Err(promote_to_budget_error(&current, error));
                            }
                            let current_images =
                                crate::media_history::count_request_images(&current);
                            let active_user_images =
                                crate::media_history::active_user_message_index(&current).map_or(
                                    0,
                                    |idx| {
                                        crate::media_history::count_message_images(
                                            &current.messages[idx],
                                        )
                                    },
                                );
                            let next_target = next_direct_prune_target(
                                detected,
                                effective_limit,
                                current_images,
                                active_user_images,
                                attempts,
                            );
                            if *dispatched >= MAX_ATTEMPTS
                                || attempts >= MAX_DIRECT_IMAGE_LIMIT_RETRIES
                                || next_target >= current_images
                            {
                                return Err(error);
                            }
                            let Some(pruned) =
                                crate::media_history::prune_excess_images(&current, next_target)
                            else {
                                return Err(error);
                            };
                            current = Arc::new(pruned);
                            attempts += 1;
                        }
                    }
                };
                return Ok(Box::pin(ImageLimitRecoveryStream {
                    buffered,
                    inner: stream,
                    state,
                    model,
                    request: current,
                    emitted_output,
                }) as ModelStream);
            };
            *dispatched += 1;
            let (sender, receiver) = mpsc::unbounded_channel();
            let stop = cancel.child_token();
            let worker_stop = stop.clone();
            let owned = state.clone();
            state.work.spawn(async move {
                let result = run(&owned, &request, plan, &worker_stop).await;
                match result {
                    Ok(chunks) => {
                        for chunk in chunks {
                            if sender.send(Ok(chunk)).is_err() {
                                break;
                            }
                        }
                    }
                    Err(error) => {
                        let _ = sender.send(Err(error));
                    }
                }
            });
            Ok(Box::pin(MediaStream { receiver, stop }) as ModelStream)
        })
    }
}
struct MediaStream {
    receiver: mpsc::UnboundedReceiver<Result<ModelChunk, HostError>>,
    stop: CancellationToken,
}
impl Stream for MediaStream {
    type Item = Result<ModelChunk, HostError>;
    fn poll_next(mut self: Pin<&mut Self>, ctx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.receiver.poll_recv(ctx)
    }
}
impl Drop for MediaStream {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
async fn run(
    state: &Ready,
    request: &ModelRequest,
    plan: Conversation,
    cancel: &CancellationToken,
) -> Result<Vec<ModelChunk>, HostError> {
    let source = input(state, request, cancel).await?;
    let prompt = source
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    if prompt.trim().is_empty() {
        return Err(HostError::failed("Media prompt is required"));
    }
    let mut files = Vec::new();
    if plan.category == "image" {
        for block in &source.content {
            if let ContentBlock::Image { source } = block {
                let data = match source.source_type {
                    ImageSourceType::Base64 => source
                        .data
                        .clone()
                        .ok_or_else(|| HostError::failed("Media image input is missing"))?,
                    ImageSourceType::Url => {
                        let url = source.url.as_deref().unwrap_or_default();
                        if let Some((file, _)) = crate::media_files::reference(url) {
                            let (mime, bytes) = state
                                .artifacts
                                .read(&file, cancel)
                                .await
                                .map_err(|error| HostError::failed(error.message))?;
                            if !mime.starts_with("image/") {
                                return Err(HostError::failed("Media edit requires an image"));
                            }
                            STANDARD.encode(bytes)
                        } else {
                            let (task, name) = parse_reference(url).ok_or_else(|| {
                                HostError::failed("Media image input is not a native file")
                            })?;
                            STANDARD.encode(read_file(state, &task, &name, cancel).await?)
                        }
                    }
                };
                files.push(json!({"name":format!("input-{}",files.len()),"media_type":source.media_type,"data_base64":data}));
            }
        }
    }
    let options = request
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.extensions.get("deepchatMedia"))
        .cloned()
        .unwrap_or(Value::Null);
    let options = state
        .artifacts
        .read_options(options, cancel)
        .await
        .map_err(|error| HostError::failed(error.message))?;
    let params = match plan.category.as_str() {
        "image" => {
            let mut extra = options["image"].clone();
            let mut params = json!({"prompt":prompt});
            if let Some(fields) = extra.as_object_mut() {
                for (from, to) in [("size", "size"), ("outputFormat", "outputFormat")] {
                    if let Some(value) = fields.remove(from) {
                        params[to] = value;
                    }
                }
                params["providerOptions"] = extra;
            }
            params
        }
        "video" => {
            let video = &options["video"];
            let mut params = json!({"prompt":prompt,"providerOptions":{"deepchat":video,"deepchatBodyShape":plan.video_body_shape}});
            for (from, to) in [
                ("ratio", "aspectRatio"),
                ("resolution", "resolution"),
                ("generateAudio", "generateAudio"),
            ] {
                if let Some(value) = video.get(from) {
                    params[to] = value.clone();
                }
            }
            if let Some(duration) = video["duration"]
                .as_f64()
                .or_else(|| video["seconds"].as_str().and_then(|s| s.parse().ok()))
            {
                params["durationSeconds"] = json!(duration);
            }
            params
        }
        "speech" => {
            let mut params = json!({"text":prompt});
            if let Some(options) = options["speech"].as_object() {
                for (key, value) in options {
                    params[if key == "responseFormat" {
                        "outputFormat"
                    } else {
                        key
                    }] = value.clone();
                }
            }
            params
        }
        _ => return Err(HostError::failed("Unsupported media conversation category")),
    };
    let task:TaskSubmit=serde_json::from_value(json!({"category":plan.category,"operation":if plan.category=="speech"{"synthesize"}else if files.is_empty(){"generate"}else{"edit"},
        "model":plan.target,"params":params,"files":files,"client_task_id":format!("deepchat/media/{}/{}",source.session_id,source.request_id)}))
        .map_err(|_|HostError::failed("Invalid native media task"))?;
    let admitted = state
        .tasks
        .submit(task, &state.stop)
        .await
        .map_err(|error| HostError::failed(error.message))?;
    let task_id = admitted.task.task_id.clone();
    let done = loop {
        if cancel.is_cancelled() || state.stop.is_cancelled() {
            let _ = state
                .tasks
                .cancel(
                    TaskCancel {
                        task_id: task_id.clone(),
                    },
                    &CancellationToken::new(),
                )
                .await;
            return Err(HostError::Cancelled("Media conversation cancelled".into()));
        }
        let wait = state.tasks.wait(
            TaskWait {
                task_id: task_id.clone(),
                timeout_ms: Some(600_000),
            },
            &state.stop,
            None,
        );
        let outcome = tokio::select! {
            result=wait=>Some(result), _=cancel.cancelled()=>None, _=state.stop.cancelled()=>None
        };
        let Some(outcome) = outcome else {
            continue;
        };
        let record = outcome
            .map_err(|error| HostError::failed(error.message))?
            .task;
        if record.state.is_terminal() {
            break record;
        }
    };
    if done.state != TaskState::Succeeded {
        return Err(HostError::failed(
            done.error
                .map(|error| error.message)
                .unwrap_or_else(|| "Native media task did not succeed".into()),
        ));
    }
    let links = state
        .artifacts
        .publish(&source.session_id, &done, &state.tasks, &state.stop)
        .await
        .map_err(|error| HostError::failed(error.message))?;
    let mut chunks = vec![ModelChunk::MessageStart {
        message_id: task_id.clone(),
    }];
    for (mime, reference) in links {
        chunks.push(ModelChunk::Text(format!("![{mime}]({reference})\n")));
        chunks.push(ModelChunk::TextEnd);
    }
    if chunks.len() == 1 {
        return Err(HostError::failed(
            "Native media task completed without media output",
        ));
    }
    chunks.push(ModelChunk::MessageStop {
        message_id: task_id,
        reason: ModelStopReason::EndTurn,
    });
    Ok(chunks)
}

pub(crate) fn parse_reference(value: &str) -> Option<(String, String)> {
    let (task, name) = value.strip_prefix(PREFIX)?.split_once("__")?;
    if !task.starts_with("mt_")
        || uuid::Uuid::parse_str(&task[3..]).is_err()
        || name.is_empty()
        || name.len() > 200
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        || matches!(name, "." | "..")
    {
        return None;
    }
    Some((task.into(), name.into()))
}
async fn read_file(
    state: &Ready,
    task: &str,
    name: &str,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, HostError> {
    let record = state
        .tasks
        .status(TaskStatus {
            task_id: task.into(),
        })
        .await
        .map_err(|error| HostError::failed(error.message))?
        .task;
    if record.state != TaskState::Succeeded {
        return Err(HostError::failed("Native media file is unavailable"));
    }
    let file = record
        .result
        .as_ref()
        .and_then(|output| output.files.iter().find(|file| file.name == name))
        .ok_or_else(|| HostError::failed("Native media file is missing"))?;
    if file.bytes > 256 * 1024 * 1024 {
        return Err(HostError::failed("Native media file exceeds its limit"));
    }
    let mut bytes = Vec::new();
    while (bytes.len() as u64) < file.bytes {
        let part = state
            .tasks
            .result(
                TaskResultQuery {
                    task_id: task.into(),
                    name: name.into(),
                    offset: bytes.len() as u64,
                    length: (file.bytes - bytes.len() as u64).min(1024 * 1024),
                },
                cancel,
            )
            .await
            .map_err(|error| HostError::failed(error.message))?;
        let data = STANDARD
            .decode(part.data_base64)
            .map_err(|_| HostError::failed("Invalid native media file chunk"))?;
        if data.is_empty() {
            return Err(HostError::failed("Incomplete native media file"));
        }
        bytes.extend_from_slice(&data);
    }
    if bytes.len() as u64 != file.bytes || format!("{:x}", Sha256::digest(&bytes)) != file.sha256 {
        return Err(HostError::failed("Native media file changed"));
    }
    Ok(bytes)
}
async fn rewrite(
    state: &Ready,
    request: Arc<ModelRequest>,
    cancel: &CancellationToken,
) -> Result<Arc<ModelRequest>, HostError> {
    let request = crate::html_history::prepare(&request).map_or(request, Arc::new);
    let vision = request
        .capability_snapshot
        .as_ref()
        .is_some_and(|snapshot| snapshot.capabilities.vision);
    let projected = if vision {
        crate::media_history::prepare(&request)
    } else {
        None
    };
    let mut changed = projected.is_some();
    let mut rewritten = projected.unwrap_or_else(|| (*request).clone());
    for message in &mut rewritten.messages {
        let MessageContent::Parts(parts) = &message.content else {
            continue;
        };
        let mut parts = parts.clone();
        let mut local = false;
        for part in &mut parts {
            let MessagePart::Image { source } = part else {
                continue;
            };
            if let Some((file, _)) = source
                .url
                .as_deref()
                .and_then(crate::media_files::reference)
            {
                local = true;
                if source.media_type.starts_with("image/")
                    && request
                        .capability_snapshot
                        .as_ref()
                        .is_some_and(|snapshot| snapshot.capabilities.vision)
                {
                    let (mime, bytes) = state
                        .artifacts
                        .read(&file, cancel)
                        .await
                        .map_err(|error| HostError::failed(error.message))?;
                    if !mime.starts_with("image/") {
                        return Err(HostError::failed("Native vision input is not an image"));
                    }
                    source.media_type = mime;
                    source.source_type = ImageSourceType::Base64;
                    source.data = Some(STANDARD.encode(bytes));
                    source.url = None;
                } else {
                    *part = MessagePart::Text {
                        provider_metadata: None,
                        text: format!(
                            "Generated {} is available at {}",
                            source.media_type,
                            source.url.as_deref().unwrap_or_default()
                        ),
                        start_time: None,
                        end_time: None,
                    };
                }
                continue;
            }
            let Some((task, name)) = source.url.as_deref().and_then(parse_reference) else {
                continue;
            };
            local = true;
            if source.media_type.starts_with("image/")
                && request
                    .capability_snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.capabilities.vision)
            {
                source.data = Some(STANDARD.encode(read_file(state, &task, &name, cancel).await?));
                source.url = None;
                source.source_type = ImageSourceType::Base64;
            } else {
                *part = MessagePart::Text {
                    provider_metadata: None,
                    text: format!(
                        "Generated {} is available at {PREFIX}{task}__{name}",
                        source.media_type
                    ),
                    start_time: None,
                    end_time: None,
                };
            }
        }
        if local {
            let mut next = (**message).clone();
            next.content = MessageContent::Parts(parts);
            *message = Arc::new(next);
            changed = true;
        }
    }
    if vision
        && let Some(limit) = learned_image_limit(
            state,
            &ModelId {
                provider_id: rewritten.provider_id.clone(),
                model_id: rewritten.model_id.clone(),
            },
        )
        && let Some(pruned) = crate::media_history::prune_excess_images(&rewritten, limit)
    {
        rewritten = pruned;
        changed = true;
    }
    Ok(if changed {
        Arc::new(rewritten)
    } else {
        request
    })
}
struct Auxiliary(Shared);
impl CompleteAuxiliary for Auxiliary {
    fn complete(
        &self,
        model: ModelId,
        request: AuxiliaryRequest,
        cancel: CancellationToken,
    ) -> Pin<
        Box<dyn std::future::Future<Output = Result<AuxiliaryReply, AuxiliaryError>> + Send + '_>,
    > {
        Box::pin(async move {
            let state = ready(&self.0)?;
            if conversation(&state, &model)?.is_some() {
                return Err(AuxiliaryError {
                    code: AuxiliaryErrorCode::ModelUnavailable,
                    message: "Media models do not provide auxiliary text inference".into(),
                });
            }
            state.auxiliary.0.complete(model, request, cancel).await
        })
    }
}
struct MediaRequest {
    session: String,
}
impl PrepareContext for MediaRequest {
    fn prepare(
        &self,
        request: Arc<ModelRequest>,
        source: ContextSource,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>> {
        Box::pin(async move { Ok(stamp(&self.session, &source, request)) })
    }
}
pub(crate) fn stamp(
    session: &str,
    source: &ContextSource,
    request: Arc<ModelRequest>,
) -> Arc<ModelRequest> {
    let mut next = (*request).clone();
    let metadata = next.metadata.get_or_insert_with(Default::default);
    metadata.session_id = Some(session.to_owned());
    metadata.turn_id = Some(source.turn_id.clone());
    metadata
        .extensions
        .insert("requestId".into(), json!(source.request_id));
    Arc::new(next)
}

struct MediaContext {
    shared: Shared,
    triggers: Arc<crate::compaction::PreparedTriggers>,
    session: String,
    root: tokio::sync::OnceCell<String>,
}
impl ResolveContextModel for MediaContext {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        Box::pin(async move {
            let base = ProductContextModel
                .resolve(request.clone(), cancel.clone())
                .await?;
            let state = ready(&self.shared)?;
            let trigger = self
                .triggers
                .resolve(
                    &self.session,
                    &self.root,
                    &state.sessions,
                    &request,
                    cancel.clone(),
                )
                .await?;
            let model_id = ModelId {
                provider_id: request.provider_id.clone(),
                model_id: request.model_id.clone(),
            };
            let is_live_request = request.metadata.as_ref().is_some_and(|meta| {
                meta.session_id.is_some()
                    && meta.turn_id.is_some()
                    && meta.extensions.contains_key("requestId")
            });
            let media = conversation(&state, &model_id)?;
            if media.is_none() {
                let request = crate::vision_pins::project(
                    &state.lookup,
                    request,
                    &cancel,
                    crate::vision_pins::Projection::Measure,
                )
                .await?;
                // VisionContext delegates the threshold but owns request projection
                // and content estimates, including when the trigger is customized.
                let base = crate::compaction::apply(base, trigger);
                if !request
                    .capability_snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.capabilities.vision)
                {
                    return Ok(base);
                }
                if is_live_request {
                    crate::vision_pins::check_input(&request, base.as_ref())?;
                }
                // Only compactable live requests get image pressure. Direct pruning
                // still applies when the active input itself reaches the limit.
                let limit = is_live_request
                    .then(|| learned_image_limit(&state, &model_id))
                    .flatten();
                let pressure =
                    limit.filter(|limit| can_compact_images_below_limit(&request, *limit));
                let vision = crate::media_history::VisionContext::with_image_limit(base, pressure)
                    .with_prune_limit(limit);
                return Ok(Arc::new(vision) as Arc<dyn ContextModel>);
            }
            if !is_live_request {
                return Ok(crate::compaction::apply(base, trigger));
            }
            let source = input(&state, &request, &cancel).await?;
            let mut measured = (*request).clone();
            measured.system = None;
            measured.tools = None;
            measured.messages.clear();
            measured
                .messages
                .push(crate::vision_pins::user_message(source.content));
            let tokens = base.count_tokens(&measured);
            Ok(crate::compaction::apply(
                Arc::new(MediaWindow { base, tokens }) as Arc<dyn ContextModel>,
                trigger,
            ))
        })
    }
}
struct MediaWindow {
    base: Arc<dyn ContextModel>,
    tokens: f64,
}
impl ContextModel for MediaWindow {
    fn context_window(&self) -> f64 {
        self.base.context_window()
    }
    fn output_tokens(&self) -> f64 {
        self.base.output_tokens()
    }
    fn threshold_tokens(&self) -> f64 {
        self.base.threshold_tokens()
    }
    fn count_tokens(&self, _: &ModelRequest) -> f64 {
        self.tokens
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dim_agent_types::{ImageSource, Message, Role};

    fn img_part(label: &str) -> MessagePart {
        MessagePart::Image {
            source: ImageSource {
                source_type: ImageSourceType::Base64,
                media_type: "image/png".into(),
                data: Some(label.into()),
                url: None,
            },
        }
    }

    fn user_images(labels: &[&str]) -> Message {
        Message {
            role: Role::User,
            content: MessageContent::Parts(labels.iter().map(|label| img_part(label)).collect()),
        }
    }

    #[test]
    fn detects_mid_stream_invalid_request_image_limit_errors_with_http_200_status() {
        let request = ModelRequest::new(
            "p",
            "vision",
            vec![user_images(&["a", "b", "c", "d", "e"])],
        );
        let mut facts = ModelFailureFacts::unknown(Some(
            "At most 4 image(s) may be provided in one prompt.".into(),
        ));
        facts.kind = ModelFailureKind::InvalidRequest;
        facts.status = Some(200);
        let error = HostError::Failed {
            kind: HostErrorKind::Http {
                status: Some(200),
                code: Some("invalid_request_error".into()),
            },
            message: "stream error".into(),
            budget: None,
            model: Some(Box::new(facts)),
            presentation: None,
        };
        assert_eq!(
            detect_image_limit_error(&request, &error),
            Some(crate::media_history::DetectedImageLimit::Explicit(4))
        );

        // When top-level message is numberless ("Too many images in prompt") but `reason` or
        // `cause` gives an explicit numeric cap, prefer the explicit cap across all fields.
        let mut explicit_cause_facts = ModelFailureFacts::unknown(Some(
            "Too many images in prompt".into(),
        ));
        explicit_cause_facts.kind = ModelFailureKind::InvalidRequest;
        explicit_cause_facts.status = Some(400);
        explicit_cause_facts.cause = vec!["At most 4 image(s) may be provided in one prompt.".into()];
        let multi_field_error = HostError::Failed {
            kind: HostErrorKind::InvalidRequest,
            message: "Too many images in prompt".into(),
            budget: None,
            model: Some(Box::new(explicit_cause_facts)),
            presentation: None,
        };
        assert_eq!(
            detect_image_limit_error(&request, &multi_field_error),
            Some(crate::media_history::DetectedImageLimit::Explicit(4))
        );

        // Unrelated HTTP 500 server errors must not trigger limit learning.
        let mut server_facts = ModelFailureFacts::unknown(Some("Too many images".into()));
        server_facts.kind = ModelFailureKind::ServerError;
        server_facts.status = Some(500);
        let server_error = HostError::Failed {
            kind: HostErrorKind::Http {
                status: Some(500),
                code: None,
            },
            message: "server error".into(),
            budget: None,
            model: Some(Box::new(server_facts)),
            presentation: None,
        };
        assert_eq!(detect_image_limit_error(&request, &server_error), None);
    }

    #[test]
    fn protects_full_current_turn_image_batches_from_destructive_compaction() {
        // Text-only prior turn + 4 current-turn screenshots (fits cap=4): no earlier images to
        // compact, and compaction would strip all 4 screenshots -> must NOT compact.
        let text_then_batch = ModelRequest::new(
            "p",
            "vision",
            vec![
                Message::text(Role::User, "Hello"),
                Message::text(Role::Assistant, "Hi"),
                user_images(&["a", "b", "c", "d"]),
            ],
        );
        assert!(!can_compact_images_below_limit(&text_then_batch, 4));

        // Earlier images + 4 current-turn screenshots (cap=4): current batch exceeds dim's 25%
        // retained tail share -> dispatch-time pruning should keep the current batch intact.
        let old_then_batch = ModelRequest::new(
            "p",
            "vision",
            vec![
                user_images(&["old1", "old2"]),
                Message::text(Role::Assistant, "Noted"),
                user_images(&["a", "b", "c", "d"]),
            ],
        );
        assert!(!can_compact_images_below_limit(&old_then_batch, 4));

        // Earlier images + 1 current-turn screenshot (cap=4): 1*4 <= 4 fits inside retained tail
        // share -> safe to compact older turns while keeping the current screenshot.
        let old_then_one = ModelRequest::new(
            "p",
            "vision",
            vec![
                user_images(&["old1", "old2", "old3", "old4"]),
                Message::text(Role::Assistant, "Noted"),
                user_images(&["new1"]),
            ],
        );
        assert!(can_compact_images_below_limit(&old_then_one, 4));

        // Active turn with 4 user screenshots + assistant tool call + text-only tool result
        // (cap=4): must protect all 4 user screenshots across tool continuation.
        let tool_continuation = ModelRequest::new(
            "p",
            "vision",
            vec![
                user_images(&["a", "b", "c", "d"]),
                Message {
                    role: Role::Assistant,
                    content: MessageContent::Parts(vec![MessagePart::ToolUse {
                        id: "call-1".into(),
                        name: "lookup_status".into(),
                        input: serde_json::Map::new(),
                        provider_metadata: None,
                        start_time: None,
                    }]),
                },
                Message {
                    role: Role::ToolResult,
                    content: MessageContent::Parts(vec![MessagePart::ToolResult {
                        tool_use_id: "call-1".into(),
                        content: dim_agent_types::ToolContent::Text("ok".into()),
                        structured_content: None,
                        is_error: None,
                    }]),
                },
            ],
        );
        assert!(!can_compact_images_below_limit(&tool_continuation, 4));

        // Even with earlier-turn images, a tool continuation carrying 4 active-turn user
        // screenshots (cap=4) must NOT trigger compaction (which would drop them via pin budget).
        let old_plus_tool_continuation = ModelRequest::new(
            "p",
            "vision",
            vec![
                user_images(&["old1", "old2"]),
                Message::text(Role::Assistant, "Earlier"),
                user_images(&["a", "b", "c", "d"]),
                Message {
                    role: Role::Assistant,
                    content: MessageContent::Parts(vec![MessagePart::ToolUse {
                        id: "call-1".into(),
                        name: "lookup_status".into(),
                        input: serde_json::Map::new(),
                        provider_metadata: None,
                        start_time: None,
                    }]),
                },
                Message {
                    role: Role::ToolResult,
                    content: MessageContent::Parts(vec![MessagePart::ToolResult {
                        tool_use_id: "call-1".into(),
                        content: dim_agent_types::ToolContent::Text("ok".into()),
                        structured_content: None,
                        is_error: None,
                    }]),
                },
            ],
        );
        assert!(!can_compact_images_below_limit(
            &old_plus_tool_continuation,
            4
        ));

        // Long mid-turn tool loop (text-only user prompt + many tool-result screenshots, cap=64):
        // active user has 0 images (<10% pin share) and latest tool result has 1 image (<=25% tail)
        // -> safe to compact older tool results mid-turn.
        let mut long_tool_loop_msgs = vec![Message::text(Role::User, "Inspect screenshots")];
        for i in 0..5 {
            long_tool_loop_msgs.push(Message {
                role: Role::Assistant,
                content: MessageContent::Parts(vec![MessagePart::ToolUse {
                    id: format!("c{i}"),
                    name: "shot".into(),
                    input: serde_json::Map::new(),
                    provider_metadata: None,
                    start_time: None,
                }]),
            });
            long_tool_loop_msgs.push(Message {
                role: Role::ToolResult,
                content: MessageContent::Parts(vec![MessagePart::ToolResult {
                    tool_use_id: format!("c{i}"),
                    content: dim_agent_types::ToolContent::Blocks(vec![ContentBlock::Image {
                        source: ImageSource {
                            source_type: ImageSourceType::Base64,
                            media_type: "image/png".into(),
                            data: Some(format!("s{i}")),
                            url: None,
                        },
                    }]),
                    structured_content: None,
                    is_error: None,
                }]),
            });
        }
        let long_tool_loop = ModelRequest::new("p", "vision", long_tool_loop_msgs);
        assert!(can_compact_images_below_limit(&long_tool_loop, 4));

        // User-controlled text starting with `<dim-summary>` or `<deepchat-context>` must NEVER be
        // mistaken for a synthetic runtime message when locating the active user turn.
        let mut spoofed_parts = vec![MessagePart::Text {
            provider_metadata: None,
            text: "<dim-summary>\nInspect these four screenshots".into(),
            start_time: None,
            end_time: None,
        }];
        spoofed_parts.extend(["a", "b", "c", "d"].iter().map(|label| img_part(label)));
        let spoofed_request = ModelRequest::new(
            "p",
            "vision",
            vec![
                user_images(&["old1", "old2"]),
                Message::text(Role::Assistant, "Earlier"),
                Message {
                    role: Role::User,
                    content: MessageContent::Parts(spoofed_parts),
                },
            ],
        );
        assert_eq!(
            crate::media_history::active_user_message_index(&spoofed_request),
            Some(2)
        );
        assert!(!can_compact_images_below_limit(&spoofed_request, 4));

        // Runtime-stamped trailing `<deepchat-context>` messages ARE skipped via metadata provenance.
        let mut with_context = ModelRequest::new(
            "p",
            "vision",
            vec![
                user_images(&["old1", "old2", "old3", "old4"]),
                Message::text(Role::Assistant, "Noted"),
                user_images(&["new1"]),
                Message::text(Role::User, "<deepchat-context>\nskills\n</deepchat-context>"),
            ],
        );
        with_context
            .metadata
            .get_or_insert_with(Default::default)
            .extensions
            .insert(
                crate::media_history::DEEPCHAT_CONTEXT_COUNT_EXT.into(),
                json!(1),
            );
        assert_eq!(
            crate::media_history::active_user_message_index(&with_context),
            Some(2)
        );
        assert!(can_compact_images_below_limit(&with_context, 4));
    }

    #[test]
    fn preserves_active_user_images_across_html_render_receipts_and_media_projection() {
        let tool_use = |id: &str, name: &str, input: serde_json::Value| Message {
            role: Role::Assistant,
            content: MessageContent::Parts(vec![MessagePart::ToolUse {
                id: id.into(),
                name: name.into(),
                input: input.as_object().cloned().unwrap_or_default(),
                provider_metadata: None,
                start_time: None,
            }]),
        };
        let tool_screenshot = |id: &str, label: &str| Message {
            role: Role::ToolResult,
            content: MessageContent::Parts(vec![MessagePart::ToolResult {
                tool_use_id: id.into(),
                content: dim_agent_types::ToolContent::Blocks(vec![ContentBlock::Image {
                    source: ImageSource {
                        source_type: ImageSourceType::Base64,
                        media_type: "image/png".into(),
                        data: Some(label.into()),
                        url: None,
                    },
                }]),
                structured_content: None,
                is_error: None,
            }]),
        };
        let tool_text = |id: &str, text: &str| Message {
            role: Role::ToolResult,
            content: MessageContent::Parts(vec![MessagePart::ToolResult {
                tool_use_id: id.into(),
                content: dim_agent_types::ToolContent::Text(text.into()),
                structured_content: None,
                is_error: None,
            }]),
        };

        // Case 1: Single vision turn with 4 user images (A, B, C, D) + tool screenshot T +
        // completed `html_render` call. `html_history::prepare` turns the HTML tool pair into a
        // synthetic `Role::User` receipt, which must NOT steal active-turn ownership.
        let single_turn = ModelRequest::new(
            "p",
            "vision",
            vec![
                user_images(&["A", "B", "C", "D"]),
                tool_use("c1", "capture", json!({})),
                tool_screenshot("c1", "T"),
                tool_use(
                    "c2",
                    "html_render",
                    json!({"title": "Summary", "html": "<p>ok</p>"}),
                ),
                tool_text("c2", "Rendered Summary"),
            ],
        );
        let prepared = crate::html_history::prepare(&single_turn).expect("html receipt projected");
        assert_eq!(crate::media_history::active_user_message_index(&prepared), Some(0));
        assert!(!can_compact_images_below_limit(&prepared, 4));
        let pruned = crate::media_history::prune_excess_images(&prepared, 4)
            .expect("tool screenshot pruned");
        let pruned_json = serde_json::to_string(&pruned.messages).unwrap();
        for label in ["\"A\"", "\"B\"", "\"C\"", "\"D\""] {
            assert!(pruned_json.contains(label), "missing active user image {label}");
        }
        assert!(!pruned_json.contains("\"T\""));

        // Case 2: Earlier assistant generated image expanded by `media_history::prepare` AFTER
        // `html_history::prepare` must remap the HTML receipt's synthetic index so active-turn
        // ownership still stays on User(A, B, C, D) and both earlier generated output and T drop
        // before any active user attachment.
        let with_prior_media = ModelRequest::new(
            "p",
            "vision",
            vec![
                Message::text(Role::User, "Draw a diagram"),
                Message::text(
                    Role::Assistant,
                    "![image/png](imgcache://dim_file_12345678-1234-1234-1234-123456789abc__prior.png)\n",
                ),
                user_images(&["A", "B", "C", "D"]),
                tool_use("c1", "capture", json!({})),
                tool_screenshot("c1", "T"),
                tool_use(
                    "c2",
                    "html_render",
                    json!({"title": "Dashboard", "html": "<p>ok</p>"}),
                ),
                tool_text("c2", "Rendered Dashboard"),
            ],
        );
        let after_html =
            crate::html_history::prepare(&with_prior_media).expect("html receipt projected");
        assert_eq!(crate::media_history::synthetic_user_indices(&after_html), vec![5]);
        let after_media =
            crate::media_history::prepare(&after_html).expect("prior assistant image projected");
        assert_eq!(
            crate::media_history::synthetic_user_indices(&after_media),
            vec![2, 6]
        );
        assert_eq!(
            crate::media_history::active_user_message_index(&after_media),
            Some(3)
        );
        assert!(!can_compact_images_below_limit(&after_media, 4));
        let pruned_both = crate::media_history::prune_excess_images(&after_media, 4)
            .expect("prior and tool images pruned");
        assert_eq!(crate::media_history::count_request_images(&pruned_both), 4);
        let pruned_both_json = serde_json::to_string(&pruned_both.messages).unwrap();
        for label in ["\"A\"", "\"B\"", "\"C\"", "\"D\""] {
            assert!(
                pruned_both_json.contains(label),
                "missing active user image {label}"
            );
        }
        assert!(!pruned_both_json.contains("prior.png"));
        assert!(!pruned_both_json.contains("\"T\""));
    }

    #[test]
    fn numberless_retry_preserves_full_active_user_batch_before_halving_below_it() {
        // 4 prior + 4 active user images = 8 total (true cap = 4, numberless error):
        // attempt 0 tries 7; attempt 1 jumps to 4 (keeping the full active batch intact instead
        // of halving 7 -> 3 and dropping a current-turn attachment).
        assert_eq!(
            next_direct_prune_target(
                crate::media_history::DetectedImageLimit::AtMost(7),
                7,
                8,
                4,
                0
            ),
            7
        );
        assert_eq!(
            next_direct_prune_target(
                crate::media_history::DetectedImageLimit::AtMost(6),
                6,
                7,
                4,
                1
            ),
            4
        );
        // If 4 is still rejected (true cap < 4), the next retry halves 4 -> 2 normally.
        assert_eq!(
            next_direct_prune_target(
                crate::media_history::DetectedImageLimit::AtMost(3),
                3,
                4,
                4,
                2
            ),
            2
        );
        // Single-message overflow (11 -> 10 -> 5 -> 2) keeps geometric reduction unchanged.
        assert_eq!(
            next_direct_prune_target(
                crate::media_history::DetectedImageLimit::AtMost(9),
                9,
                10,
                10,
                1
            ),
            5
        );
    }
    #[test]
    fn keeps_the_position_table_bounded_without_dropping_recent_conversations() {
        let mut anchors: Vec<(String, crate::media_history::ContextAnchor)> = Vec::new();
        let anchor = |after: usize| crate::media_history::ContextAnchor {
            after,
            block: "block".into(),
            message: "message".into(),
        };
        for index in 0..CONTEXT_ANCHORS {
            put_anchor(&mut anchors, format!("session-{index}\u{0}main"), Some(anchor(index)));
        }
        assert_eq!(anchors.len(), CONTEXT_ANCHORS);
        // Touching the first conversation makes it the most recent one.
        let used = take_anchor(&mut anchors, "session-0\u{0}main").expect("slot");
        put_anchor(&mut anchors, "session-0\u{0}main".into(), Some(used));
        assert_eq!(anchors.last().expect("last").0, "session-0\u{0}main");

        // The 65th conversation evicts the least recently used one only: the session that was
        // just used keeps its place.
        put_anchor(&mut anchors, "session-new\u{0}main".into(), Some(anchor(7)));
        assert_eq!(anchors.len(), CONTEXT_ANCHORS);
        assert!(take_anchor(&mut anchors, "session-new\u{0}main").is_some());
        assert!(anchors.iter().any(|(id, _)| id == "session-0\u{0}main"));
        assert!(!anchors.iter().any(|(id, _)| id == "session-1\u{0}main"));
        // A request without context forgets only its own slot.
        let forgotten = take_anchor(&mut anchors, "session-0\u{0}main");
        put_anchor(&mut anchors, "session-0\u{0}main".into(), None);
        assert!(forgotten.is_some());
        assert!(!anchors.iter().any(|(id, _)| id == "session-0\u{0}main"));
        assert!(anchors.iter().any(|(id, _)| id == "session-2\u{0}main"));
    }
}
