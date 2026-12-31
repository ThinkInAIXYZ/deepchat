use crate::{
    context::preparation::ToolSetAdoption,
    host::{ModelSettings, ToolExecutionContext},
    host_config::{HostAdoption, Mount, SettledInstructions},
    prompt::{Prompt, ToolAdoptOutcome},
    tool_registry::{
        AdoptionId, ClaimCalls, ReleaseClaims, ToolCallPublication, ToolRegistry, ToolSourcesView,
        project,
    },
};
use dim_agent_runtime::{
    AgentError, BRANCH_GROUP, BranchLifecycle, BranchOpening, Dispatcher, Names, QueryFilter,
    QueryOperand, QueryOutput, QueryPage, QueryPick, QuerySelect, QuerySpec, QueryValue, Timeline,
    TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::*;
use futures_util::FutureExt;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Error};
use std::{
    collections::{HashMap, HashSet},
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

struct Snapshot {
    adoption: AdoptionId,
    definitions: HashMap<String, ToolDefinition>,
    visible: HashSet<String>,
    delegated: HashSet<String>,
    legacy: HashMap<String, crate::tool_registry::mcp_names::LegacyAlias>,
    claimed_calls: Vec<String>,
}

#[derive(Default)]
struct State {
    mount: Arc<Mount>,
    pins: Vec<(u64, AdoptionId)>,
    adopted: Option<ToolSetAdoption>,
    declares_tools: bool,
    instructions: Option<SettledInstructions>,
    snapshots: HashMap<String, Snapshot>,
}

#[derive(Debug)]
pub enum AdmitError {
    Unbound(String),
    Unoffered(String),
}

struct PinGuard<'a> {
    registry: &'a ToolRegistry,
    id: Option<AdoptionId>,
}

impl PinGuard<'_> {
    fn keep(mut self) -> AdoptionId {
        self.id.take().expect("pin is held")
    }
}

impl Drop for PinGuard<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.registry.release(id);
        }
    }
}

pub struct ToolBinding {
    registry: Arc<ToolRegistry>,
    ctx: Ctx,
    branch_id: String,
    #[cfg(feature = "testing")]
    session_id: String,
    origins: Arc<crate::tool_registry::mcp_names::LegacyOrigins>,
    state: Mutex<State>,
    adoption: tokio::sync::Mutex<()>,
    changed: tokio::sync::Notify,
}

const MIN_SUGGESTION_SEGMENT: usize = 3;
const MAX_SUGGESTIONS: usize = 3;

fn unknown_tool(name: &str, candidates: &HashSet<String>) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for boundary in ["__", "_"] {
        let Some(index) = name.rfind(boundary) else {
            continue;
        };
        let segment = &name[index + boundary.len()..];
        if segment.len() >= MIN_SUGGESTION_SEGMENT && !segments.contains(&segment) {
            segments.push(segment);
        }
    }
    segments.sort_by_key(|segment| std::cmp::Reverse(segment.len()));
    let mut matches: Vec<&str> = Vec::new();
    for segment in segments {
        let mut hits: Vec<&str> = candidates
            .iter()
            .map(String::as_str)
            .filter(|candidate| {
                *candidate != name
                    && !matches.contains(candidate)
                    && (*candidate == segment || candidate.ends_with(&format!("_{segment}")))
            })
            .collect();
        hits.sort_unstable();
        matches.extend(hits);
    }
    if let Some((prefix, _)) = name.rsplit_once('_') {
        let mut hits: Vec<&str> = candidates
            .iter()
            .map(String::as_str)
            .filter(|candidate| {
                *candidate != name
                    && !matches.contains(candidate)
                    && candidate
                        .rsplit_once('_')
                        .is_some_and(|(head, _)| !head.is_empty() && head == prefix)
            })
            .collect();
        hits.sort_unstable();
        matches.extend(hits);
    }
    match matches.len() {
        0 if !candidates.is_empty() => {
            let mut available: Vec<_> = candidates.iter().map(String::as_str).collect();
            available.sort_unstable();
            available.truncate(MAX_SUGGESTIONS);
            format!(
                "Unknown tool: {name}. Available tools: {}",
                available.join(", ")
            )
        }
        0 => format!("Unknown tool: {name}"),
        1 => format!("Unknown tool: {name}. Did you mean {}?", matches[0]),
        _ => format!(
            "Unknown tool: {name}. Closest available: {}",
            matches[..matches.len().min(MAX_SUGGESTIONS)].join(", ")
        ),
    }
}

impl ToolBinding {
    pub fn start_turn<T>(
        &self,
        prompt: &Prompt,
        turn_id: &str,
        write: impl FnOnce() -> dim_agent_runtime::Result<T>,
    ) -> dim_agent_runtime::Result<(T, Option<HostAdoption>)> {
        let settled = self.state.lock().unwrap().instructions;
        let result = crate::host_config::at_turn_start(
            &self.registry,
            self.branch_id == dim_agent_types::ROOT_BRANCH_ID,
            &self.mount(),
            || crate::prompt::snapshot(prompt),
            || crate::prompt::instruction_read_owed(prompt),
            settled,
            |pin| crate::prompt::pin_turn(prompt, turn_id.to_owned(), pin),
            write,
        );
        if result.is_err() {
            crate::prompt::clear_turn_pin(prompt, turn_id);
        }
        result
    }

    fn mount(&self) -> Arc<Mount> {
        self.state.lock().unwrap().mount.clone()
    }

    fn current(&self, mount: &Mount) -> dim_agent_runtime::Result<(ToolSetAdoption, PinGuard<'_>)> {
        let (declared, adoption) =
            mount
                .pin(&self.registry, &self.ctx)
                .map_err(|error| match error {
                    crate::tool_registry::ToolError::Closed { message } => {
                        AgentError::Closed(message)
                    }
                    other => AgentError::InvalidInput(other.to_string()),
                })?;
        Ok((
            ToolSetAdoption {
                tools: declared.tools,
                tool_sources: declared.sources,
            },
            PinGuard {
                registry: &self.registry,
                id: Some(adoption.adoption),
            },
        ))
    }

    pub fn effective_mode(&self) -> ToolMode {
        self.mount().effective_mode(&self.registry)
    }

    pub fn bind(
        &self,
        request_id: &str,
        through: u64,
        tools: &[ToolDefinition],
        tool_sources: &[ToolSourceVersion],
        mode: ToolMode,
    ) -> Result<Vec<ToolDefinition>, String> {
        let mode = match mode.entry_tool() {
            Some(entry) if tools.iter().any(|tool| tool.name == entry) => mode,
            _ => ToolMode::Normal,
        };
        let (visible, delegated) = project(mode, tools);
        self.bind_snapshot(request_id, &visible, &delegated, tool_sources)?;
        let evicted = {
            let mut state = self.state.lock().unwrap();
            let mut evicted = Vec::new();
            if let Some(newest) = state
                .pins
                .iter()
                .map(|(sequence, _)| *sequence)
                .filter(|sequence| *sequence <= through)
                .max()
            {
                let mut kept = Vec::with_capacity(state.pins.len());
                for (sequence, id) in std::mem::take(&mut state.pins) {
                    if sequence >= newest {
                        kept.push((sequence, id));
                    } else {
                        evicted.push(id);
                    }
                }
                state.pins = kept;
            }
            evicted
        };
        for id in evicted {
            self.registry.release(id);
        }
        Ok(visible)
    }

    pub fn bind_current(
        &self,
        request_id: &str,
        mode: ToolMode,
        declared: Option<&[ToolDefinition]>,
    ) -> Result<Vec<ToolDefinition>, String> {
        let (current, pin) = self
            .current(&self.mount())
            .map_err(|error| error.to_string())?;
        let effective = match mode.entry_tool() {
            Some(entry) if current.tools.iter().any(|tool| tool.name == entry) => mode,
            _ => ToolMode::Normal,
        };
        let tools = declared.unwrap_or(&current.tools);
        let (visible, delegated) = project(effective, tools);
        self.bind_from_pin(request_id, &visible, &delegated, &current.tools, pin)?;
        Ok(visible)
    }

    pub(crate) fn prepare(
        &self,
        request_id: &str,
        mode: ToolMode,
        prepare: impl FnOnce(&[ToolDefinition]) -> dim_agent_runtime::Result<ModelSettings>,
    ) -> dim_agent_runtime::Result<ModelSettings> {
        let (current, pin) = self.current(&self.mount())?;
        let (available, delegated) = project(mode, &current.tools);
        let settings = prepare(&available)?;
        let visible = settings.tools.as_deref().unwrap_or_default();
        self.bind_from_pin(request_id, visible, &delegated, &current.tools, pin)
            .map_err(AgentError::InvalidInput)?;
        Ok(settings)
    }

    fn bind_snapshot(
        &self,
        request_id: &str,
        visible: &[ToolDefinition],
        delegated: &[ToolDefinition],
        sources: &[ToolSourceVersion],
    ) -> Result<(), String> {
        let mut bound = Vec::new();
        let mut seen = HashSet::new();
        for tool in visible.iter().chain(delegated.iter()) {
            if seen.insert(tool.name.as_str()) {
                bound.push(tool.clone());
            }
        }
        let adoption = self
            .mount()
            .adopt(&self.registry, &self.ctx, bound, sources.to_vec())
            .map_err(|error| error.to_string())?
            .adoption;
        let pin = PinGuard {
            registry: &self.registry,
            id: Some(adoption),
        };
        self.register_snapshot(request_id, visible, delegated, pin)
    }

    fn bind_from_pin(
        &self,
        request_id: &str,
        visible: &[ToolDefinition],
        delegated: &[ToolDefinition],
        adopted_tools: &[ToolDefinition],
        pin: PinGuard<'_>,
    ) -> Result<(), String> {
        for tool in visible.iter().chain(delegated.iter()) {
            if !adopted_tools.iter().any(|candidate| candidate == tool) {
                return Err(format!("tool {} has no handler", tool.name));
            }
        }
        self.register_snapshot(request_id, visible, delegated, pin)
    }

    fn register_snapshot(
        &self,
        request_id: &str,
        visible: &[ToolDefinition],
        delegated: &[ToolDefinition],
        pin: PinGuard<'_>,
    ) -> Result<(), String> {
        let adoption_id = pin.id.as_deref().expect("pin is held");
        let source_tools = ToolRegistry::adoption_source_tools(&self.registry, adoption_id);
        let mut definitions = HashMap::new();
        let mut legacy = HashMap::new();
        for tool in visible.iter().chain(delegated.iter()) {
            if definitions.contains_key(&tool.name) {
                continue;
            }
            let alias = match crate::tool_registry::mcp_names::identity(tool) {
                Some((server, original)) => {
                    let owners: Vec<(Option<&str>, &str)> = source_tools
                        .iter()
                        .filter_map(|(key, candidate)| {
                            (crate::tool_registry::mcp_names::identity(candidate)
                                == Some((server, original)))
                            .then_some((Some(key.as_str()), candidate.name.as_str()))
                        })
                        .collect();
                    let origin = self.origins.get(server, original);
                    crate::tool_registry::mcp_names::legacy_alias(tool, owners, origin.as_ref())
                }
                None => crate::tool_registry::mcp_names::LegacyAlias::None,
            };
            legacy.insert(tool.name.clone(), alias);
            definitions.insert(tool.name.clone(), tool.clone());
        }
        let mut state = self.state.lock().unwrap();
        if state.snapshots.contains_key(request_id) {
            return Err(format!("request {request_id} is already bound"));
        }
        state.snapshots.insert(
            request_id.to_owned(),
            Snapshot {
                adoption: pin.keep(),
                definitions,
                visible: visible.iter().map(|tool| tool.name.clone()).collect(),
                delegated: delegated.iter().map(|tool| tool.name.clone()).collect(),
                legacy,
                claimed_calls: Vec::new(),
            },
        );
        Ok(())
    }

    pub fn adoption(&self, request_id: &str) -> Result<AdoptionId, String> {
        let state = self.state.lock().unwrap();
        state
            .snapshots
            .get(request_id)
            .map(|snapshot| snapshot.adoption.clone())
            .ok_or_else(|| format!("request {request_id} has no active tool binding"))
    }

    pub fn definitions(&self, request_id: &str) -> Result<Vec<ToolDefinition>, String> {
        self.definitions_where(request_id, |snapshot, name| snapshot.visible.contains(name))
    }

    pub fn delegated_definitions(&self, request_id: &str) -> Result<Vec<ToolDefinition>, String> {
        self.definitions_where(request_id, |snapshot, name| {
            snapshot.delegated.contains(name)
        })
    }

    pub(crate) fn bound_definitions(
        &self,
        request_id: &str,
    ) -> Result<Vec<ToolDefinition>, String> {
        self.definitions_where(request_id, |_, _| true)
    }

    pub(super) fn is_builtin_file_writer(&self, request_id: &str, name: &str) -> bool {
        let state = self.state.lock().unwrap();
        let Some(snapshot) = state.snapshots.get(request_id) else {
            return false;
        };
        matches!(name, "write" | "edit")
            && matches!(snapshot.definitions.get(name), Some(tool)
                if tool.source == ToolSource::Builtin
                    && tool.metadata.as_ref().is_none_or(|m| m.mcp_server_id.is_none()))
    }

    pub(crate) fn legacy_alias(
        &self,
        request_id: &str,
        name: &str,
    ) -> crate::tool_registry::mcp_names::LegacyAlias {
        let state = self.state.lock().unwrap();
        state
            .snapshots
            .get(request_id)
            .and_then(|snapshot| snapshot.legacy.get(name))
            .cloned()
            .unwrap_or(crate::tool_registry::mcp_names::LegacyAlias::None)
    }

    pub(crate) fn current_alias(&self, name: &str) -> crate::tool_registry::mcp_names::LegacyAlias {
        let Some((definition, owners)) = ToolRegistry::owners_of(&self.registry, name) else {
            return crate::tool_registry::mcp_names::LegacyAlias::None;
        };
        let Some((server, original)) = crate::tool_registry::mcp_names::identity(&definition)
        else {
            return crate::tool_registry::mcp_names::LegacyAlias::None;
        };
        let origin = self.origins.get(server, original);
        let owners: Vec<(Option<&str>, &str)> = owners
            .iter()
            .map(|(key, name)| (Some(key.as_str()), name.as_str()))
            .collect();
        crate::tool_registry::mcp_names::legacy_alias(&definition, owners, origin.as_ref())
    }

    pub(crate) fn origin_selects(&self, server: &str, original: &str, name: &str) -> bool {
        let Some(origin) = self.origins.get(server, original) else {
            return false;
        };
        origin.owns(
            ToolRegistry::source_of(&self.registry, name).as_deref(),
            name,
        )
    }

    fn definitions_where(
        &self,
        request_id: &str,
        include: impl Fn(&Snapshot, &str) -> bool,
    ) -> Result<Vec<ToolDefinition>, String> {
        let state = self.state.lock().unwrap();
        let snapshot = state
            .snapshots
            .get(request_id)
            .ok_or_else(|| format!("request {request_id} has no active tool binding"))?;
        let mut definitions = snapshot
            .definitions
            .values()
            .filter(|tool| include(snapshot, &tool.name))
            .cloned()
            .collect::<Vec<_>>();
        definitions.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(definitions)
    }

    pub fn admit(&self, request_id: &str, name: &str, child: bool) -> Result<(), AdmitError> {
        let state = self.state.lock().unwrap();
        let snapshot = state.snapshots.get(request_id).ok_or_else(|| {
            AdmitError::Unbound(format!("request {request_id} has no active tool binding"))
        })?;
        let allowed = if child {
            &snapshot.delegated
        } else {
            &snapshot.visible
        };
        if allowed.contains(name) {
            Ok(())
        } else {
            Err(AdmitError::Unoffered(unknown_tool(name, allowed)))
        }
    }

    pub fn constrain(&self, request_id: &str, tools: Option<&[ToolDefinition]>) {
        let mut state = self.state.lock().unwrap();
        if let Some(snapshot) = state.snapshots.get_mut(request_id) {
            let offered: HashSet<&str> = tools
                .map(|tools| tools.iter().map(|tool| tool.name.as_str()).collect())
                .unwrap_or_default();
            snapshot
                .visible
                .retain(|name| offered.contains(name.as_str()));
        }
    }

    pub fn transfer(&self, from: &str, to: &str) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let snapshot = state
            .snapshots
            .remove(from)
            .ok_or_else(|| format!("request {from} has no active tool binding"))?;
        state.snapshots.insert(to.to_owned(), snapshot);
        Ok(())
    }

    pub fn release(&self, request_id: &str) {
        let removed = self.state.lock().unwrap().snapshots.remove(request_id);
        if let Some(snapshot) = removed {
            self.release_snapshot(request_id.to_owned(), snapshot);
        }
    }

    pub fn retain_only(&self, request_id: Option<&str>) {
        let removed = {
            let mut state = self.state.lock().unwrap();
            let mut removed = Vec::new();
            let keys: Vec<String> = state
                .snapshots
                .keys()
                .filter(|id| Some(id.as_str()) != request_id)
                .cloned()
                .collect();
            for key in keys {
                if let Some(snapshot) = state.snapshots.remove(&key) {
                    removed.push((key, snapshot));
                }
            }
            removed
        };
        for (id, snapshot) in removed {
            self.release_snapshot(id, snapshot);
        }
    }

    fn release_snapshot(&self, request_id: String, snapshot: Snapshot) {
        if !snapshot.claimed_calls.is_empty() {
            self.registry.release_claims(ReleaseClaims {
                branch_id: self.branch_id.clone(),
                request_id,
                call_ids: snapshot.claimed_calls,
            });
        }
        self.registry.release(snapshot.adoption);
    }

    pub fn claim(
        &self,
        request_id: &str,
        calls: &[ToolCall],
        context: &ToolExecutionContext,
    ) -> ToolCallPublication {
        let publication = ToolCallPublication::default();
        let target = {
            let state = self.state.lock().unwrap();
            state.snapshots.get(request_id).map(|snapshot| {
                let visible: Vec<ToolCall> = calls
                    .iter()
                    .filter(|call| snapshot.visible.contains(&call.name))
                    .cloned()
                    .collect();
                (snapshot.adoption.clone(), visible)
            })
        };
        let Some((adoption, visible_calls)) = target else {
            return publication;
        };
        if visible_calls.is_empty() {
            return publication;
        }
        if let Ok(claimed) = ToolRegistry::claim_in_batch(
            &self.registry,
            &self.ctx,
            ClaimCalls {
                adoption,
                calls: visible_calls,
                context: context.clone(),
            },
            &publication,
        ) && !claimed.claimed.is_empty()
        {
            let mut state = self.state.lock().unwrap();
            if let Some(snapshot) = state.snapshots.get_mut(request_id) {
                snapshot.claimed_calls.extend(claimed.claimed);
            } else {
                drop(state);
                self.registry.release_claims(ReleaseClaims {
                    branch_id: context.branch_id.clone(),
                    request_id: context.request_id.clone(),
                    call_ids: claimed.claimed,
                });
            }
        }
        publication
    }

    async fn restore_origins(&self, timeline: &Timeline) -> dim_agent_runtime::Result<()> {
        let through = timeline.sequence();
        let mut after = None;
        let mut origins = Vec::new();
        let mut recorded: HashSet<(String, String)> = HashSet::new();
        loop {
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
                            fields: [
                                "data.settings.tools[].name",
                                "data.settings.tools[].metadata.mcpServerId",
                                "data.settings.tools[].metadata.mcpOriginalToolName",
                                "data.settings.toolSources[].key",
                            ]
                            .map(String::from)
                            .to_vec(),
                        },
                        group_by: vec![],
                        pick: None,
                        order_by: vec![],
                    },
                    page: Some(QueryPage {
                        limit: std::num::NonZeroU64::new(128)
                            .expect("a page keeps at least one event"),
                        after,
                    }),
                })
                .await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("field selection returns rows")
            };
            for row in rows {
                let [names, servers, originals, sources]: [_; 4] =
                    row.values.try_into().expect("configured identity fields");
                let elements = |value: QueryValue| match value {
                    QueryValue::Missing => Vec::new(),
                    QueryValue::Elements { values } => values,
                    _ => unreachable!("optional configured array"),
                };
                let names = elements(names);
                let servers = elements(servers);
                let originals = elements(originals);
                let sources: Vec<String> = elements(sources)
                    .into_iter()
                    .map(|value| match value {
                        QueryValue::Value {
                            value: serde_json::Value::String(key),
                        } => key,
                        _ => unreachable!("a source key is a string"),
                    })
                    .collect();
                let text = |value: &QueryValue| match value {
                    QueryValue::Value {
                        value: serde_json::Value::String(value),
                    } => Some(value.clone()),
                    QueryValue::Missing => None,
                    _ => unreachable!("optional tool identity string"),
                };
                let mut owners: HashMap<(String, String), HashSet<&str>> = HashMap::new();
                for (index, name) in names.iter().enumerate() {
                    let QueryValue::Value {
                        value: serde_json::Value::String(name),
                    } = name
                    else {
                        unreachable!("tool name")
                    };
                    let server = servers.get(index).and_then(&text);
                    let original = originals.get(index).and_then(&text);
                    let Some((server, original)) = server.zip(original) else {
                        continue;
                    };
                    owners
                        .entry((server, original))
                        .or_default()
                        .insert(name.as_str());
                }
                for (identity, names) in owners {
                    if !recorded.insert(identity.clone()) {
                        continue;
                    }
                    let origin = if names.len() == 1 {
                        backfilled_origin(
                            &identity.0,
                            &identity.1,
                            names.into_iter().next().expect("one name"),
                            &sources,
                        )
                    } else {
                        crate::tool_registry::mcp_names::LegacyOrigin::Undetermined
                    };
                    origins.push((identity, origin));
                }
            }
            after = reply.next;
            if after.is_none() {
                break;
            }
        }
        self.origins.restore(origins);
        Ok(())
    }

    async fn reconcile(
        &self,
        prompt: &Prompt,
        timeline: &Timeline,
        cancel: &CancellationToken,
    ) -> dim_agent_runtime::Result<()> {
        self.restore_origins(timeline).await?;
        let mount = self.mount();
        mount.activate(&self.registry).await;
        let (adoption, pin) = self.current(&mount)?;
        let reply = timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Chain,
                from: None,
                through: Some(timeline.sequence()),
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
                    limit: std::num::NonZeroU64::MIN,
                    after: None,
                }),
            })
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("configuration settings fields")
        };
        let Some(row) = rows.into_iter().next() else {
            return Ok(());
        };
        let [QueryValue::Value { value }] =
            <[_; 1]>::try_from(row.values).expect("one settings field")
        else {
            unreachable!("configuration has settings")
        };
        let configuration: ModelConfiguration =
            serde_json::from_value(value).expect("settings follow their event contract");
        let declared = match &configuration.tools {
            Some(tools) => {
                *tools == adoption.tools && configuration.tool_sources == adoption.tool_sources
            }
            None => only_contributed(&adoption),
        };
        self.state.lock().unwrap().declares_tools = configuration.tools.is_some();
        if declared {
            let mut state = self.state.lock().unwrap();
            if state.adopted.is_none() {
                if state.declares_tools {
                    state.pins.push((0, pin.keep()));
                }
                state.adopted = Some(adoption);
            }
            Ok(())
        } else {
            drop(pin);
            self.adopt(prompt, timeline, cancel, None, None).await
        }
    }

    pub async fn adopt_host(
        &self,
        prompt: &Prompt,
        timeline: &Timeline,
        snapshot: HostAdoption,
        delivery: crate::prompt::TurnDelivery,
        cancel: &CancellationToken,
    ) -> dim_agent_runtime::Result<()> {
        let instructions_settled = snapshot
            .instructions
            .as_ref()
            .is_none_or(|target| self.state.lock().unwrap().instructions.as_ref() == Some(target));
        if crate::host_config::branch_adopted(
            &self.registry,
            &self.mount(),
            snapshot.snapshot.as_ref(),
            || crate::prompt::snapshot(prompt),
        ) && instructions_settled
            && !snapshot.pin.reenable.iter().any(|&reenable| reenable)
        {
            return Ok(());
        }
        self.adopt(prompt, timeline, cancel, Some(snapshot), Some(delivery))
            .await
    }

    async fn adopt(
        &self,
        prompt: &Prompt,
        timeline: &Timeline,
        cancel: &CancellationToken,
        host: Option<HostAdoption>,
        delivery: Option<crate::prompt::TurnDelivery>,
    ) -> dim_agent_runtime::Result<()> {
        let _admission = self.adoption.lock().await;
        #[cfg(feature = "testing")]
        if let Some(host) = host.as_ref() {
            crate::prompt::testing::tool_apply(&self.session_id, host.apply);
            crate::prompt::testing::tool_adopt(&self.session_id, &self.branch_id).await;
        }
        let host = match host {
            Some(host) if !host.apply => {
                let instructions = host.instructions;
                let outcome =
                    crate::prompt::adopt_instructions(prompt, host, delivery, cancel.clone())
                        .await?;
                match outcome {
                    ToolAdoptOutcome::Superseded if cancel.is_cancelled() => {
                        return Err(AgentError::Cancelled(
                            "instruction adoption cancelled".into(),
                        ));
                    }
                    ToolAdoptOutcome::Superseded => {}
                    _ => {
                        self.state.lock().unwrap().instructions = instructions;
                    }
                }
                return Ok(());
            }
            host => host,
        };
        let instructions = host.as_ref().and_then(|host| host.instructions);
        let mount = match &host {
            Some(host) => host.mount.clone(),
            None => self.mount(),
        };
        mount.activate(&self.registry).await;
        let (adoption, pin) = self.current(&mount)?;
        if host.is_none() {
            let mut state = self.state.lock().unwrap();
            if state.adopted.as_ref() == Some(&adoption) {
                return Ok(());
            }
            if !state.declares_tools && only_contributed(&adoption) {
                state.adopted = Some(adoption);
                return Ok(());
            }
        }
        #[cfg(feature = "testing")]
        let host_mounted = host.is_some();
        match crate::prompt::adopt_tools(prompt, adoption.clone(), host, delivery, cancel.clone())
            .await?
        {
            ToolAdoptOutcome::Adopted { sequence } => {
                {
                    let mut state = self.state.lock().unwrap();
                    state.mount = mount;
                    state.pins.push((sequence, pin.keep()));
                    state.declares_tools = true;
                    state.adopted = None;
                    if let Some(instructions) = instructions {
                        state.instructions = Some(instructions);
                    }
                }
                #[cfg(feature = "testing")]
                if host_mounted {
                    crate::prompt::test_pause(prompt, "host-mounted").await;
                }
                self.restore_origins(timeline).await?;
                self.state.lock().unwrap().adopted = Some(adoption);
            }
            ToolAdoptOutcome::Unchanged => {
                {
                    let mut state = self.state.lock().unwrap();
                    state.pins.push((0, pin.keep()));
                    if let Some(instructions) = instructions {
                        state.instructions = Some(instructions);
                    }
                }
                self.restore_origins(timeline).await?;
                self.state.lock().unwrap().adopted = Some(adoption);
            }
            ToolAdoptOutcome::Superseded if cancel.is_cancelled() => {
                return Err(AgentError::Cancelled("tool adoption cancelled".into()));
            }
            ToolAdoptOutcome::Superseded => {}
        }
        Ok(())
    }
}

fn only_contributed(adoption: &ToolSetAdoption) -> bool {
    adoption
        .tool_sources
        .iter()
        .all(|source| crate::tool_registry::is_contributed(&source.key))
}

fn backfilled_origin(
    server: &str,
    original: &str,
    name: &str,
    source_keys: &[String],
) -> crate::tool_registry::mcp_names::LegacyOrigin {
    let keys: Vec<&str> = source_keys
        .iter()
        .map(String::as_str)
        .filter(|key| crate::tool_registry::source_key_matches(key, server))
        .collect();
    if name == crate::tool_registry::mcp_names::legacy(server, original) {
        return match keys.as_slice() {
            [key] => crate::tool_registry::mcp_names::LegacyOrigin::Bound {
                source_key: Some((*key).to_owned()),
                tool_name: crate::tool_registry::minted_for_source(key, server, original)
                    .expect("a matched source key names one configured or temporary source"),
            },
            _ => crate::tool_registry::mcp_names::LegacyOrigin::Undetermined,
        };
    }
    match keys.as_slice() {
        [key] => crate::tool_registry::mcp_names::LegacyOrigin::Bound {
            source_key: Some((*key).to_owned()),
            tool_name: name.to_owned(),
        },
        [] => crate::tool_registry::mcp_names::LegacyOrigin::Bound {
            source_key: None,
            tool_name: name.to_owned(),
        },
        _ => crate::tool_registry::mcp_names::LegacyOrigin::Undetermined,
    }
}

pub struct ToolBindingPlugin {
    binding: Key<ToolBinding>,
    registry: Key<ToolRegistry>,
    view: Key<ToolSourcesView>,
    prompt: Key<Prompt>,
    timeline: Key<Timeline>,
    phase: Key<BranchLifecycle>,
    opening: Key<BranchOpening>,
    dispatcher: Key<Dispatcher>,
}
impl ToolBindingPlugin {
    pub fn new(names: &Names<'_>) -> std::result::Result<Self, Error> {
        Ok(Self {
            binding: names.key()?,
            registry: names.key()?,
            view: names.key()?,
            prompt: names.key()?,
            timeline: names.key()?,
            phase: names.key()?,
            opening: Key::of().instance(names.instance(BRANCH_GROUP)?),
            dispatcher: names.key()?,
        })
    }
}
impl DynPlugin for ToolBindingPlugin {
    fn name(&self) -> &str {
        "ToolBinding"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.registry.erase(),
            self.view.erase(),
            self.prompt.erase(),
            self.timeline.erase(),
            self.phase.erase(),
            self.opening.erase(),
            self.dispatcher.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let registry = ctx.require_at(&self.registry)?;
            let view = ctx.require_at(&self.view)?;
            let prompt = ctx.require_at(&self.prompt)?;
            let timeline = ctx.require_at(&self.timeline)?;
            let phase = ctx.require_at(&self.phase)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let opening = ctx.require_at(&self.opening)?;
            let mount = crate::host_config::restore(ctx, &registry, &timeline, &dispatcher).await?;
            crate::prompt::seed_skills(
                &prompt,
                mount
                    .effective_skills(crate::tool_registry::session_config(&registry))
                    .map(<[String]>::to_vec),
            );
            let settled = crate::host_config::settled_instructions(&registry);
            let binding = Arc::new(ToolBinding {
                registry: registry.clone(),
                ctx: ctx.clone(),
                branch_id: phase.identity().branch_id,
                #[cfg(feature = "testing")]
                session_id: phase.identity().session_id,
                origins: Arc::new(crate::tool_registry::mcp_names::LegacyOrigins::default()),
                state: Mutex::new(State {
                    mount: Arc::new(mount),
                    instructions: None,
                    ..Default::default()
                }),
                adoption: tokio::sync::Mutex::default(),
                changed: tokio::sync::Notify::new(),
            });
            let lifecycle = ctx.cancellation_token();
            let tasks = TaskTracker::new();
            let opening_tasks = tasks.clone();
            let (forward, forward_view, forward_ctx, forward_cancel) = (
                binding.clone(),
                view.clone(),
                ctx.clone(),
                lifecycle.clone(),
            );
            tasks.spawn(async move {
                let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
                let notify = forward.clone();
                let observing = forward_view.observe(&forward_ctx, move |_| {
                    let notify = notify.clone();
                    let emit = !first.swap(false, std::sync::atomic::Ordering::Relaxed);
                    Box::pin(async move {
                        if emit {
                            notify.changed.notify_one();
                        }
                        Ok(())
                    })
                });
                tokio::select! {
                    _ = forward_cancel.cancelled() => {}
                    _ = observing => {}
                }
            });
            let (owner, opening_prompt, opening_timeline, opening_cancel) = (
                binding.clone(),
                prompt.clone(),
                timeline.clone(),
                lifecycle.clone(),
            );
            dispatcher.listen(
                ctx,
                "ToolBinding".to_owned(),
                vec!["branch/start".to_owned(), "branch/resume".to_owned()],
                Arc::new(move |_| {
                    let (owner, prompt, timeline, cancel, settled) = (
                        owner.clone(),
                        opening_prompt.clone(),
                        opening_timeline.clone(),
                        opening_cancel.clone(),
                        settled,
                    );
                    let (reply, receipt) = tokio::sync::oneshot::channel();
                    let registered = opening.admit(Box::pin(async move {
                        receipt
                            .await
                            .map_err(|_| AgentError::Closed("ToolBinding".into()))?
                    }));
                    if registered.is_ok() {
                        opening_tasks.spawn(async move {
                            let result = AssertUnwindSafe(async {
                                crate::prompt::initial_completion(&prompt).await?;
                                owner.state.lock().unwrap().instructions = settled;
                                owner.reconcile(&prompt, &timeline, &cancel).await
                            })
                            .catch_unwind()
                            .await
                            .unwrap_or_else(|panic| {
                                Err(AgentError::fault(
                                    "ToolBinding opening",
                                    crate::host::panic_message(panic),
                                ))
                            });
                            let _ = reply.send(result);
                        });
                    }
                    Box::pin(async move { registered.map_err(Into::into) })
                }),
            )?;
            binding.reconcile(&prompt, &timeline, &lifecycle).await?;
            let (watcher, watcher_timeline, cancel) =
                (binding.clone(), timeline.clone(), lifecycle.clone());
            tasks.spawn(async move {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    active = phase.activated() => if !active { return },
                }
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = phase.closing() => return,
                        _ = watcher.changed.notified() => {},
                    }
                    #[cfg(feature = "testing")]
                    crate::prompt::testing::tool_watch(&watcher.session_id).await;
                    let adopted = watcher
                        .adopt(&prompt, &watcher_timeline, &cancel, None, None)
                        .await;
                    #[cfg(feature = "testing")]
                    crate::prompt::testing::tool_adopted(&watcher.session_id);
                    if let Err(error) = adopted {
                        if matches!(error, AgentError::Closed(_)) {
                            return;
                        }
                        tracing::warn!(%error, "tool set adoption failed");
                    }
                }
            });
            ctx.effect(move || async move {
                tasks.close();
                tasks.wait().await;
                Ok(())
            })?;
            ctx.provide_at(self.binding.clone(), binding)?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dim_agent_runtime::Result as TimelineResult;
    use dim_agent_runtime::{
        MemoryTimelineStore, PublishCallback, QueryResult, SessionConfig, StoredBranch,
        StoredEvent, TimelineKey, TimelineReadScope, TimelineStore, TimelineTrace,
    };
    use dim_agent_types::{
        ContextConfiguredData, ModelConfiguration, RecoverySnapshot, ToolMetadata,
        ToolSourceVersion,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    fn configured(
        revision: u64,
        tools: Option<Vec<ToolDefinition>>,
        tool_sources: Vec<ToolSourceVersion>,
    ) -> EventDraft {
        EventKind::ContextConfigured(ContextConfiguredData {
            timeline: ROOT_BRANCH_ID.into(),
            revision: format!("revision-{revision}"),
            previous: None,
            prompt: None,
            settings: Box::new(ModelConfiguration {
                provider_id: "test".into(),
                model_id: "test".into(),
                capability_snapshot: None,
                tools,
                tool_sources,
                config: None,
                metadata: None,
            }),
            system: None,
            system_source: None,
        })
        .into()
    }

    fn declared(name: &str, server: &str, original: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: original.into(),
            input_schema: serde_json::from_value(serde_json::json!({"type":"object"})).unwrap(),
            source: ToolSource::Dynamic,
            risk: None,
            file_changes: None,
            metadata: Some(ToolMetadata {
                mcp_server_id: Some(server.into()),
                mcp_original_tool_name: Some(original.into()),
                ..Default::default()
            }),
        }
    }

    #[derive(Default)]
    struct PagedStore {
        memory: MemoryTimelineStore,
        armed: AtomicBool,
        fired: AtomicBool,
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    }

    impl PagedStore {
        fn arm(
            &self,
        ) -> (
            tokio::sync::oneshot::Receiver<()>,
            tokio::sync::oneshot::Sender<()>,
        ) {
            let (entered, entered_rx) = tokio::sync::oneshot::channel();
            let (release, release_rx) = tokio::sync::oneshot::channel();
            *self.entered.lock().unwrap() = Some(entered);
            *self.release.lock().unwrap() = Some(release_rx);
            self.armed.store(true, Ordering::SeqCst);
            (entered_rx, release)
        }
    }

    impl TimelineStore for PagedStore {
        fn query<'a>(
            &'a self,
            scope: &'a TimelineReadScope,
            query: &'a QuerySpec,
            page: Option<&'a QueryPage>,
        ) -> BoxFuture<'a, TimelineResult<QueryResult>> {
            let first_configured_page = self.armed.load(Ordering::SeqCst)
                && matches!(&query.select, QuerySelect::Fields { fields }
                    if fields.iter().any(|field| field == "data.settings.tools[].name"))
                && !self.fired.swap(true, Ordering::SeqCst);
            if !first_configured_page {
                return self.memory.query(scope, query, page);
            }
            let entered = self.entered.lock().unwrap().take();
            let release = self.release.lock().unwrap().take();
            Box::pin(async move {
                if let Some(entered) = entered {
                    let _ = entered.send(());
                }
                if let Some(release) = release {
                    let _ = release.await;
                }
                self.memory.query(scope, query, page).await
            })
        }
        fn create_session<'a>(
            &'a self,
            session_id: &'a str,
            config: &'a SessionConfig,
        ) -> BoxFuture<'a, TimelineResult<()>> {
            self.memory.create_session(session_id, config)
        }
        fn rollback_session<'a>(
            &'a self,
            session_id: &'a str,
        ) -> BoxFuture<'a, TimelineResult<()>> {
            self.memory.rollback_session(session_id)
        }
        fn release_session<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, TimelineResult<()>> {
            self.memory.release_session(session_id)
        }
        fn session_config<'a>(
            &'a self,
            session_id: &'a str,
        ) -> BoxFuture<'a, TimelineResult<Option<SessionConfig>>> {
            self.memory.session_config(session_id)
        }
        fn branches<'a>(
            &'a self,
            session_id: &'a str,
        ) -> BoxFuture<'a, TimelineResult<Vec<StoredBranch>>> {
            self.memory.branches(session_id)
        }
        fn head<'a>(&'a self, key: &'a TimelineKey) -> BoxFuture<'a, TimelineResult<u64>> {
            self.memory.head(key)
        }
        fn append(
            &self,
            key: TimelineKey,
            events: Vec<StoredEvent>,
            publish: PublishCallback,
        ) -> TimelineResult<()> {
            self.memory.append(key, events, publish)
        }
        fn batch_end<'a>(
            &'a self,
            key: &'a TimelineKey,
            sequence: u64,
        ) -> BoxFuture<'a, TimelineResult<()>> {
            self.memory.batch_end(key, sequence)
        }
        fn trace<'a>(
            &'a self,
            key: &'a TimelineKey,
            sequence: u64,
        ) -> BoxFuture<'a, TimelineResult<Option<TimelineTrace>>> {
            self.memory.trace(key, sequence)
        }
        fn save_snapshot<'a>(
            &'a self,
            key: &'a TimelineKey,
            snapshot: RecoverySnapshot,
        ) -> BoxFuture<'a, TimelineResult<()>> {
            self.memory.save_snapshot(key, snapshot)
        }
        fn latest_snapshot<'a>(
            &'a self,
            key: &'a TimelineKey,
            through: u64,
            interpreter: &'a str,
        ) -> BoxFuture<'a, TimelineResult<Option<RecoverySnapshot>>> {
            self.memory.latest_snapshot(key, through, interpreter)
        }
    }

    fn test_binding() -> ToolBinding {
        ToolBinding {
            registry: Arc::new(ToolRegistry::empty_for_test()),
            ctx: rutis::Ctx::root().unwrap(),
            branch_id: ROOT_BRANCH_ID.into(),
            #[cfg(feature = "testing")]
            session_id: "session".into(),
            origins: Arc::new(crate::tool_registry::mcp_names::LegacyOrigins::default()),
            state: Mutex::default(),
            adoption: tokio::sync::Mutex::default(),
            changed: tokio::sync::Notify::new(),
        }
    }

    #[tokio::test]
    async fn unknown_tool_suggestions_follow_the_request_and_call_site() {
        let binding = test_binding();
        for name in ["run_js", "echo", "skill"] {
            let mut tool = crate::tool_registry::definition(name, name, serde_json::json!({}));
            tool.risk = Some("session".into());
            binding
                .registry
                .register(&binding.ctx, tool, |_, _| unreachable!(), None)
                .unwrap();
        }
        let mut declared = binding.registry.declarations();
        declared.tools.retain(|tool| tool.name != "skill");
        binding
            .bind(
                "request",
                1,
                &declared.tools,
                &declared.sources,
                ToolMode::Codemode,
            )
            .unwrap();
        for (child, expected) in [
            (false, "Unknown tool: wrong_echo. Available tools: run_js"),
            (true, "Unknown tool: wrong_echo. Did you mean echo?"),
        ] {
            let error = binding.admit("request", "wrong_echo", child).unwrap_err();
            assert!(
                matches!(&error, AdmitError::Unoffered(text) if text == expected),
                "{error:?}"
            );
        }
        binding.release("request");
        assert!(matches!(
            binding.admit("request", "wrong_echo", false),
            Err(AdmitError::Unbound(_))
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_scan_reads_the_prefix_it_started_on_across_pages() {
        let store = Arc::new(PagedStore::default());
        store
            .create_session("saved", &SessionConfig::default())
            .await
            .unwrap();
        let timeline = Timeline::new(
            rutis::Ctx::root().unwrap(),
            TimelineKey {
                session_id: "saved".into(),
                branch_id: ROOT_BRANCH_ID.into(),
            },
            vec![],
            store.clone(),
        );
        let minted = crate::tool_registry::mcp_names::mint("docs", "docs", "lookup/item");
        let mut records = vec![configured(
            0,
            Some(vec![declared(&minted, "docs", "lookup/item")]),
            vec![ToolSourceVersion {
                key: "mcp:docs".into(),
                version: "1".into(),
            }],
        )];
        for revision in 1..=129 {
            records.push(configured(revision, None, vec![]));
        }
        timeline.append_batch(records).unwrap();
        let binding = Arc::new(test_binding());
        let (entered, release) = store.arm();
        let scan = tokio::spawn({
            let binding = binding.clone();
            let timeline = timeline.clone();
            async move { binding.restore_origins(&timeline).await }
        });
        entered.await.unwrap();
        timeline
            .append(configured(
                130,
                Some(vec![declared("rival_tool", "rival", "lookup/item")]),
                vec![ToolSourceVersion {
                    key: "mcp:rival".into(),
                    version: "1".into(),
                }],
            ))
            .unwrap();
        release.send(()).unwrap();
        scan.await
            .unwrap()
            .expect("the rebuild reads the prefix its scan started on");
        assert_eq!(
            binding.origins.get("docs", "lookup/item"),
            Some(crate::tool_registry::mcp_names::LegacyOrigin::Bound {
                source_key: Some("mcp:docs".into()),
                tool_name: minted,
            })
        );
        assert_eq!(
            binding.origins.get("rival", "lookup/item"),
            None,
            "a declaration after the fixed prefix is not part of the rebuild"
        );
    }
}
