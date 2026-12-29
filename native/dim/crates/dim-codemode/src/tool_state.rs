use crate::discovery::{core_tools_body, delegated_fingerprint};
use dim_agent_capabilities::{
    context::block as context_block,
    tool_registry::{
        ToolModeChanged, ToolRegistry, ToolSourcesView, is_contributed, project_delegated,
        tool_mode_changes,
    },
};
use dim_agent_runtime::{
    AgentError, BranchLifecycle, BranchOpening, BranchPhase, Dispatcher, OpeningKind, QueryFilter,
    QueryOperand, QueryOutput, QueryPage, QueryPick, QuerySelect, QuerySpec, QueryValue, Timeline,
    TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::{
    EventDraft, EventKind, InputMessageData, InputMode, ModelConfiguration, ToolMode,
};
use rutis::Ctx;
use rutis::host::{CtxHost, InstanceId};
use std::{
    num::NonZeroU64,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Notify;
use tokio_util::task::TaskTracker;

const TOOLS_STATE_SOURCE: &str = "dim/codemode/tools";
const TOOLS_CHANGED_BODY: &str = "Available Code Mode tools changed. Re-check with tools.list() or tools.search() and tools.schema() before calling tools.";
const CORE_TOOLS_STATE_SOURCE: &str = "dim/codemode/core-tools";
const CORE_TOOLS_STATE_KEY: &str = "state:dim/codemode/core-tools";

struct DelegatedSnapshot {
    mode: ToolMode,
    fingerprint: [u8; 32],
    has_non_contributed: bool,
    core_tools_state: Option<String>,
}

#[derive(Clone)]
struct WatchState {
    mode: ToolMode,
    fingerprint: [u8; 32],
    notice_active: bool,
    seen_codemode_call: bool,
    core_tools_state: Option<String>,
}

struct PriorNotice {
    active: bool,
    sequence: u64,
}

enum PriorConfigured {
    Declared([u8; 32]),
    ContributedOnly,
}

pub(crate) struct WatcherDeps {
    pub(crate) session: InstanceId,
    pub(crate) registry: Arc<ToolRegistry>,
    pub(crate) sources: Arc<ToolSourcesView>,
    pub(crate) timeline: Arc<Timeline>,
    pub(crate) phase: Arc<BranchLifecycle>,
    pub(crate) opening: Arc<BranchOpening>,
    pub(crate) dispatcher: Arc<Dispatcher>,
}

fn core_tools_state_block(delegated: &[dim_agent_types::ToolDefinition]) -> Option<String> {
    core_tools_body(delegated).map(|body| {
        format!(
            "<dim-state source=\"{CORE_TOOLS_STATE_SOURCE}\">\n{}\n</dim-state>",
            context_block::text(&body)
        )
    })
}

fn current_snapshot(registry: &ToolRegistry) -> DelegatedSnapshot {
    let mode = registry.effective_mode();
    let declarations = registry.declarations();
    let delegated = project_delegated(mode, &declarations.tools);
    let fingerprint = delegated_fingerprint(&delegated);
    let has_non_contributed = declarations
        .sources
        .iter()
        .any(|source| !is_contributed(&source.key));
    let core_tools_state = core_tools_state_block(&delegated);
    DelegatedSnapshot {
        mode,
        fingerprint,
        has_non_contributed,
        core_tools_state,
    }
}

fn state_key(branch_id: &str) -> String {
    format!("state:{TOOLS_STATE_SOURCE}:branch:{branch_id}")
}

fn core_tools_input(text: String) -> InputMessageData {
    InputMessageData {
        blocks: vec![context_block::raw(
            text,
            Some(CORE_TOOLS_STATE_KEY.to_owned()),
        )],
        mode: Some(InputMode::Append),
        ..InputMessageData::default()
    }
}

fn core_tools_cleared_input() -> InputMessageData {
    InputMessageData {
        blocks: vec![context_block::retire(
            format!(
                "<dim-state source=\"{CORE_TOOLS_STATE_SOURCE}\" cleared=\"true\"></dim-state>"
            ),
            CORE_TOOLS_STATE_KEY.to_owned(),
        )],
        mode: Some(InputMode::Append),
        ..InputMessageData::default()
    }
}

fn changed_input(branch_id: &str) -> InputMessageData {
    InputMessageData {
        blocks: vec![context_block::raw(
            format!("<dim-state source=\"{TOOLS_STATE_SOURCE}\">{TOOLS_CHANGED_BODY}</dim-state>"),
            Some(state_key(branch_id)),
        )],
        mode: Some(InputMode::Append),
        ..InputMessageData::default()
    }
}

fn cleared_input(branch_id: &str) -> InputMessageData {
    InputMessageData {
        blocks: vec![context_block::retire(
            format!("<dim-state source=\"{TOOLS_STATE_SOURCE}\" cleared=\"true\"></dim-state>"),
            state_key(branch_id),
        )],
        mode: Some(InputMode::Append),
        ..InputMessageData::default()
    }
}

async fn append_state(
    timeline: &Timeline,
    dispatcher: &Dispatcher,
    data: InputMessageData,
    wait_dispatch: bool,
) -> dim_agent_runtime::Result<()> {
    let event = timeline.append(EventDraft::from(EventKind::InputMessage(data)))?;
    if wait_dispatch {
        dispatcher
            .reached(event.sequence)
            .await
            .map_err(AgentError::from)?;
    }
    Ok(())
}

async fn last_codemode_call_sequence(
    timeline: &Timeline,
) -> dim_agent_runtime::Result<Option<u64>> {
    let reply = timeline
        .query(TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: None,
            through: Some(timeline.sequence()),
            include_publishing: false,
            query: QuerySpec {
                filter: Some(QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "kind".into(),
                    },
                    values: vec!["model/call".into()],
                }),
                select: QuerySelect::Fields {
                    fields: vec!["position.sequence".into(), "data.request.tools".into()],
                },
                group_by: vec![],
                pick: Some(QueryPick::Last),
                order_by: vec![],
            },
            page: Some(QueryPage {
                limit: NonZeroU64::MIN,
                after: None,
            }),
        })
        .await?;
    let QueryOutput::Rows { rows } = reply.result else {
        unreachable!("field selection returns rows")
    };
    let Some(row) = rows.into_iter().next() else {
        return Ok(None);
    };
    let [QueryValue::Value { value: seq }, tools] =
        <[_; 2]>::try_from(row.values).expect("model call query selects sequence and tools")
    else {
        return Ok(None);
    };
    let Some(sequence) = seq.as_u64() else {
        return Ok(None);
    };
    let had_codemode = match tools {
        QueryValue::Value { value } => value.as_array().is_some_and(|tools| {
            tools
                .iter()
                .any(|tool| tool.get("name").and_then(|name| name.as_str()) == Some("run_js"))
        }),
        _ => false,
    };
    Ok(had_codemode.then_some(sequence))
}

async fn prior_configured(
    timeline: &Timeline,
    through: u64,
) -> dim_agent_runtime::Result<Option<PriorConfigured>> {
    let reply = timeline
        .query(TimelineQuery {
            scope: TimelineQueryScope::Chain,
            from: None,
            through: Some(through),
            include_publishing: false,
            query: QuerySpec {
                filter: Some(QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "kind".into(),
                    },
                    values: vec!["context/configured".into()],
                }),
                select: QuerySelect::Fields {
                    fields: vec!["data.settings".into()],
                },
                group_by: vec![],
                pick: Some(QueryPick::Last),
                order_by: vec![],
            },
            page: Some(QueryPage {
                limit: NonZeroU64::MIN,
                after: None,
            }),
        })
        .await?;
    let QueryOutput::Rows { rows } = reply.result else {
        unreachable!("field selection returns rows")
    };
    let Some(row) = rows.into_iter().next() else {
        return Ok(None);
    };
    let [QueryValue::Value { value }] = <[_; 1]>::try_from(row.values).expect("one settings field")
    else {
        unreachable!("configuration has settings")
    };
    let configuration: ModelConfiguration =
        serde_json::from_value(value).expect("settings follow their event contract");
    Ok(Some(match configuration.tools {
        Some(tools) => {
            let delegated = project_delegated(ToolMode::Codemode, &tools);
            PriorConfigured::Declared(delegated_fingerprint(&delegated))
        }
        None => PriorConfigured::ContributedOnly,
    }))
}

async fn prior_notice_state(
    timeline: &Timeline,
    branch_id: &str,
) -> dim_agent_runtime::Result<PriorNotice> {
    let key = state_key(branch_id);
    let reply = timeline
        .query(TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: None,
            through: Some(timeline.sequence()),
            include_publishing: false,
            query: QuerySpec {
                filter: Some(QueryFilter::And {
                    conditions: vec![
                        QueryFilter::In {
                            value: QueryOperand::Field {
                                path: "kind".into(),
                            },
                            values: vec!["input/message".into()],
                        },
                        QueryFilter::Any {
                            field: "data.blocks".into(),
                            condition: Box::new(QueryFilter::In {
                                value: QueryOperand::Element { path: "key".into() },
                                values: vec![key.clone().into()],
                            }),
                        },
                    ],
                }),
                select: QuerySelect::Fields {
                    fields: vec![
                        "position.sequence".into(),
                        "data.blocks[].key".into(),
                        "data.blocks[].retire".into(),
                    ],
                },
                group_by: vec![],
                pick: Some(QueryPick::Last),
                order_by: vec![],
            },
            page: Some(QueryPage {
                limit: NonZeroU64::MIN,
                after: None,
            }),
        })
        .await?;
    let QueryOutput::Rows { rows } = reply.result else {
        unreachable!("field selection returns rows")
    };
    let Some(row) = rows.first() else {
        return Ok(PriorNotice {
            active: false,
            sequence: 0,
        });
    };
    let [
        QueryValue::Value { value: seq },
        QueryValue::Elements { values: keys },
        QueryValue::Elements { values: retires },
    ] = row.values.as_slice()
    else {
        unreachable!("input block projections retain array positions")
    };
    let sequence = seq.as_u64().unwrap_or(0);
    for (found, retire) in keys.iter().zip(retires).rev() {
        let matched =
            matches!(found, QueryValue::Value { value } if value.as_str() == Some(key.as_str()));
        if matched {
            return Ok(PriorNotice {
                active: !matches!(
                    retire,
                    QueryValue::Value {
                        value: serde_json::Value::Bool(true)
                    }
                ),
                sequence,
            });
        }
    }
    Ok(PriorNotice {
        active: false,
        sequence: 0,
    })
}

async fn prior_core_tools_state(timeline: &Timeline) -> dim_agent_runtime::Result<Option<String>> {
    let reply = timeline
        .query(TimelineQuery {
            scope: TimelineQueryScope::Chain,
            from: None,
            through: Some(timeline.sequence()),
            include_publishing: false,
            query: QuerySpec {
                filter: Some(QueryFilter::And {
                    conditions: vec![
                        QueryFilter::In {
                            value: QueryOperand::Field {
                                path: "kind".into(),
                            },
                            values: vec!["input/message".into()],
                        },
                        QueryFilter::Any {
                            field: "data.blocks".into(),
                            condition: Box::new(QueryFilter::In {
                                value: QueryOperand::Element { path: "key".into() },
                                values: vec![CORE_TOOLS_STATE_KEY.into()],
                            }),
                        },
                    ],
                }),
                select: QuerySelect::Fields {
                    fields: vec![
                        "data.blocks[].key".into(),
                        "data.blocks[].text".into(),
                        "data.blocks[].retire".into(),
                    ],
                },
                group_by: vec![],
                pick: Some(QueryPick::Last),
                order_by: vec![],
            },
            page: Some(QueryPage {
                limit: NonZeroU64::MIN,
                after: None,
            }),
        })
        .await?;
    let QueryOutput::Rows { rows } = reply.result else {
        unreachable!("field selection returns rows")
    };
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let [
        QueryValue::Elements { values: keys },
        QueryValue::Elements { values: texts },
        QueryValue::Elements { values: retires },
    ] = row.values.as_slice()
    else {
        unreachable!("input block projections retain array positions")
    };
    for ((found, text), retire) in keys.iter().zip(texts).zip(retires).rev() {
        let matched = matches!(
            found,
            QueryValue::Value { value } if value.as_str() == Some(CORE_TOOLS_STATE_KEY)
        );
        if matched {
            let retired = matches!(
                retire,
                QueryValue::Value {
                    value: serde_json::Value::Bool(true)
                }
            );
            if retired {
                return Ok(None);
            }
            if let QueryValue::Value {
                value: serde_json::Value::String(text),
            } = text
            {
                return Ok(Some(text.clone()));
            }
            return Ok(None);
        }
    }
    Ok(None)
}

async fn sync_core_tools(
    timeline: &Timeline,
    dispatcher: &Dispatcher,
    current: &mut Option<String>,
    desired: &Option<String>,
    wait_dispatch: bool,
) {
    if current == desired {
        return;
    }
    let data = match desired {
        Some(text) => core_tools_input(text.clone()),
        None => core_tools_cleared_input(),
    };
    match append_state(timeline, dispatcher, data, wait_dispatch).await {
        Ok(()) => *current = desired.clone(),
        Err(error) => {
            tracing::warn!(%error, "codemode core tools state was not appended");
        }
    }
}

async fn reconcile_initial(
    registry: &ToolRegistry,
    timeline: &Timeline,
    dispatcher: &Dispatcher,
    branch_id: &str,
    is_child: bool,
    wait_dispatch: bool,
) -> WatchState {
    let prior_notice = prior_notice_state(timeline, branch_id)
        .await
        .unwrap_or(PriorNotice {
            active: false,
            sequence: 0,
        });
    let mut core_tools_state = prior_core_tools_state(timeline).await.ok().flatten();
    let snapshot = current_snapshot(registry);
    let call_seq = last_codemode_call_sequence(timeline).await.ok().flatten();
    let mut notice_active = prior_notice.active;

    sync_core_tools(
        timeline,
        dispatcher,
        &mut core_tools_state,
        &snapshot.core_tools_state,
        wait_dispatch,
    )
    .await;

    if !is_child && snapshot.mode == ToolMode::Codemode {
        if let Some(call_seq) = call_seq {
            let prior = prior_configured(timeline, call_seq).await.ok().flatten();
            let changed = match prior {
                Some(PriorConfigured::Declared(fp)) => fp != snapshot.fingerprint,
                Some(PriorConfigured::ContributedOnly) => snapshot.has_non_contributed,
                None => false,
            };
            let already_notified = prior_notice.active && prior_notice.sequence > call_seq;
            if changed && !already_notified {
                match append_state(
                    timeline,
                    dispatcher,
                    changed_input(branch_id),
                    wait_dispatch,
                )
                .await
                {
                    Ok(()) => notice_active = true,
                    Err(error) => {
                        tracing::warn!(%error, "codemode tool change state was not appended");
                    }
                }
            }
        }
    } else if snapshot.mode != ToolMode::Codemode && prior_notice.active {
        match append_state(
            timeline,
            dispatcher,
            cleared_input(branch_id),
            wait_dispatch,
        )
        .await
        {
            Ok(()) => notice_active = false,
            Err(error) => {
                tracing::warn!(%error, "codemode tool state retirement was not appended");
            }
        }
    }

    WatchState {
        mode: snapshot.mode,
        fingerprint: snapshot.fingerprint,
        notice_active,
        seen_codemode_call: call_seq.is_some(),
        core_tools_state,
    }
}

pub(crate) fn install(ctx: &Ctx, deps: WatcherDeps) -> rutis::Result<()> {
    let WatcherDeps {
        session,
        registry,
        sources,
        timeline,
        phase,
        opening,
        dispatcher,
    } = deps;
    let branch_id = phase.identity().branch_id;
    let lifecycle = ctx.cancellation_token();
    let tasks = TaskTracker::new();
    let initial = Arc::new(Mutex::new(None::<WatchState>));

    if phase.phase() == BranchPhase::Loading {
        let registry = registry.clone();
        let timeline = timeline.clone();
        let dispatcher = dispatcher.clone();
        let branch_id = branch_id.clone();
        let lifecycle = lifecycle.clone();
        let initial = initial.clone();
        let registered = opening.admit_with(Box::new(move |kind| {
            Box::pin(async move {
                if lifecycle.is_cancelled() {
                    return Ok(());
                }
                let state = reconcile_initial(
                    &registry,
                    &timeline,
                    &dispatcher,
                    &branch_id,
                    kind == OpeningKind::Child,
                    true,
                )
                .await;
                *initial.lock().unwrap() = Some(state);
                Ok(())
            })
        }));
        if let Err(error) = registered {
            tracing::warn!(%error, "codemode opening hook was refused");
        }
    }

    let wake = Arc::new(Notify::new());
    let mode_wake = wake.clone();
    ctx.listen::<ToolModeChanged>()
        .name(tool_mode_changes(session))
        .on(move |_, _| {
            mode_wake.notify_one();
            async { Ok(None) }
        })?;

    let observe_wake = wake.clone();
    let observe_ctx = ctx.clone();
    let observe_phase = phase.clone();
    let observe_cancel = lifecycle.clone();
    tasks.spawn(async move {
        tokio::select! {
            _ = observe_cancel.cancelled() => return,
            active = observe_phase.activated() => if !active { return },
        }
        let first = Arc::new(AtomicBool::new(true));
        let observing = sources.observe(&observe_ctx, move |_| {
            let wake = observe_wake.clone();
            let emit = !first.swap(false, Ordering::Relaxed);
            Box::pin(async move {
                if emit {
                    wake.notify_one();
                }
                Ok(())
            })
        });
        tokio::select! {
            _ = observe_cancel.cancelled() => {}
            _ = observe_phase.closing() => {}
            _ = observing => {}
        }
    });

    let watch_phase = phase.clone();
    let watch_cancel = lifecycle.clone();
    tasks.spawn(async move {
        tokio::select! {
            _ = watch_cancel.cancelled() => return,
            active = watch_phase.activated() => if !active { return },
        }
        let seed = initial.lock().unwrap().clone();
        let mut state = match seed {
            Some(state) => state,
            None => {
                reconcile_initial(&registry, &timeline, &dispatcher, &branch_id, false, false).await
            }
        };
        loop {
            let snapshot = current_snapshot(&registry);
            if state.core_tools_state != snapshot.core_tools_state {
                if watch_cancel.is_cancelled() || watch_phase.phase() >= BranchPhase::Closing {
                    return;
                }
                sync_core_tools(
                    &timeline,
                    &dispatcher,
                    &mut state.core_tools_state,
                    &snapshot.core_tools_state,
                    false,
                )
                .await;
            }
            if snapshot.mode == ToolMode::Codemode {
                if state.mode != ToolMode::Codemode {
                    state.mode = ToolMode::Codemode;
                    state.fingerprint = snapshot.fingerprint;
                } else if state.fingerprint != snapshot.fingerprint {
                    if !state.seen_codemode_call {
                        state.seen_codemode_call = last_codemode_call_sequence(&timeline)
                            .await
                            .ok()
                            .flatten()
                            .is_some();
                    }
                    if !state.seen_codemode_call {
                        state.fingerprint = snapshot.fingerprint;
                    } else {
                        if watch_cancel.is_cancelled()
                            || watch_phase.phase() >= BranchPhase::Closing
                        {
                            return;
                        }
                        match append_state(&timeline, &dispatcher, changed_input(&branch_id), false)
                            .await
                        {
                            Ok(()) => {
                                state.fingerprint = snapshot.fingerprint;
                                state.notice_active = true;
                            }
                            Err(error) => {
                                tracing::warn!(
                                    %error,
                                    "codemode tool change state was not appended"
                                );
                            }
                        }
                    }
                }
            } else {
                state.mode = snapshot.mode;
                state.fingerprint = snapshot.fingerprint;
                if state.notice_active {
                    if watch_cancel.is_cancelled() || watch_phase.phase() >= BranchPhase::Closing {
                        return;
                    }
                    match append_state(&timeline, &dispatcher, cleared_input(&branch_id), false)
                        .await
                    {
                        Ok(()) => state.notice_active = false,
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                "codemode tool state retirement was not appended"
                            );
                        }
                    }
                }
            }
            tokio::select! {
                _ = watch_cancel.cancelled() => return,
                _ = watch_phase.closing() => return,
                _ = wake.notified() => {}
            }
        }
    });

    ctx.effect(move || async move {
        tasks.close();
        tasks.wait().await;
        Ok(())
    })?;
    Ok(())
}
