use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use dim_agent_capabilities::host::{SessionFileErrorCode, SessionFiles};
use dim_agent_capabilities::{methods::RpcError, timeline_tree::TimelineTree};
use dim_agent_runtime::{AgentError, TimelineQueryDirection, TimelineQueryScope};
use dim_agent_runtime::{
    QueryFilter, QueryOperand, QueryOrder, QueryOrderKey, QueryOutput, QueryPage, QuerySelect,
    QuerySpec, TimelineQuery,
};
use dim_agent_types::{
    AgentEvent, ContentBlock, EventKind, ImageSource, ImageSourceType, ReferencedAttachments,
    TimelinePosition, ToolContent, ToolContentBlock,
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

const PAGE_ITEMS: usize = 50;
const SEQUENCE_WINDOW: u64 = 512;
const EVENT_LIMIT: usize = 16;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Sources {
    session_id: String,
    branch_id: String,
    limit: Option<usize>,
    through: Option<u64>,
    after: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SourcesResult {
    session_id: String,
    branch_id: String,
    through: u64,
    items: Vec<SourceItem>,
    done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceItem {
    kind: &'static str,
    event_id: String,
    sequence: u64,
    created_at: u64,
    ordinal: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    media_type: Option<String>,
    size: u64,
    file_id: String,
    read: SourceRead,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceRead {
    method: &'static str,
    session_id: String,
    file_id: String,
    offset: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    session: String,
    branch: String,
    through: u64,
    sequence: u64,
    ordinal: usize,
}

impl Cursor {
    fn at(&self, sequence: u64, ordinal: usize) -> String {
        let next = Self {
            session: self.session.clone(),
            branch: self.branch.clone(),
            through: self.through,
            sequence,
            ordinal,
        };
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&next).expect("cursor is serializable"))
    }
}

struct FileBlock<'a> {
    file_id: &'a str,
    name: Option<&'a str>,
    media_type: Option<&'a str>,
    call_id: Option<&'a str>,
}

fn image<'a>(source: &'a ImageSource, call_id: Option<&'a str>) -> Option<FileBlock<'a>> {
    if source.source_type != ImageSourceType::File {
        return None;
    }
    Some(FileBlock {
        file_id: source.file_id.as_deref()?,
        name: None,
        media_type: Some(&source.media_type),
        call_id,
    })
}

fn source_blocks<'a>(
    event: &'a AgentEvent,
    refs: Option<&'a ReferencedAttachments>,
) -> Box<dyn Iterator<Item = (usize, FileBlock<'a>)> + Send + 'a> {
    match &event.kind {
        EventKind::InputMessage(data) => {
            let mut refs = refs
                .into_iter()
                .flat_map(|refs| &refs.attachments)
                .peekable();
            Box::new(
                data.user
                    .iter()
                    .flat_map(|user| &user.content)
                    .enumerate()
                    .filter_map(move |(index, block)| {
                        let file = if let Some(reference) = refs.next_if(|r| r.block_index == index)
                        {
                            FileBlock {
                                file_id: &reference.file_id,
                                name: Some(&reference.name),
                                media_type: reference.media_type.as_deref(),
                                call_id: None,
                            }
                        } else if let ContentBlock::Image { source } = block {
                            image(source, None)?
                        } else {
                            return None;
                        };
                        Some((index, file))
                    }),
            )
        }
        EventKind::ToolResult(data) => Box::new(
            data.results
                .iter()
                .flat_map(|call| {
                    let blocks = match &call.result.content {
                        ToolContent::Text(_) => &[][..],
                        ToolContent::Blocks(blocks) => blocks.as_slice(),
                    };
                    blocks
                        .iter()
                        .map(move |block| (call.call_id.as_str(), block))
                })
                .enumerate()
                .filter_map(|(index, (call, block))| match block {
                    ToolContentBlock::Image { source } => Some((index, image(source, Some(call))?)),
                    ToolContentBlock::Text { .. } => None,
                }),
        ),
        _ => Box::new(std::iter::empty()),
    }
}

pub(super) async fn list(
    tree: &TimelineTree,
    files: &SessionFiles,
    session_id: &str,
    params: Sources,
    cancel: CancellationToken,
) -> Result<SourcesResult, RpcError> {
    if params.session_id != session_id {
        return Err(RpcError::invalid("Session identity mismatch"));
    }
    let limit = params.limit.unwrap_or(PAGE_ITEMS);
    if !(1..=PAGE_ITEMS).contains(&limit) {
        return Err(RpcError::invalid("Source limit must be between 1 and 50"));
    }
    let branch = params.branch_id;
    if branch.is_empty() {
        return Err(RpcError::invalid("branchId must not be empty"));
    }
    let head = tree
        .dispatched_head(&branch)
        .map_err(RpcError::from_session_read)?;
    let cursor = match params.after {
        Some(token) => {
            let invalid =
                || RpcError::invalid("Invalid source cursor for this Session, branch or cutoff");
            let raw = URL_SAFE_NO_PAD.decode(token).map_err(|_| invalid())?;
            let cursor: Cursor = serde_json::from_slice(&raw).map_err(|_| invalid())?;
            if cursor.session != params.session_id
                || cursor.branch != branch
                || params
                    .through
                    .is_some_and(|through| through != cursor.through)
                || cursor.sequence == 0
                || cursor.sequence > cursor.through
            {
                return Err(invalid());
            }
            cursor
        }
        None => {
            let through = params.through.unwrap_or(head);
            Cursor {
                session: params.session_id,
                branch,
                through,
                sequence: through,
                ordinal: 0,
            }
        }
    };
    if cursor.through > head {
        return Err(RpcError::invalid("Future dispatched source position"));
    }
    let mut items = Vec::with_capacity(limit);
    let mut next = None;
    if cursor.sequence > 0 {
        let low = cursor.sequence.saturating_sub(SEQUENCE_WINDOW - 1).max(1);
        let query = TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: Some(TimelinePosition {
                branch_id: cursor.branch.clone(),
                sequence: low.saturating_sub(1).max(1),
            }),
            through: Some(cursor.sequence),
            include_publishing: false,
            query: QuerySpec {
                filter: Some(QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "kind".into(),
                    },
                    values: vec![
                        "input/message".into(),
                        "step/tool-result".into(),
                        "attachments/referenced".into(),
                    ],
                }),
                select: QuerySelect::Events,
                group_by: vec![],
                pick: None,
                order_by: vec![QueryOrder {
                    key: QueryOrderKey::Position,
                    direction: TimelineQueryDirection::Descending,
                }],
            },
            page: Some(QueryPage {
                limit: std::num::NonZeroU64::new((EVENT_LIMIT + 1) as u64).unwrap(),
                after: None,
            }),
        };
        let reply = tree
            .read(cursor.branch.clone(), query)
            .await
            .map_err(RpcError::from_session_read)?;
        let QueryOutput::Events { events } = reply.result else {
            unreachable!("source event selection")
        };
        if low > 1 {
            next = Some(cursor.at(low - 1, 0));
        }
        let mut checked = 0;
        'events: for (n, row) in events.iter().enumerate() {
            let event = &row.event;
            if event.sequence < low {
                break;
            }
            if n == EVENT_LIMIT {
                next = Some(cursor.at(event.sequence, 0));
                break;
            }
            let offset = if event.sequence == cursor.sequence {
                cursor.ordinal
            } else {
                0
            };
            let refs = ReferencedAttachments::preceding(
                event,
                events.get(n + 1).map(|row| row.event.as_ref()),
            )
            .map_err(|e| RpcError::from_session_read(AgentError::Storage(e.to_string())))?;
            for (ordinal, file) in
                source_blocks(event, refs.as_ref()).filter(|(ordinal, _)| *ordinal >= offset)
            {
                if items.len() == limit || checked == PAGE_ITEMS {
                    next = Some(cursor.at(event.sequence, ordinal));
                    break 'events;
                }
                checked += 1;
                let size =
                    match AsRef::<dyn dim_agent_capabilities::host::SessionFilesService>::as_ref(
                        files,
                    )
                    .size(cursor.session.clone(), file.file_id.into(), cancel.clone())
                    .await
                    {
                        Ok(size) => size,
                        Err(e)
                            if matches!(
                                e.code,
                                SessionFileErrorCode::NotFound
                                    | SessionFileErrorCode::Missing
                                    | SessionFileErrorCode::Disappeared
                                    | SessionFileErrorCode::Invalid
                            ) =>
                        {
                            continue;
                        }
                        Err(e) => return Err(super::put_error(e)),
                    };
                items.push(SourceItem {
                    kind: if file.call_id.is_some() {
                        "generated_media"
                    } else {
                        "user_attachment"
                    },
                    event_id: event.id.clone(),
                    sequence: event.sequence,
                    created_at: event.create_at,
                    ordinal,
                    call_id: file.call_id.map(str::to_owned),
                    name: file.name.map(str::to_owned),
                    media_type: file.media_type.map(str::to_owned),
                    size,
                    file_id: file.file_id.into(),
                    read: SourceRead {
                        method: "attachment.read",
                        session_id: cursor.session.clone(),
                        file_id: file.file_id.into(),
                        offset: 0,
                    },
                });
            }
        }
    }
    Ok(SourcesResult {
        session_id: cursor.session,
        branch_id: cursor.branch,
        through: cursor.through,
        items,
        done: next.is_none(),
        next,
    })
}
