use dim_agent_runtime::{
    BranchLifecycle, Dispatcher, Names, SessionLifecycle, SessionScope, Timeline,
};
use dim_agent_types::{AgentEvent, ApprovalRespondData, EventKind};
use futures_util::FutureExt;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Event};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

pub enum SessionBroadcastEvent {
    Event {
        branch_id: String,
        event: Arc<AgentEvent>,
    },
    ApprovalResolved {
        branch_id: String,
        data: ApprovalRespondData,
    },
    Notice(Arc<SessionNotice>),
    Fence {
        recipient: String,
        token: u64,
    },
    Closed,
}

pub struct UsageCall {
    turn_id: String,
    request_id: String,
    pub provider_id: String,
    pub model_id: String,
    pub protocol: Option<dim_agent_types::ModelProtocol>,
}

fn usage_call(
    in_flight: &Mutex<Option<Arc<UsageCall>>>,
    event: &EventKind,
) -> Option<Arc<UsageCall>> {
    match event {
        EventKind::ModelCall(data) => {
            let request = &data.request;
            let metadata = request.metadata.as_ref();
            *in_flight.lock().unwrap() = Some(Arc::new(UsageCall {
                turn_id: data.turn_id.clone(),
                request_id: data.request_id.clone(),
                provider_id: metadata
                    .and_then(|m| m.logical_provider())
                    .unwrap_or(&request.provider_id)
                    .to_owned(),
                model_id: request.model_id.clone(),
                protocol: metadata.and_then(|m| m.provider_protocol()),
            }));
        }
        EventKind::ModelUsage(data) => {
            return in_flight
                .lock()
                .unwrap()
                .as_ref()
                .filter(|call| call.turn_id == data.turn_id && call.request_id == data.request_id)
                .cloned();
        }
        EventKind::ModelOutputEnd(_) | EventKind::TurnEnd(_) => *in_flight.lock().unwrap() = None,
        _ => {}
    }
    None
}

pub struct SessionBroadcast {
    channel: String,
    pub record: SessionBroadcastEvent,
    pub replaced_by: Option<String>,
    pub usage_call: Option<Arc<UsageCall>>,
}
impl SessionBroadcast {
    pub fn new(session_id: &str, record: SessionBroadcastEvent) -> Self {
        Self {
            channel: session_channel(session_id),
            replaced_by: None,
            usage_call: None,
            record,
        }
    }
}
impl Event for SessionBroadcast {
    const NAME: &'static str = "";
    type Value = ();
    fn name(&self) -> &str {
        &self.channel
    }
}
impl Serialize for SessionBroadcast {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.record.serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for SessionBroadcast {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self {
            channel: String::new(),
            replaced_by: None,
            usage_call: None,
            record: SessionBroadcastEvent::deserialize(deserializer)?,
        })
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum WireRef<'a> {
    Event {
        #[serde(rename = "branchId")]
        branch_id: &'a str,
        event: &'a AgentEvent,
    },
    ApprovalResolved {
        #[serde(rename = "branchId")]
        branch_id: &'a str,
        data: &'a ApprovalRespondData,
    },
    Notice {
        notice: &'a SessionNotice,
    },
    Fence {
        recipient: &'a str,
        token: u64,
    },
    Closed,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Wire {
    Event {
        #[serde(rename = "branchId")]
        branch_id: String,
        event: Arc<AgentEvent>,
    },
    ApprovalResolved {
        #[serde(rename = "branchId")]
        branch_id: String,
        data: ApprovalRespondData,
    },
    Notice {
        notice: Arc<SessionNotice>,
    },
    Fence {
        recipient: String,
        token: u64,
    },
    Closed,
}
impl Serialize for SessionBroadcastEvent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Event { branch_id, event } => WireRef::Event { branch_id, event },
            Self::ApprovalResolved { branch_id, data } => {
                WireRef::ApprovalResolved { branch_id, data }
            }
            Self::Notice(notice) => WireRef::Notice { notice },
            Self::Fence { recipient, token } => WireRef::Fence {
                recipient,
                token: *token,
            },
            Self::Closed => WireRef::Closed,
        }
        .serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for SessionBroadcastEvent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match Wire::deserialize(deserializer)? {
            Wire::Event { branch_id, event } => Self::Event { branch_id, event },
            Wire::ApprovalResolved { branch_id, data } => {
                Self::ApprovalResolved { branch_id, data }
            }
            Wire::Notice { notice } => Self::Notice(notice),
            Wire::Fence { recipient, token } => Self::Fence { recipient, token },
            Wire::Closed => Self::Closed,
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionChanged {
    pub session_id: String,
}

impl Event for AttentionChanged {
    const NAME: &'static str = "agent/session-attention-changed";
    type Value = ();
}

#[derive(Clone)]
pub struct AttentionSource {
    ctx: Ctx,
    event: AttentionChanged,
}

impl AttentionSource {
    pub fn new(ctx: &Ctx, session_id: &str) -> Self {
        Self {
            ctx: ctx.clone(),
            event: AttentionChanged {
                session_id: session_id.into(),
            },
        }
    }

    pub fn changed(&self) {
        let _ = self.ctx.emit(self.event.clone());
    }
}

pub fn session_channel(session_id: &str) -> String {
    format!("session/{session_id}")
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SessionNotice {
    pub source: String,
    pub kind: String,
    pub data: serde_json::Value,
}

pub fn notify(ctx: &Ctx, session_id: &str, notice: SessionNotice) {
    let notice = SessionBroadcastEvent::Notice(Arc::new(notice));
    if let Err(error) = ctx.emit(SessionBroadcast::new(session_id, notice)) {
        tracing::warn!(%error, session_id, "failed to emit a Session notice");
    }
}

pub struct SessionBroadcastPlugin {
    dispatcher: Key<Dispatcher>,
    timeline: Key<Timeline>,
    lifecycle: Key<BranchLifecycle>,
}
impl SessionBroadcastPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            dispatcher: names.key()?,
            timeline: names.key()?,
            lifecycle: names.key()?,
        })
    }
}
impl DynPlugin for SessionBroadcastPlugin {
    fn name(&self) -> &str {
        "SessionBroadcast"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.dispatcher.erase(),
            self.lifecycle.erase(),
            self.timeline.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let timeline = ctx.require_at(&self.timeline)?;
            let in_flight = Mutex::new(None);
            let messages = Mutex::new((0, VecDeque::new()));
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let session_id = lifecycle.identity().session_id;
            let branch_id = lifecycle.identity().branch_id;
            let emitter = ctx.clone();
            dispatcher.listen(
                ctx,
                "SessionBroadcast".to_owned(),
                vec!["*".to_owned()],
                Arc::new(move |event| {
                    let mut replaced_by = None;
                    if matches!(
                        event.kind,
                        EventKind::InputMessage(_) | EventKind::InputDeleted(_)
                    ) {
                        let end = timeline
                            .batch_end_at(event.sequence)
                            .now_or_never()
                            .expect("dispatched events remain in memory")
                            .expect("the dispatched sequence is in bounds");
                        let mut batch = messages.lock().unwrap();
                        let (previous_end, pending) = &mut *batch;
                        if *previous_end != end {
                            pending.clear();
                            *previous_end = end;
                        }
                        if matches!(event.kind, EventKind::InputDeleted(_)) {
                            replaced_by = pending.pop_front();
                        } else if event.sequence < end {
                            pending.push_back(event.id.clone());
                        }
                    }
                    let usage_call = usage_call(&in_flight, &event.kind);
                    let record = SessionBroadcastEvent::Event {
                        branch_id: branch_id.clone(),
                        event,
                    };
                    let mut broadcast = SessionBroadcast::new(&session_id, record);
                    broadcast.replaced_by = replaced_by;
                    broadcast.usage_call = usage_call;
                    let _ = emitter.emit(broadcast);
                    Box::pin(async { Ok(()) })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}
pub struct SessionBroadcastEndPlugin {
    identity: Key<SessionScope>,
    lifecycle: Key<SessionLifecycle>,
}
impl SessionBroadcastEndPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            identity: names.key()?,
            lifecycle: names.key()?,
        })
    }
}
impl DynPlugin for SessionBroadcastEndPlugin {
    fn name(&self) -> &str {
        "SessionBroadcastEnd"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.identity.erase(), self.lifecycle.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let identity = ctx.require_at(&self.identity)?;
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let emitter = ctx.clone();
            ctx.effect(move || async move {
                if !lifecycle.unloading() {
                    let record = SessionBroadcastEvent::Closed;
                    let _ = emitter.emit(SessionBroadcast::new(&identity.session_id(), record));
                }
                Ok(())
            })?;
            Ok(Effect::Done)
        })
    }
}
