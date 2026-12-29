use crate::{
    context::usage::Estimate,
    history::{
        HistoryEntry, HistoryRenderer, chain_by_id, context_compaction, context_configuration,
        digest_message, truncate_middle, user_message,
    },
    host::*,
};
use dim_agent_runtime::{
    ContextHistory, QueryFilter, QueryOperand, QueryOutput, QueryPage, QuerySelect, QuerySpec,
    QueryValue, Timeline, TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::*;
use serde_json::json;
use std::{collections::HashMap, num::NonZeroU64, sync::Arc, time::Instant};
use tokio_util::sync::CancellationToken;

fn newest_chain(
    kind: Option<&str>,
    through: u64,
    filter: Option<QueryFilter>,
    select: QuerySelect,
) -> TimelineQuery {
    let mut conditions: Vec<QueryFilter> = filter.into_iter().collect();
    if let Some(kind) = kind {
        conditions.push(QueryFilter::In {
            value: QueryOperand::Field {
                path: "kind".into(),
            },
            values: vec![kind.into()],
        });
    }
    TimelineQuery {
        scope: TimelineQueryScope::Chain,
        include_publishing: false,
        from: None,
        through: Some(through),
        query: QuerySpec {
            filter: Some(QueryFilter::And { conditions }),
            select,
            group_by: vec![],
            pick: Some(dim_agent_runtime::QueryPick::Last),
            order_by: vec![],
        },
        page: Some(QueryPage {
            limit: NonZeroU64::MIN,
            after: None,
        }),
    }
}

fn rising_chain(
    from: Option<TimelinePosition>,
    through: u64,
    kinds: &[&str],
    select: QuerySelect,
    page: QueryPage,
) -> TimelineQuery {
    TimelineQuery {
        scope: TimelineQueryScope::Chain,
        include_publishing: false,
        from,
        through: Some(through),
        query: QuerySpec {
            filter: Some(QueryFilter::In {
                value: QueryOperand::Field {
                    path: "kind".into(),
                },
                values: kinds.iter().map(|kind| (*kind).into()).collect(),
            }),
            select,
            group_by: vec![],
            pick: None,
            order_by: vec![],
        },
        page: Some(page),
    }
}

const RETAINED_SHARE: f64 = 0.25;

const PINNED_SHARE: f64 = 0.1;

const BOUND_SHARE: f64 = 0.5;

const DIGEST_SHARE: f64 = 0.05;

const REUSE_PAGE_FACTS: NonZeroU64 = NonZeroU64::new(64).unwrap();
const CUT_PAGE_EVENTS: NonZeroU64 = NonZeroU64::new(64).unwrap();
const WINDOW_PAGE_EVENTS: NonZeroU64 = NonZeroU64::new(256).unwrap();

pub(crate) struct ContextPolicy {
    pub timeline: Arc<Timeline>,
    pub resolver: Arc<dyn ResolveContextModel>,
    pub strategy: Arc<dyn CompactionStrategy>,
    pub history: Arc<HistoryRenderer>,
}

pub(crate) struct CompactionStep {
    pub turn_id: Option<String>,
    pub request_id: Option<String>,
    pub command: Option<u64>,
    pub through: u64,
    pub trigger: CompactionTrigger,
    pub provider_budget: Option<ProviderOutputBudgetFacts>,
}

enum PolicyOrigin {
    Full(Box<ContextHistory>),
    Streamed {
        compaction_cut: Option<TimelinePosition>,
    },
}

pub(crate) struct PolicyContext {
    configuration: Option<ContextConfiguredData>,
    compaction: Option<ContextCompactionData>,
    origin: PolicyOrigin,
    branches: Vec<String>,
}

impl PolicyContext {
    pub fn from_context(context: ContextHistory) -> Self {
        let configuration = context_configuration(&context);
        let compaction = context_compaction(&context).cloned();
        let mut branches: Vec<String> = Vec::new();
        for position in &context.positions {
            if !branches.contains(&position.branch_id) {
                branches.push(position.branch_id.clone());
            }
        }
        Self {
            configuration,
            compaction,
            origin: PolicyOrigin::Full(Box::new(context)),
            branches,
        }
    }

    pub fn from_stream(streamed: &crate::history::StreamedContext) -> Self {
        let compaction = streamed
            .compaction
            .as_ref()
            .and_then(|event| match &event.kind {
                EventKind::ContextCompaction(data) => Some(data.clone()),
                _ => None,
            });
        Self {
            configuration: streamed.configuration.clone(),
            compaction,
            origin: PolicyOrigin::Streamed {
                compaction_cut: streamed.compaction_cut.clone(),
            },
            branches: streamed.branches.clone(),
        }
    }

    pub fn configuration(&self) -> Option<&ContextConfiguredData> {
        self.configuration.as_ref()
    }

    pub fn compaction(&self) -> Option<&ContextCompactionData> {
        self.compaction.as_ref()
    }

    pub fn messages_len(&self, history: &[HistoryEntry]) -> usize {
        crate::history::projected_messages_len(self.compaction(), history)
    }

    pub fn messages(&self, history: &[HistoryEntry]) -> Vec<Arc<Message>> {
        crate::history::projected_messages(self.compaction(), history)
    }

    pub fn position_entry(&self, history: &[HistoryEntry], position: &TimelinePosition) -> usize {
        let rank = |branch: &str| self.branches.iter().position(|name| name == branch);
        let at = (rank(&position.branch_id), position.sequence);
        history
            .iter()
            .position(|entry| (rank(&entry.position.branch_id), entry.position.sequence) >= at)
            .unwrap_or(history.len())
    }

    pub fn retained_entry(&self, history: &[HistoryEntry], cut: &str) -> Option<usize> {
        if let Some(index) = history.iter().position(|entry| entry.event_id == cut) {
            return Some(index);
        }
        let PolicyOrigin::Streamed { compaction_cut } = &self.origin else {
            return None;
        };
        let position = compaction_cut.as_ref().filter(|_| {
            self.compaction.as_ref().is_some_and(|data| {
                matches!(&data.outcome,
                    ContextCompactionResult::Completed { retain_from, .. } if retain_from == cut)
            })
        })?;
        Some(self.position_entry(history, position))
    }

    pub fn full(&self) -> Option<&ContextHistory> {
        match &self.origin {
            PolicyOrigin::Full(context) => Some(context.as_ref()),
            PolicyOrigin::Streamed { .. } => None,
        }
    }
}

struct OrderEvent {
    id: String,
    position: TimelinePosition,
    turn_start: bool,
    boundary: bool,
}

struct CutOrder {
    branches: Vec<String>,
    events: Vec<OrderEvent>,
}

struct CutWindow {
    cut_position: Option<TimelinePosition>,
    events: Vec<Arc<AgentEvent>>,
    tool_results: Vec<(TimelinePosition, Arc<AgentEvent>)>,
}

pub(crate) struct View {
    request: Arc<ModelRequest>,
    prefix_len: usize,
    context: PolicyContext,
    history: Vec<HistoryEntry>,
    through: u64,
    checkpoint: Option<CompactionCheckpoint>,
    pub prepared: Arc<ModelRequest>,
    adopted: Option<(u64, String)>,
    reused_compaction: Option<ContextCompactionData>,
}

pub(crate) struct Compacted {
    pub fact: Arc<AgentEvent>,
    pub request: Option<Result<(Arc<ModelRequest>, f64), HostError>>,
}

#[derive(PartialEq)]
struct AppendedKey {
    provider_id: String,
    model_id: String,
    capability_snapshot: Option<ModelCapabilitySnapshot>,
    config: Option<ModelConfig>,
    startup: Option<ModelStartup>,
    web_search: bool,
    extensions: JsonObject,
    system: Option<Arc<SystemPrompt>>,
    tools: Option<Arc<Vec<ToolDefinition>>>,
    compaction: Option<String>,
    limits: [f64; 4],
    counter: Option<(String, bool)>,
}

pub(super) struct AppendedBasis {
    pub request_id: String,
    key: AppendedKey,
    local: f64,
}

#[derive(Default)]
pub(super) struct AppendedUsage {
    pub call: Option<Arc<AppendedBasis>>,
    pub sample: Option<(Arc<AppendedBasis>, f64)>,
}

pub(super) struct PreparedRequest {
    pub appended: Option<Arc<AppendedBasis>>,
    pub request: Arc<ModelRequest>,
    pub estimate: Estimate,
    pub model: Arc<dyn ContextModel>,
    pub recovered: bool,
}

struct Composed {
    retain_from: String,
    replacement: Vec<Message>,
    parts: Option<ReplacementParts>,
    digest: Option<DigestEntries>,
    ids: Option<Vec<String>>,
    baseline: Arc<[ContextBaselineEntry]>,
    kept: usize,
    tokens: f64,
}

enum StepOutcome {
    Completed {
        composed: Composed,
        diagnostics: StrategyDiagnostics,
    },
    Skipped {
        reason: String,
        diagnostics: StrategyDiagnostics,
    },
    Failed {
        retain_from: Option<String>,
        estimated_output_tokens: Option<f64>,
        error: String,
        diagnostics: Option<StrategyDiagnostics>,
    },
    Cancelled {
        reason: String,
    },
}

struct Pass<'a> {
    view: &'a View,
    model: &'a dyn ContextModel,
    turn: Option<(&'a str, Option<&'a CarriedPins>)>,
    recovery: bool,
    budget: f64,
    history: &'a [HistoryEntry],
    offset: usize,
    cuts: &'a [CompactionCut],
}

impl Pass<'_> {
    fn compose(
        &self,
        window: &CutWindow,
        retain_from: String,
        strategy_messages: Vec<Message>,
    ) -> Result<Composed, &'static str> {
        let within = self.cuts.iter().any(|cut| cut.within_limit);
        let cut = self
            .cuts
            .iter()
            .find(|cut| cut.retain_from == retain_from)
            .ok_or_else(|| {
                if window.events.iter().any(|event| event.id == retain_from) {
                    "Compaction cut separates a tool call from its results or context."
                } else {
                    "Compaction cut is outside the fixed context history."
                }
            })?;
        if !(cut.within_limit || (!within && (self.recovery || cut.entry < self.history.len()))) {
            return Err("Compaction cut lies inside the retained tail.");
        }
        let pinned = pinned_inputs(
            self.view,
            Some(window),
            self.turn,
            &retain_from,
            self.model,
            self.budget,
        );
        let digest = digest_entries(self.view, window, self.model, self.budget);
        let message = digest
            .as_ref()
            .map(|digest| digest_message(&digest.entries, digest.dropped));
        let parts =
            (!pinned.messages.is_empty() || message.is_some()).then_some(ReplacementParts {
                strategy: strategy_messages.len() as u64,
                digest: message.is_some() as u64,
            });
        let mut replacement = strategy_messages;
        replacement.extend(message);
        replacement.extend(pinned.messages);
        let kept = self.offset + cut.entry;
        let baseline = self.view.history[kept - 1].baseline.clone();
        let tokens = self
            .view
            .compacted(self.model, kept, &replacement, &baseline)
            .1;
        Ok(Composed {
            retain_from,
            replacement,
            parts,
            digest,
            ids: pinned.ids,
            baseline,
            kept,
            tokens,
        })
    }
}

fn checkpoint(data: &ContextCompactionData) -> Option<CompactionCheckpoint> {
    match &data.outcome {
        ContextCompactionResult::Completed {
            retain_from,
            replacement,
            context_baseline,
            replacement_parts,
            ..
        } => Some(CompactionCheckpoint {
            retain_from: retain_from.clone(),
            replacement: replacement.clone().into(),
            context_baseline: context_baseline.clone().into(),
            replacement_parts: *replacement_parts,
        }),
        _ => None,
    }
}

pub(crate) fn configured_request(
    context: &PolicyContext,
    history: &[HistoryEntry],
    tool_mode: ToolMode,
) -> Option<Arc<ModelRequest>> {
    let data = context.configuration()?;
    let tools = data
        .settings
        .tools
        .as_ref()
        .map(|tools| crate::tool_registry::project(tool_mode, tools).0);
    Some(Arc::new(
        ModelSettings {
            provider_id: data.settings.provider_id.clone(),
            model_id: data.settings.model_id.clone(),
            capability_snapshot: data.settings.capability_snapshot.clone(),
            tools,
            system: data.system.clone(),
            config: crate::context::model::adopted_config(
                data.settings.capability_snapshot.as_ref(),
                data.settings.config.as_ref(),
            ),
            metadata: data.settings.metadata.clone(),
        }
        .request(context.messages(history)),
    ))
}

impl ContextPolicy {
    pub fn bind(
        timeline: &Arc<Timeline>,
        model: &ContextModelHost,
        strategy: &CompactionStrategyHost,
        history: &Arc<HistoryRenderer>,
    ) -> Result<Option<Self>, String> {
        match (&model.0, &strategy.0) {
            (Some(resolver), Some(strategy)) => Ok(Some(Self {
                timeline: timeline.clone(),
                resolver: resolver.clone(),
                strategy: strategy.clone(),
                history: history.clone(),
            })),
            (None, None) => Ok(None),
            _ => Err("ContextModelHost and CompactionStrategyHost must be bound together".into()),
        }
    }

    pub async fn view(
        &self,
        request: Arc<ModelRequest>,
        context: PolicyContext,
        history: Vec<HistoryEntry>,
        through: u64,
        reusable: Vec<Arc<AgentEvent>>,
    ) -> Result<View, HostError> {
        let prefix_len = context.messages_len(&history);
        let mut reused = None;
        let mut reused_compaction = None;
        for event in reusable.iter().rev() {
            let EventKind::ContextCompaction(data) = &event.kind else {
                continue;
            };
            let Some(checkpoint) = checkpoint(data) else {
                continue;
            };
            let kept = match context.retained_entry(&history, &checkpoint.retain_from) {
                Some(kept) => kept,
                None => {
                    let Some(position) =
                        self.cut_position(&checkpoint.retain_from, through).await?
                    else {
                        continue;
                    };
                    context.position_entry(&history, &position)
                }
            };
            reused_compaction = Some(data.clone());
            reused = Some((checkpoint, kept, event.sequence, event.id.clone()));
            break;
        }
        let adopted = reused
            .as_ref()
            .map(|(_, _, sequence, id)| (*sequence, id.clone()));
        let (history, checkpoint, prepared) = match reused {
            Some((checkpoint, kept, _, _)) => {
                let history = history[kept..].to_vec();
                let prepared = project(
                    &request,
                    prefix_len,
                    &checkpoint.replacement,
                    &checkpoint.context_baseline,
                    &history,
                );
                (history, Some(checkpoint), prepared)
            }
            None => (
                history,
                context.compaction().and_then(checkpoint),
                request.clone(),
            ),
        };
        Ok(View {
            request,
            prefix_len,
            context,
            history,
            through,
            checkpoint,
            prepared,
            adopted,
            reused_compaction,
        })
    }

    async fn cut_position(
        &self,
        cut: &str,
        through: u64,
    ) -> Result<Option<TimelinePosition>, HostError> {
        let reply = self
            .timeline
            .query(chain_by_id(
                cut,
                through,
                QuerySelect::Fields {
                    fields: vec!["position".into()],
                },
            ))
            .await
            .map_err(|error| HostError::failed(error.to_string()))?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("field selection returns rows")
        };
        Ok(rows.into_iter().next().map(|row| {
            let [QueryValue::Value { value }] = row.values.as_slice() else {
                unreachable!("event has a position")
            };
            serde_json::from_value(value.clone()).expect("position follows the query contract")
        }))
    }

    async fn kept_entry(&self, view: &View, cut: &str) -> Result<usize, HostError> {
        if let Some(kept) = view.context.retained_entry(&view.history, cut) {
            return Ok(kept);
        }
        let position = self.cut_position(cut, view.through).await?.ok_or_else(|| {
            HostError::failed(format!("Compaction cut {cut} is outside the branch chain"))
        })?;
        Ok(view.context.position_entry(&view.history, &position))
    }

    async fn cut_order(
        &self,
        view: &View,
        model: &dyn ContextModel,
    ) -> Result<CutOrder, HostError> {
        let through = view.through;
        let branches: Vec<String> = self
            .timeline
            .segments(through)
            .map_err(|error| HostError::failed(error.to_string()))?
            .into_iter()
            .map(|(branch, _)| branch)
            .collect();
        let window = match cut_window(&view.history, model) {
            Some(entry) => Some(
                self.cut_position(&entry.event_id, through)
                    .await?
                    .ok_or_else(|| {
                        HostError::failed("Retention boundary is outside the branch chain")
                    })?,
            ),
            None => None,
        };
        let mut events = Vec::new();
        let mut after = None;
        loop {
            let reply = self
                .timeline
                .query(rising_chain(
                    window.clone(),
                    through,
                    &["turn/start"],
                    QuerySelect::Fields {
                        fields: vec!["id".into(), "position".into()],
                    },
                    QueryPage {
                        limit: CUT_PAGE_EVENTS,
                        after,
                    },
                ))
                .await
                .map_err(|error| HostError::failed(error.to_string()))?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("field selection returns rows")
            };
            for row in rows {
                let [
                    QueryValue::Value {
                        value: serde_json::Value::String(id),
                    },
                    QueryValue::Value { value: position },
                ] = row.values.as_slice()
                else {
                    unreachable!("event has an id and position")
                };
                events.push(OrderEvent {
                    id: id.clone(),
                    position: serde_json::from_value(position.clone())
                        .expect("position follows the query contract"),
                    turn_start: true,
                    boundary: false,
                });
            }
            after = reply.next;
            if after.is_none() {
                break;
            }
        }
        let reply = self
            .timeline
            .query(newest_chain(
                None,
                through,
                None,
                QuerySelect::Fields {
                    fields: vec!["id".into(), "kind".into(), "position".into()],
                },
            ))
            .await
            .map_err(|error| HostError::failed(error.to_string()))?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("field selection returns rows")
        };
        if let Some(row) = rows.into_iter().next() {
            let [
                QueryValue::Value {
                    value: serde_json::Value::String(id),
                },
                QueryValue::Value {
                    value: serde_json::Value::String(kind),
                },
                QueryValue::Value { value: position },
            ] = row.values.as_slice()
            else {
                unreachable!("event has an id, kind and position")
            };
            let position: TimelinePosition = serde_json::from_value(position.clone())
                .expect("position follows the query contract");
            if position.branch_id == self.timeline.branch_id() {
                events.push(OrderEvent {
                    id: id.clone(),
                    position,
                    turn_start: kind == "turn/start",
                    boundary: true,
                });
            }
        }
        let rank = |branch: &str| branches.iter().position(|name| name == branch);
        events.sort_by_key(|event| (rank(&event.position.branch_id), event.position.sequence));
        Ok(CutOrder { branches, events })
    }

    async fn latest_start(
        &self,
        through: u64,
    ) -> Result<Option<(TimelinePosition, u64)>, HostError> {
        let reply = self
            .timeline
            .query(newest_chain(
                Some("context/compaction-start"),
                through,
                None,
                QuerySelect::Fields {
                    fields: vec!["position".into(), "data.through".into()],
                },
            ))
            .await
            .map_err(|error| HostError::failed(error.to_string()))?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("field selection returns rows")
        };
        Ok(rows.into_iter().next().map(|row| {
            let [
                QueryValue::Value { value: position },
                QueryValue::Value { value: through },
            ] = row.values.as_slice()
            else {
                unreachable!("compaction start has a position and through")
            };
            let position: TimelinePosition = serde_json::from_value(position.clone())
                .expect("position follows the query contract");
            let through: u64 = serde_json::from_value(through.clone())
                .expect("compaction bound follows the event contract");
            (position, through)
        }))
    }

    async fn regrown(&self, view: &View, model: &dyn ContextModel) -> Result<bool, HostError> {
        let start = self.latest_start(view.through).await?;
        Ok(regrown(
            view,
            start.as_ref().map(|(at, through)| (at, *through)),
            model,
        ))
    }

    async fn cut_window(
        &self,
        view: &View,
        turn_id: &str,
        cut: &str,
    ) -> Result<CutWindow, HostError> {
        let branches = view.context.branches.clone();
        let reply = self
            .timeline
            .query(chain_by_id(cut, view.through, QuerySelect::Events))
            .await
            .map_err(|error| HostError::failed(error.to_string()))?;
        let QueryOutput::Events { events } = reply.result else {
            unreachable!("event selection returns events")
        };
        let cut_position = events.first().map(|row| row.position.clone());
        let mut events: Vec<(TimelinePosition, Arc<AgentEvent>)> = events
            .into_iter()
            .map(|row| (row.position, row.event))
            .collect();
        let reply = self
            .timeline
            .query(newest_chain(
                Some("context/compaction"),
                view.through,
                Some(QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "data.status".into(),
                    },
                    values: vec!["completed".into()],
                }),
                QuerySelect::Fields {
                    fields: vec!["data.retain_from".into()],
                },
            ))
            .await
            .map_err(|error| HostError::failed(error.to_string()))?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("field selection returns rows")
        };
        let previous = match rows.into_iter().next() {
            Some(row) => {
                let [
                    QueryValue::Value {
                        value: serde_json::Value::String(id),
                    },
                ] = row.values.as_slice()
                else {
                    unreachable!("completed compaction has retain_from")
                };
                Some(self.cut_position(id, view.through).await?.ok_or_else(|| {
                    HostError::failed("Compaction cut is outside the branch chain")
                })?)
            }
            None => None,
        };
        let turn = if turn_id.is_empty() {
            None
        } else {
            let reply = self
                .timeline
                .query(newest_chain(
                    Some("turn/start"),
                    view.through,
                    Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "data.turn_id".into(),
                        },
                        values: vec![turn_id.into()],
                    }),
                    QuerySelect::Fields {
                        fields: vec!["position".into()],
                    },
                ))
                .await
                .map_err(|error| HostError::failed(error.to_string()))?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("field selection returns rows")
            };
            rows.into_iter().next().map(|row| {
                let [QueryValue::Value { value }] = row.values.as_slice() else {
                    unreachable!("event has a position")
                };
                serde_json::from_value::<TimelinePosition>(value.clone())
                    .expect("position follows the query contract")
            })
        };
        let end = cut_position.as_ref().map(|at| QueryFilter::Or {
            conditions: vec![
                QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "position.branch_id".into(),
                    },
                    values: branches
                        .iter()
                        .take_while(|branch| *branch != &at.branch_id)
                        .cloned()
                        .map(Into::into)
                        .collect(),
                },
                QueryFilter::And {
                    conditions: vec![
                        QueryFilter::In {
                            value: QueryOperand::Field {
                                path: "position.branch_id".into(),
                            },
                            values: vec![at.branch_id.clone().into()],
                        },
                        QueryFilter::Compare {
                            left: QueryOperand::Field {
                                path: "position.sequence".into(),
                            },
                            comparison: dim_agent_runtime::QueryComparison::Le,
                            right: QueryOperand::Value {
                                value: at.sequence.into(),
                            },
                        },
                    ],
                },
            ],
        });
        if let (Some(turn), Some(end)) = (turn, &end) {
            let mut query = rising_chain(
                Some(turn),
                view.through,
                &["turn/start", "input/message", "input/consumed"],
                QuerySelect::Events,
                QueryPage {
                    limit: WINDOW_PAGE_EVENTS,
                    after: None,
                },
            );
            query.query.filter = Some(QueryFilter::And {
                conditions: vec![query.query.filter.take().unwrap(), end.clone()],
            });
            loop {
                let reply = self
                    .timeline
                    .query(query.clone())
                    .await
                    .map_err(|error| HostError::failed(error.to_string()))?;
                let QueryOutput::Events { events: page } = reply.result else {
                    unreachable!("event selection returns events")
                };
                events.extend(page.into_iter().map(|row| (row.position, row.event)));
                query.page.as_mut().unwrap().after = reply.next;
                if query.page.as_ref().unwrap().after.is_none() {
                    break;
                }
            }
            self.supply_inputs(&mut events, view.through).await?;
        }
        let mut tool_results = Vec::new();
        let mut query = rising_chain(
            previous,
            view.through,
            &["step/tool-result"],
            QuerySelect::Events,
            QueryPage {
                limit: WINDOW_PAGE_EVENTS,
                after: None,
            },
        );
        if let Some(end) = end {
            query.query.filter = Some(QueryFilter::And {
                conditions: vec![query.query.filter.take().unwrap(), end],
            });
        }
        loop {
            let reply = self
                .timeline
                .query(query.clone())
                .await
                .map_err(|error| HostError::failed(error.to_string()))?;
            let QueryOutput::Events { events: page } = reply.result else {
                unreachable!("event selection returns events")
            };
            tool_results.extend(page.into_iter().map(|row| (row.position, row.event)));
            query.page.as_mut().unwrap().after = reply.next;
            if query.page.as_ref().unwrap().after.is_none() {
                break;
            }
        }
        events.sort_by_key(|(position, _)| {
            let rank = branches
                .iter()
                .position(|branch| branch == &position.branch_id);
            (rank, position.sequence)
        });
        events.dedup_by(|(_, left), (_, right)| left.id == right.id);
        Ok(CutWindow {
            cut_position,
            events: events.into_iter().map(|(_, event)| event).collect(),
            tool_results,
        })
    }

    async fn supply_inputs(
        &self,
        events: &mut Vec<(TimelinePosition, Arc<AgentEvent>)>,
        through: u64,
    ) -> Result<(), HostError> {
        let present: std::collections::HashSet<_> =
            events.iter().map(|(_, event)| event.id.as_str()).collect();
        let consumed: Vec<serde_json::Value> = events
            .iter()
            .filter_map(|(_, event)| match &event.kind {
                EventKind::InputConsumed(data) if !present.contains(data.input_id.as_str()) => {
                    Some(data.input_id.clone().into())
                }
                _ => None,
            })
            .collect();
        let Some(limit) = NonZeroU64::new(consumed.len() as u64) else {
            return Ok(());
        };
        let reply = self
            .timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Chain,
                include_publishing: false,
                from: None,
                through: Some(through),
                query: QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field { path: "id".into() },
                        values: consumed,
                    }),
                    select: QuerySelect::Events,
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                page: Some(QueryPage { limit, after: None }),
            })
            .await
            .map_err(|error| HostError::failed(error.to_string()))?;
        let QueryOutput::Events { events: supplied } = reply.result else {
            unreachable!("event selection returns events")
        };
        events.extend(supplied.into_iter().map(|row| (row.position, row.event)));
        Ok(())
    }

    fn record_budget(
        &self,
        source: &ContextPrepareData,
        boundary: Option<String>,
        estimate: &Estimate,
        model: &dyn ContextModel,
    ) -> Result<(), HostError> {
        self.timeline
            .append(
                EventKind::ContextBudget(ContextBudgetData {
                    turn_id: source.turn_id.clone(),
                    request_id: source.request_id.clone(),
                    boundary,
                    estimated_input_tokens: estimate.input,
                    baseline_source: estimate.source,
                    baseline_prompt_tokens: estimate.baseline,
                    delta_tokens: estimate.delta,
                    context_window: model.context_window(),
                    output_tokens: model.output_tokens(),
                })
                .into(),
            )
            .map_err(|e| HostError::failed(e.to_string()))?;
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "separate ordinary and appended usage"
    )]
    pub(super) async fn prepare(
        &self,
        request: Arc<ModelRequest>,
        source: &ContextPrepareData,
        projection: Option<crate::history::StreamedContext>,
        usage: Option<&crate::context::usage::ContextUsage>,
        appended: &std::sync::Mutex<AppendedUsage>,
        cancel: CancellationToken,
        cancelled: &(dyn Fn() -> String + Sync),
    ) -> Result<PreparedRequest, HostError> {
        let mut reusable = Vec::new();
        let through = self.timeline.committed();
        let mut after = None;
        if source.through < through {
            loop {
                let reply = self
                    .timeline
                    .query(TimelineQuery {
                        scope: TimelineQueryScope::Branch,
                        include_publishing: true,
                        from: Some(TimelinePosition {
                            branch_id: self.timeline.branch_id(),
                            sequence: source.through + 1,
                        }),
                        through: Some(through),
                        query: QuerySpec {
                            filter: Some(QueryFilter::And {
                                conditions: vec![
                                    QueryFilter::In {
                                        value: QueryOperand::Field {
                                            path: "data.turn_id".into(),
                                        },
                                        values: vec![json!(source.turn_id)],
                                    },
                                    QueryFilter::Or {
                                        conditions: vec![
                                            QueryFilter::In {
                                                value: QueryOperand::Field {
                                                    path: "kind".into(),
                                                },
                                                values: vec!["context/budget".into()],
                                            },
                                            QueryFilter::And {
                                                conditions: vec![
                                                    QueryFilter::In {
                                                        value: QueryOperand::Field {
                                                            path: "kind".into(),
                                                        },
                                                        values: vec!["context/compaction".into()],
                                                    },
                                                    QueryFilter::In {
                                                        value: QueryOperand::Field {
                                                            path: "data.through".into(),
                                                        },
                                                        values: vec![json!(source.through)],
                                                    },
                                                ],
                                            },
                                        ],
                                    },
                                ],
                            }),
                            select: QuerySelect::Events,
                            group_by: vec![],
                            pick: None,
                            order_by: vec![],
                        },
                        page: Some(QueryPage {
                            limit: REUSE_PAGE_FACTS,
                            after,
                        }),
                    })
                    .await
                    .map_err(|error| HostError::failed(error.to_string()))?;
                let QueryOutput::Events { events } = reply.result else {
                    unreachable!("event selection returns events")
                };
                reusable.extend(events.into_iter().map(|row| row.event));
                after = reply.next;
                if after.is_none() {
                    break;
                }
            }
        }
        let mut preliminary = None;
        let mut numeric_regrowth = None;
        if source.recovery.is_none()
            && !reusable.iter().any(|event| {
                matches!(&event.kind,
                EventKind::ContextCompaction(data) if checkpoint(data).is_some())
            })
            && let Some(usage) = usage
        {
            let model = self
                .resolver
                .resolve(request.clone(), cancel.clone())
                .await
                .map_err(super::preparation::without_model_failure)?;
            check_cancel(&cancel)?;
            let evidence = usage
                .reference(
                    source,
                    source.through,
                    &request,
                    model.as_ref(),
                    None,
                    cancel.clone(),
                )
                .await?;
            if let Some(evidence) = &evidence
                && let Some(boundary) = &evidence.boundary
                && evidence.estimate.input <= input_budget(model.as_ref())
            {
                let estimate = &evidence.estimate;
                if estimate.input >= model.threshold_tokens() {
                    numeric_regrowth = match self.latest_start(source.through).await? {
                        None => Some(true),
                        Some((mut at, through)) => {
                            at.sequence = through;
                            usage
                                .growth(evidence, &at)
                                .await?
                                .map(|tokens| tokens >= regrowth_gate(model.as_ref()))
                        }
                    };
                }
                check_cancel(&cancel)?;
                if estimate.input < model.threshold_tokens() || numeric_regrowth == Some(false) {
                    self.record_budget(source, boundary.id.clone(), estimate, model.as_ref())?;
                    return Ok(PreparedRequest {
                        appended: None,
                        request,
                        estimate: estimate.clone(),
                        model,
                        recovered: false,
                    });
                }
            }
            preliminary = Some((model, evidence));
        }
        let mut streamed = match projection {
            Some(projection) => projection,
            None => self
                .history
                .rendered_stream(&self.timeline, source.through, 256)
                .await
                .map_err(|error| HostError::failed(error.to_string()))?,
        };
        let boundary = streamed.history.last().map(|entry| entry.id.clone());
        let context = PolicyContext::from_stream(&streamed);
        let original = request.clone();
        let view = self
            .view(
                request,
                context,
                std::mem::take(&mut streamed.history),
                source.through,
                reusable,
            )
            .await?;
        let mut initial = None;
        let prepared = async {
            let prepared_through = view
                .adopted
                .as_ref()
                .map_or(source.through, |(sequence, _)| *sequence);
            let prepared_compaction = view.adopted.as_ref().map(|(_, id)| id.clone());
            let (model, evidence) = match preliminary {
                Some(preliminary) if Arc::ptr_eq(&original, &view.prepared) => preliminary,
                _ => {
                    let model = self
                        .resolver
                        .resolve(view.prepared.clone(), cancel.clone())
                        .await
                        .map_err(super::preparation::without_model_failure)?;
                    check_cancel(&cancel)?;
                    let evidence = match usage {
                        Some(usage) => {
                            usage
                                .reference(
                                    source,
                                    prepared_through,
                                    &view.prepared,
                                    model.as_ref(),
                                    prepared_compaction.as_deref(),
                                    cancel.clone(),
                                )
                                .await?
                        }
                        None => None,
                    };
                    (model, evidence)
                }
            };
            let estimate = match evidence {
                Some(evidence) => evidence.estimate,
                None => {
                    let counted = match usage.filter(|_| view.adopted.is_none()) {
                        Some(usage) => {
                            usage
                                .count_initial_history(
                                    source.through,
                                    &view.history,
                                    &streamed,
                                    &view.prepared,
                                    model.as_ref(),
                                    cancel.clone(),
                                )
                                .await?
                        }
                        None => None,
                    };
                    match counted {
                        Some((counted, estimate)) => {
                            initial = Some(counted);
                            estimate
                        }
                        None => Self::local_estimate(&view.prepared, model.as_ref()),
                    }
                }
            };
            let mut automatic = estimate.clone();
            let basis = usage.is_none().then(|| {
                let request = &view.prepared;
                let metadata = request.metadata.as_ref();
                let key = AppendedKey {
                    provider_id: request.provider_id.clone(),
                    model_id: request.model_id.clone(),
                    capability_snapshot: request.capability_snapshot.clone(),
                    config: request.config.clone(),
                    startup: metadata.and_then(|m| m.startup.clone()),
                    web_search: metadata.and_then(|m| m.web_search).unwrap_or(false),
                    extensions: super::usage::counting_extensions(request)
                        .map(|(name, value)| (name.clone(), value.clone()))
                        .collect(),
                    system: request.system.clone(),
                    tools: request.tools.clone(),
                    compaction: prepared_compaction
                        .or_else(|| streamed.compaction.as_ref().map(|event| event.id.clone())),
                    limits: [
                        model.context_window(),
                        model.output_tokens(),
                        model.compaction_budget(),
                        model.threshold_tokens(),
                    ],
                    counter: model
                        .contribution_counter()
                        .map(|c| (c.algorithm().to_owned(), c.replays_provider_output())),
                };
                if let Some((previous, prompt)) = &appended.lock().unwrap().sample
                    && previous.key == key
                    && *prompt >= previous.local
                {
                    automatic = Estimate {
                        input: estimate.input + (prompt - previous.local),
                        source: BaselineSource::ProviderBaseline,
                        baseline: Some(*prompt),
                        delta: Some(estimate.input - previous.local),
                    };
                }
                Arc::new(AppendedBasis {
                    request_id: source.request_id.clone(),
                    key,
                    local: estimate.input,
                })
            });
            self.record_budget(source, boundary, &automatic, model.as_ref())?;
            let provider_budget = source.recovery.clone().or_else(|| {
                (estimate.input > input_budget(model.as_ref())).then(|| ProviderOutputBudgetFacts {
                    input_tokens: estimate.input,
                    context_window: model.context_window(),
                    requested_max_tokens: model.output_tokens(),
                    allowed_max_tokens: (model.context_window() - estimate.input).max(0.),
                    ratio: 1.,
                })
            });
            let recovery = provider_budget.is_some();
            let compact = recovery
                || (automatic.input >= model.threshold_tokens()
                    && match numeric_regrowth {
                        Some(regrown) => regrown,
                        None => self.regrown(&view, model.as_ref()).await?,
                    });
            if !compact {
                return Ok(PreparedRequest {
                    appended: basis,
                    request: view.prepared.clone(),
                    estimate,
                    model,
                    recovered: false,
                });
            }
            let step = CompactionStep {
                turn_id: Some(source.turn_id.clone()),
                request_id: Some(source.request_id.clone()),
                command: None,
                through: source.through,
                trigger: if recovery {
                    CompactionTrigger::ProviderOutputBudgetExhausted
                } else {
                    CompactionTrigger::Threshold
                },
                provider_budget,
            };
            let compacted = self
                .compact_step(
                    step,
                    &view,
                    model.clone(),
                    if recovery { &estimate } else { &automatic },
                    cancel.clone(),
                    cancelled,
                )
                .await?;
            check_cancel(&cancel)?;
            let EventKind::ContextCompaction(data) = &compacted.fact.kind else {
                unreachable!("a compaction step commits a compaction")
            };
            match (&data.outcome, compacted.request) {
                (_, Some(request)) => {
                    let (request, input) = match request {
                        Ok(value) => value,
                        Err(error) if recovery => {
                            return Err(recovery_failure(
                                &error.to_string(),
                                &view.prepared,
                                model.as_ref(),
                            ));
                        }
                        Err(error) => return Err(error),
                    };
                    if recovery && input > input_budget(model.as_ref()) {
                        return Err(recovery_overflow(
                            &data.outcome,
                            model.as_ref(),
                            &view,
                            &request,
                        ));
                    }
                    Ok(PreparedRequest {
                        appended: None,
                        request,
                        estimate: Estimate {
                            input,
                            source: BaselineSource::FullEstimate,
                            baseline: None,
                            delta: None,
                        },
                        model,
                        recovered: recovery,
                    })
                }
                (ContextCompactionResult::Cancelled { reason }, _) => {
                    Err(HostError::Cancelled(reason.clone()))
                }
                (ContextCompactionResult::Failed { error, .. }, _) if recovery => {
                    Err(recovery_failure(error, &view.prepared, model.as_ref()))
                }
                (ContextCompactionResult::Skipped { reason, .. }, _) if recovery => {
                    Err(recovery_failure(
                        &format!("Context recovery could not compact: {reason}"),
                        &view.prepared,
                        model.as_ref(),
                    ))
                }
                _ => Ok(PreparedRequest {
                    appended: basis,
                    request: view.prepared.clone(),
                    estimate,
                    model,
                    recovered: false,
                }),
            }
        }
        .await?;
        if view.adopted.is_none()
            && Arc::ptr_eq(&prepared.request, &view.prepared)
            && let Some(usage) = usage
            && let Some(initial) = initial
            && usage.initialize_counted(initial, cancel.clone()).await?
        {
            usage
                .reference(
                    source,
                    source.through,
                    &prepared.request,
                    prepared.model.as_ref(),
                    None,
                    cancel,
                )
                .await?;
        }
        Ok(prepared)
    }

    pub async fn compact_step(
        &self,
        step: CompactionStep,
        view: &View,
        model: Arc<dyn ContextModel>,
        estimate: &Estimate,
        cancel: CancellationToken,
        cancelled: &(dyn Fn() -> String + Sync),
    ) -> Result<Compacted, HostError> {
        let started = Instant::now();
        let turn_id = step.turn_id.as_deref();
        let order = self.cut_order(view, model.as_ref()).await?;
        let carried = turn_id.and_then(|turn| carried_pins(view, turn));
        let turn = turn_id.map(|turn| (turn, carried.as_ref()));
        let manual = step.trigger == CompactionTrigger::Manual;
        let budget = crate::context::summary_strategy::shaping_budget(
            step.trigger,
            step.provider_budget.as_ref(),
            model.as_ref(),
            &view.prepared,
        );
        let rule = Retention::new(view, model.as_ref(), turn, manual, &order);
        let replacement_size = self.strategy.replacement_size(model.as_ref(), budget);
        let mut cuts = legal_cuts(&order, &view.history);
        let limit = rule.limit(&view.history, &cuts, replacement_size, budget);
        if let Some(limit) = limit {
            for cut in &mut cuts[..=limit] {
                cut.within_limit = true;
            }
        }
        let limit_from = limit.map(|limit| cuts[limit].retain_from.clone());
        let name = self.strategy.name().to_owned();
        let start = self
            .timeline
            .append(
                EventKind::ContextCompactionStart(ContextCompactionStartData {
                    turn_id: step.turn_id.clone(),
                    request_id: step.request_id.clone(),
                    command: step.command,
                    through: step.through,
                    trigger: step.trigger,
                    strategy: name.clone(),
                })
                .into(),
            )
            .map_err(|e| HostError::failed(e.to_string()))?;
        let replan_chunk_tokens = Arc::default();
        let input = |history: Vec<HistoryEntry>,
                     checkpoint: Option<CompactionCheckpoint>,
                     retain_limit: Option<String>,
                     cuts: Vec<CompactionCut>,
                     prior: Option<StrategyDiagnostics>| CompactionInput {
            history,
            checkpoint,
            request: view.prepared.clone(),
            model: model.clone(),
            retain_limit,
            cuts,
            trigger: step.trigger,
            estimated_input_tokens: estimate.input,
            baseline_source: estimate.source,
            baseline_prompt_tokens: estimate.baseline,
            delta_tokens: estimate.delta,
            provider_budget: step.provider_budget.clone(),
            prior,
            replan_chunk_tokens: Arc::clone(&replan_chunk_tokens),
        };
        let first_input = input(
            view.history.clone(),
            view.checkpoint.clone(),
            limit_from.clone(),
            cuts.clone(),
            None,
        );
        let record = |retain_from: Option<String>,
                      retain_limit: Option<String>,
                      output: Option<f64>,
                      replaced: usize,
                      diagnostics: StrategyDiagnostics,
                      insufficient_space: Option<InsufficientSpace>| {
            Box::new(CompactionDiagnosticsRecord {
                reason: match step.trigger {
                    CompactionTrigger::Manual => CompactionReason::Manual,
                    _ => CompactionReason::Auto,
                },
                trigger: step.trigger,
                retain_from,
                retain_limit,
                estimated_input_tokens: estimate.input,
                estimated_output_tokens: output,
                entries_replaced: replaced as u64,
                model_call_count: diagnostics.model_call_count,
                duration_ms: started.elapsed().as_millis() as u64,
                model_usage: diagnostics.model_usage,
                insufficient_space,
                strategy: diagnostics.record,
            })
        };
        let completed =
            |composed: Composed, diagnostics: StrategyDiagnostics, retain_limit: Option<String>| {
                let mark = insufficient_space(
                    resident_parts(
                        view,
                        model.as_ref(),
                        &composed.baseline,
                        &composed.replacement,
                        composed.parts,
                    ),
                    composed.tokens,
                    BOUND_SHARE * budget,
                );
                ContextCompactionResult::Completed {
                    retain_from: composed.retain_from.clone(),
                    replacement: composed.replacement,
                    strategy: name.clone(),
                    diagnostics: record(
                        Some(composed.retain_from),
                        retain_limit,
                        Some(composed.tokens),
                        composed.kept,
                        diagnostics,
                        mark,
                    ),
                    context_baseline: composed.baseline.to_vec(),
                    replacement_parts: composed.parts,
                    pinned_inputs: composed.ids,
                    digest_entries: composed.digest,
                }
            };
        if step.trigger == CompactionTrigger::Threshold
            && first_input
                .cut()
                .is_some_and(|cut| !self.shrinks(view, model.as_ref(), turn, cut, budget))
        {
            let outcome = ContextCompactionResult::Skipped {
                reason: "nothing_to_compact".into(),
                diagnostics: record(
                    None,
                    limit_from.clone(),
                    None,
                    0,
                    StrategyDiagnostics {
                        model_call_count: 0,
                        model_usage: None,
                        record: CompactionStrategyRecord {
                            kind: name.clone(),
                            details: Default::default(),
                        },
                    },
                    None,
                ),
            };
            return self.commit(step, view, model, start, outcome).await;
        }
        let first = self
            .pass(
                &Pass {
                    view,
                    model: model.as_ref(),
                    turn,
                    recovery: step.provider_budget.is_some(),
                    budget,
                    history: &view.history,
                    offset: 0,
                    cuts: &cuts,
                },
                first_input,
                &cancel,
                cancelled,
            )
            .await;
        let outcome = match first {
            StepOutcome::Completed {
                composed,
                diagnostics,
            } => {
                let redo = (composed.tokens > BOUND_SHARE * budget)
                    .then(|| {
                        replanned(
                            view,
                            model.as_ref(),
                            turn,
                            manual,
                            &composed,
                            &order,
                            budget,
                        )
                    })
                    .flatten();
                match redo {
                    None => completed(composed, diagnostics, limit_from),
                    Some(redo) => {
                        let redo_limit = Some(redo.cuts[redo.limit].retain_from.clone());
                        let second = self
                            .pass(
                                &Pass {
                                    view,
                                    model: model.as_ref(),
                                    turn: turn_id.map(|turn| (turn, Some(&redo.carried))),
                                    recovery: step.provider_budget.is_some(),
                                    budget,
                                    history: &redo.history,
                                    offset: composed.kept,
                                    cuts: &redo.cuts,
                                },
                                input(
                                    redo.history.clone(),
                                    Some(CompactionCheckpoint {
                                        retain_from: composed.retain_from.clone(),
                                        replacement: composed.replacement.clone().into(),
                                        context_baseline: composed.baseline.clone(),
                                        replacement_parts: composed.parts,
                                    }),
                                    redo_limit.clone(),
                                    redo.cuts.clone(),
                                    Some(diagnostics.clone()),
                                ),
                                &cancel,
                                cancelled,
                            )
                            .await;
                        match second {
                            StepOutcome::Completed {
                                composed,
                                diagnostics: second,
                            } => completed(composed, diagnostics.sum(&second), redo_limit),
                            StepOutcome::Skipped { .. } => {
                                completed(composed, diagnostics, limit_from)
                            }
                            StepOutcome::Failed {
                                retain_from,
                                estimated_output_tokens,
                                error,
                                diagnostics: second,
                            } => {
                                let diagnostics = second
                                    .map_or(diagnostics.clone(), |second| diagnostics.sum(&second));
                                ContextCompactionResult::Failed {
                                    error,
                                    diagnostics: Some(record(
                                        retain_from,
                                        redo_limit,
                                        estimated_output_tokens,
                                        0,
                                        diagnostics,
                                        None,
                                    )),
                                }
                            }
                            StepOutcome::Cancelled { reason } => {
                                ContextCompactionResult::Cancelled { reason }
                            }
                        }
                    }
                }
            }
            StepOutcome::Skipped {
                reason,
                diagnostics,
            } => ContextCompactionResult::Skipped {
                reason,
                diagnostics: record(None, limit_from.clone(), None, 0, diagnostics, None),
            },
            StepOutcome::Failed {
                retain_from,
                estimated_output_tokens,
                error,
                diagnostics,
            } => ContextCompactionResult::Failed {
                error,
                diagnostics: diagnostics.map(|diagnostics| {
                    record(
                        retain_from,
                        limit_from.clone(),
                        estimated_output_tokens,
                        0,
                        diagnostics,
                        None,
                    )
                }),
            },
            StepOutcome::Cancelled { reason } => ContextCompactionResult::Cancelled { reason },
        };
        self.commit(step, view, model, start, outcome).await
    }

    fn shrinks(
        &self,
        view: &View,
        model: &dyn ContextModel,
        turn: Option<(&str, Option<&CarriedPins>)>,
        cut: &CompactionCut,
        budget: f64,
    ) -> bool {
        let count =
            |messages: Vec<Message>| model.count_tokens(&ModelRequest::new("", "", messages));
        let empty = count(Vec::new());
        let dropped = count(
            view.history[..cut.entry]
                .iter()
                .map(|entry| entry.message.as_ref().clone())
                .collect(),
        ) - empty;
        let pinned =
            count(pinned_inputs(view, None, turn, &cut.retain_from, model, budget).messages)
                - empty;
        let previous = view.checkpoint.as_ref().map_or(0., |checkpoint| {
            let len = checkpoint.replacement.len();
            let strategy = checkpoint
                .replacement_parts
                .map_or(len, |parts| parts.strategy as usize)
                .min(len);
            count(
                checkpoint.replacement[..strategy]
                    .iter()
                    .cloned()
                    .chain(
                        checkpoint
                            .context_baseline
                            .iter()
                            .map(|entry| (*entry.message).clone()),
                    )
                    .collect(),
            ) - empty
        });
        let replayed = count(
            view.history[cut.entry - 1]
                .baseline
                .iter()
                .map(|entry| (*entry.message).clone())
                .collect(),
        ) - empty;
        dropped - pinned + previous - replayed > self.strategy.replacement_size(model, budget)
    }

    async fn commit(
        &self,
        step: CompactionStep,
        view: &View,
        model: Arc<dyn ContextModel>,
        start: Arc<AgentEvent>,
        outcome: ContextCompactionResult,
    ) -> Result<Compacted, HostError> {
        let fact = self
            .timeline
            .append(
                EventKind::ContextCompaction(ContextCompactionData {
                    turn_id: step.turn_id,
                    request_id: step.request_id,
                    command: step.command,
                    start: Some(start.sequence),
                    through: step.through,
                    outcome,
                })
                .into(),
            )
            .map_err(|e| HostError::failed(e.to_string()))?;
        let EventKind::ContextCompaction(data) = &fact.kind else {
            unreachable!("before preserves event kind")
        };
        let ContextCompactionResult::Completed {
            retain_from,
            replacement,
            context_baseline,
            ..
        } = &data.outcome
        else {
            return Ok(Compacted {
                fact: fact.clone(),
                request: None,
            });
        };
        let request = match self.kept_entry(view, retain_from).await {
            Ok(kept) => {
                let (request, tokens) =
                    view.compacted(model.as_ref(), kept, replacement, context_baseline);
                view.check_compacted(model.as_ref(), tokens)
                    .map(|()| (request, tokens))
                    .map_err(HostError::failed)
            }
            Err(error) => Err(error),
        };
        if request.is_ok() {
            let saved = async {
                let snapshot = match view.context.full() {
                    Some(context) => {
                        self.history
                            .snapshot_at(&self.timeline, context, view.through, retain_from, &fact)
                            .await?
                    }
                    None => {
                        let checkpoint = self
                            .history
                            .stream_checkpoint(&self.timeline, view.through, retain_from, 256)
                            .await
                            .map_err(|error| error.to_string())?;
                        self.history.snapshot_from_checkpoint(&checkpoint, &fact)?
                    }
                };
                self.timeline
                    .save_snapshot(snapshot)
                    .await
                    .map_err(|error| error.to_string())
            }
            .await;
            if saved.is_err() {
                tracing::warn!("projection snapshot unavailable; using fact replay");
            }
        }
        Ok(Compacted {
            fact: fact.clone(),
            request: Some(request),
        })
    }

    async fn pass(
        &self,
        pass: &Pass<'_>,
        input: CompactionInput,
        cancel: &CancellationToken,
        cancelled: &(dyn Fn() -> String + Sync),
    ) -> StepOutcome {
        match self.strategy.compact(input, cancel.clone()).await {
            Ok(StrategyOutcome::Completed {
                retain_from,
                replacement,
                diagnostics,
            }) => {
                let turn_id = pass.turn.map_or("", |(turn_id, _)| turn_id);
                let window = match self.cut_window(pass.view, turn_id, &retain_from).await {
                    Ok(window) => window,
                    Err(error) => {
                        return StepOutcome::Failed {
                            retain_from: Some(retain_from),
                            estimated_output_tokens: None,
                            error: error.to_string(),
                            diagnostics: Some(diagnostics),
                        };
                    }
                };
                match pass.compose(&window, retain_from.clone(), replacement) {
                    Ok(composed) => match pass.view.check_compacted(pass.model, composed.tokens) {
                        Ok(()) => StepOutcome::Completed {
                            composed,
                            diagnostics,
                        },
                        Err(error) => StepOutcome::Failed {
                            retain_from: Some(retain_from),
                            estimated_output_tokens: Some(composed.tokens),
                            error: error.into(),
                            diagnostics: Some(diagnostics),
                        },
                    },
                    Err(error) => StepOutcome::Failed {
                        retain_from: Some(retain_from),
                        estimated_output_tokens: None,
                        error: error.into(),
                        diagnostics: Some(diagnostics),
                    },
                }
            }
            Ok(StrategyOutcome::Skipped {
                reason,
                diagnostics,
            }) => StepOutcome::Skipped {
                reason,
                diagnostics,
            },
            Ok(StrategyOutcome::Failed { error, diagnostics }) => StepOutcome::Failed {
                retain_from: None,
                estimated_output_tokens: None,
                error,
                diagnostics: Some(diagnostics),
            },
            Err(_) if cancel.is_cancelled() => StepOutcome::Cancelled {
                reason: cancelled(),
            },
            Err(error) => StepOutcome::Failed {
                retain_from: None,
                estimated_output_tokens: None,
                error: error.to_string(),
                diagnostics: None,
            },
        }
    }

    pub fn validate_input_budget(input: f64, model: &dyn ContextModel) -> Result<(), HostError> {
        if input <= input_budget(model) {
            return Ok(());
        }
        Err(HostError::Failed {
            kind: crate::host::HostErrorKind::Other,
            message: "Model input exhausts its context window.".into(),
            budget: Some(ProviderOutputBudgetFacts {
                input_tokens: input,
                context_window: model.context_window(),
                requested_max_tokens: model.output_tokens(),
                allowed_max_tokens: (model.context_window() - input).max(0.),
                ratio: 1.,
            }),
            model: None,
            presentation: None,
        })
    }

    pub fn local_estimate(request: &ModelRequest, model: &dyn ContextModel) -> Estimate {
        Estimate {
            input: model.count_tokens(request),
            source: BaselineSource::FullEstimate,
            baseline: None,
            delta: None,
        }
    }
}

impl View {
    fn compacted(
        &self,
        model: &dyn ContextModel,
        kept: usize,
        replacement: &[Message],
        baseline: &[ContextBaselineEntry],
    ) -> (Arc<ModelRequest>, f64) {
        let request = project(
            &self.request,
            self.prefix_len,
            replacement,
            baseline,
            &self.history[kept..],
        );
        let tokens = model.count_tokens(&request);
        (request, tokens)
    }

    fn check_compacted(&self, model: &dyn ContextModel, tokens: f64) -> Result<(), &'static str> {
        if tokens < model.count_tokens(&self.prepared) {
            if tokens < model.context_window() {
                Ok(())
            } else {
                Err("Compacted context does not fit the model window.")
            }
        } else {
            Err("Compacted context does not reduce input.")
        }
    }
}

fn project(
    request: &Arc<ModelRequest>,
    prefix_len: usize,
    replacement: &[Message],
    baseline: &[ContextBaselineEntry],
    kept: &[HistoryEntry],
) -> Arc<ModelRequest> {
    let mut result = (**request).clone();
    if let Some(metadata) = &mut result.metadata {
        let kept_from = prefix_len - kept.len();
        let operator = request.operator_message().and_then(|index| {
            if index >= kept_from {
                Some(replacement.len() + baseline.len() + (index - kept_from))
            } else {
                let source = request.messages.get(index)?;
                replacement.iter().rposition(|pin| pin == source.as_ref())
            }
        });
        metadata.turn_input = Some(TurnInput::from(operator));
    }
    result.messages = replacement
        .iter()
        .cloned()
        .map(Arc::new)
        .chain(baseline.iter().map(|entry| entry.message.clone()))
        .chain(kept.iter().map(|entry| entry.message.clone()))
        .chain(request.messages[prefix_len..].iter().cloned())
        .collect();
    Arc::new(result)
}

#[derive(Clone)]
struct Pin {
    id: Option<String>,
    messages: Vec<Message>,
}

#[derive(Default)]
struct Pinned {
    messages: Vec<Message>,
    ids: Option<Vec<String>>,
}

struct CarriedPins {
    pins: Vec<Pin>,
    from: String,
}

impl CarriedPins {
    fn new(
        retain_from: &str,
        replacement: &[Message],
        parts: Option<&ReplacementParts>,
        ids: Option<&[String]>,
    ) -> Self {
        let pinned = parts.map_or(&[][..], |parts| {
            let from = ((parts.strategy + parts.digest) as usize).min(replacement.len());
            &replacement[from..]
        });
        let ids = ids.filter(|ids| ids.len() == pinned.len());
        let pins = group_pins(pinned, ids);
        Self {
            pins,
            from: retain_from.to_owned(),
        }
    }
}

fn group_pins(messages: &[Message], ids: Option<&[String]>) -> Vec<Pin> {
    let mut pins: Vec<Pin> = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let id = ids.map(|ids| ids[index].clone());
        match pins.last_mut() {
            Some(last) if id.is_some() && last.id == id => last.messages.push(message.clone()),
            _ => pins.push(Pin {
                id,
                messages: vec![message.clone()],
            }),
        }
    }
    pins
}

fn digest_entries(
    view: &View,
    window: &CutWindow,
    model: &dyn ContextModel,
    budget: f64,
) -> Option<DigestEntries> {
    let previous = view
        .reused_compaction
        .as_ref()
        .or_else(|| view.context.compaction());
    {
        let (mut entries, mut dropped) = match previous {
            Some(data) => {
                let ContextCompactionResult::Completed { digest_entries, .. } = &data.outcome
                else {
                    unreachable!("matched a completed compaction")
                };
                (
                    digest_entries
                        .as_ref()
                        .map(|digest| digest.entries.clone())
                        .unwrap_or_default(),
                    digest_entries.as_ref().is_some_and(|digest| digest.dropped),
                )
            }
            None => (Vec::new(), false),
        };
        let rank = |branch: &str| view.context.branches.iter().position(|name| name == branch);
        let cut = window
            .cut_position
            .as_ref()
            .map(|cut| (rank(&cut.branch_id), cut.sequence));
        for (position, event) in &window.tool_results {
            let after_cut =
                cut.is_none_or(|cut| (rank(&position.branch_id), position.sequence) >= cut);
            if after_cut {
                continue;
            }
            let EventKind::ToolResult(data) = &event.kind else {
                continue;
            };
            for result in &data.results {
                for effect in result.result.effects.iter().flatten() {
                    let entry = effect.shortened();
                    let key = digest_key(&entry);
                    if let Some(index) = entries
                        .iter()
                        .position(|existing| digest_key(existing) == key)
                    {
                        entries.remove(index);
                    }
                    entries.push(entry);
                }
            }
        }
        let empty = model.count_tokens(&ModelRequest::new("", "", Vec::new()));
        let count = |entries: &[ToolEffect], dropped: bool| {
            model.count_tokens(&ModelRequest::new(
                "",
                "",
                vec![digest_message(entries, dropped)],
            )) - empty
        };
        let limit = DIGEST_SHARE * budget;
        if (dropped || !entries.is_empty()) && count(&entries, dropped) > limit {
            dropped = true;
            let fits = |kept: usize| count(&entries[kept..], true) <= limit;
            let (mut low, mut high) = (0, entries.len());
            if fits(high) {
                while high - low > 1 {
                    let middle = low + (high - low) / 2;
                    if fits(middle) {
                        high = middle;
                    } else {
                        low = middle;
                    }
                }
            }
            entries = entries.split_off(high);
        }
        (dropped || !entries.is_empty()).then_some(DigestEntries { entries, dropped })
    }
}

fn digest_key(effect: &ToolEffect) -> (u8, &str) {
    match effect {
        ToolEffect::FileWritten { path } => (0, path),
        ToolEffect::CommandRun { command, .. } => (1, command),
    }
}

fn carried_pins(view: &View, turn_id: &str) -> Option<CarriedPins> {
    let data = view
        .reused_compaction
        .as_ref()
        .or_else(|| view.context.compaction())
        .filter(|data| data.turn_id.as_deref() == Some(turn_id))?;
    let ContextCompactionResult::Completed {
        retain_from,
        replacement,
        replacement_parts,
        pinned_inputs,
        ..
    } = &data.outcome
    else {
        unreachable!("matched a completed compaction")
    };
    Some(CarriedPins::new(
        retain_from,
        replacement,
        replacement_parts.as_ref(),
        pinned_inputs.as_deref(),
    ))
}

fn pinned_inputs(
    view: &View,
    window: Option<&CutWindow>,
    turn: Option<(&str, Option<&CarriedPins>)>,
    retain_from: &str,
    model: &dyn ContextModel,
    budget: f64,
) -> Pinned {
    let Some((turn_id, carried)) = turn else {
        return Pinned::default();
    };
    let Some(window) = window else {
        return Pinned::default();
    };
    let events = &window.events;
    let Some(cut) = events.iter().position(|event| event.id == retain_from) else {
        return Pinned::default();
    };
    let start = events[..cut].iter().rposition(
        |event| matches!(&event.kind, EventKind::TurnStart(data) if data.turn_id == turn_id),
    );
    let carried_from =
        carried.and_then(|carried| events.iter().position(|event| event.id == carried.from));
    let from = match (carried_from, start) {
        (Some(carried), Some(start)) => carried.max(start + 1),
        (Some(carried), None) => carried,
        (None, Some(start)) => start + 1,
        (None, None) => return Pinned::default(),
    };
    let messages: HashMap<&str, &InputMessageData> = events[..cut]
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::InputMessage(data) => Some((event.id.as_str(), data)),
            _ => None,
        })
        .collect();
    let checkpointed = view
        .context
        .full()
        .and_then(|context| context.checkpoint.as_ref())
        .map(|checkpoint| checkpoint.state.inputs.as_slice())
        .unwrap_or_default();
    let carried_ids: std::collections::HashSet<&str> = carried
        .into_iter()
        .flat_map(|carried| carried.pins.iter().filter_map(|pin| pin.id.as_deref()))
        .collect();
    let mut pins = carried
        .map(|carried| carried.pins.clone())
        .unwrap_or_default();
    for event in &events[from.min(cut)..cut] {
        let EventKind::InputConsumed(data) = &event.kind else {
            continue;
        };
        if carried_ids.contains(data.input_id.as_str()) {
            continue;
        }
        let input = messages.get(data.input_id.as_str()).copied().or_else(|| {
            checkpointed
                .iter()
                .find(|(id, _)| id == &data.input_id)
                .map(|(_, input)| input)
        });
        let Some(input) = input else {
            continue;
        };
        let mut rendered = Vec::new();
        for block in &input.blocks {
            if let InputBlock::Raw {
                text, key: None, ..
            } = block
            {
                rendered.push(Message::text(Role::User, text));
            }
        }
        if let Some(user) = &input.user {
            rendered.push(user_message(user));
        }
        if !rendered.is_empty() {
            pins.push(Pin {
                id: Some(data.input_id.clone()),
                messages: rendered,
            });
        }
    }
    if pins.is_empty() {
        return Pinned::default();
    }
    let count = |messages: &[Message]| {
        model.count_tokens(&ModelRequest::new("", "", messages.to_vec()))
            - model.count_tokens(&ModelRequest::new("", "", Vec::new()))
    };
    let limit = PINNED_SHARE * budget;
    let total: f64 = pins.iter().map(|pin| count(&pin.messages)).sum();
    let share = if total <= limit {
        limit
    } else {
        limit / pins.len() as f64
    };
    let mut messages = Vec::new();
    let mut ids = Vec::new();
    for pin in pins {
        if count(&pin.messages) <= share {
            ids.extend(std::iter::repeat_n(pin.id.clone(), pin.messages.len()));
            messages.extend(pin.messages);
        } else {
            let text = pin_text(&pin.messages);
            messages.push(truncate_pin(pin.id.as_deref(), &text, share, model));
            ids.push(pin.id);
        }
    }
    Pinned {
        messages,
        ids: ids.into_iter().collect(),
    }
}

fn pin_text(messages: &[Message]) -> String {
    let text = messages
        .iter()
        .map(|message| match &message.content {
            MessageContent::Text(text) => text.clone(),
            MessageContent::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::Text { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        })
        .collect::<Vec<_>>()
        .join("\n");
    match text.rfind("\n[input ") {
        Some(index) if text[index + 1..].ends_with(']') && !text[index + 1..].contains('\n') => {
            text[..index].to_owned()
        }
        _ => text,
    }
}

fn truncate_pin(id: Option<&str>, text: &str, share: f64, model: &dyn ContextModel) -> Message {
    let build = |keep: usize| {
        let body = truncate_middle(text, keep);
        Message::text(
            Role::User,
            match id {
                Some(id) => format!("{body}\n[input {id}]"),
                None => body,
            },
        )
    };
    let count = |message: &Message| {
        model.count_tokens(&ModelRequest::new("", "", vec![message.clone()]))
            - model.count_tokens(&ModelRequest::new("", "", Vec::new()))
    };
    if count(&build(0)) > share {
        return match id {
            Some(id) => Message::text(Role::User, format!("[input {id}]")),
            None => build(0),
        };
    }
    let (mut low, mut high) = (0, text.len());
    while low < high {
        let middle = (low + high).div_ceil(2);
        if count(&build(middle)) <= share {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    build(low)
}

fn regrown(view: &View, start: Option<(&TimelinePosition, u64)>, model: &dyn ContextModel) -> bool {
    let Some((at, through)) = start else {
        return true;
    };
    let rank = |branch: &str| view.context.branches.iter().position(|name| name == branch);
    let boundary = rank(&at.branch_id);
    let count = |messages: Vec<Message>| model.count_tokens(&ModelRequest::new("", "", messages));
    let empty = count(Vec::new());
    let new: f64 = view
        .history
        .iter()
        .filter(|entry| match rank(&entry.position.branch_id) {
            Some(index) => match boundary {
                Some(boundary) => {
                    index > boundary || (index == boundary && entry.position.sequence > through)
                }
                None => true,
            },
            None => true,
        })
        .map(|entry| count(vec![entry.message.as_ref().clone()]) - empty)
        .sum();
    new >= regrowth_gate(model)
}

fn input_budget(model: &dyn ContextModel) -> f64 {
    (model.context_window() - model.output_tokens()).max(0.)
}

fn regrowth_gate(model: &dyn ContextModel) -> f64 {
    RETAINED_SHARE * model.compaction_budget()
}

fn tail_tokens(history: &[HistoryEntry], empty: f64, model: &dyn ContextModel) -> Vec<f64> {
    let mut tail = vec![0.; history.len() + 1];
    for (index, entry) in history.iter().enumerate().rev() {
        let message = ModelRequest::new("", "", vec![entry.message.as_ref().clone()]);
        tail[index] = tail[index + 1] + model.count_tokens(&message) - empty;
    }
    tail
}

fn cut_window<'a>(
    history: &'a [HistoryEntry],
    model: &dyn ContextModel,
) -> Option<&'a HistoryEntry> {
    let empty = model.count_tokens(&ModelRequest::new("", "", Vec::new()));
    let tail = tail_tokens(history, empty, model);
    let budget = RETAINED_SHARE * input_budget(model);
    let last = tail[..history.len()]
        .iter()
        .rposition(|tokens| *tokens > budget)?;
    history.get(last)
}

struct Retention<'a> {
    view: &'a View,
    model: &'a dyn ContextModel,
    turn: Option<(&'a str, Option<&'a CarriedPins>)>,
    manual: bool,
    order: &'a CutOrder,
    empty: f64,
    frame: f64,
}

impl<'a> Retention<'a> {
    fn new(
        view: &'a View,
        model: &'a dyn ContextModel,
        turn: Option<(&'a str, Option<&'a CarriedPins>)>,
        manual: bool,
        order: &'a CutOrder,
    ) -> Self {
        let empty = model.count_tokens(&ModelRequest::new("", "", Vec::new()));
        let mut frame = (*view.request).clone();
        frame.messages = view
            .request
            .messages
            .get(view.prefix_len..)
            .unwrap_or_default()
            .to_vec();
        Self {
            view,
            model,
            turn,
            manual,
            order,
            empty,
            frame: model.count_tokens(&frame),
        }
    }

    fn resident(
        &self,
        history: &[HistoryEntry],
        cut: &CompactionCut,
        replacement_size: f64,
        budget: f64,
    ) -> f64 {
        let count = |messages: Vec<Message>| {
            self.model
                .count_tokens(&ModelRequest::new("", "", messages))
        };
        let baseline = count(
            history[cut.entry - 1]
                .baseline
                .iter()
                .map(|entry| entry.message.as_ref().clone())
                .collect(),
        ) - self.empty;
        let pins = count(
            pinned_inputs(
                self.view,
                None,
                self.turn,
                &cut.retain_from,
                self.model,
                budget,
            )
            .messages,
        ) - self.empty;
        self.frame + baseline + pins + DIGEST_SHARE * budget + replacement_size
    }

    fn tokens(&self, messages: &[Message]) -> f64 {
        self.model
            .count_tokens(&ModelRequest::new("", "", messages.to_vec()))
            - self.empty
    }

    fn limit(
        &self,
        history: &[HistoryEntry],
        cuts: &[CompactionCut],
        replacement_size: f64,
        budget: f64,
    ) -> Option<usize> {
        let tail = tail_tokens(history, self.empty, self.model);
        let fits = cuts.iter().position(|cut| {
            let resident_tokens = self.resident(history, cut, replacement_size, budget);
            tail[cut.entry] <= (RETAINED_SHARE * budget).min(BOUND_SHARE * budget - resident_tokens)
        });
        let latest_turn = self
            .manual
            .then(|| {
                let start = self.order.events.iter().rfind(|event| event.turn_start)?;
                cuts.iter().position(|cut| cut.retain_from == start.id)
            })
            .flatten();
        fits.max(latest_turn)
    }
}

struct Replan {
    history: Vec<HistoryEntry>,
    cuts: Vec<CompactionCut>,
    limit: usize,
    carried: CarriedPins,
}

fn replanned(
    view: &View,
    model: &dyn ContextModel,
    turn: Option<(&str, Option<&CarriedPins>)>,
    manual: bool,
    first: &Composed,
    order: &CutOrder,
    budget: f64,
) -> Option<Replan> {
    let carried = CarriedPins::new(
        &first.retain_from,
        &first.replacement,
        first.parts.as_ref(),
        first.ids.as_deref(),
    );
    let rule = Retention::new(
        view,
        model,
        turn.map(|(turn, _)| (turn, Some(&carried))),
        manual,
        order,
    );
    let history = &view.history[first.kept..];
    let mut cuts = legal_cuts(order, history);
    let strategy = first
        .parts
        .map_or(first.replacement.len(), |parts| parts.strategy as usize)
        .min(first.replacement.len());
    let limit = rule.limit(
        history,
        &cuts,
        rule.tokens(&first.replacement[..strategy]),
        budget,
    )?;
    if cuts[limit].entry == 0 {
        return None;
    }
    for cut in &mut cuts[..=limit] {
        cut.within_limit = true;
    }
    Some(Replan {
        history: history.to_vec(),
        cuts,
        limit,
        carried,
    })
}

fn resident_parts(
    view: &View,
    model: &dyn ContextModel,
    baseline: &[ContextBaselineEntry],
    replacement: &[Message],
    parts: Option<ReplacementParts>,
) -> Vec<(InsufficientSpacePartName, f64)> {
    let count = |messages: Vec<Message>| model.count_tokens(&ModelRequest::new("", "", messages));
    let base = count(Vec::new());
    let only = |system: Option<Arc<SystemPrompt>>, tools: Option<Arc<Vec<ToolDefinition>>>| {
        let mut request = ModelRequest::new("", "", Vec::new());
        request.system = system;
        request.tools = tools;
        model.count_tokens(&request) - base
    };
    let (strategy, digest) = parts.map_or((replacement.len(), 0), |parts| {
        (
            (parts.strategy as usize).min(replacement.len()),
            parts.digest as usize,
        )
    });
    let after_digest = (strategy + digest).min(replacement.len());
    vec![
        (
            InsufficientSpacePartName::SystemPrompt,
            only(view.request.system.clone(), None),
        ),
        (
            InsufficientSpacePartName::Tools,
            only(None, view.request.tools.clone()),
        ),
        (
            InsufficientSpacePartName::AppendedMessages,
            count(
                view.request.messages[view.prefix_len..]
                    .iter()
                    .map(|message| (**message).clone())
                    .collect(),
            ) - base,
        ),
        (
            InsufficientSpacePartName::KeyedBaseline,
            count(
                baseline
                    .iter()
                    .map(|entry| entry.message.as_ref().clone())
                    .collect(),
            ) - base,
        ),
        (
            InsufficientSpacePartName::Summary,
            count(replacement[..strategy].to_vec()) - base,
        ),
        (
            InsufficientSpacePartName::Digest,
            count(replacement[strategy..after_digest].to_vec()) - base,
        ),
        (
            InsufficientSpacePartName::PinnedInputs,
            count(replacement[after_digest..].to_vec()) - base,
        ),
    ]
}

fn insufficient_space(
    parts: Vec<(InsufficientSpacePartName, f64)>,
    total: f64,
    bound: f64,
) -> Option<InsufficientSpace> {
    let mut excess: f64 = total - bound;
    if excess <= 0. {
        return None;
    }
    let mut sorted = parts;
    sorted.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut marked = Vec::new();
    for (part, tokens) in sorted {
        if excess <= 0. {
            break;
        }
        marked.push(InsufficientSpacePart { part, tokens });
        excess -= tokens;
    }
    Some(InsufficientSpace { parts: marked })
}

fn recovery_overflow(
    outcome: &ContextCompactionResult,
    model: &dyn ContextModel,
    view: &View,
    request: &ModelRequest,
) -> HostError {
    let message = match outcome {
        ContextCompactionResult::Completed {
            replacement,
            context_baseline,
            replacement_parts,
            ..
        } => {
            let parts = resident_parts(
                view,
                model,
                context_baseline,
                replacement,
                *replacement_parts,
            );
            let resident: f64 = parts.iter().map(|(_, tokens)| tokens).sum();
            match insufficient_space(parts, resident, input_budget(model)) {
                Some(mark) => format!(
                    "Context recovery could not fit the request; too large: {}",
                    mark.parts
                        .iter()
                        .map(|part| format!("{} {:.0} tokens", part.part.name(), part.tokens))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                None => "Context recovery could not fit the request; the entries the last \
                         event placed cannot be cut."
                    .into(),
            }
        }
        _ => "Context recovery could not fit the request.".into(),
    };
    recovery_failure(&message, request, model)
}

fn recovery_failure(message: &str, request: &ModelRequest, model: &dyn ContextModel) -> HostError {
    let mut reason = "Context recovery failed.".to_owned();
    let mut message = message.to_owned();
    if let Some(parts) = estimated_parts(request, model) {
        for text in [&mut reason, &mut message] {
            text.push(' ');
            text.push_str(&parts);
        }
    }
    HostError::Failed {
        message,
        budget: None,
        kind: HostErrorKind::Other,
        model: Some(Box::new(ModelFailureFacts {
            kind: ModelFailureKind::ContextTooLong,
            attempts: 0,
            ..ModelFailureFacts::unknown(Some(reason))
        })),
        presentation: None,
    }
}

pub(crate) fn estimated_parts(request: &ModelRequest, model: &dyn ContextModel) -> Option<String> {
    let count = |messages: Vec<Message>| model.count_tokens(&ModelRequest::new("", "", messages));
    let empty = count(Vec::new());
    let only = |system: Option<Arc<SystemPrompt>>, tools: Option<Arc<Vec<ToolDefinition>>>| {
        let mut probe = ModelRequest::new("", "", Vec::new());
        probe.system = system;
        probe.tools = tools;
        model.count_tokens(&probe) - empty
    };
    let mut parts = [
        (
            "messages",
            count(
                request
                    .messages
                    .iter()
                    .map(|message| (**message).clone())
                    .collect(),
            ) - empty,
        ),
        ("tools", only(None, request.tools.clone())),
        ("systemPrompt", only(request.system.clone(), None)),
    ]
    .into_iter()
    .filter(|(_, tokens)| *tokens > 0.)
    .collect::<Vec<_>>();
    parts.sort_by(|a, b| b.1.total_cmp(&a.1));
    (!parts.is_empty()).then(|| {
        format!(
            "Largest estimated parts: {}",
            parts
                .iter()
                .map(|(name, tokens)| format!("{name} {tokens:.0} tokens"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

fn legal_cuts(order: &CutOrder, history: &[HistoryEntry]) -> Vec<CompactionCut> {
    let rank = |branch: &str| order.branches.iter().position(|name| name == branch);
    let position = |branch: &str, sequence: u64| (rank(branch).unwrap_or(usize::MAX), sequence);
    let mut candidates: Vec<((usize, u64), String)> = order
        .events
        .iter()
        .filter(|event| event.turn_start || event.boundary)
        .map(|event| {
            (
                position(&event.position.branch_id, event.position.sequence),
                event.id.clone(),
            )
        })
        .chain(history.iter().map(|entry| {
            (
                position(&entry.position.branch_id, entry.position.sequence),
                entry.event_id.clone(),
            )
        }))
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    candidates.dedup_by(|a, b| a.1 == b.1);
    let mut cuts = Vec::new();
    for (at, id) in candidates {
        let kept = history
            .iter()
            .filter(|entry| position(&entry.position.branch_id, entry.position.sequence) < at)
            .count();
        if kept == 0 || !separates_nothing(history, kept) {
            continue;
        }
        cuts.push(CompactionCut {
            retain_from: id,
            entry: kept,
            within_limit: false,
        });
    }
    cuts
}

fn separates_nothing(history: &[HistoryEntry], kept: usize) -> bool {
    let replaced: std::collections::HashSet<_> = history[..kept]
        .iter()
        .flat_map(|entry| match &entry.message.content {
            MessageContent::Parts(parts) => parts.iter(),
            MessageContent::Text(_) => [].iter(),
        })
        .filter_map(|part| match part {
            MessagePart::ToolUse { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    !history[kept..]
        .iter()
        .any(|entry| match &entry.message.content {
            MessageContent::Parts(parts) => parts.iter().any(|part| {
                matches!(part, MessagePart::ToolResult { tool_use_id, .. }
                if replaced.contains(tool_use_id.as_str()))
            }),
            MessageContent::Text(_) => false,
        })
        && !history.get(kept).is_some_and(|entry| entry.tool_context)
}

pub(crate) fn check_cancel(cancel: &CancellationToken) -> Result<(), HostError> {
    if cancel.is_cancelled() {
        Err(HostError::Cancelled("Operation cancelled".into()))
    } else {
        Ok(())
    }
}
