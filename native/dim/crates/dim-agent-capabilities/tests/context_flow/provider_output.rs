use super::*;
use dim_agent_types::ProviderResponseOutput;

fn fixed(events: Vec<EventKind>) -> ContextHistory {
    let events: Vec<_> = events
        .into_iter()
        .enumerate()
        .map(|(index, kind)| {
            Arc::new(AgentEvent {
                id: format!("event-{}", index + 2),
                sequence: index as u64 + 2,
                create_at: index as u64,
                tags: None,
                parent_call_id: None,
                kind,
            })
        })
        .collect();
    ContextHistory {
        positions: events
            .iter()
            .map(|event| TimelinePosition {
                branch_id: "main".into(),
                sequence: event.sequence,
            })
            .collect(),
        events,
        checkpoint: None,
        ancestry: Vec::new(),
    }
}

fn output(text: &str, signature: &str) -> ProviderResponseOutput {
    ProviderResponseOutput {
        model_id: "deepseek-flash".into(),
        endpoint: "https://api.deepseek.com/responses".into(),
        items: vec![
            serde_json::json!({
                "type": "reasoning",
                "id": format!("r-{text}"),
                "signature": signature
            })
            .as_object()
            .unwrap()
            .clone(),
        ],
    }
}

fn model_content(turn: &str, request: &str, text: &str, signature: &str) -> EventKind {
    EventKind::ModelContent(ModelContentData {
        turn_id: turn.into(),
        request_id: request.into(),
        content: vec![MessagePart::Text {
            provider_metadata: None,
            text: text.into(),
            start_time: None,
            end_time: None,
        }],
        response_output: Some(output(text, signature)),
    })
}

#[test]
fn compaction_replays_the_record_only_on_retained_messages() {
    let context = fixed(vec![
        EventKind::BranchStart(BranchStartData {
            parent: None,
            create_event: None,
        }),
        EventKind::InputMessage(InputMessageData::text("one", Some(InputMode::Queue))),
        EventKind::InputConsumed(InputConsumedData {
            input_id: "event-3".into(),
        }),
        EventKind::TurnStart(TurnStartData {
            turn_id: "t1".into(),
        }),
        EventKind::ModelStart(StepData {
            turn_id: "t1".into(),
            request_id: "r1".into(),
        }),
        EventKind::Text(DeltaData {
            turn_id: "t1".into(),
            request_id: "r1".into(),
            delta: "答案一".into(),
        }),
        model_content("t1", "r1", "答案一", "sig-one"),
        EventKind::ModelOutputEnd(ModelOutputEndData {
            turn_id: "t1".into(),
            request_id: "r1".into(),
            outcome: ModelOutputOutcome::Completed {
                finish_reason: FinishReason::EndTurn,
            },
        }),
        EventKind::TurnEnd(TurnEndData {
            turn_id: "t1".into(),
            outcome: TurnOutcome::Completed {
                reason: "done".into(),
            },
        }),
        EventKind::InputMessage(InputMessageData::text("two", Some(InputMode::Queue))),
        EventKind::InputConsumed(InputConsumedData {
            input_id: "event-11".into(),
        }),
        EventKind::TurnStart(TurnStartData {
            turn_id: "t2".into(),
        }),
        EventKind::ModelStart(StepData {
            turn_id: "t2".into(),
            request_id: "r2".into(),
        }),
        EventKind::Text(DeltaData {
            turn_id: "t2".into(),
            request_id: "r2".into(),
            delta: "答案二".into(),
        }),
        model_content("t2", "r2", "答案二", "sig-two"),
        EventKind::ModelOutputEnd(ModelOutputEndData {
            turn_id: "t2".into(),
            request_id: "r2".into(),
            outcome: ModelOutputOutcome::Completed {
                finish_reason: FinishReason::EndTurn,
            },
        }),
        EventKind::TurnEnd(TurnEndData {
            turn_id: "t2".into(),
            outcome: TurnOutcome::Completed {
                reason: "done".into(),
            },
        }),
        super::checkpoint_projection::completed("event-11", "summary", 19, Vec::new()),
    ]);
    let history = project_context_history(&context).unwrap();
    let assistants: Vec<_> = history
        .iter()
        .filter_map(|entry| match entry.message.role {
            Role::Assistant => Some(&entry.message),
            _ => None,
        })
        .collect();
    assert_eq!(assistants.len(), 1, "the replaced turn is compacted away");
    let record = assistants[0]
        .response_output
        .as_ref()
        .expect("the retained message keeps its replay record");
    assert_eq!(record.items[0]["signature"], "sig-two");
    assert!(
        history.iter().all(|entry| entry.position.sequence >= 11),
        "only the messages from retain_from onward replay"
    );
}

#[test]
fn a_page_boundary_between_content_and_output_end_keeps_the_record() {
    let context = fixed(vec![
        EventKind::BranchStart(BranchStartData {
            parent: None,
            create_event: None,
        }),
        EventKind::InputMessage(InputMessageData::text("one", Some(InputMode::Queue))),
        EventKind::InputConsumed(InputConsumedData {
            input_id: "event-3".into(),
        }),
        EventKind::TurnStart(TurnStartData {
            turn_id: "t1".into(),
        }),
        EventKind::ModelStart(StepData {
            turn_id: "t1".into(),
            request_id: "r1".into(),
        }),
        EventKind::Text(DeltaData {
            turn_id: "t1".into(),
            request_id: "r1".into(),
            delta: "答案".into(),
        }),
        model_content("t1", "r1", "答案", "sig-one"),
        EventKind::ModelOutputEnd(ModelOutputEndData {
            turn_id: "t1".into(),
            request_id: "r1".into(),
            outcome: ModelOutputOutcome::Completed {
                finish_reason: FinishReason::EndTurn,
            },
        }),
        EventKind::TurnEnd(TurnEndData {
            turn_id: "t1".into(),
            outcome: TurnOutcome::Completed {
                reason: "done".into(),
            },
        }),
    ]);
    let whole = project_history(&context.events, "main").unwrap();
    let assistant = |history: &[dim_agent_capabilities::history::HistoryEntry]| {
        history
            .iter()
            .find(|entry| entry.message.role == Role::Assistant)
            .unwrap()
            .message
            .clone()
    };
    let expected = assistant(&whole);
    let record = expected
        .response_output
        .as_ref()
        .expect("the whole projection settles the record");
    assert_eq!(record.items[0]["signature"], "sig-one");

    let boundary = context
        .events
        .iter()
        .position(|event| matches!(event.kind, EventKind::ModelContent(_)))
        .unwrap()
        + 1;
    let first =
        dim_agent_capabilities::history::project_batch(&context.events[..boundary], None, "main")
            .unwrap();
    let second = dim_agent_capabilities::history::project_batch(
        &context.events[boundary..],
        Some(&first.state),
        "main",
    )
    .unwrap();
    let mut paged = first.history;
    paged.extend(second.history);
    assert_eq!(
        paged.len(),
        whole.len(),
        "the page split places the same entries"
    );
    assert_eq!(
        assistant(&paged),
        expected,
        "a split between content and output end loses nothing"
    );
}
