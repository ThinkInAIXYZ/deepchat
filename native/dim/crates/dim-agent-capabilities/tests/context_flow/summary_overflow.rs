use super::*;
use tokio::sync::Notify;

enum Reply {
    Reject(ModelFailureKind),
    CutOff,
    FullWindow,
    Summary(String),
    Wait,
}
use ModelFailureKind::{ContextTooLong, InvalidRequest, ServerError};
use Reply::*;

type Respond = dyn Fn(usize, &str) -> Reply + Send + Sync;

struct Provider {
    failures: std::sync::Mutex<Vec<ModelFailureKind>>,
    rejected_sizes: std::sync::Mutex<Vec<Option<f64>>>,
    requests: std::sync::Mutex<Vec<String>>,
    respond: Box<Respond>,
    waiting: Notify,
}

impl ModelDriver for Provider {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let text = transcript(&request);
        let reply = if text.contains("<transcript>\n") {
            let mut requests = self.requests.lock().unwrap();
            let reply = (self.respond)(requests.len(), &text);
            let rejected = matches!(reply, Reject(ContextTooLong)).then(|| {
                dim_agent_capabilities::context::model::window_facts(1_100_000, 64_000., &request)
                    .count_tokens(&request)
            });
            self.rejected_sizes.lock().unwrap().push(rejected);
            requests.push(text);
            reply
        } else {
            Summary("ok".into())
        };
        Box::pin(async move {
            let (text, stop) = match reply {
                Reject(kind) => {
                    self.failures.lock().unwrap().push(kind);
                    let status = Some(if kind == ServerError { 503 } else { 400 });
                    return Err(HostError::Failed {
                        message: "fixture context length exceeded".into(),
                        budget: None,
                        kind: HostErrorKind::Http { status, code: None },
                        model: Some(Box::new(ModelFailureFacts {
                            kind,
                            http_rejection: true,
                            status,
                            retry_after: Some(Duration::ZERO),
                            ..ModelFailureFacts::unknown(None)
                        })),
                        presentation: None,
                    });
                }
                Wait => {
                    self.waiting.notify_one();
                    cancel.cancelled().await;
                    return Err(HostError::Cancelled("stopped".into()));
                }
                CutOff => ("discard me".into(), Ok(ModelStopReason::MaxTokens)),
                FullWindow => (
                    "discard me".into(),
                    Err(HostError::Failed {
                        message: "The context window is full".into(),
                        budget: None,
                        kind: HostErrorKind::Other,
                        model: Some(Box::new(ModelFailureFacts {
                            kind: ModelFailureKind::OutputLimit,
                            provider_code: Some("model_context_window_exceeded".into()),
                            ..ModelFailureFacts::unknown(None)
                        })),
                        presentation: None,
                    }),
                ),
                Summary(text) => (text, Ok(ModelStopReason::EndTurn)),
            };
            Ok(Box::pin(futures_util::stream::iter([
                Ok(ModelChunk::MessageStart {
                    message_id: "reply".into(),
                }),
                Ok(ModelChunk::Text(text)),
                stop.map(|reason| ModelChunk::MessageStop {
                    message_id: "reply".into(),
                    reason,
                }),
            ])) as ModelStream)
        })
    }
}

async fn seeded(
    window: u64,
    output: u64,
    respond: impl Fn(usize, &str) -> Reply + Send + Sync + 'static,
    texts: &[&str],
) -> (MinimalHost, Session, Arc<Provider>) {
    with_summary(window, output, respond, texts, None).await
}

async fn fixed_prompt(
    window: u64,
    output: u64,
    respond: impl Fn(usize, &str) -> Reply + Send + Sync + 'static,
    texts: &[&str],
) -> (MinimalHost, Session, Arc<Provider>) {
    with_summary(window, output, respond, texts, Some("s".repeat(563).into())).await
}

async fn with_summary(
    window: u64,
    output: u64,
    respond: impl Fn(usize, &str) -> Reply + Send + Sync + 'static,
    texts: &[&str],
    system_prompt: Option<Arc<str>>,
) -> (MinimalHost, Session, Arc<Provider>) {
    let provider = Arc::new(Provider {
        failures: Default::default(),
        rejected_sizes: Default::default(),
        requests: Default::default(),
        respond: Box::new(respond),
        waiting: Notify::new(),
    });
    let (agent, session) = product_session_on(
        window,
        Arc::new(MockTools),
        provider.clone(),
        output,
        ProductSummaryStrategyConfig {
            system_prompt,
            ..Default::default()
        },
        SessionConfig::default(),
        None,
        Arc::new(Local),
        None,
        None,
    )
    .await;
    for text in texts {
        session
            .input(transcript_input(*text), "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    (agent, session, provider)
}

async fn compact(session: &Session) -> ContextCompactionResult {
    let mut published = session.publication("main").unwrap().watch();
    let command = session
        .line("main")
        .unwrap()
        .service::<AgentLoop>()
        .unwrap()
        .compact()
        .unwrap();
    tokio::time::timeout(FLOW_GUARD, async {
        loop {
            if let Some(data) = compaction_outcomes(session)
                .await
                .into_iter()
                .find(|d| d.command == Some(command))
            {
                return data.outcome;
            }
            published.changed().await.unwrap();
        }
    })
    .await
    .unwrap()
}

fn piece(text: &str) -> &str {
    text.split_once("<transcript>\n")
        .unwrap()
        .1
        .strip_suffix("\n</transcript>")
        .unwrap()
}

async fn rejected(bytes: usize, calls: usize, cause: &str) {
    let (agent, session, provider) = seeded(
        1_000_000,
        8_000,
        |_, _| Reject(ContextTooLong),
        &[&"x".repeat(bytes), "tail"],
    )
    .await;
    let before = projected(&session, "main").await;
    let ContextCompactionResult::Failed {
        error,
        diagnostics: Some(diagnostics),
    } = compact(&session).await
    else {
        panic!("expected a failed compaction")
    };
    assert_eq!(projected(&session, "main").await, before);
    assert_eq!(provider.requests.lock().unwrap().len(), calls);
    assert_eq!(diagnostics.model_call_count, calls as u64);
    assert_eq!(diagnostics.strategy.details["chunkCount"], 0);
    for part in [
        cause,
        "provider",
        "summary request",
        "too long",
        "transcript entry 1",
        "fixture context length exceeded",
    ] {
        assert!(error.contains(part), "{error}");
    }
    agent.close().await.unwrap();
}

#[tokio::test]
async fn rejections_spend_the_eight_extra_calls() {
    rejected(800_000, 8, "request budget").await;
}

#[tokio::test]
async fn a_rejected_minimum_piece_stops_immediately() {
    rejected(1_800, 1, "2 KiB").await;
}

#[tokio::test]
async fn an_invalid_parameter_on_the_smaller_request_is_terminal() {
    let (agent, session, provider) = seeded(
        1_000_000,
        8_000,
        |n, _| {
            Reject(if n == 0 {
                ContextTooLong
            } else {
                InvalidRequest
            })
        },
        &[&cjk(4000), "tail"],
    )
    .await;
    let before = projected(&session, "main").await;
    let ContextCompactionResult::Failed { error, .. } = compact(&session).await else {
        panic!("expected an invalid request")
    };
    assert_eq!(error, "fixture context length exceeded");
    assert_eq!(provider.requests.lock().unwrap().len(), 2);
    assert_eq!(projected(&session, "main").await, before);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn interruption_stops_the_split_before_the_next_piece() {
    let (agent, session, provider) = seeded(
        1_000_000,
        8_000,
        |n, _| if n == 0 { Reject(ContextTooLong) } else { Wait },
        &[&cjk(4000), "tail"],
    )
    .await;
    let before = projected(&session, "main").await;
    let attempt = compact(&session);
    tokio::pin!(attempt);
    tokio::select! {
        result = &mut attempt => panic!("no smaller request: {result:?}"),
        _ = provider.waiting.notified() => session.interrupt("main", "user stop".into()).unwrap(),
    };
    assert!(matches!(
        attempt.await,
        ContextCompactionResult::Cancelled { .. }
    ));
    assert_eq!(provider.requests.lock().unwrap().len(), 2);
    assert_eq!(projected(&session, "main").await, before);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_late_rejection_keeps_the_accepted_prefix_and_all_remaining_text() {
    let (agent, session, provider) = seeded(
        1_000_000,
        8_000,
        |n, _| match n {
            0 | 1 | 4 => Reject(ContextTooLong),
            _ => Summary(COMPLETE.replace("摘要", &format!("accepted-{n}"))),
        },
        &[&cjk(4000), &cjk(4000), &cjk(4000), &cjk(4000), "tail"],
    )
    .await;
    let result = compact(&session).await;
    let ContextCompactionResult::Completed { diagnostics, .. } = result else {
        panic!("{result:?}")
    };
    assert_eq!(diagnostics.strategy.details["compactedToolPayloadCount"], 0);
    let requests = provider.requests.lock().unwrap().clone();
    assert_eq!(diagnostics.model_call_count, requests.len() as u64);
    assert_eq!(
        diagnostics.strategy.details["chunkCount"],
        requests.len() - 3
    );
    assert!(requests[4].contains("accepted-3") && requests[5].contains("accepted-3"));
    let accepted = requests
        .iter()
        .enumerate()
        .filter(|(n, _)| !matches!(n, 0 | 1 | 4))
        .map(|(_, text)| piece(text))
        .collect::<String>();
    assert!(accepted == piece(&requests[0]));
    agent.close().await.unwrap();
}

#[tokio::test]
async fn output_cutoffs_leave_the_eight_calls_available_for_rejections() {
    let (agent, session, provider) = seeded(
        1_000_000,
        8_000,
        |n, text| {
            assert!(!text.contains("discard me"));
            if matches!(n, 0 | 2) {
                CutOff
            } else {
                Reject(ContextTooLong)
            }
        },
        &[&"x".repeat(800_000), "tail"],
    )
    .await;
    let before = projected(&session, "main").await;
    let ContextCompactionResult::Failed {
        error,
        diagnostics: Some(diagnostics),
    } = compact(&session).await
    else {
        panic!("expected the request limit")
    };
    assert!(error.contains("request budget"), "{error}");
    assert_eq!(provider.requests.lock().unwrap().len(), 10);
    assert_eq!(diagnostics.strategy.details["cutOffCount"], 2);
    assert_eq!(diagnostics.strategy.details["chunkCount"], 2);
    assert_eq!(diagnostics.model_call_count, 10);
    assert_eq!(projected(&session, "main").await, before);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_previous_summary_survives_a_rejected_request() {
    let (agent, session, provider) = seeded(
        1_000_000,
        8_000,
        |n, _| match n {
            0 => Summary(COMPLETE.replace("摘要", "prior state")),
            1 => Reject(ContextTooLong),
            _ => Summary(COMPLETE.replace("摘要", "merged")),
        },
        &[&cjk(1000), &cjk(4000)],
    )
    .await;
    assert!(matches!(
        compact(&session).await,
        ContextCompactionResult::Completed { .. }
    ));
    session
        .submit("tail".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    assert!(matches!(
        compact(&session).await,
        ContextCompactionResult::Completed { .. }
    ));
    let requests = provider.requests.lock().unwrap().clone();
    assert!(requests[1].contains("prior state") && requests[2].contains("prior state"));
    assert!(requests[3].contains("merged"));
    agent.close().await.unwrap();
}

#[tokio::test]
async fn the_second_pass_remembers_the_rejected_size() {
    let (agent, session, provider) = seeded(
        20_000,
        8_000,
        |n, text| {
            if n == 0 {
                Reject(ContextTooLong)
            } else if piece(text).contains("Assistant: ok") && !text.contains("yyyy") {
                Summary(COMPLETE.replace("摘要", &"S".repeat(13_000)))
            } else {
                Summary(COMPLETE.replace("摘要", "merged"))
            }
        },
        &[&"x".repeat(16_000), &"y".repeat(8_000)],
    )
    .await;
    let result = compact(&session).await;
    let ContextCompactionResult::Completed { diagnostics, .. } = result else {
        panic!("{result:?}")
    };
    let requests = provider.requests.lock().unwrap().clone();
    let replan = requests
        .iter()
        .find(|r| r.contains("yyyy"))
        .expect("the later cut includes the latest turn");
    assert!(replan.contains("SSSS"));
    let limit = provider.rejected_sizes.lock().unwrap()[0].unwrap() * 0.75;
    assert_eq!(payload_tokens(piece(replan)), limit.floor() / 4.);
    assert_packing(
        &provider,
        &[
            format!("User: {}\n\nAssistant: ok", "x".repeat(16_000)),
            format!("User: {}", "y".repeat(8_000)),
        ],
    );
    assert_eq!(diagnostics.model_call_count, requests.len() as u64);
    assert_eq!(
        diagnostics.strategy.details["chunkCount"],
        requests.len() - 1
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_full_window_discards_the_partial_summary_and_retries_both_halves() {
    let (agent, session, provider) = seeded(
        1_000_000,
        8_000,
        |n, _| match n {
            0 => FullWindow,
            1 => Summary(COMPLETE.replace("摘要", "first half")),
            _ => Summary(COMPLETE.replace("摘要", "merged")),
        },
        &[&"x".repeat(8_000), &"y".repeat(8_000), "tail"],
    )
    .await;
    let result = compact(&session).await;
    let ContextCompactionResult::Completed {
        diagnostics,
        replacement,
        ..
    } = result
    else {
        panic!("{result:?}")
    };
    assert_eq!(diagnostics.model_call_count, 3);
    assert_eq!(diagnostics.strategy.details["cutOffCount"], 1);
    assert_eq!(
        replacement,
        [
            summary_message(&COMPLETE.replace("摘要", "merged")),
            handoff()
        ]
    );
    {
        let requests = provider.requests.lock().unwrap();
        let [whole, first, second] = requests.as_slice() else {
            panic!("expected one full request and two halves")
        };
        assert_eq!([piece(first), piece(second)].join("\n\n"), piece(whole));
        assert!(second.contains("first half"));
        assert!(requests.iter().all(|text| !text.contains("discard me")));
    }
    agent.close().await.unwrap();
}

#[tokio::test]
async fn repeated_output_cutoffs_still_count_as_chunks() {
    let (agent, session, provider) = seeded(
        1_000_000,
        8_000,
        |_, text| {
            if piece(text).len() > 5_000 {
                CutOff
            } else {
                Summary(COMPLETE.replace("摘要", "complete"))
            }
        },
        &[&"x".repeat(64_000), "tail"],
    )
    .await;
    let result = compact(&session).await;
    let ContextCompactionResult::Completed { diagnostics, .. } = result else {
        panic!("{result:?}")
    };
    {
        let requests = provider.requests.lock().unwrap();
        let cutoffs = requests.iter().filter(|r| piece(r).len() > 5_000).count();
        assert!(cutoffs > 8);
        assert_eq!(diagnostics.strategy.details["cutOffCount"], cutoffs);
        assert_eq!(diagnostics.strategy.details["chunkCount"], requests.len());
        assert_eq!(diagnostics.model_call_count, requests.len() as u64);
    }
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_long_summary_cannot_force_the_remaining_history_into_minimum_pieces() {
    let turn = "x".repeat(360_000);
    let mut texts = vec![turn.as_str(); 10];
    texts.push("tail");
    let (agent, session, provider) = seeded(
        1_100_000,
        64_000,
        |_, text| {
            if text.len() > 30_000 * 4 {
                Reject(ContextTooLong)
            } else {
                Summary("S".repeat(25_000 * 4))
            }
        },
        &texts,
    )
    .await;
    let before = projected(&session, "main").await;
    let result = compact(&session).await;
    let (sent, rejected) = {
        let requests = provider.requests.lock().unwrap();
        (
            requests.len(),
            requests.iter().filter(|r| r.len() > 30_000 * 4).count(),
        )
    };
    assert!(
        rejected < 8 && sent > rejected && sent <= 40,
        "{sent} requests including {rejected} rejections"
    );
    let ContextCompactionResult::Failed {
        error,
        diagnostics: Some(diagnostics),
    } = result
    else {
        panic!("expected a failure when the earlier summary takes up too much space")
    };
    assert!(
        error.contains("earlier summary")
            && error.contains("transcript entry")
            && error.contains("fixture context length exceeded"),
        "{error}"
    );
    assert_eq!(diagnostics.model_call_count, sent as u64);
    assert_eq!(diagnostics.strategy.details["chunkCount"], sent - rejected);
    assert_eq!(projected(&session, "main").await, before);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn recovery_stops_when_the_earlier_summary_fills_the_window() {
    recovery_pressure::<63_100>().await;
}

#[tokio::test]
async fn recovery_stops_even_when_a_few_hundred_more_bytes_fit() {
    recovery_pressure::<62_880>().await;
}

async fn recovery_pressure<const BYTES: usize>() {
    let input = "x".repeat(63_300);
    let (agent, session, provider) = fixed_prompt(
        32_000,
        16_000,
        |_, text| {
            if text.len() > 63_300 {
                Reject(ContextTooLong)
            } else {
                Summary("S".repeat(BYTES))
            }
        },
        &[&input],
    )
    .await;
    let facts = compaction_outcomes(&session).await;
    let ContextCompactionResult::Failed {
        error,
        diagnostics: Some(d),
    } = &facts.last().unwrap().outcome
    else {
        panic!("expected recovery to stop")
    };
    assert_eq!(
        projected(&session, "main").await,
        [Message::text(Role::User, input)]
    );
    assert_eq!(provider.requests.lock().unwrap().len(), 2, "{error}");
    assert_eq!(d.model_call_count, 2);
    assert!(
        error.contains("provider")
            && error.contains("too long")
            && error.contains("earlier summary")
            && error.contains("transcript entry 1")
            && !error.contains("fixture"),
        "{error}"
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn exactly_one_quarter_of_the_learned_limit_is_enough_to_continue() {
    let (agent, session, provider) = fixed_prompt(
        32_000,
        16_000,
        |n, _| match n {
            0 => Reject(ContextTooLong),
            1 => Summary("S".repeat(51_343)),
            _ => Summary("merged".into()),
        },
        &[&"x".repeat(63_304)],
    )
    .await;
    let facts = compaction_outcomes(&session).await;
    assert!(
        matches!(
            &facts.last().unwrap().outcome,
            ContextCompactionResult::Completed { .. }
        ),
        "{facts:?}"
    );
    {
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert_eq!(payload_tokens(piece(&requests[2])), 2997.);
    }
    agent.close().await.unwrap();
}

async fn narrow_window(session: &Session, window: u64) {
    use dim_agent_capabilities::prompt::{Prompt, PromptConfigure};
    let mut model = adopted_selection(session);
    model
        .capability_snapshot
        .as_mut()
        .unwrap()
        .capabilities
        .context_window = window;
    session
        .line("main")
        .and_then(|owner| owner.service::<Prompt>())
        .unwrap()
        .configure(PromptConfigure {
            model: Some(model),
            ..Default::default()
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn small_messages_cannot_force_one_request_per_entry_after_a_rejection() {
    check_message_space(80, 20).await;
    check_message_space(500, 20).await;
    check_message_space(80, 1).await;
}

async fn check_message_space(bytes: usize, count: usize) {
    let first = "x".repeat(63_280);
    let short = "y".repeat(bytes);
    let mut texts = vec![short.as_str(); count];
    texts.insert(0, &first);
    texts.push("tail");
    let (agent, session, provider) = fixed_prompt(
        1_000_000,
        16_000,
        |n, _| match n {
            0 => Reject(ContextTooLong),
            1 => Summary("S".repeat(15_297)),
            2 => Summary("S".repeat(63_100)),
            _ => Summary("short".into()),
        },
        &texts,
    )
    .await;
    narrow_window(&session, 32_000).await;
    let before = projected(&session, "main").await;
    let result = compact(&session).await;
    if count == 1 {
        assert!(
            matches!(result, ContextCompactionResult::Completed { .. }),
            "{result:?}"
        );
        assert_eq!(provider.requests.lock().unwrap().len(), 4);
        agent.close().await.unwrap();
        return;
    }
    assert_eq!(provider.requests.lock().unwrap().len(), 3);
    let ContextCompactionResult::Failed {
        error,
        diagnostics: Some(d),
    } = result
    else {
        panic!("expected failure")
    };
    assert!(
        error.contains("earlier summary") && error.contains("transcript entry 3"),
        "{error}"
    );
    assert_eq!(d.strategy.details["compactedToolPayloadCount"], 0);
    assert_eq!(projected(&session, "main").await, before);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_blank_entry_after_an_early_failure_is_still_counted() {
    let text = "x".repeat(40_000);
    let (agent, session, provider) = seeded(
        1_000_000,
        16_000,
        |_, _| Reject(InvalidRequest),
        &[&text, &text, "  ", "last", "tail"],
    )
    .await;
    narrow_window(&session, 32_000).await;
    let result = compact(&session).await;
    let ContextCompactionResult::Failed {
        diagnostics: Some(d),
        ..
    } = result
    else {
        panic!("{result:?}")
    };
    assert_eq!(provider.requests.lock().unwrap().len(), 1);
    assert_eq!(d.strategy.details["droppedMessageCount"], 1);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_retry_after_seven_rejections_cannot_send_a_ninth_failure() {
    let (agent, session, provider) = seeded(
        1_000_000,
        8_000,
        |n, _| Reject(if n == 7 { ServerError } else { ContextTooLong }),
        &[&"x".repeat(800_000), "tail"],
    )
    .await;
    let before = projected(&session, "main").await;
    let result = compact(&session).await;
    let ContextCompactionResult::Failed {
        error,
        diagnostics: Some(d),
    } = result
    else {
        panic!("{result:?}")
    };
    assert_eq!(provider.requests.lock().unwrap().len(), 8);
    assert_eq!(
        *provider.failures.lock().unwrap(),
        [vec![ContextTooLong; 7], vec![ServerError]].concat()
    );
    assert!(error.contains("request budget"), "{error}");
    assert_eq!(d.model_call_count, 8);
    assert_eq!(projected(&session, "main").await, before);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn retries_in_the_second_pass_share_the_first_pass_budget() {
    let (agent, session, provider) = seeded(
        20_000,
        8_000,
        |n, text| match n {
            0..=5 => Reject(ServerError),
            6 => Reject(ContextTooLong),
            _ if text.contains("yyyy") => {
                Reject(if n == 10 { ServerError } else { ContextTooLong })
            }
            _ if piece(text).contains("Assistant: ok") => {
                Summary(COMPLETE.replace("摘要", &"S".repeat(13_000)))
            }
            _ => Summary(COMPLETE.replace("摘要", "merged")),
        },
        &[&"x".repeat(16_000), &"y".repeat(8_000)],
    )
    .await;
    let before = projected(&session, "main").await;
    let result = compact(&session).await;
    let ContextCompactionResult::Failed {
        error,
        diagnostics: Some(d),
    } = result
    else {
        panic!("{result:?}")
    };
    assert_eq!(
        *provider.failures.lock().unwrap(),
        [vec![ServerError; 6], vec![ContextTooLong, ServerError]].concat()
    );
    assert_eq!(provider.requests.lock().unwrap().len(), 11);
    assert!(error.contains("request budget"), "{error}");
    assert_eq!(d.model_call_count, 11);
    assert_eq!(projected(&session, "main").await, before);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn the_second_pass_keeps_the_half_size_probe_after_seven_failures() {
    let (agent, session, provider) = seeded(
        1_000_000,
        8_000,
        |n, text| match n {
            0..=5 => Reject(ServerError),
            _ if text.len() > 18_850 => Reject(ContextTooLong),
            _ if piece(text).contains("Assistant: ok") && !text.contains("yyyy") => {
                Summary(COMPLETE.replace("摘要", &"S".repeat(13_000)))
            }
            _ => Summary(COMPLETE.replace("摘要", "merged")),
        },
        &[&"x".repeat(26_000), &"y".repeat(8_000)],
    )
    .await;
    narrow_window(&session, 20_000).await;
    let before = projected(&session, "main").await;
    assert!(provider.requests.lock().unwrap().is_empty());
    let result = compact(&session).await;
    let ContextCompactionResult::Completed { diagnostics, .. } = result else {
        panic!("{result:?}")
    };
    assert_eq!(
        *provider.failures.lock().unwrap(),
        [vec![ServerError; 6], vec![ContextTooLong]].concat()
    );
    assert_eq!(diagnostics.model_call_count, 12);
    {
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 12);
        assert!(requests[10].contains("SSSS"));
        assert_eq!(
            [piece(&requests[10]), piece(&requests[11])].concat(),
            format!("User: {}", "y".repeat(8_000))
        );
    }
    assert_eq!(
        projected(&session, "main").await,
        [
            summary_message(&COMPLETE.replace("摘要", "merged")),
            handoff(),
            before.last().unwrap().clone()
        ]
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn retries_without_rejections_can_use_all_eight_extra_calls() {
    let text = "x".repeat(40_000);
    let (agent, session, provider) = seeded(
        1_000_000,
        16_000,
        |n, _| match n {
            0..=6 | 8 => Reject(ServerError),
            _ => Summary(COMPLETE.replace("摘要", "merged")),
        },
        &[&text, &text, "tail"],
    )
    .await;
    narrow_window(&session, 32_000).await;
    let result = compact(&session).await;
    assert!(
        matches!(result, ContextCompactionResult::Completed { .. }),
        "{result:?}"
    );
    assert_eq!(*provider.failures.lock().unwrap(), [ServerError; 8]);
    assert_eq!(provider.requests.lock().unwrap().len(), 10);
    agent.close().await.unwrap();
}

fn limited<const CAP: usize, const OUTPUT: usize>(_: usize, text: &str) -> Reply {
    if text.len() > CAP {
        Reject(ContextTooLong)
    } else {
        Summary(COMPLETE.replace(
            "摘要",
            &"S".repeat(OUTPUT - (COMPLETE.len() - "摘要".len())),
        ))
    }
}

fn payload_tokens(text: &str) -> f64 {
    (serde_json::to_vec(text).unwrap().len() - 2) as f64 / 4.
}

fn assert_packing(provider: &Provider, passes: &[String]) {
    let requests = provider.requests.lock().unwrap();
    let rejected_sizes = provider.rejected_sizes.lock().unwrap();
    let mut limit = 0.;
    let mut rejections = 0;
    let mut completed = 0;
    let mut accepted = String::new();
    for (i, text) in requests.iter().enumerate() {
        if let Some(size) = rejected_sizes[i] {
            limit = size * 0.75;
            rejections += 1;
            continue;
        }
        let part = piece(text);
        accepted.push_str(part);
        assert!(
            passes[completed].starts_with(&accepted),
            "request {i} changed the transcript"
        );
        if accepted == passes[completed] {
            accepted.clear();
            completed += 1;
        } else {
            let delta = payload_tokens(part);
            assert!(
                delta >= limit * 3. / 16.,
                "request {i} only carried {delta} tokens for L={limit}"
            );
        }
    }
    assert!(limit > 0.);
    assert_eq!(completed, passes.len());
    let total = passes.iter().map(|s| payload_tokens(s)).sum::<f64>();
    assert!(requests.len() as f64 <= 16. / 3. * total / limit + (passes.len() + rejections) as f64);
}

async fn packed<const CAP: usize, const OUTPUT: usize>(mut messages: Vec<String>, narrow: bool) {
    let expected = messages
        .iter()
        .map(|m| format!("User: {m}\n\nAssistant: ok"))
        .collect::<Vec<_>>()
        .join("\n\n");
    messages.push("tail".into());
    let texts = messages.iter().map(String::as_str).collect::<Vec<_>>();
    let (agent, session, provider) = if narrow {
        fixed_prompt(1_100_000, 16_000, limited::<CAP, OUTPUT>, &texts).await
    } else {
        seeded(1_100_000, 16_000, limited::<CAP, OUTPUT>, &texts).await
    };
    if narrow {
        narrow_window(&session, 32_000).await;
    }
    let result = compact(&session).await;
    let ContextCompactionResult::Completed { diagnostics, .. } = result else {
        panic!("{result:?}")
    };
    assert_eq!(diagnostics.strategy.details["compactedToolPayloadCount"], 0);
    let mut passes = vec![expected];
    if narrow {
        passes.push("User: tail".into());
        let messages = super::projected(&session, "main").await;
        let last = messages.last().unwrap();
        assert_eq!(last.role, Role::Assistant);
        assert!(matches!(&last.content, MessageContent::Parts(parts)
            if matches!(parts.as_slice(), [MessagePart::Text { text, .. }] if text == "ok")));
    }
    assert_packing(&provider, &passes);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn packed_requests_span_short_messages_and_skewed_paragraphs() {
    let long = format!("Header\n\n{}\n\nDone", "x".repeat(24_000));
    packed::<120_000, 71_000>(
        [long, "y".repeat(70)]
            .into_iter()
            .cycle()
            .take(24)
            .collect(),
        false,
    )
    .await;
    let mut messages = vec!["z".repeat(120_950)];
    messages.extend(vec![
        format!("{}\n\n{}", "H".repeat(94), "x".repeat(22_740));
        8
    ]);
    packed::<120_000, 71_000>(messages, false).await;
}

#[tokio::test]
async fn packed_requests_use_the_available_local_window() {
    let mut messages = vec!["x".repeat(63_304)];
    for _ in 0..5 {
        messages.extend([
            format!("Header\n\n{}\n\nDone", "x".repeat(12_000)),
            "k".into(),
        ]);
    }
    packed::<63_300, 50_000>(messages, true).await;
}

#[tokio::test]
async fn packed_requests_measure_escaped_text_and_split_at_character_boundaries() {
    let text = format!(
        "{}\n\n{}{}",
        "a".repeat(3700),
        "\u{1}".repeat(900),
        "中文🪴".repeat(1100)
    );
    packed::<35_000, 17_000>(vec![text; 8], false).await;
}

#[tokio::test]
async fn only_the_physical_window_can_truncate_a_single_message() {
    let entries = [
        format!("User: {}", "x".repeat(40_000)),
        "Assistant: ok".into(),
        format!(
            "User: {}\n[... truncated ...]\n{}",
            "y".repeat(31_645),
            "y".repeat(31_651)
        ),
        "Assistant: ok".into(),
        format!("User: {}", "z".repeat(10_000)),
        "Assistant: ok".into(),
    ];
    let expected = entries.join("\n\n");
    let mut ends = Vec::new();
    let mut end = 0;
    for entry in &entries {
        end += entry.len();
        ends.push(end);
        end += 2;
    }
    for (rejects, respond) in [
        (|_, _: &str| Summary("merged".into())) as fn(usize, &str) -> Reply,
        |n, _| {
            if n == 0 {
                Reject(ContextTooLong)
            } else {
                Summary("merged".into())
            }
        },
    ]
    .into_iter()
    .enumerate()
    {
        let (agent, session, provider) = fixed_prompt(
            1_000_000,
            16_000,
            respond,
            &[
                &"x".repeat(40_000),
                &"y".repeat(90_000),
                &"z".repeat(10_000),
                "tail",
            ],
        )
        .await;
        narrow_window(&session, 32_000).await;
        let result = compact(&session).await;
        let ContextCompactionResult::Completed { diagnostics, .. } = result else {
            panic!("{result:?}")
        };
        assert_eq!(diagnostics.strategy.details["compactedToolPayloadCount"], 1);
        assert_eq!(provider.failures.lock().unwrap().len(), rejects);
        let mut pos = 0;
        for request in provider.requests.lock().unwrap().iter().skip(rejects) {
            let part = piece(request);
            if ends.contains(&pos) && !part.starts_with('\n') {
                assert!(expected[pos..].starts_with("\n\n"));
                pos += 2;
            }
            assert!(
                expected[pos..].starts_with(part),
                "transcript differs at byte {pos}"
            );
            pos += part.len();
        }
        assert_eq!(pos, expected.len());
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn output_cutoffs_bound_each_retry_even_when_the_learned_limit_changes() {
    let (agent, session, provider) = seeded(
        20_000,
        8_000,
        |n, text| {
            assert!(!text.contains("discard me"));
            match n {
                0 | 3 => CutOff,
                1 | 2 => Reject(ContextTooLong),
                _ if piece(text).contains("Assistant: ok") && !text.contains("yyyy") => {
                    Summary(COMPLETE.replace("摘要", &"S".repeat(13_000)))
                }
                _ => Summary(COMPLETE.replace("摘要", "merged")),
            }
        },
        &[&"x".repeat(16_000), &"y".repeat(8_000)],
    )
    .await;
    let result = compact(&session).await;
    let ContextCompactionResult::Completed { diagnostics, .. } = result else {
        panic!("{result:?}")
    };
    let r = provider.requests.lock().unwrap().clone();
    assert_eq!(diagnostics.strategy.details["cutOffCount"], 2);
    assert_eq!(diagnostics.strategy.details["chunkCount"], r.len() - 2);
    assert_eq!(format!("{}{}", piece(&r[4]), piece(&r[5])), piece(&r[3]));
    let replan = r.iter().find(|s| s.contains("yyyy")).unwrap();
    assert!(replan.contains("SSSS") && piece(replan).len() <= 2048);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn an_empty_draft_cannot_be_replaced_by_a_repair() {
    let (agent, session, provider) = seeded(
        32_000,
        8_000,
        |_, _| Summary("## Current Task\n\n## Next Step\n".into()),
        &[&"seed".repeat(1500), "tail"],
    )
    .await;
    let before = projected(&session, "main").await;
    assert!(matches!(
        compact(&session).await,
        ContextCompactionResult::Failed { .. }
    ));
    assert_eq!(projected(&session, "main").await, before);
    assert_eq!(provider.requests.lock().unwrap().len(), 1);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn only_missing_sections_are_repaired_once_after_the_last_chunk() {
    for failure in ["failed", "truncated", ""] {
        let respond: fn(usize, &str) -> Reply = if failure == "truncated" {
            |n, _| match n {
                0 => Summary(DRAFT.into()),
                1 => CutOff,
                _ => panic!("extra repair"),
            }
        } else if !failure.is_empty() {
            |n, _| match n {
                0 => Summary(DRAFT.into()),
                1 => Reject(ServerError),
                _ => panic!("extra repair"),
            }
        } else {
            |n, text| match n {
                0 => Summary(DRAFT.into()),
                1 => {
                    assert!(text.contains("ship") && text.contains("seed"));
                    Summary("## Next Step\nverify\n## Key Paths\nsrc/main.rs\n## Ruled-Out Approaches\nretry failed\n## Completed Work\nwrong".into())
                }
                _ => panic!("extra repair"),
            }
        };
        const DRAFT: &str = "## Completed Work\nready\n~~~\n  ## Next Step\nfake\n~~~\n## User Rules\nNone.\n## 1) current task:\nship";
        let (agent, session, provider) =
            seeded(32_000, 8_000, respond, &[&"seed".repeat(1500), "tail"]).await;
        let ContextCompactionResult::Completed {
            replacement,
            diagnostics,
            ..
        } = compact(&session).await
        else {
            panic!("usable draft lost")
        };
        assert_eq!(provider.requests.lock().unwrap().len(), 2);
        assert_eq!(diagnostics.model_call_count, 2);
        assert_eq!(diagnostics.strategy.details["chunkCount"], 1);
        let MessageContent::Text(text) = &replacement[0].content else {
            unreachable!()
        };
        assert!(text.contains("## Completed Work\nready") && !text.contains("wrong"));
        assert!(text.find("ship").unwrap() < text.find("## Completed Work").unwrap());
        assert_eq!(text.contains("verify"), failure.is_empty());
        assert_eq!(text.matches("<dim-summary>").count(), 1);
        if !failure.is_empty() {
            assert_eq!(
                diagnostics.strategy.details["missingSections"],
                serde_json::json!(["Next Step", "Key Paths", "Ruled-Out Approaches"])
            );
        } else {
            assert!(
                diagnostics
                    .strategy
                    .details
                    .get("missingSections")
                    .is_none()
            );
        }
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn consecutive_compactions_keep_numbered_items_until_explicitly_withdrawn() {
    for (rule, obsolete, failed) in [
        ("Keep <api> & names", "Use staging", "Retry hit a timeout"),
        ("保留 <api> 和名称", "用预发布环境", "重试超时"),
    ] {
        let seed = format!(
            "{rule}\n{obsolete}\nsrc/a.rs\n{failed}\n{}",
            "x".repeat(5000)
        );
        let (agent, session, provider) = seeded(
            32_000, 8_000,
            |n, text| {
                let (task, next, rule, obsolete, failed, done) = if text.contains("保留") {
                    ("发布", "验证", "保留 <api> 和名称", "用预发布环境", "重试超时", "构建")
                } else {
                    ("ship", "verify", "Keep <api> & names", "Use staging", "Retry hit a timeout", "build")
                };
                let head = format!("## Current Task\n{task}\n## Next Step\n{next}");
                match n {
                    0 => Summary(format!("{head}\n## User Rules\n- {rule}\n- [R2] {obsolete}\n## Key Paths\n- src/a.rs\n## Ruled-Out Approaches\n- {failed}\n## Completed Work\n{done}")),
                    1 => {
                        assert!(text.contains("[R3]") && text.contains("[P1]") && text.contains("[F1]"));
                        Summary(format!("{head}\n## User Rules\n- {rule}\n## Completed Work\n{done}\n## Withdrawn\nR2"))
                    }
                    2 => Summary(head),
                    3 => Reject(InvalidRequest),
                    _ => panic!("extra repair"),
                }
            },
            &[&seed, "tail"],
        ).await;
        for round in 0..3 {
            if round > 0 {
                for text in ["filler".repeat(1000), "tail".into()] {
                    session.input(transcript_input(text), "main").await.unwrap();
                    session.idle("main").await.unwrap();
                }
            }
            let ContextCompactionResult::Completed {
                replacement,
                diagnostics,
                ..
            } = compact(&session).await
            else {
                panic!("missing summary")
            };
            assert_eq!(diagnostics.model_call_count, if round == 2 { 2 } else { 1 });
            let messages = projected(&session, "main").await;
            assert_eq!(messages[0], replacement[0]);
            let MessageContent::Text(text) = &messages[0].content else {
                unreachable!()
            };
            for expected in [
                rule.replace("<api> &", "&lt;api&gt; &amp;")
                    .replace("<api>", "&lt;api&gt;")
                    .as_str(),
                "src/a.rs",
                failed,
                "[R3]",
                "[P1]",
                "[F1]",
            ] {
                assert_eq!(text.matches(expected).count(), 1, "{text}");
            }
            assert_eq!(text.contains(obsolete), round == 0);
            assert!(!text.contains("## Withdrawn"));
            assert_eq!(text.matches("<dim-summary>").count(), 1);
        }
        assert_eq!(provider.requests.lock().unwrap().len(), 4);
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn restarted_numbering_keeps_unrelated_items_and_unanchored_shortenings() {
    fn items(chinese: bool) -> [&'static str; 6] {
        if chinese {
            [
                "保留所有公开接口",
                "保留公开接口",
                "先跑测试",
                "不要推送",
                "编译超时",
                "缓存已损坏",
            ]
        } else {
            [
                "Keep all public APIs",
                "Keep public APIs",
                "Run tests first",
                "Never push",
                "Build timed out",
                "Invalid cache",
            ]
        }
    }
    for chinese in [false, true] {
        let [original, short, second, new, failed, other] = items(chinese);
        let seed = format!("{original}\n{second}\n{failed}\n{}", "x".repeat(5000));
        let (agent, session, provider) = seeded(
            32_000, 8_000,
            |n, text| {
                let [original, short, second, new, failed, other] = items(text.contains("保留"));
                let (rules, path, failure) = match n {
                    0 => (format!("[R1] {original}\n- [R2] {second}"), "src/api.rs", failed),
                    1 => (format!("[R1] {new}"), "src/a.rs", other),
                    2 => (format!("[R1] {short}"), "src/a.rs", other),
                    _ => panic!("unexpected repair"),
                };
                Summary(format!("## Current Task\nship\n## Next Step\nverify\n## User Rules\n- {rules}\n## Key Paths\n- [P1] {path}\n## Ruled-Out Approaches\n- [F1] {failure}\n## Completed Work\nNone."))
            },
            &[&seed, "tail"],
        ).await;
        for round in 0..3 {
            if round > 0 {
                for text in ["filler".repeat(1000), "tail".into()] {
                    session.input(transcript_input(text), "main").await.unwrap();
                    session.idle("main").await.unwrap();
                }
            }
            let ContextCompactionResult::Completed { replacement, .. } = compact(&session).await
            else {
                panic!("missing summary")
            };
            let MessageContent::Text(text) = &replacement[0].content else {
                unreachable!()
            };
            if round > 0 {
                assert!(
                    text.contains(&format!("[R3] {original}\n- [R2] {second}")),
                    "{text}"
                );
                assert!(text.contains("[P1] src/a.rs\n- [P2] src/api.rs"), "{text}");
                assert!(
                    text.contains(&format!("[F1] {other}\n- [F2] {failed}")),
                    "{text}"
                );
                assert_eq!(text.matches("[R").count(), 2 + round);
                assert_eq!(text.matches("[P").count(), 2);
                assert_eq!(text.matches("[F").count(), 2);
                if round == 1 {
                    assert!(text.contains(&format!("[R1] {new}")));
                } else {
                    assert!(text.contains(&format!("[R1] {short}\n- [R4] {new}")));
                }
            }
        }
        assert_eq!(provider.requests.lock().unwrap().len(), 3);
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn rewrites_keep_both_versions_until_an_explicit_withdrawal() {
    for port in ["Port", "端口"] {
        let seed = format!("{port} 3000\n{}", "x".repeat(5000));
        let (agent, session, provider) = seeded(
            32_000, 8_000,
            |n, text| {
                let port = if text.contains("端口") { "端口" } else { "Port" };
                let (rules, path, failure) = match n {
                    0 => (format!("[R1] {port} 3000\n- [R2] API\n- [R3] UTF-8"), "src/api.rs", "Timeout"),
                    1 => (format!("[R1] {port} 4000\n- [R2] API"), "src/a.rs", "Timeout after 5s"),
                    2 => ("[R1] TLS\n- [R2] API\n- [R7] UTF-8".into(), "src/a.rs", "Timeout after 5s"),
                    _ => panic!("unexpected repair"),
                };
                Summary(format!("## Current Task\nship\n## Next Step\nverify\n## User Rules\n- {rules}\n## Key Paths\n- [P1] {path}\n- [P2] README.md\n## Ruled-Out Approaches\n- [F1] {failure}\n- [F2] EIO\n## Completed Work\nNone."))
            },
            &[&seed, "tail"],
        ).await;
        for round in 0..3 {
            if round > 0 {
                for text in ["filler".repeat(1000), "tail".into()] {
                    session.input(transcript_input(text), "main").await.unwrap();
                    session.idle("main").await.unwrap();
                }
            }
            let ContextCompactionResult::Completed { replacement, .. } = compact(&session).await
            else {
                panic!("missing summary")
            };
            let MessageContent::Text(text) = &replacement[0].content else {
                unreachable!()
            };
            if round > 0 {
                let expected = if round == 1 {
                    format!("[R1] {port} 4000\n- [R2] API\n- [R4] {port} 3000\n- [R3] UTF-8")
                } else {
                    format!(
                        "[R1] TLS\n- [R2] API\n- [R7] UTF-8\n- [R8] {port} 4000\n- [R4] {port} 3000"
                    )
                };
                assert!(text.contains(&expected), "{text}");
                assert_eq!(text.matches("[R").count(), 3 + round);
                assert_eq!(text.matches("UTF-8").count(), 1);
                assert!(text.contains("[P1] src/a.rs\n- [P2] README.md\n- [P3] src/api.rs"));
                assert!(text.contains("[F1] Timeout after 5s\n- [F2] EIO\n- [F3] Timeout"));
                assert_eq!(text.matches("[F").count(), 3);
            }
        }
        assert_eq!(provider.requests.lock().unwrap().len(), 3);
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn only_carryovers_are_limited_and_long_items_stay_whole() {
    let (agent,session,_) = seeded(128_000, 12_000, |n,_| {
        if n > 0 {return Summary(COMPLETE.into());}
        let entries = |label| (1..=30).map(|n| format!("- {label} {n}\n")).collect::<String>();
        Summary(format!("## Current Task\nship\n## Next Step\nverify\n## User Rules\n{}- start{}end\n## Key Paths\n{}## Ruled-Out Approaches\n{}## Completed Work\ntested", entries("rule"), "读".repeat(500), entries("path"), entries("failure")))
    }, &[&"seed".repeat(6000), "tail"]).await;
    let ContextCompactionResult::Completed {
        replacement,
        diagnostics,
        ..
    } = compact(&session).await
    else {
        panic!("missing summary")
    };
    let MessageContent::Text(text) = &replacement[0].content else {
        unreachable!()
    };
    assert_eq!(diagnostics.model_call_count, 1);
    for (prefix, count) in [("[R", 31), ("[P", 30), ("[F", 30)] {
        assert_eq!(text.matches(prefix).count(), count, "{text}");
    }
    assert!(text.contains(&format!("start{}end", "读".repeat(500))));
    let text = compact_more(&session).await;
    for (prefix, count) in [("[R", 16), ("[P", 24), ("[F", 12)] {
        assert_eq!(text.matches(prefix).count(), count, "{text}");
    }
    assert!(text.contains("[R1] rule 1") && !text.contains("[R17]"));
    assert!(!text.contains("start"));
    agent.close().await.unwrap();
}

#[tokio::test]
async fn an_unanchored_edit_cannot_reverse_a_prohibition() {
    for (rule, opposite) in [("不要推送", "要推送"), ("Do not push", "Do push")] {
        let seed = format!("{rule}\n{}", "x".repeat(5000));
        let (agent, session, _) = seeded(
            32_000,
            8_000,
            |n, text| {
                let pair = if text.contains("不要") {
                    ["不要推送", "要推送"]
                } else {
                    ["Do not push", "Do push"]
                };
                Summary(COMPLETE.replace(
                    "## User Rules\nNone.",
                    &format!("## User Rules\n- [R1] {}", pair[n]),
                ))
            },
            &[&seed, "tail"],
        )
        .await;
        assert!(matches!(
            compact(&session).await,
            ContextCompactionResult::Completed { .. }
        ));
        let text = compact_more(&session).await;
        assert!(
            text.contains(&format!("[R1] {opposite}\n- [R2] {rule}")),
            "{text}"
        );
        agent.close().await.unwrap();
    }
}

async fn compact_more(session: &Session) -> String {
    for text in ["filler".repeat(1000), "tail".into()] {
        session.input(transcript_input(text), "main").await.unwrap();
        session.idle("main").await.unwrap();
    }
    let result = compact(session).await;
    let ContextCompactionResult::Completed { replacement, .. } = result else {
        panic!("{result:?}")
    };
    let MessageContent::Text(text) = &replacement[0].content else {
        unreachable!()
    };
    text.clone()
}

#[tokio::test]
async fn repeated_numbers_in_a_draft_do_not_replace_new_rules() {
    let (agent, session, _) = seeded(
        32_000,
        8_000,
        |n, _| {
            let more = if n == 0 {
                ""
            } else {
                "\n- [R2] Run tests\n## User Rules\n- [R2] Never push"
            };
            Summary(COMPLETE.replace(
                "## User Rules\nNone.",
                &format!("## User Rules\n- [R1] Keep API{more}"),
            ))
        },
        &[&"seed".repeat(1500), "tail"],
    )
    .await;
    assert!(matches!(
        compact(&session).await,
        ContextCompactionResult::Completed { .. }
    ));
    let text = compact_more(&session).await;
    assert!(
        text.contains("[R1] Keep API\n- [R2] Run tests\n  ## User Rules\n- [R3] Never push"),
        "{text}"
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn moving_an_old_number_suspends_withdrawals_for_that_list() {
    let (agent, session, _) = seeded(
        32_000,
        8_000,
        |n, _| {
            let rules = if n == 0 {
                "- [R1] staging\n- [R2] local"
            } else {
                "- [R1] local"
            };
            let draft =
                COMPLETE.replace("## User Rules\nNone.", &format!("## User Rules\n{rules}"));
            Summary(if n == 0 {
                draft
            } else {
                format!("{draft}\n## Withdrawn\nR1")
            })
        },
        &[&"seed".repeat(1500), "tail"],
    )
    .await;
    assert!(matches!(
        compact(&session).await,
        ContextCompactionResult::Completed { .. }
    ));
    let text = compact_more(&session).await;
    assert_eq!(text.matches("local").count(), 1, "{text}");
    assert!(
        text.contains("- [R2] local\n- [R3] staging") && !text.contains("## Withdrawn"),
        "{text}"
    );
    agent.close().await.unwrap();
}

#[tokio::test]
async fn repair_cannot_undo_or_extend_primary_withdrawals() {
    let (agent, session, provider) = seeded(
        32_000,
        8_000,
        |n, _| match n {
            0 => Summary(
                COMPLETE
                    .replace("## User Rules\nNone.", "## User Rules\n- [R1] Use staging\n- [R2] Never deploy")
                    .replace("## Ruled-Out Approaches\nNone.", "## Ruled-Out Approaches\n- [F1] Retry"),
            ),
            1 => Summary("## Current Task\nship\n## Next Step\ntest\n## User Rules\n- [R2] Never deploy\n## Key Paths\nNone.\n## Withdrawn\nR1 F1".into()),
            2 => Summary("## Ruled-Out Approaches\n- [F1] Retry\n## Completed Work\ndone\n## Withdrawn\nR2".into()),
            _ => panic!("unexpected repair"),
        },
        &[&"seed".repeat(1500), "tail"],
    )
    .await;
    assert!(matches!(
        compact(&session).await,
        ContextCompactionResult::Completed { .. }
    ));
    let text = compact_more(&session).await;
    assert!(
        text.contains("- [R2] Never deploy") && text.contains("## Completed Work\ndone"),
        "{text}"
    );
    assert!(
        !text.contains("Use staging") && !text.contains("Withdrawn"),
        "{text}"
    );
    assert!(text.contains("## Ruled-Out Approaches\nNone."), "{text}");
    assert_eq!(provider.requests.lock().unwrap().len(), 3);
    agent.close().await.unwrap();
}

#[tokio::test]
async fn list_code_and_nested_items_survive_three_compactions() {
    let (agent, session, provider) = seeded(
        64_000,
        8_000,
        |n, _| {
            let path = format!("src/{}file.rs", "z".repeat(600));
            let extra = if n == 0 {
                format!(
                    "## User Rules\n- Keep config\n~~~toml\n## Next Step\nmode = 1\n{}\n~~~\n    - Never publish\n    [private]\n    target = local\n## Key Paths\n    - {path}\n## Ruled-Out Approaches\n~~~\nbuild --release\n~~~",
                    "limit = 2\n".repeat(18)
                )
            } else {
                format!("## Key Paths\n- {path}")
            };
            Summary(format!(
                "## Current Task\nship\n## Next Step\nverify\n{extra}\n## Completed Work\nNone."
            ))
        },
        &[&"seed".repeat(3000), "tail"],
    )
    .await;
    assert!(matches!(
        compact(&session).await,
        ContextCompactionResult::Completed { .. }
    ));
    for _ in 0..2 {
        let text = compact_more(&session).await;
        assert!(
            text.contains("[R1] Keep config\n  ~~~toml\n  ## Next Step\n  mode = 1"),
            "{text}"
        );
        assert!(
            text.contains("      - Never publish\n      [private]\n      target = local"),
            "{text}"
        );
        assert!(
            text.contains("[F1] ~~~\n  build --release\n  ~~~"),
            "{text}"
        );
        assert_eq!(text.matches("limit = 2").count(), 18);
        assert_eq!(text.matches("[R").count(), 1);
        let path = format!("src/{}file.rs", "z".repeat(600));
        assert!(
            text.contains(&format!("[P2] {path}\n- [P1] - {path}")),
            "{text}"
        );
        assert_eq!(text.matches("[P").count(), 2);
        assert_eq!(text.matches("~~~").count(), 4);
    }
    {
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        for text in &requests[1..] {
            assert!(text.contains("mode = 1") && text.contains("target = local"));
            assert!(text.contains("build --release"));
        }
    }
    agent.close().await.unwrap();
}

#[tokio::test]
async fn an_oversized_repair_keeps_the_usable_draft_and_its_missing_sections() {
    let (agent, session, provider) = seeded(
        32_000,
        8_000,
        |n, _| match n {
            0 => Summary(
                COMPLETE
                    .split_once("## Completed Work")
                    .unwrap()
                    .0
                    .to_owned(),
            ),
            1 => Summary(format!("## Completed Work\n{}", "z".repeat(7000))),
            _ => panic!("extra repair"),
        },
        &[&"seed".repeat(1500), "tail"],
    )
    .await;
    let result = compact(&session).await;
    let ContextCompactionResult::Completed {
        replacement,
        diagnostics,
        ..
    } = result
    else {
        panic!("{result:?}")
    };
    assert_eq!(provider.requests.lock().unwrap().len(), 2);
    assert_eq!(
        diagnostics.strategy.details["missingSections"],
        serde_json::json!(["Completed Work"])
    );
    assert!(!format!("{replacement:?}").contains("zzz"));
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_rejection_disables_repair_across_both_passes() {
    let (agent, session, provider) = seeded(
        1_000_000,
        8_000,
        |n, text| match n {
            0..=5 => Reject(ServerError),
            6 => Reject(ContextTooLong),
            _ => {
                let task = if piece(text).contains("Assistant: ok") && !text.contains("yyyy") {
                    "S".repeat(13_000)
                } else {
                    "merged".to_owned()
                };
                Summary(
                    COMPLETE
                        .split_once("## Completed Work")
                        .unwrap()
                        .0
                        .replace("摘要", &task),
                )
            }
        },
        &[&"x".repeat(26_000), &"y".repeat(8_000)],
    )
    .await;
    narrow_window(&session, 20_000).await;
    let result = compact(&session).await;
    let ContextCompactionResult::Completed { diagnostics, .. } = result else {
        panic!("{result:?}")
    };
    assert_eq!(
        *provider.failures.lock().unwrap(),
        [vec![ServerError; 6], vec![ContextTooLong]].concat()
    );
    assert_eq!(diagnostics.model_call_count, 12);
    assert!(diagnostics.strategy.details.get("repairCount").is_none());
    assert_eq!(
        diagnostics.strategy.details["missingSections"],
        serde_json::json!(["Completed Work"])
    );
    {
        let requests = provider.requests.lock().unwrap();
        assert_eq!(
            [piece(&requests[10]), piece(&requests[11])].concat(),
            format!("User: {}", "y".repeat(8_000))
        );
    }
    agent.close().await.unwrap();
}

#[tokio::test]
async fn a_missing_section_does_not_prevent_splitting_the_second_pass() {
    for missing in [false, true] {
        let (agent, session, provider) = seeded(
            1_000_000,
            8_000,
            move |n, text| {
                if n < 6 || (text.contains("SSSS") && piece(text).contains("xxxx")) {
                    return Reject(ServerError);
                }
                if text.contains("yyyy") && text.len() > 20_500 {
                    return Reject(ContextTooLong);
                }
                let task = if n == 6 {
                    "S".repeat(11_500)
                } else {
                    "merged".into()
                };
                let draft = if missing {
                    COMPLETE.split_once("## Completed Work").unwrap().0
                } else {
                    COMPLETE
                };
                Summary(draft.replace("摘要", &task))
            },
            &[&"x".repeat(16_000), &"y".repeat(11_000)],
        )
        .await;
        narrow_window(&session, 20_000).await;
        let result = compact(&session).await;
        let ContextCompactionResult::Completed { diagnostics, .. } = result else {
            panic!("{result:?}")
        };
        assert_eq!(diagnostics.model_call_count, 10);
        assert!(diagnostics.strategy.details.get("repairCount").is_none());
        assert_eq!(
            *provider.failures.lock().unwrap(),
            [vec![ServerError; 6], vec![ContextTooLong]].concat()
        );
        {
            let requests = provider.requests.lock().unwrap();
            assert_eq!(
                [piece(&requests[8]), piece(&requests[9])].concat(),
                format!("User: {}", "y".repeat(11_000))
            );
        }
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn repair_never_turns_a_successful_primary_summary_into_a_failure() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Case {
        Clean,
        Rejected,
        CutOff,
        LargeDraft,
        LargeRepair,
    }
    for failures in 0..=7 {
        for case in [
            Case::Clean,
            Case::Rejected,
            Case::CutOff,
            Case::LargeDraft,
            Case::LargeRepair,
        ] {
            let mut baseline = None;
            for missing in [false, true] {
                let (agent, session, provider) = seeded(
                    32_000,
                    8_000,
                    move |n, text| {
                        if n < failures {
                            return Reject(ServerError);
                        }
                        if n == failures {
                            match case {
                                Case::Rejected => return Reject(ContextTooLong),
                                Case::CutOff => return CutOff,
                                _ => {}
                            }
                        }
                        if text.contains("## Current Task")
                            && !matches!(case, Case::Rejected | Case::CutOff)
                        {
                            return if case == Case::LargeRepair {
                                Summary(format!("## Completed Work\n{}", "z".repeat(12_000)))
                            } else {
                                Reject(ServerError)
                            };
                        }
                        let draft = if missing {
                            COMPLETE.split_once("## Completed Work").unwrap().0
                        } else {
                            COMPLETE
                        };
                        let task = if case == Case::LargeDraft {
                            "s".repeat(11_000)
                        } else {
                            "ship".into()
                        };
                        Summary(draft.replace("摘要", &task))
                    },
                    &[&"x".repeat(16_000), "tail"],
                )
                .await;
                let result = compact(&session).await;
                let completed = matches!(result, ContextCompactionResult::Completed { .. });
                if let Some(expected) = baseline {
                    assert_eq!(
                        completed, expected,
                        "{case:?} failures={failures} {result:?}"
                    );
                } else {
                    assert!(
                        completed || (case == Case::Rejected && failures == 7),
                        "{case:?} {failures} {result:?}"
                    );
                    baseline = Some(completed);
                }
                if let ContextCompactionResult::Completed { diagnostics, .. } = result {
                    let repair =
                        missing && failures == 0 && matches!(case, Case::Clean | Case::LargeRepair);
                    assert_eq!(
                        diagnostics.strategy.details.get("repairCount").is_some(),
                        repair,
                        "{case:?} failures={failures}"
                    );
                    assert_eq!(
                        diagnostics
                            .strategy
                            .details
                            .get("missingSections")
                            .is_some(),
                        missing
                    );
                    assert_eq!(
                        provider.requests.lock().unwrap().len(),
                        diagnostics.model_call_count as usize
                    );
                }
                agent.close().await.unwrap();
            }
        }
    }
}

#[path = "path_recovery.rs"]
mod path_recovery;
