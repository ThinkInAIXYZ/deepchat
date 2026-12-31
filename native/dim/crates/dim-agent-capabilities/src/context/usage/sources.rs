use super::*;
use crate::history::{chain_by_id, render_input, settled_request_output, tool_result_message};
use crate::host::ModelSettings;
use dim_agent_runtime::{QueryOrder, QueryOrderKey, TimelineQueryDirection};
use serde::de::DeserializeOwned;
use serde_json::Value;

fn decode<T: DeserializeOwned>(value: QueryValue) -> Result<T> {
    let QueryValue::Value { value } = value else {
        return Err(fault("missing required usage property"));
    };
    serde_json::from_value(value).map_err(|error| fault(error.to_string()))
}

pub(super) fn optional<T: DeserializeOwned>(value: QueryValue) -> Result<Option<T>> {
    match value {
        QueryValue::Missing => Ok(None),
        value => decode(value).map(Some),
    }
}

fn elements(value: QueryValue) -> Result<Vec<QueryValue>> {
    let QueryValue::Elements { values } = value else {
        return Err(fault("missing usage array projection"));
    };
    Ok(values)
}

pub(crate) fn measured_prompt(usage: &Usage) -> Option<f64> {
    (usage.prompt_tokens.is_finite()
        && usage.prompt_tokens > 0.
        && usage.prompt_tokens
            >= usage.cache_read_tokens.unwrap_or(0.) + usage.cache_write_tokens.unwrap_or(0.))
    .then_some(usage.prompt_tokens)
}

pub(super) fn message(
    summary: &mut Summary,
    counter: &dyn crate::host::ContextCounter,
    empty: (Contribution, f64),
    message: &Message,
) -> Result<()> {
    let (contribution, replay) = counter.message_parts(message);
    let growth = counter.estimate(add(empty.0, contribution)?) - empty.1;
    if !growth.is_finite() || growth < 0. {
        return Err(fault("invalid message growth contribution"));
    }
    summary.ordinary = add(summary.ordinary, contribution)?;
    summary.replay_bytes = summary
        .replay_bytes
        .checked_add(replay)
        .ok_or_else(|| fault("replay byte overflow"))?;
    summary.message_count = summary
        .message_count
        .map(|count| {
            count
                .checked_add(1)
                .ok_or_else(|| fault("message count overflow"))
        })
        .transpose()?;
    summary.growth = Some(summary.growth.unwrap_or(0.) + growth);
    Ok(())
}

fn source_filter() -> QueryFilter {
    QueryFilter::And {
        conditions: vec![
            QueryFilter::In {
                value: QueryOperand::Field {
                    path: "kind".into(),
                },
                values: SOURCES.iter().map(|kind| (*kind).into()).collect(),
            },
            QueryFilter::Or {
                conditions: vec![
                    QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "context.render".into(),
                        },
                        values: vec![true.into()],
                    },
                    QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec!["context/configured".into(), "model/usage".into()],
                    },
                ],
            },
        ],
    }
}

impl ContextUsage {
    pub(super) async fn run(&self, initial: u64) -> Result<()> {
        let mut machine = self.restore(initial).await?;
        self.association
            .lock()
            .unwrap()
            .measurements
            .retain(|sequence, _| *sequence > initial);
        self.publish(&machine, initial);
        let mut covered = initial;
        loop {
            let initial = self.initial_history.lock().unwrap().take();
            if let Some(initial) = initial.filter(|_| machine.needs_history) {
                machine = *initial.machine;
                let counter = machine
                    .model
                    .as_ref()
                    .and_then(|model| model.contribution_counter())
                    .ok_or_else(|| fault("missing initial usage counter"))?;
                let mut summary = machine.state.summary();
                summary.join(&initial.summary)?;
                summary.local = Some(counter.estimate(total(&summary, false)?));
                machine.state.current = Some(
                    machine
                        .numeric
                        .append(
                            None,
                            Entry {
                                at: machine.state.initialized,
                                summary,
                            },
                        )
                        .await?,
                );
                self.save(&mut machine).await?;
                covered = machine.source_through;
                self.publish(&machine, covered);
            }
            let wanted = self.wanted.load(Ordering::SeqCst);
            if wanted > covered {
                self.advance(&mut machine, wanted).await?;
                covered = wanted;
                self.publish(&machine, covered);
            }
            let handoff = self.handoff.load(Ordering::SeqCst);
            if !machine.needs_history
                && handoff <= covered
                && handoff >= machine.relevant_through
                && machine.relevant_through > machine.saved_through
                && machine.result_id.is_some()
            {
                self.cover(&mut machine).await?;
                self.publish(&machine, covered);
                continue;
            }
            if self.wanted.load(Ordering::SeqCst) <= covered {
                self.wake.notified().await;
            }
        }
    }

    pub(super) async fn fields(
        &self,
        id: &str,
        through: u64,
        fields: &[&str],
    ) -> Result<Vec<QueryValue>> {
        let QueryOutput::Rows { mut rows } = self
            .timeline
            .query(chain_by_id(
                id,
                through,
                QuerySelect::Fields {
                    fields: fields.iter().map(|field| (*field).into()).collect(),
                },
            ))
            .await?
            .result
        else {
            unreachable!("usage source properties")
        };
        rows.pop()
            .map(|row| row.values)
            .ok_or_else(|| fault("missing usage source"))
    }

    async fn newest(&self, mut query: TimelineQuery) -> Result<Option<Vec<QueryValue>>> {
        query.query.pick = Some(QueryPick::Last);
        query.page.as_mut().expect("last usage property page").limit = NonZeroU64::MIN;
        let QueryOutput::Rows { mut rows } = self.timeline.query(query).await?.result else {
            unreachable!("last usage properties")
        };
        Ok(rows.pop().map(|row| row.values))
    }

    async fn restore(&self, through: u64) -> Result<Machine> {
        let (branches, cuts): (Vec<_>, Vec<_>) = self
            .timeline
            .ancestors()
            .into_iter()
            .chain(std::iter::once((self.timeline.branch_id(), through)))
            .unzip();
        let saved = self
            .newest(request(
                TimelineQueryScope::Chain,
                through,
                &[RESULT],
                &["id", "position", "data"],
            ))
            .await?;
        if let Some(row) = saved {
            let [id, position, data] = <[_; 3]>::try_from(row).expect("usage recovery fields");
            let id: String = decode(id)?;
            let position: TimelinePosition = decode(position)?;
            let data: Value = decode(data)?;
            let mut saved = match data.get("schema").and_then(Value::as_str) {
                Some("context-usage/v1" | "context-usage/v2" | "context-usage/v3") => {
                    legacy::restore(data, &id)?
                }
                Some("context-usage/v4" | "context-usage/v5" | SCHEMA) => {
                    let saved: Recovered =
                        serde_json::from_value(data).map_err(|error| fault(error.to_string()))?;
                    if saved.schema == "context-usage/v4" && saved.state.legacy_result.is_some() {
                        return Err(fault("legacy reference in native v4 statistics"));
                    }
                    saved
                }
                _ => return Err(fault("unsupported usage recovery schema")),
            };
            let saved_branch = branches
                .iter()
                .position(|branch| *branch == position.branch_id)
                .ok_or_else(|| fault("numeric result outside visible branches"))?;
            if saved.state.branches != branches[..=saved_branch]
                || saved.state.epoch.is_empty()
                || saved
                    .state
                    .legacy_result
                    .as_ref()
                    .is_some_and(String::is_empty)
                || saved.source_through >= position.sequence
                || saved.source_through > cuts[saved_branch]
                || saved.state.initialized > saved.state.at(saved.source_through)
                || saved
                    .state
                    .current
                    .as_ref()
                    .is_some_and(|point| point.at > saved.state.at(saved.source_through))
            {
                return Err(fault("invalid usage recovery boundary"));
            }
            saved.state.branches = branches;
            let numeric = Numeric::new(
                self.timeline.clone(),
                through,
                saved.state.epoch.clone(),
                saved.state.legacy_result.clone(),
                saved.state.initialized,
            );
            numeric
                .validate_current(saved.state.current.as_ref())
                .await?;
            total(&saved.state.summary(), false)?;
            total(&saved.state.summary(), true)?;
            let inherited = position.branch_id != self.timeline.branch_id();
            if !inherited
                && let Some(row) = self
                    .newest(request(
                        TimelineQueryScope::Branch,
                        through,
                        &[COVERED],
                        &["position", "data"],
                    ))
                    .await?
            {
                let [position, data] = <[_; 2]>::try_from(row).expect("usage covered fields");
                let position: TimelinePosition = decode(position)?;
                let covered: Covered = decode(data)?;
                if covered.schema != "context-usage-covered/v1"
                    || covered.source_through >= position.sequence
                {
                    return Err(fault("invalid usage covered record"));
                }
                if id == covered.result_id && covered.source_through > saved.source_through {
                    saved.source_through = covered.source_through;
                }
            }
            let mut pending = request(TimelineQueryScope::Chain, through, SOURCES, &[]);
            pending.from = Some(TimelinePosition {
                branch_id: position.branch_id.clone(),
                sequence: saved.source_through.saturating_add(1),
            });
            pending.query.filter = Some(source_filter());
            pending.query.select = QuerySelect::Exists;
            pending.page = None;
            if matches!(
                self.timeline.query(pending).await?.result,
                QueryOutput::Exists { exists: true }
            ) {
                return Ok(self.uninitialized(through, saved.state.branches, true));
            }
            let configuration = saved.state.summary().configuration;
            let event_id = match &configuration {
                Some(Configuration::Ready { counter }) => Some(counter.event_id.as_str()),
                Some(
                    Configuration::Unsupported { event_id }
                    | Configuration::Unavailable { event_id, .. },
                ) => Some(event_id.as_str()),
                None => None,
            };
            let mut unavailable = None;
            let model = if let Some(id) = event_id {
                let request = self.counter_request(id, through).await?;
                if let Some(Configuration::Ready { counter }) = saved
                    .state
                    .current
                    .as_mut()
                    .and_then(|point| point.totals.configuration.as_mut())
                {
                    if counter.control_identity.is_none() {
                        counter.control_identity = Some(control_identity(
                            &request,
                            own_extensions(&request),
                            &counter.algorithm,
                            counter.replays_provider_output,
                        )?);
                    }
                    if counter.configured_tools.is_none() {
                        counter.configured_tools = Some(self.configured_tools(id, through).await?);
                    }
                }
                let resolved = self
                    .resolver
                    .0
                    .as_ref()
                    .expect("bound usage resolver")
                    .resolve(Arc::new(request), self.cancel.clone())
                    .await;
                let matching = match (&configuration, &resolved) {
                    (Some(Configuration::Ready { counter }), Ok(model)) => model
                        .contribution_counter()
                        .is_some_and(|current| current.algorithm() == counter.algorithm),
                    (Some(Configuration::Unsupported { .. }), Ok(model)) => {
                        model.contribution_counter().is_none()
                    }
                    (Some(Configuration::Unavailable { .. }), Err(_)) => true,
                    _ => false,
                };
                if !matching {
                    match (&configuration, &resolved) {
                        (Some(Configuration::Ready { .. }), Err(error)) => {
                            unavailable = Some(error.clone());
                        }
                        (Some(_), Ok(_)) => {
                            return Ok(self.uninitialized(through, saved.state.branches, true));
                        }
                        _ => return Err(fault("restored context counter changed its algorithm")),
                    }
                }
                resolved.ok()
            } else {
                None
            };
            if let (Some(Configuration::Ready { counter }), Some(model)) = (
                saved
                    .state
                    .current
                    .as_mut()
                    .and_then(|point| point.totals.configuration.as_mut()),
                &model,
            ) {
                let limits = Limits {
                    window: model.context_window(),
                    output: model.output_tokens(),
                    threshold: model.threshold_tokens(),
                };
                if [limits.window, limits.output, limits.threshold]
                    .iter()
                    .any(|value| !value.is_finite() || *value < 0.)
                {
                    return Err(fault("invalid restored usage limits"));
                }
                counter.limits = limits;
            }
            let machine = Machine {
                state: saved.state,
                source_through: through,
                result: if inherited { 0 } else { position.sequence },
                result_id: Some(id),
                saved_through: through,
                relevant_through: through,
                model: model.clone(),
                unavailable,
                needs_history: false,
                empty: model
                    .as_ref()
                    .and_then(|model| model.contribution_counter())
                    .map(|counter| {
                        let empty = counter.fixed(None, None);
                        (empty, counter.estimate(empty))
                    })
                    .unwrap_or_default(),
                numeric,
            };
            return Ok(machine);
        }
        let configured = self
            .newest(request(
                TimelineQueryScope::Chain,
                through,
                &["context/configured"],
                &["id"],
            ))
            .await?
            .is_some();
        Ok(self.uninitialized(through, branches, configured))
    }

    async fn configuration_request(&self, id: &str, through: u64) -> Result<ModelRequest> {
        let [settings, system] = <[_; 2]>::try_from(
            self.fields(id, through, &["data.settings", "data.system"])
                .await?,
        )
        .expect("configuration fields");
        let settings: ModelConfiguration = decode(settings)?;
        Ok(ModelSettings {
            provider_id: settings.provider_id,
            model_id: settings.model_id,
            capability_snapshot: settings.capability_snapshot.clone(),
            config: crate::context::model::adopted_config(
                settings.capability_snapshot.as_ref(),
                settings.config.as_ref(),
            ),
            metadata: settings.metadata,
            system: optional(system)?,
            tools: settings.tools,
        }
        .request(vec![]))
    }

    pub(super) async fn configured_tools(&self, id: &str, through: u64) -> Result<bool> {
        let mut query = chain_by_id(id, through, QuerySelect::Exists);
        query.page = None;
        query.query.filter = Some(QueryFilter::And {
            conditions: vec![
                query.query.filter.take().expect("configuration identity"),
                QueryFilter::Present {
                    value: QueryOperand::Field {
                        path: "data.settings.tools".into(),
                    },
                },
            ],
        });
        let QueryOutput::Exists { exists } = self.timeline.query(query).await?.result else {
            unreachable!("configured tools presence")
        };
        Ok(exists)
    }

    pub(super) async fn counter_request(&self, id: &str, through: u64) -> Result<ModelRequest> {
        let prefix = "data.settings";
        let paths = [
            "providerId",
            "modelId",
            "capabilitySnapshot",
            "config",
            "metadata",
        ]
        .map(|field| format!("{prefix}.{field}"));
        let mut fields: Vec<_> = paths.iter().map(String::as_str).collect();
        fields.push("kind");
        let [provider, model, capabilities, config, metadata, kind] =
            <[_; 6]>::try_from(self.fields(id, through, &fields).await?)
                .expect("counter model controls");
        if decode::<String>(kind)? != "context/configured" {
            return Err(fault("usage configuration references another source type"));
        }
        let mut request = ModelRequest::new(
            decode::<String>(provider)?,
            decode::<String>(model)?,
            vec![],
        );
        request.capability_snapshot = optional(capabilities)?;
        request.config = optional(config)?;
        request.metadata = optional(metadata)?;
        request.config = crate::context::model::adopted_config(
            request.capability_snapshot.as_ref(),
            request.config.as_ref(),
        );
        Ok(request)
    }

    async fn configure(
        &self,
        machine: &mut Machine,
        id: String,
        request: ModelRequest,
    ) -> Result<Configuration> {
        let control = ModelRequest {
            provider_id: request.provider_id.clone(),
            model_id: request.model_id.clone(),
            capability_snapshot: request.capability_snapshot.clone(),
            messages: Vec::new(),
            tools: None,
            system: None,
            config: request.config.clone(),
            metadata: request.metadata.clone(),
        };
        let model = match self
            .resolver
            .0
            .as_ref()
            .expect("bound usage resolver")
            .resolve(Arc::new(control.clone()), self.cancel.clone())
            .await
        {
            Ok(model) => model,
            Err(error) => {
                machine.model = None;
                return Ok(Configuration::Unavailable {
                    event_id: id,
                    message: error.to_string(),
                });
            }
        };
        let configuration = match model.contribution_counter() {
            None => Configuration::Unsupported { event_id: id },
            Some(counter) => {
                let limits = Limits {
                    window: model.context_window(),
                    output: model.output_tokens(),
                    threshold: model.threshold_tokens(),
                };
                if [limits.window, limits.output, limits.threshold]
                    .iter()
                    .any(|value| !value.is_finite() || *value < 0.)
                    || counter.algorithm().is_empty()
                {
                    return Err(fault("invalid usage counting contract"));
                }
                let empty = counter.fixed(None, None);
                machine.empty = (empty, counter.estimate(empty));
                let replays = counter.replays_provider_output();
                let identity = request_identity(
                    &request,
                    own_extensions(&request),
                    counter.algorithm(),
                    replays,
                )?;
                let previous = machine.state.summary().configuration;
                let fixed = match previous {
                    Some(Configuration::Ready { counter: previous })
                        if previous.request_identity == identity =>
                    {
                        previous.fixed
                    }
                    _ if request.system.is_none() && request.tools.is_none() => empty,
                    _ => counter.fixed(
                        request.system.as_deref(),
                        request.tools.as_deref().map(Vec::as_slice),
                    ),
                };
                Configuration::Ready {
                    counter: Box::new(CounterConfiguration {
                        event_id: id,
                        request_identity: identity,
                        control_identity: Some(control_identity(
                            &request,
                            own_extensions(&request),
                            counter.algorithm(),
                            replays,
                        )?),
                        configured_tools: Some(request.tools.is_some()),
                        replays_provider_output: replays,
                        algorithm: counter.algorithm().into(),
                        fixed,
                        limits,
                    }),
                }
            }
        };
        machine.model = Some(model);
        Ok(configuration)
    }

    fn uninitialized(&self, through: u64, branches: Vec<String>, configured: bool) -> Machine {
        let epoch = Uuid::new_v4().to_string();
        let initialized = Key {
            branch: branches.len() as u32 - 1,
            sequence: through,
        };
        Machine {
            state: State {
                epoch: epoch.clone(),
                branches,
                initialized,
                legacy_result: None,
                current: Some(NumericResult {
                    at: initialized,
                    totals: Summary::default(),
                }),
            },
            source_through: through,
            result: 0,
            result_id: None,
            saved_through: through,
            relevant_through: through,
            model: None,
            unavailable: None,
            needs_history: configured,
            empty: Default::default(),
            numeric: Numeric::new(self.timeline.clone(), through, epoch, None, initialized),
        }
    }

    pub(super) async fn initial_machine(
        &self,
        through: u64,
        branches: Vec<String>,
        model: &dyn ContextModel,
    ) -> Result<Option<Box<Machine>>> {
        let Some(mut row) = self
            .newest(request(
                TimelineQueryScope::Chain,
                through,
                &["context/configured"],
                &["id"],
            ))
            .await?
        else {
            return Ok(None);
        };
        let id: String = decode(row.remove(0))?;
        let value = self.configuration_request(&id, through).await?;
        let mut machine = self.uninitialized(through, branches, false);
        let configuration = self.configure(&mut machine, id, value).await?;
        let Configuration::Ready { counter } = &configuration else {
            return Ok(None);
        };
        if !matches_model(
            model,
            &counter.algorithm,
            counter.replays_provider_output,
            &counter.limits,
        ) {
            return Ok(None);
        }
        machine.state.current = Some(NumericResult {
            at: machine.state.at(through),
            totals: Summary {
                configuration: Some(configuration),
                ..Default::default()
            },
        });
        Ok(Some(Box::new(machine)))
    }

    async fn record(
        &self,
        machine: &mut Machine,
        at: Key,
        mut entry: Summary,
        estimate: bool,
    ) -> Result<()> {
        if entry.ordinary == Contribution::default()
            && entry.configuration.is_none()
            && entry.compression.is_none()
            && entry.calibration.is_none()
            && entry.last_entry.is_none()
        {
            return Ok(());
        }
        if estimate {
            let mut next = machine.state.summary();
            next.join(&entry)?;
            if matches!(next.configuration, Some(Configuration::Ready { .. })) {
                let counter = machine
                    .model
                    .as_ref()
                    .and_then(|model| model.contribution_counter())
                    .ok_or_else(|| fault("missing ready usage counter"))?;
                let local = counter.estimate(total(&next, false)?);
                if !local.is_finite() || local < 0. {
                    return Err(fault("invalid local usage estimate"));
                }
                entry.local = Some(local);
            }
        }
        machine.state.current = Some(
            machine
                .numeric
                .append(machine.state.current.take(), Entry { at, summary: entry })
                .await?,
        );
        Ok(())
    }

    async fn advance(&self, machine: &mut Machine, through: u64) -> Result<()> {
        if machine.needs_history
            || machine.unavailable.is_some()
            || machine.source_through >= through
        {
            return Ok(());
        }
        let mut sources = request(
            TimelineQueryScope::Branch,
            through,
            SOURCES,
            &["id", "kind", "position"],
        );
        sources.query.filter = Some(source_filter());
        sources.from = Some(TimelinePosition {
            branch_id: self.timeline.branch_id(),
            sequence: machine.source_through + 1,
        });
        sources.query.order_by = vec![QueryOrder {
            key: QueryOrderKey::Position,
            direction: TimelineQueryDirection::Ascending,
        }];
        loop {
            let reply = self.timeline.query(sources.clone()).await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("usage source identities")
            };
            if rows.is_empty() {
                break;
            }
            for row in rows {
                let [id, kind, position] =
                    <[_; 3]>::try_from(row.values).expect("usage source identity");
                let id: String = decode(id)?;
                let kind: String = decode(kind)?;
                let position: TimelinePosition = decode(position)?;
                self.consume(machine, &id, &kind, position.clone(), through)
                    .await?;
                if machine.needs_history {
                    return Ok(());
                }
                machine.source_through = position.sequence;
                machine.relevant_through = position.sequence;
            }
            self.save(machine).await?;
            let Some(next) = reply.next else { break };
            sources.page.as_mut().unwrap().after = Some(next);
        }
        machine.source_through = through;
        Ok(())
    }

    async fn consume(
        &self,
        machine: &mut Machine,
        id: &str,
        kind: &str,
        position: TimelinePosition,
        through: u64,
    ) -> Result<()> {
        let at = machine.state.key(&position)?;
        if kind == "context/configured" {
            let request = self.configuration_request(id, through).await?;
            let previous = machine.state.summary().configuration;
            let next = self.configure(machine, id.into(), request).await?;
            let same_algorithm = match (&previous, &next) {
                (
                    Some(Configuration::Ready { counter: old }),
                    Configuration::Ready { counter: new },
                ) => old.algorithm == new.algorithm,
                _ => false,
            };
            if !same_algorithm && matches!(next, Configuration::Ready { .. }) {
                if matches!(previous, Some(Configuration::Ready { .. })) {
                    return Err(fault("context contribution algorithm changed"));
                }
                machine.state.current = Some(NumericResult {
                    at,
                    totals: Summary {
                        configuration: Some(next),
                        ..Default::default()
                    },
                });
                machine.needs_history = true;
                machine.unavailable = None;
                return Ok(());
            }
            if match (&previous, &next) {
                (
                    Some(Configuration::Ready { counter: previous }),
                    Configuration::Ready { counter: next },
                ) => {
                    previous.request_identity == next.request_identity
                        && previous.limits == next.limits
                }
                _ => previous.as_ref() == Some(&next),
            } {
                return Ok(());
            }
            return self
                .record(
                    machine,
                    at,
                    Summary {
                        configuration: Some(next),
                        ..Default::default()
                    },
                    true,
                )
                .await;
        }
        if kind == "model/usage" {
            return self.calibrate(machine, id, at, through).await;
        }
        let Some(model) = machine.model.clone() else {
            return Ok(());
        };
        let Some(counter) = model.contribution_counter() else {
            return Ok(());
        };
        let mut entry = Summary::default();
        match kind {
            "input/consumed" => {
                let mut fields = self.fields(id, through, &["data.input_id"]).await?;
                let input_id: String = decode(fields.remove(0))?;
                let mut fields = self.fields(&input_id, through, &["data"]).await?;
                let input: InputMessageData = decode(fields.remove(0))?;
                for projection in render_input(id, &input_id, &input) {
                    message(&mut entry, counter, machine.empty, &projection.message)?;
                    entry.last_entry = Some(LastEntry {
                        at,
                        id: Some(projection.id),
                    });
                }
            }
            "step/model-output-end" => {
                let [request, status] = <[_; 2]>::try_from(
                    self.fields(id, through, &["data.request_id", "data.status"])
                        .await?,
                )
                .expect("output settlement fields");
                let request: String = decode(request)?;
                let status: String = decode(status)?;
                if let Some(output) = settled_request_output(
                    &self.timeline,
                    &request,
                    through,
                    &position,
                    status == "completed",
                    false,
                )
                .await?
                {
                    message(&mut entry, counter, machine.empty, &output)?;
                    entry.last_entry = Some(LastEntry {
                        at,
                        id: Some(id.into()),
                    });
                }
            }
            "step/tool-result" => {
                let [request, call, calls, contents, errors, contexts] = <[_; 6]>::try_from(
                    self.fields(
                        id,
                        through,
                        &[
                            "data.request_id",
                            "data.call_event_id",
                            "data.results[].call_id",
                            "data.results[].result.content",
                            "data.results[].result.isError",
                            "data.results[].result.contextMessages",
                        ],
                    )
                    .await?,
                )
                .expect("tool result properties");
                let request: String = decode(request)?;
                if optional::<String>(call)?.is_none()
                    && let Some(output) = settled_request_output(
                        &self.timeline,
                        &request,
                        through,
                        &position,
                        false,
                        true,
                    )
                    .await?
                {
                    message(&mut entry, counter, machine.empty, &output)?;
                    entry.last_entry = Some(LastEntry {
                        at,
                        id: Some(id.into()),
                    });
                }
                let calls = elements(calls)?
                    .into_iter()
                    .map(decode::<String>)
                    .collect::<Result<Vec<_>>>()?;
                let contents = elements(contents)?
                    .into_iter()
                    .map(decode::<ToolContent>)
                    .collect::<Result<Vec<_>>>()?;
                let errors = elements(errors)?
                    .into_iter()
                    .map(optional::<bool>)
                    .collect::<Result<Vec<_>>>()?;
                let contexts = elements(contexts)?
                    .into_iter()
                    .map(optional::<Vec<Message>>)
                    .collect::<Result<Vec<_>>>()?;
                if [contents.len(), errors.len(), contexts.len()]
                    .iter()
                    .any(|length| *length != calls.len())
                {
                    return Err(fault("unaligned tool result properties"));
                }
                for (index, (((call, content), error), context)) in calls
                    .into_iter()
                    .zip(contents)
                    .zip(errors)
                    .zip(contexts)
                    .enumerate()
                {
                    message(
                        &mut entry,
                        counter,
                        machine.empty,
                        &tool_result_message(&call, &content, error),
                    )?;
                    entry.last_entry = Some(LastEntry {
                        at,
                        id: Some(format!("{id}:{index}")),
                    });
                    for (context_index, context) in context.into_iter().flatten().enumerate() {
                        message(&mut entry, counter, machine.empty, &context)?;
                        entry.last_entry = Some(LastEntry {
                            at,
                            id: Some(format!("{id}:{index}:{context_index}")),
                        });
                    }
                }
            }
            "context/compaction" => {
                let mut fields = self.fields(id, through, &["data.status"]).await?;
                if decode::<String>(fields.remove(0))? != "completed" {
                    return Ok(());
                }
                let mut fields = self.fields(id, through, &["data.retain_from"]).await?;
                let cut: String = decode(fields.remove(0))?;
                let mut fields = self.fields(&cut, through, &["position"]).await?;
                let cut: TimelinePosition = decode(fields.remove(0))?;
                let cut = machine.state.key(&cut)?;
                let current = machine.state.summary();
                if current
                    .compression
                    .as_ref()
                    .is_some_and(|previous| previous.cut > cut)
                {
                    return Err(fault("compaction cut precedes the active cut"));
                }
                let Some(prefix) = machine
                    .numeric
                    .prefix(machine.state.current.as_ref(), cut, false)
                    .await?
                else {
                    machine.numeric.take_pending();
                    machine.needs_history = true;
                    machine.unavailable = None;
                    return Ok(());
                };
                let [replacement, baseline] = <[_; 2]>::try_from(
                    self.fields(id, through, &["data.replacement", "data.context_baseline"])
                        .await?,
                )
                .expect("compaction messages");
                let replacement: Vec<Message> = decode(replacement)?;
                let baseline: Vec<ContextBaselineEntry> = optional(baseline)?.unwrap_or_default();
                let mut contribution = Contribution::default();
                let mut replacement_replay_bytes = 0u64;
                for message in replacement
                    .iter()
                    .chain(baseline.iter().map(|entry| entry.message.as_ref()))
                {
                    let (plain, replay) = counter.message_parts(message);
                    contribution = add(contribution, plain)?;
                    replacement_replay_bytes = replacement_replay_bytes
                        .checked_add(replay)
                        .ok_or_else(|| fault("replay byte overflow"))?;
                }
                let removed = prefix.ordinary;
                let removed_replay_bytes = prefix.replay_bytes;
                if current
                    .last_entry
                    .as_ref()
                    .is_some_and(|last| last.id.is_some() && last.at < cut)
                {
                    entry.last_entry = Some(LastEntry { at, id: None });
                }
                entry.compression = Some(Compression {
                    event_id: id.into(),
                    cut,
                    removed,
                    replacement: contribution,
                    removed_replay_bytes,
                    replacement_replay_bytes,
                    removed_messages: prefix.message_count,
                    replacement_messages: Some((replacement.len() + baseline.len()) as u64),
                });
            }
            _ => unreachable!("declared usage source"),
        }
        self.record(machine, at, entry, true).await
    }

    async fn calibrate(
        &self,
        machine: &mut Machine,
        id: &str,
        at: Key,
        through: u64,
    ) -> Result<()> {
        let [request_id, prompt] = <[_; 2]>::try_from(
            self.fields(id, through, &["data.request_id", "data.usage"])
                .await?,
        )
        .expect("provider usage properties");
        let request_id: String = decode(request_id)?;
        let usage: Usage = decode(prompt)?;
        self.delivery(at.sequence).await?;
        let candidate = self
            .association
            .lock()
            .unwrap()
            .measurements
            .remove(&at.sequence);
        let Some(prompt_tokens) = measured_prompt(&usage) else {
            return Ok(());
        };
        let summary = machine.state.summary();
        let Some(Configuration::Ready { counter }) = &summary.configuration else {
            return Ok(());
        };
        if let Some(mut calibration) = summary
            .calibration
            .clone()
            .filter(|current| current.request_id == request_id)
        {
            if calibration.prompt_tokens == prompt_tokens {
                return Ok(());
            }
            calibration.prompt_tokens = prompt_tokens;
            return self
                .record(
                    machine,
                    at,
                    Summary {
                        calibration: Some(calibration),
                        ..Default::default()
                    },
                    false,
                )
                .await;
        }
        let Some(candidate) = candidate else {
            return Ok(());
        };
        let request_at = machine.state.key(&candidate.source)?;
        let anchor_at = machine.state.key(&candidate.anchor)?;
        if request_at < machine.state.initialized
            || summary.calibration.as_ref().is_some_and(|current| {
                (current.request_at, current.anchor_at) > (request_at, anchor_at)
            })
        {
            return Ok(());
        }
        let basis = &candidate.calibration;
        if basis.configuration != counter.identity()?
            || basis.algorithm != counter.algorithm
            || basis.compression.as_deref()
                != summary
                    .compression
                    .as_ref()
                    .map(|compression| compression.event_id.as_str())
        {
            return Ok(());
        }
        self.record(
            machine,
            at,
            Summary {
                calibration: Some(Calibration {
                    request_id,
                    request_at,
                    anchor_at,
                    configuration: basis.configuration.clone(),
                    compression: basis.compression.clone(),
                    request_identity: basis.request_identity.clone(),
                    local: basis.local,
                    prompt_tokens,
                }),
                ..Default::default()
            },
            false,
        )
        .await
    }
}
