use super::*;
use dim_agent_capabilities::{file_storage::images::image_reference, file_storage::session_files};
use dim_agent_runtime::{
    QueryComparison, QueryFilter, QueryOperand, QueryOutput, QueryPage, QuerySelect, QuerySpec,
    TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::{
    AgentEvent, ContentBlock, EventKind, ImageSource, ImageSourceType, TimelinePosition,
    ToolContent, ToolContentBlock,
};
use std::num::NonZeroU64;

#[derive(Debug, Clone)]
pub(super) struct ImageLocation {
    event: String,
    result: Option<usize>,
    block: usize,
}

#[derive(Default)]
pub(super) struct Index {
    through: Option<u64>,
    pub images: HashMap<String, ImageLocation>,
    pub answers: HashMap<ReuseKey, (String, usize)>,
    calls: HashMap<(String, String), Input>,
    missing: Vec<(ImageLocation, ImageSource)>,
}

fn query(
    scope: TimelineQueryScope,
    through: Option<u64>,
    filter: Option<QueryFilter>,
    select: QuerySelect,
) -> TimelineQuery {
    let page = matches!(select, QuerySelect::Events).then_some(QueryPage {
        limit: NonZeroU64::new(64).unwrap(),
        after: None,
    });
    TimelineQuery {
        scope,
        through,
        from: None,
        include_publishing: false,
        query: QuerySpec {
            filter,
            select,
            group_by: vec![],
            pick: None,
            order_by: vec![],
        },
        page,
    }
}

async fn source(
    owner: &ImageUnderstanding,
    source: &ImageSource,
    cancel: &CancellationToken,
) -> Result<ImageSource, HostError> {
    if source.source_type == ImageSourceType::File {
        session_files::image(&owner.files, &owner.identity.session_id(), source, cancel).await
    } else {
        Ok(source.clone())
    }
}

pub(super) async fn index_source(
    images: &mut HashMap<String, ImageLocation>,
    pending_missing: &mut Vec<(ImageLocation, ImageSource)>,
    owner: &ImageUnderstanding,
    cancel: &CancellationToken,
    image: &ImageSource,
    location: ImageLocation,
) -> Result<(), HostError> {
    match source(owner, image, cancel).await {
        Ok(image) => {
            if let Some(reference) = image_reference(&image) {
                images.insert(reference, location);
            }
        }
        Err(HostError::Failed {
            kind: HostErrorKind::FileMissing,
            ..
        }) => pending_missing.push((location, image.clone())),
        Err(error) => return Err(error),
    }
    Ok(())
}

impl Index {
    pub async fn resolve_missing(
        &mut self,
        owner: &ImageUnderstanding,
        cancel: &CancellationToken,
    ) -> Result<(), HostError> {
        let mut index = 0;
        while index < self.missing.len() {
            let (location, image) = self.missing[index].clone();
            match source(owner, &image, cancel).await {
                Ok(image) => {
                    self.missing.remove(index);
                    if let Some(reference) = image_reference(&image) {
                        self.images.insert(reference, location);
                    }
                }
                Err(HostError::Failed {
                    kind: HostErrorKind::FileMissing,
                    ..
                }) => index += 1,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub async fn update(
        &mut self,
        owner: &ImageUnderstanding,
        branch: &str,
        cancel: &CancellationToken,
    ) -> Result<u64, HostError> {
        let head = owner
            .tree
            .read(
                branch.into(),
                query(TimelineQueryScope::Branch, None, None, QuerySelect::Count),
            )
            .await
            .map_err(|e| HostError::failed(e.to_string()))?
            .through;
        if self.through == Some(head) {
            return Ok(head);
        }
        let mut request = query(
            TimelineQueryScope::Chain,
            Some(head),
            Some(QueryFilter::In {
                value: QueryOperand::Field {
                    path: "kind".into(),
                },
                values: vec![
                    json!("input/message"),
                    json!("step/tool-call"),
                    json!("step/tool-result"),
                ],
            }),
            QuerySelect::Events,
        );
        if let Some(through) = self.through {
            request.from = Some(TimelinePosition {
                branch_id: branch.into(),
                sequence: through + 1,
            });
        }
        let mut pending_missing = Vec::new();
        loop {
            let reply = owner
                .tree
                .read(branch.into(), request.clone())
                .await
                .map_err(|e| HostError::failed(e.to_string()))?;
            let QueryOutput::Events { events } = reply.result else {
                unreachable!("image history selects events")
            };
            for item in events {
                match &item.event.kind {
                    EventKind::InputMessage(data) => {
                        if let Some(user) = &data.user {
                            for (block, content) in user.content.iter().enumerate() {
                                if let ContentBlock::Image { source: image } = content {
                                    index_source(
                                        &mut self.images,
                                        &mut pending_missing,
                                        owner,
                                        cancel,
                                        image,
                                        ImageLocation {
                                            event: item.event.id.clone(),
                                            result: None,
                                            block,
                                        },
                                    )
                                    .await?;
                                }
                            }
                        }
                    }
                    EventKind::ToolCall(data) if item.position.branch_id == branch => {
                        for call in &data.calls {
                            if call.name == TOOL
                                && let Ok(input) = serde_json::from_value::<Input>(
                                    serde_json::Value::Object(call.input.clone()),
                                )
                            {
                                self.calls
                                    .insert((item.event.id.clone(), call.id.clone()), input);
                            }
                        }
                    }
                    EventKind::ToolResult(data) => {
                        for (result, returned) in data.results.iter().enumerate() {
                            if let ToolContent::Blocks(blocks) = &returned.result.content {
                                for (block, content) in blocks.iter().enumerate() {
                                    if let ToolContentBlock::Image { source: image } = content {
                                        index_source(
                                            &mut self.images,
                                            &mut pending_missing,
                                            owner,
                                            cancel,
                                            image,
                                            ImageLocation {
                                                event: item.event.id.clone(),
                                                result: Some(result),
                                                block,
                                            },
                                        )
                                        .await?;
                                    }
                                }
                            }
                            if item.position.branch_id != branch {
                                continue;
                            }
                            let Some(call_event) = &data.call_event_id else {
                                continue;
                            };
                            let Some(input) = self
                                .calls
                                .remove(&(call_event.clone(), returned.call_id.clone()))
                            else {
                                continue;
                            };
                            if returned.result.is_error == Some(true) {
                                continue;
                            }
                            let Some(stamp) = returned
                                .result
                                .structured_content
                                .as_ref()
                                .and_then(|v| v.get("imageUnderstanding"))
                            else {
                                continue;
                            };
                            let Ok(stamp) = serde_json::from_value::<AnswerStamp>(stamp.clone())
                            else {
                                continue;
                            };
                            if stamp.version != VERSION {
                                continue;
                            }
                            self.answers.insert(
                                ReuseKey {
                                    image: input.image,
                                    question: input.question,
                                    provider: stamp.target.provider_id,
                                    model: stamp.target.model_id,
                                },
                                (item.event.id.clone(), result),
                            );
                        }
                    }
                    _ => {}
                }
            }
            let Some(next) = reply.next else {
                break;
            };
            request.page.as_mut().unwrap().after = Some(next);
        }
        self.missing.extend(pending_missing);
        self.through = Some(head);
        Ok(head)
    }
}

async fn event(
    owner: &ImageUnderstanding,
    branch: &str,
    through: u64,
    id: &str,
) -> Result<Arc<AgentEvent>, HostError> {
    let reply = owner
        .tree
        .read(
            branch.into(),
            query(
                TimelineQueryScope::Chain,
                Some(through),
                Some(QueryFilter::Compare {
                    left: QueryOperand::Field { path: "id".into() },
                    comparison: QueryComparison::Eq,
                    right: QueryOperand::Value { value: json!(id) },
                }),
                QuerySelect::Events,
            ),
        )
        .await
        .map_err(|e| HostError::failed(e.to_string()))?;
    let QueryOutput::Events { events } = reply.result else {
        unreachable!("image location selects events")
    };
    Ok(events
        .into_iter()
        .next()
        .expect("indexed event at its published cut")
        .event)
}

pub(super) async fn image(
    owner: &ImageUnderstanding,
    branch: &str,
    through: u64,
    location: &ImageLocation,
    cancel: &CancellationToken,
) -> Result<ImageSource, HostError> {
    let event = event(owner, branch, through, &location.event).await?;
    let image = match &event.kind {
        EventKind::InputMessage(data) => {
            let ContentBlock::Image { source } =
                &data.user.as_ref().expect("indexed user image").content[location.block]
            else {
                unreachable!("indexed image block")
            };
            source
        }
        EventKind::ToolResult(data) => {
            let ToolContent::Blocks(blocks) = &data.results
                [location.result.expect("indexed tool image")]
            .result
            .content
            else {
                unreachable!("indexed image blocks")
            };
            let ToolContentBlock::Image { source } = &blocks[location.block] else {
                unreachable!("indexed image block")
            };
            source
        }
        _ => unreachable!("indexed image event"),
    };
    source(owner, image, cancel).await
}

pub(super) async fn answer(
    owner: &ImageUnderstanding,
    branch: &str,
    through: u64,
    id: &str,
    result: usize,
) -> Result<ToolResult, HostError> {
    let event = event(owner, branch, through, id).await?;
    let EventKind::ToolResult(data) = &event.kind else {
        unreachable!("indexed tool answer")
    };
    Ok(data.results[result].result.clone())
}
