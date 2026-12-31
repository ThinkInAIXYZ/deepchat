use crate::file_storage::images::{ImageDestination, RequestImageBudget};
use crate::file_storage::images::{
    REQUEST_IMAGE_FORMATS, image_reference, image_reference_or_placeholder, takes_image_format,
};
use crate::host::{HostError, HostErrorKind, SessionFiles};
use base64::Engine;
use dim_agent_types::*;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const NO_IMAGE_INPUT: &str = "[Image omitted: the current model does not accept images.]";

enum Routed {
    Keep,
    Resolved(ImageSource),
    Text(String),
}

pub(super) async fn adapt(
    request: &Arc<ModelRequest>,
    files: Option<&SessionFiles>,
    destination: ImageDestination<'_>,
    cancel: &CancellationToken,
) -> Result<Arc<ModelRequest>, HostError> {
    let mut budget = RequestImageBudget::new(
        request
            .capability_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.capabilities.input_limits),
    );
    let route = ImageRoute {
        request,
        files,
        destination,
        cancel,
    };
    route.messages(Some(&mut budget)).await
}

pub(super) async fn without_history_pixels(
    request: &Arc<ModelRequest>,
    cancel: &CancellationToken,
) -> Result<Arc<ModelRequest>, HostError> {
    ImageRoute {
        request,
        files: None,
        destination: ImageDestination::default(),
        cancel,
    }
    .messages(None)
    .await
}

struct ImageRoute<'a> {
    request: &'a Arc<ModelRequest>,
    files: Option<&'a SessionFiles>,
    destination: ImageDestination<'a>,
    cancel: &'a CancellationToken,
}

impl ImageRoute<'_> {
    async fn messages(
        &self,
        mut budget: Option<&mut RequestImageBudget>,
    ) -> Result<Arc<ModelRequest>, HostError> {
        let messages = &self.request.messages;
        let latest = self.request.operator_message().filter(|&index| {
            messages
                .get(index)
                .is_some_and(|message| message.role == Role::User)
        });
        let order = latest.filter(|_| budget.is_some()).into_iter().chain(
            (0..messages.len())
                .rev()
                .filter(|index| Some(*index) != latest),
        );
        let mut changed = None;
        for index in order {
            if let Some(message) = self
                .replace_images(
                    &messages[index],
                    budget.as_deref_mut(),
                    Some(index) == latest,
                )
                .await?
            {
                changed.get_or_insert_with(|| messages.clone())[index] = Arc::new(message);
            }
        }
        Ok(match changed {
            Some(messages) => Arc::new(ModelRequest {
                messages,
                ..(**self.request).clone()
            }),
            None => self.request.clone(),
        })
    }

    async fn replace_images(
        &self,
        message: &Message,
        mut budget: Option<&mut RequestImageBudget>,
        required: bool,
    ) -> Result<Option<Message>, HostError> {
        let MessageContent::Parts(parts) = &message.content else {
            return Ok(None);
        };
        let mut replacements = Vec::new();
        for (index, part) in parts.iter().enumerate() {
            let replacement = match part {
                MessagePart::Image { source } => {
                    match self.route(source, budget.as_deref_mut(), required).await? {
                        Routed::Keep => None,
                        Routed::Resolved(source) => Some(MessagePart::Image { source }),
                        Routed::Text(text) => Some(MessagePart::Text {
                            provider_metadata: None,
                            text,
                            start_time: None,
                            end_time: None,
                        }),
                    }
                }
                MessagePart::ToolResult {
                    tool_use_id,
                    content: ToolContent::Blocks(blocks),
                    structured_content,
                    is_error,
                } => {
                    let mut replacements = Vec::new();
                    for (index, block) in blocks.iter().enumerate() {
                        let ToolContentBlock::Image { source } = block else {
                            continue;
                        };
                        match self.route(source, budget.as_deref_mut(), required).await? {
                            Routed::Keep => {}
                            Routed::Resolved(source) => {
                                replacements.push((index, ToolContentBlock::Image { source }));
                            }
                            Routed::Text(text) => {
                                replacements.push((index, ToolContentBlock::Text { text }));
                            }
                        }
                    }
                    (!replacements.is_empty()).then(|| MessagePart::ToolResult {
                        tool_use_id: tool_use_id.clone(),
                        content: ToolContent::Blocks(replace_selected(blocks, replacements)),
                        structured_content: structured_content.clone(),
                        is_error: *is_error,
                    })
                }
                _ => None,
            };
            if let Some(part) = replacement {
                replacements.push((index, part));
            }
        }
        Ok((!replacements.is_empty()).then(|| Message {
            role: message.role,
            content: MessageContent::Parts(replace_selected(parts, replacements)),
            response_output: message.response_output.clone(),
        }))
    }

    async fn route(
        &self,
        source: &ImageSource,
        budget: Option<&mut RequestImageBudget>,
        required: bool,
    ) -> Result<Routed, HostError> {
        crate::context::policy::check_cancel(self.cancel)?;
        let Some(budget) = budget else {
            return Ok(if source.source_type == ImageSourceType::Base64 {
                Routed::Text(image_reference_or_placeholder(source))
            } else {
                Routed::Keep
            });
        };
        let vision = self
            .request
            .capability_snapshot
            .as_ref()
            .is_none_or(|snapshot| snapshot.capabilities.vision);
        let resolved = if source.source_type == ImageSourceType::File && sendable(source) {
            match crate::file_storage::session_files::resolve(
                self.request,
                self.files,
                source,
                self.cancel,
            )
            .await
            {
                Ok(resolved) => Some(resolved),
                Err(HostError::Failed {
                    kind: HostErrorKind::FileMissing,
                    ..
                }) if !required => {
                    return Ok(Routed::Text(
                        crate::file_storage::images::MISSING_STORED_FILE.into(),
                    ));
                }
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        let source = resolved.as_ref().unwrap_or(source);
        if vision
            && sendable(source)
            && takes_image_format(
                self.destination.protocol,
                self.destination.preset,
                &source.media_type,
            )
        {
            match budget.include(source.data.as_ref().map_or(0, String::len)) {
                Ok(()) => return Ok(resolved.map_or(Routed::Keep, Routed::Resolved)),
                Err(error) if required => return Err(error.into()),
                Err(_) => {}
            }
        }
        Ok(Routed::Text(if vision {
            image_reference_or_placeholder(source)
        } else {
            image_reference(source).unwrap_or_else(|| NO_IMAGE_INPUT.into())
        }))
    }
}

fn replace_selected<T: Clone>(values: &[T], replacements: Vec<(usize, T)>) -> Vec<T> {
    let mut replacements = replacements.into_iter().peekable();
    values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            if replacements.peek().is_some_and(|(at, _)| *at == index) {
                replacements.next().unwrap().1
            } else {
                value.clone()
            }
        })
        .collect()
}

fn sendable(source: &ImageSource) -> bool {
    REQUEST_IMAGE_FORMATS.contains(&source.media_type.as_str())
        && match source.source_type {
            ImageSourceType::File => source.file_id.as_ref().is_some_and(|id| !id.is_empty()),
            ImageSourceType::Base64 => source.data.as_deref().is_some_and(|data| {
                !data.is_empty()
                    && base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .is_ok()
            }),
            ImageSourceType::Url => false,
        }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{
        SessionFileError, SessionFileErrorCode, SessionFilesService, StoredSessionFile,
    };
    use std::collections::{HashMap, HashSet};
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Files {
        opened: AtomicUsize,
        failures: Mutex<HashMap<String, SessionFileErrorCode>>,
        empty: Mutex<HashSet<String>>,
    }

    impl Files {
        fn new() -> Self {
            Self {
                opened: AtomicUsize::new(0),
                failures: Mutex::new(HashMap::new()),
                empty: Mutex::new(HashSet::new()),
            }
        }
        fn failing(self, id: &str, code: SessionFileErrorCode) -> Self {
            self.failures.lock().unwrap().insert(id.into(), code);
            self
        }
        fn empty_file(self, id: &str) -> Self {
            self.empty.lock().unwrap().insert(id.into());
            self
        }
    }

    impl SessionFilesService for Files {
        fn read(
            &self,
            _: String,
            file_id: String,
            offset: u64,
            _: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, SessionFileError>> + Send + '_>> {
            if let Some(&code) = self.failures.lock().unwrap().get(&file_id) {
                return Box::pin(async move {
                    Err(SessionFileError {
                        code,
                        message: match code {
                            SessionFileErrorCode::NotFound => "Session file not found".into(),
                            SessionFileErrorCode::Missing => "Session file is missing".into(),
                            _ => "the stored file is unavailable".into(),
                        },
                    })
                });
            }
            if self.empty.lock().unwrap().contains(&file_id) && offset == 0 {
                return Box::pin(async move { Ok(Vec::new()) });
            }
            if offset == 0 {
                self.opened.fetch_add(1, Ordering::SeqCst);
            }
            Box::pin(async move {
                Ok(if offset == 0 {
                    vec![b'x'; 100]
                } else {
                    Vec::new()
                })
            })
        }

        fn put(
            &self,
            _: String,
            _: String,
            _: Vec<u8>,
            _: CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<StoredSessionFile, SessionFileError>> + Send + '_>>
        {
            unimplemented!("the test only reads files")
        }

        fn register(
            &self,
            _: String,
            _: PathBuf,
        ) -> Pin<Box<dyn Future<Output = Result<(), SessionFileError>> + Send + '_>> {
            unimplemented!("the test only reads files")
        }

        fn owns(
            &self,
            _: String,
            _: PathBuf,
        ) -> Pin<Box<dyn Future<Output = Result<bool, SessionFileError>> + Send + '_>> {
            unimplemented!("the test only reads files")
        }

        fn owned_paths(
            &self,
            _: String,
        ) -> Pin<Box<dyn Future<Output = Result<Vec<PathBuf>, SessionFileError>> + Send + '_>>
        {
            unimplemented!("the test only reads files")
        }
    }

    fn file_image(id: &str) -> ImageSource {
        ImageSource {
            source_type: ImageSourceType::File,
            media_type: "image/png".into(),
            data: None,
            url: None,
            file_id: Some(id.into()),
        }
    }

    fn session_request(messages: Vec<Message>, turn_input: Option<TurnInput>) -> Arc<ModelRequest> {
        let mut request = ModelRequest::new("provider", "model", messages);
        request.capability_snapshot = Some(ModelCapabilitySnapshot {
            target: ModelId {
                provider_id: request.provider_id.clone(),
                model_id: request.model_id.clone(),
            },
            capabilities: ModelCapabilities {
                vision: true,
                ..ModelCapabilities::with_limits(32_000, 4096)
            },
            reasoning: None,
            service_tier: None,
        });
        request.metadata = Some(RequestMetadata {
            session_id: Some("owner".into()),
            turn_input,
            ..Default::default()
        });
        Arc::new(request)
    }

    #[tokio::test]
    async fn the_encoded_image_budget_stops_adaptation_before_the_remaining_images() {
        let opened = Arc::new(Files::new());
        let files = SessionFiles::new(opened.clone());
        let mut request = ModelRequest::new(
            "provider",
            "model",
            vec![Message {
                role: Role::User,
                content: MessageContent::Parts(vec![
                    MessagePart::Image {
                        source: file_image("first"),
                    },
                    MessagePart::Image {
                        source: file_image("second"),
                    },
                ]),
                response_output: None,
            }],
        );
        request.capability_snapshot = Some(ModelCapabilitySnapshot {
            target: ModelId {
                provider_id: request.provider_id.clone(),
                model_id: request.model_id.clone(),
            },
            capabilities: ModelCapabilities {
                vision: true,
                input_limits: Some(ModelInputLimits {
                    max_request_bytes: std::num::NonZeroU32::new(128),
                    ..Default::default()
                }),
                ..ModelCapabilities::with_limits(32_000, 4096)
            },
            reasoning: None,
            service_tier: None,
        });
        request.metadata = Some(RequestMetadata {
            session_id: Some("owner".into()),
            turn_input: Some(TurnInput::Operator(0)),
            ..Default::default()
        });
        let error = adapt(
            &Arc::new(request),
            Some(&files),
            ImageDestination::default(),
            &CancellationToken::new(),
        )
        .await
        .expect_err("the first image exceeds the encoded-image budget");
        assert!(
            error.to_string().contains("Model request images exceed"),
            "the failure names the budget: {error}"
        );
        assert_eq!(
            opened.opened.load(Ordering::SeqCst),
            1,
            "adaptation stops before the remaining image is read"
        );
    }

    #[tokio::test]
    async fn a_lost_historical_image_becomes_placeholder_text() {
        let files = Arc::new(Files::new().failing("lost", SessionFileErrorCode::Missing));
        let request = session_request(
            vec![
                Message {
                    role: Role::User,
                    content: MessageContent::Parts(vec![
                        MessagePart::Image {
                            source: file_image("kept"),
                        },
                        MessagePart::Image {
                            source: file_image("lost"),
                        },
                    ]),
                    response_output: None,
                },
                Message {
                    role: Role::User,
                    content: MessageContent::Parts(vec![MessagePart::Text {
                        provider_metadata: None,
                        text: "operator text".into(),
                        start_time: None,
                        end_time: None,
                    }]),
                    response_output: None,
                },
            ],
            Some(TurnInput::Operator(1)),
        );
        let adapted = adapt(
            &request,
            Some(&SessionFiles::new(files)),
            ImageDestination::default(),
            &CancellationToken::new(),
        )
        .await
        .expect("a lost historical image is omitted, not fatal");
        let MessageContent::Parts(parts) = &adapted.messages[0].content else {
            panic!("the adapted message keeps parts")
        };
        assert!(matches!(&parts[0], MessagePart::Image { .. }));
        match &parts[1] {
            MessagePart::Text { text, .. } => {
                assert_eq!(text, crate::file_storage::images::MISSING_STORED_FILE)
            }
            part => panic!("the lost image became {part:?}"),
        }
    }

    #[tokio::test]
    async fn a_lost_tool_result_image_becomes_placeholder_text() {
        let files = Arc::new(Files::new().failing("lost", SessionFileErrorCode::Missing));
        let request = session_request(
            vec![
                Message {
                    role: Role::User,
                    content: MessageContent::Parts(vec![MessagePart::ToolResult {
                        tool_use_id: "tool-1".into(),
                        content: ToolContent::Blocks(vec![
                            ToolContentBlock::Image {
                                source: file_image("kept"),
                            },
                            ToolContentBlock::Image {
                                source: file_image("lost"),
                            },
                        ]),
                        structured_content: None,
                        is_error: None,
                    }]),
                    response_output: None,
                },
                Message {
                    role: Role::User,
                    content: MessageContent::Parts(vec![MessagePart::Text {
                        provider_metadata: None,
                        text: "operator text".into(),
                        start_time: None,
                        end_time: None,
                    }]),
                    response_output: None,
                },
            ],
            Some(TurnInput::Operator(1)),
        );
        let adapted = adapt(
            &request,
            Some(&SessionFiles::new(files)),
            ImageDestination::default(),
            &CancellationToken::new(),
        )
        .await
        .expect("a lost tool image is omitted, not fatal");
        let MessageContent::Parts(parts) = &adapted.messages[0].content else {
            panic!("the adapted message keeps parts")
        };
        let MessagePart::ToolResult {
            content: ToolContent::Blocks(blocks),
            ..
        } = &parts[0]
        else {
            panic!("the tool result keeps blocks")
        };
        assert!(matches!(&blocks[0], ToolContentBlock::Image { .. }));
        match &blocks[1] {
            ToolContentBlock::Text { text } => {
                assert_eq!(text, crate::file_storage::images::MISSING_STORED_FILE)
            }
            block => panic!("the lost tool image became {block:?}"),
        }
    }

    #[tokio::test]
    async fn a_lost_current_input_image_fails_naming_the_attachment() {
        let files = Arc::new(Files::new().failing("lost", SessionFileErrorCode::Missing));
        let request = session_request(
            vec![Message {
                role: Role::User,
                content: MessageContent::Parts(vec![MessagePart::Image {
                    source: file_image("lost"),
                }]),
                response_output: None,
            }],
            Some(TurnInput::Operator(0)),
        );
        let error = adapt(
            &request,
            Some(&SessionFiles::new(files)),
            ImageDestination::default(),
            &CancellationToken::new(),
        )
        .await
        .expect_err("a lost image in the current input fails the request");
        assert!(
            error.to_string().contains("lost"),
            "the failure names the attachment: {error}"
        );
    }

    #[tokio::test]
    async fn an_unowned_historical_image_keeps_failing_instead_of_being_omitted() {
        let files = Arc::new(Files::new().failing("foreign", SessionFileErrorCode::NotFound));
        let request = session_request(
            vec![
                Message {
                    role: Role::User,
                    content: MessageContent::Parts(vec![MessagePart::Image {
                        source: file_image("foreign"),
                    }]),
                    response_output: None,
                },
                Message {
                    role: Role::User,
                    content: MessageContent::Parts(vec![MessagePart::Text {
                        provider_metadata: None,
                        text: "operator text".into(),
                        start_time: None,
                        end_time: None,
                    }]),
                    response_output: None,
                },
            ],
            Some(TurnInput::Operator(1)),
        );
        let error = adapt(
            &request,
            Some(&SessionFiles::new(files)),
            ImageDestination::default(),
            &CancellationToken::new(),
        )
        .await
        .expect_err("a file the Session does not own fails the request");
        assert_eq!(
            error.to_string(),
            "Session file not found",
            "the file message is the stored one, without the id: {error}"
        );
        assert!(!error.to_string().contains("[Image omitted"), "{error}");
    }

    #[tokio::test]
    async fn an_io_error_keeps_failing_instead_of_omitting_the_image() {
        let files = Arc::new(Files::new().failing("broken", SessionFileErrorCode::Storage));
        let request = session_request(
            vec![
                Message {
                    role: Role::User,
                    content: MessageContent::Parts(vec![MessagePart::Image {
                        source: file_image("broken"),
                    }]),
                    response_output: None,
                },
                Message {
                    role: Role::User,
                    content: MessageContent::Parts(vec![MessagePart::Text {
                        provider_metadata: None,
                        text: "operator text".into(),
                        start_time: None,
                        end_time: None,
                    }]),
                    response_output: None,
                },
            ],
            Some(TurnInput::Operator(1)),
        );
        let error = adapt(
            &request,
            Some(&SessionFiles::new(files)),
            ImageDestination::default(),
            &CancellationToken::new(),
        )
        .await
        .expect_err("an I/O error still fails the request");
        assert!(error.to_string().contains("unavailable"), "{error}");
        assert!(!error.to_string().contains("[Image omitted"), "{error}");
    }

    #[tokio::test]
    async fn an_empty_stored_image_becomes_the_existing_placeholder() {
        let files = Arc::new(Files::new().empty_file("empty"));
        let request = session_request(
            vec![Message {
                role: Role::User,
                content: MessageContent::Parts(vec![MessagePart::Image {
                    source: file_image("empty"),
                }]),
                response_output: None,
            }],
            None,
        );
        let adapted = adapt(
            &request,
            Some(&SessionFiles::new(files)),
            ImageDestination::default(),
            &CancellationToken::new(),
        )
        .await
        .expect("an empty image is omitted, not fatal");
        let MessageContent::Parts(parts) = &adapted.messages[0].content else {
            panic!("the adapted message keeps parts")
        };
        let MessagePart::Text { text, .. } = &parts[0] else {
            panic!("the empty image became {parts:?}")
        };
        assert_eq!(
            text,
            "[Image omitted: the image cannot be sent to this model.]"
        );
    }
}
