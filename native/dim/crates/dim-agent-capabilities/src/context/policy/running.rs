use super::{WINDOW_PAGE_EVENTS, rising_chain};
use crate::host::HostError;
use dim_agent_runtime::{
    QueryFilter, QueryOperand, QueryOutput, QueryPage, QuerySelect, Timeline, TimelineQueryScope,
};
use dim_agent_types::*;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Running {
    lines: Vec<(u64, String, String)>,
    commands: HashMap<(String, usize), (u64, String)>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Delegate {
    agent_id: String,
    session_id: String,
    status: String,
}

impl Running {
    pub(super) async fn read(timeline: &Timeline, through: u64) -> Result<Self, HostError> {
        let mut commands = HashMap::new();
        let mut requests = HashMap::new();
        let mut delivered = HashMap::new();
        let mut query = rising_chain(
            None,
            through,
            &[
                "session/forked",
                "import/imported",
                "exec/started",
                "exec/ended",
                "collaboration/request",
                "collaboration/delivered",
                "collaboration/result",
            ],
            QuerySelect::Events,
            QueryPage {
                limit: WINDOW_PAGE_EVENTS,
                after: None,
            },
        );
        query.scope = TimelineQueryScope::Branch;
        loop {
            let page = timeline
                .query(query.clone())
                .await
                .map_err(|e| HostError::failed(e.to_string()))?;
            let QueryOutput::Events { events } = page.result else {
                unreachable!("lifecycle events")
            };
            for row in events {
                match &row.event.kind {
                    EventKind::ExecStarted(data) => {
                        commands.insert(
                            data.task_id.clone(),
                            (data.request_id.clone(), data.call_id.clone()),
                        );
                    }
                    EventKind::ExecEnded(data) => {
                        commands.remove(&data.task_id);
                    }
                    EventKind::CollaborationRequest(data) => {
                        requests.insert(
                            row.event.id.clone(),
                            (data.request_id.clone(), data.call_id.clone()),
                        );
                    }
                    EventKind::CollaborationDelivered(data) => {
                        if let Some(key) = requests.remove(&data.op_event_id)
                            && let CollaborationDelivery::Ok {
                                agent_id,
                                session_id,
                                ..
                            } = &data.delivery
                        {
                            delivered.insert(
                                data.op_event_id.clone(),
                                (key, (agent_id.clone(), session_id.clone())),
                            );
                        }
                    }
                    EventKind::CollaborationResult(data) => {
                        delivered.remove(&data.request_event_id);
                    }
                    EventKind::SessionForked(_) | EventKind::Extension(_) => {
                        commands.clear();
                        requests.clear();
                        delivered.clear();
                    }
                    _ => unreachable!("selected lifecycle events"),
                }
            }
            let Some(next) = page.next else { break };
            query.page.as_mut().unwrap().after = Some(next);
        }
        let commands: HashMap<_, _> = commands
            .into_iter()
            .map(|(task, key)| (key, task))
            .collect();
        let members: HashMap<_, _> = delivered.into_values().collect();
        let mut ids: Vec<_> = commands
            .keys()
            .chain(members.keys())
            .map(|key| &key.0)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        let mut running = Self::default();
        for chunk in ids.chunks(WINDOW_PAGE_EVENTS.get() as usize) {
            let mut query = rising_chain(
                None,
                through,
                &["step/tool-result"],
                QuerySelect::Events,
                QueryPage {
                    limit: WINDOW_PAGE_EVENTS,
                    after: None,
                },
            );
            query.scope = TimelineQueryScope::Branch;
            query.query.filter = Some(QueryFilter::And {
                conditions: vec![
                    query.query.filter.take().unwrap(),
                    QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "context.render".into(),
                        },
                        values: vec![true.into()],
                    },
                    QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "data.request_id".into(),
                        },
                        values: chunk.iter().map(|id| id.as_str().into()).collect(),
                    },
                ],
            });
            loop {
                let page = timeline
                    .query(query.clone())
                    .await
                    .map_err(|e| HostError::failed(e.to_string()))?;
                let QueryOutput::Events { events } = page.result else {
                    unreachable!("tool results")
                };
                for row in events {
                    let EventKind::ToolResult(data) = &row.event.kind else {
                        unreachable!("tool result")
                    };
                    for (index, item) in data.results.iter().enumerate() {
                        let key = (data.request_id.clone(), item.call_id.clone());
                        let ToolContent::Text(text) = &item.result.content else {
                            continue;
                        };
                        if let Some(task) = commands.get(&key)
                            && let Some(id) = text.lines().find_map(|s| s.strip_prefix("Task ID: "))
                            && id == task
                        {
                            let brief = format!("running command taskId={id}");
                            let full = match item.result.effects.as_deref() {
                                Some(
                                    [
                                        effect @ ToolEffect::CommandRun {
                                            exit_code: None,
                                            signal: None,
                                            ..
                                        },
                                    ],
                                ) => {
                                    let ToolEffect::CommandRun { command, .. } = effect.shortened()
                                    else {
                                        unreachable!()
                                    };
                                    running.commands.insert(
                                        (row.event.id.clone(), index),
                                        (row.position.sequence, command.clone()),
                                    );
                                    format!("{brief}: {command}")
                                }
                                _ => brief.clone(),
                            };
                            running.lines.push((row.position.sequence, brief, full));
                        }
                        if let Some((agent, session)) = members.get(&key)
                            && let Ok(reply) = serde_json::from_str::<Delegate>(text)
                            && reply.status == "running"
                            && reply.agent_id == *agent
                            && reply.session_id == *session
                        {
                            let line = format!(
                                "running delegate agentId={} sessionId={}",
                                reply.agent_id, reply.session_id
                            );
                            running
                                .lines
                                .push((row.position.sequence, line.clone(), line));
                        }
                    }
                }
                let Some(next) = page.next else { break };
                query.page.as_mut().unwrap().after = Some(next);
            }
        }
        running.lines.sort_by_key(|line| line.0);
        Ok(running)
    }

    pub(super) fn lines(&self, through: u64, brief: bool) -> Vec<String> {
        self.lines
            .iter()
            .take_while(|line| line.0 <= through)
            .map(|line| {
                if brief {
                    line.1.clone()
                } else {
                    line.2.clone()
                }
            })
            .collect()
    }

    pub(super) fn covers(&self, id: &str, index: usize) -> bool {
        self.commands.contains_key(&(id.to_owned(), index))
    }

    pub(super) fn covers_prior(&self, effect: &ToolEffect, through: u64) -> bool {
        let ToolEffect::CommandRun {
            command,
            exit_code: None,
            signal: None,
        } = effect
        else {
            return false;
        };
        self.commands
            .values()
            .any(|(at, active)| *at <= through && active == command)
    }
}
