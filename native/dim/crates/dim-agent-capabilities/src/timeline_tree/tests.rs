use super::*;
use serde_json::json;

fn event(sequence: u64, kind: EventKind) -> Arc<AgentEvent> {
    Arc::new(AgentEvent {
        id: format!("event-{sequence}"),
        sequence,
        create_at: 1_750_000_000_000 + sequence,
        tags: None,
        parent_call_id: None,
        kind,
    })
}
fn call(sequence: u64, id: &str, name: &str, input: serde_json::Value) -> Arc<AgentEvent> {
    event(
        sequence,
        EventKind::ToolUse(ToolUseData {
            turn_id: "turn".into(),
            request_id: "request".into(),
            call: ToolCall {
                id: id.into(),
                name: name.into(),
                input: input.as_object().cloned().unwrap_or_default(),
            },
        }),
    )
}
fn result(sequence: u64, id: &str, is_error: bool) -> Arc<AgentEvent> {
    event(
        sequence,
        EventKind::ToolResult(ToolResultData {
            turn_id: "turn".into(),
            request_id: "request".into(),
            call_event_id: Some("call-event".into()),
            results: vec![ToolCallResult {
                call_id: id.into(),
                result: if is_error {
                    ToolResult::error("refused")
                } else {
                    ToolResult::text("Sent to main.")
                },
            }],
        }),
    )
}
fn line() -> LineView {
    LineView {
        role: Some(LineRole::Tool),
        parent: Some("main".into()),
        ..LineView::default()
    }
}

#[test]
fn only_a_delivered_steer_silences_the_turn_end() {
    let steer = json!({"action":"message","to":"main","mode":"steer","content":"done"});
    let mut refused = line();
    BranchLine::fold(&mut refused, &call(1, "call", "branch", steer.clone()));
    assert_eq!(refused.steering, Some(("turn".into(), "call".into())));
    BranchLine::fold(&mut refused, &result(2, "call", true));
    assert_eq!(
        refused.steered, None,
        "a refused call wrote nothing to the parent"
    );
    let mut delivered = line();
    BranchLine::fold(&mut delivered, &call(1, "call", "branch", steer));
    BranchLine::fold(&mut delivered, &result(2, "call", false));
    assert_eq!(delivered.steered.as_deref(), Some("turn"));
}

fn page(sequence: u64, id: &str, next: Option<u64>, is_error: bool) -> Arc<AgentEvent> {
    let mut result = if is_error {
        ToolResult::error("refused")
    } else {
        ToolResult::text(format!(
            r#"{{"items":[],"nextCursor":{next:?},"done":false}}"#
        ))
    };
    if let Some(next) = next {
        result.structured_content = json!({"items": [], "nextCursor": next, "done": false})
            .as_object()
            .cloned();
    }
    event(
        sequence,
        EventKind::ToolResult(ToolResultData {
            turn_id: "turn".into(),
            request_id: "request".into(),
            call_event_id: Some("call-event".into()),
            results: vec![ToolCallResult {
                call_id: id.into(),
                result,
            }],
        }),
    )
}

#[test]
fn the_fold_keeps_the_next_cursor_of_each_successful_read() {
    let mut view = line();
    BranchLine::fold(
        &mut view,
        &call(
            1,
            "call",
            "branch",
            json!({"action":"read","branch":"main"}),
        ),
    );
    assert_eq!(view.reads.get("call").map(String::as_str), Some("main"));
    BranchLine::fold(&mut view, &page(2, "call", Some(42), false));
    assert_eq!(view.cursors.get("main"), Some(&42));
    assert!(view.reads.is_empty());
    BranchLine::fold(
        &mut view,
        &call(
            3,
            "failed",
            "branch",
            json!({"action":"read","branch":"main"}),
        ),
    );
    BranchLine::fold(&mut view, &page(4, "failed", Some(99), true));
    assert_eq!(
        view.cursors.get("main"),
        Some(&42),
        "a refused read moves no cursor"
    );
    BranchLine::fold(
        &mut view,
        &call(
            5,
            "elsewhere",
            "branch",
            json!({"action":"read","branch":"other"}),
        ),
    );
    BranchLine::fold(&mut view, &page(6, "elsewhere", Some(7), false));
    assert_eq!(view.cursors.get("other"), Some(&7));
    assert_eq!(view.cursors.get("main"), Some(&42), "cursors are per line");
}

#[test]
fn a_parent_block_starts_after_the_read_cursor_the_last_block_and_the_opening() {
    let mut view = line();
    view.cursors.insert("main".into(), 5);
    assert_eq!(parent_from(&view, "main", 1), 5);
    assert_eq!(
        parent_from(&view, "other", 8),
        8,
        "activity before the opening is not news"
    );
    view.parent_told = 6;
    assert_eq!(parent_from(&view, "main", 1), 6);
    assert_eq!(parent_from(&view, "main", 9), 9, "the opening is a floor");
    let text = crate::context::block::element(
        "dim-branch-parent",
        &[("branch", "main"), ("head", "6"), ("after", "5")],
        "Line main has new activity.",
    );
    BranchLine::fold(
        &mut view,
        &event(
            7,
            EventKind::InputMessage(InputMessageData {
                blocks: vec![crate::context::block::raw(text, Some(parent_key()))],
                mode: Some(InputMode::Append),
                ..InputMessageData::default()
            }),
        ),
    );
    assert_eq!(view.parent_told, 6, "the block's head is folded");
    assert_eq!(view.parent_input.as_deref(), Some("event-7"));
    assert!(!parent_due(&view), "a held block is not written over");
    view.held.clear();
    assert!(parent_due(&view));
    view.ending = true;
    assert!(!parent_due(&view), "an ending line gets no block");
}
