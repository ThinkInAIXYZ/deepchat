use dim_agent_types::*;
use serde_json::{Value, json};

#[test]
fn internal_controls_use_the_common_event_envelope() {
    let cases = [
        (
            EventKind::StopInterrupt(StopInterruptData {
                reason: "user stop".into(),
                scope: InterruptScope::Turn,
            }),
            "stop/interrupt",
            json!({"type":"stop","name":"interrupt","data":{"reason":"user stop","scope":"turn"}}),
        ),
        (
            EventKind::StopInterrupt(StopInterruptData {
                reason: "closing".into(),
                scope: InterruptScope::Branch,
            }),
            "stop/interrupt",
            json!({"type":"stop","name":"interrupt","data":{"reason":"closing","scope":"branch"}}),
        ),
        (
            EventKind::ApprovalRequest(ApprovalRequestData {
                approval_id: "approval".into(),
                source: ApprovalSource::Tool {
                    turn_id: "turn".into(),
                    request_id: "request".into(),
                    call_id: "call".into(),
                },
                call: ApprovalCallData {
                    name: "echo".into(),
                    input: JsonObject::new(),
                },
                reason: "permission required".into(),
                env: None,
            }),
            "approval/request",
            json!({"type":"approval","name":"request","data":{"approval_id":"approval","source":{"kind":"tool","turn_id":"turn","request_id":"request","call_id":"call"},"call":{"name":"echo","input":{}},"reason":"permission required"}}),
        ),
        (
            EventKind::ApprovalRespond(ApprovalRespondData {
                approval_id: "approval".into(),
                decision: ApprovalDecision::Allow,
                reason: None,
            }),
            "approval/respond",
            json!({"type":"approval","name":"respond","data":{"approval_id":"approval","decision":"allow"}}),
        ),
        (
            EventKind::ApprovalRespond(ApprovalRespondData {
                approval_id: "approval".into(),
                decision: ApprovalDecision::Deny,
                reason: Some("use pnpm instead of npm".into()),
            }),
            "approval/respond",
            json!({"type":"approval","name":"respond","data":{"approval_id":"approval","decision":"deny","reason":"use pnpm instead of npm"}}),
        ),
        (
            EventKind::ApprovalCancelled(ApprovalCancelledData {
                approval_id: "approval".into(),
                reason: "Tool execution cancelled".into(),
            }),
            "approval/cancelled",
            json!({"type":"approval","name":"cancelled","data":{"approval_id":"approval","reason":"Tool execution cancelled"}}),
        ),
    ];
    for (kind, key, payload) in cases {
        assert!(kind.is_control());
        assert_eq!(kind.key(), key);
        let draft = EventDraft::new(kind.clone());
        assert_eq!(serde_json::to_value(&draft).unwrap(), payload);
        assert_eq!(
            serde_json::from_value::<EventDraft>(payload.clone()).unwrap(),
            draft
        );
        let event = AgentEvent {
            id: "control-event".into(),
            sequence: 27,
            create_at: 1_750_000_000_123,
            tags: None,
            parent_call_id: None,
            kind,
        };
        let mut expected = payload;
        expected["id"] = json!(event.id);
        expected["sequence"] = json!(event.sequence);
        expected["create_at"] = json!(event.create_at);
        assert_eq!(serde_json::to_value(&event).unwrap(), expected);
        assert_eq!(
            serde_json::from_value::<AgentEvent>(expected).unwrap(),
            event
        );
    }
}

#[test]
fn controls_reject_ambiguous_or_unknown_payloads() {
    for value in [
        json!({"type":"stop","name":"interrupt","data":{"reason":"stop"}}),
        json!({"type":"stop","name":"interrupt","data":{"scope":"turn"}}),
        json!({"type":"stop","name":"interrupt","data":{"reason":"stop","scope":"session"}}),
        json!({"type":"stop","name":"interrupt","data":{"reason":"stop","scope":"Turn"}}),
        json!({"type":"stop","name":"interrupt","data":{"reason":"stop","scope":"turn","turn_id":"t"}}),
        json!({"type":"stop","name":"resume","data":{"reason":"resume"}}),
        json!({"type":"stop","name":"resume","data":Value::Null}),
        json!({"type":"stop","name":"resume"}),
        json!({"type":"input","name":"withdraw","data":{"input_id":"i","steer":null}}),
        json!({"type":"input","name":"withdraw","data":{"input_id":"i","steer":{"user":{"content":[{"type":"text","text":"replacement"}]},"mode":"steer","extra":true}}}),
        json!({"type":"approval","name":"respond","data":{"approval_id":"a","decision":"always"}}),
        json!({"type":"approval","name":"respond","data":{"approval_id":"a","decision":"deny","reason":null}}),
        json!({"type":"approval","name":"respond","data":{"approval_id":"a","decision":"deny","extra":true}}),
        json!({"type":"approval","name":"request","data":{"approval_id":"a"}}),
        json!({"type":"exec","name":"ended","data":{"task_id":"t","status":"running","result":{"content":"output"}}}),
        json!({"type":"exec","name":"started","data":{"turn_id":"t","request_id":"r","call_id":"c","task_id":"e","description":"command"}}),
        json!({"type":"permission","name":"changed","data":{"policy":{"preset":"allow-all"}}}),
        json!({"type":"step","name":"tool-use-start","data":{"turn_id":"t","request_id":"r","call_id":"c"}}),
        json!({"type":"step","name":"tool-result","data":{"turn_id":"t","request_id":"r","call_event_id":null,"results":[]}}),
    ] {
        assert!(
            serde_json::from_value::<EventDraft>(value.clone()).is_err(),
            "accepted {value}"
        );
    }
}

#[test]
fn withdrawal_commands_preserve_optional_checked_candidates() {
    for payload in [
        json!({"type":"input","name":"withdraw","data":{"input_id":"i"}}),
        json!({"type":"input","name":"withdraw","data":{"input_id":"i","reason":"changed my mind","steer":{"user":{"content":[{"type":"text","text":"replacement"}]},"mode":"steer"}}}),
    ] {
        let draft: EventDraft = serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(serde_json::to_value(&draft).unwrap(), payload);
    }
}

#[test]
fn native_product_events_round_trip_without_a_v1_view() {
    for payload in [
        json!({"type":"permission","name":"changed","data":{"policy":{"preset":"workspace-write","allowedTools":["read"],"disallowedTools":["exec"]}}}),
        json!({"type":"exec","name":"started","data":{"turn_id":"t","request_id":"r","call_id":"c","task_id":"exec-id","description":"cargo test","output_path":"/tmp/output.log"}}),
        json!({"type":"exec","name":"started","data":{"turn_id":"t","request_id":"r","call_id":"c","task_id":"exec-id","description":"cargo test","title":"Run tests","output_path":"/tmp/output.log"}}),
        json!({"type":"collaboration","name":"request","data":{"turn_id":"t","request_id":"r","call_id":"c","target":{"kind":"agent","agent_id":"reviewer"},"prompt":"Review the implementation"}}),
        json!({"type":"collaboration","name":"request","data":{"turn_id":"t","request_id":"r","call_id":"c","target":{"kind":"agent","agent_id":"reviewer"},"prompt":"Review the implementation","title":"Review change"}}),
        json!({"type":"exec","name":"ended","data":{"task_id":"exec-id","status":"completed","result":{"content":"Output path: /tmp/output.log"}}}),
        json!({"type":"exec","name":"ended","data":{"task_id":"exec-id","status":"failed","result":{"content":"exit code 1"}}}),
        json!({"type":"exec","name":"ended","data":{"task_id":"exec-id","status":"cancelled","result":{"content":"stopped"}}}),
        json!({"type":"step","name":"tool-use-start","data":{"turn_id":"t","request_id":"r","call_id":"c","name":"echo"}}),
        json!({"type":"step","name":"tool-result","data":{"turn_id":"t","request_id":"r","results":[{"call_id":"c","result":{"content":"Tool was not executed: the model output ended","isError":true}}]}}),
    ] {
        let draft: EventDraft = serde_json::from_value(payload.clone()).unwrap();
        assert_eq!(serde_json::to_value(&draft).unwrap(), payload);
        let event = AgentEvent {
            id: "product-event".into(),
            sequence: 1,
            create_at: 1,
            tags: None,
            parent_call_id: None,
            kind: draft.kind,
        };
        assert_eq!(
            serde_json::from_value::<AgentEvent>(serde_json::to_value(&event).unwrap()).unwrap(),
            event
        );
        assert!(v1::EventRef::new(&event).is_none());
    }
    let input = json!({"blocks":[{"type":"raw","text":"<dim-notification source=\"exec\" task=\"exec-id\">\ndone\n</dim-notification>"}],"mode":"steer"});
    let decoded: InputMessageData = serde_json::from_value(input.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), input);
    let legacy = json!({"providerId":"p","modelId":"m"});
    let decoded: ModelConfiguration = serde_json::from_value(legacy.clone()).unwrap();
    assert!(decoded.tool_sources.is_empty());
    assert_eq!(serde_json::to_value(decoded).unwrap(), legacy);
}

#[test]
fn prompt_and_context_contract_uses_the_shared_wire_shape() {
    let entry = PromptEntry {
        source: "workspace".into(),
        version: "v2".into(),
        body: "instructions".into(),
        scope: PromptScope::Branch {
            timeline: "main".into(),
        },
        delivery: PromptDelivery::System,
        order: -10,
    };
    let changed = EventDraft::new(EventKind::PromptChanged(PromptChangedData {
        timeline: "main".into(),
        revision: "prompt-2".into(),
        previous: Some(PromptReference {
            timeline: "main".into(),
            revision: "prompt-1".into(),
        }),
        reason: PromptChangeReason::Refresh,
        changes: vec![PromptChange::Set {
            entry: entry.clone(),
        }],
        inputs: Vec::new(),
    }));
    let value = serde_json::to_value(&changed).unwrap();
    assert_eq!(value["type"], "prompt");
    assert_eq!(value["name"], "changed");
    assert_eq!(value["data"]["changes"][0]["entry"]["delivery"], "system");
    assert!(
        value["data"].get("inputs").is_none(),
        "a change that delivers no input omits the list"
    );
    assert_eq!(
        serde_json::from_value::<EventDraft>(value).unwrap(),
        changed
    );
    let delivered = json!({
        "timeline": "main",
        "revision": "prompt-3",
        "reason": "refresh",
        "changes": [],
        "inputs": ["input-1", "input-2"]
    });
    let decoded: PromptChangedData = serde_json::from_value(delivered.clone()).unwrap();
    assert_eq!(decoded.inputs, ["input-1", "input-2"]);
    assert_eq!(serde_json::to_value(decoded).unwrap(), delivered);
    let older = json!({
        "timeline": "main",
        "revision": "prompt-4",
        "reason": "refresh",
        "changes": []
    });
    assert!(
        serde_json::from_value::<PromptChangedData>(older)
            .unwrap()
            .inputs
            .is_empty(),
        "a fact written before the field reads as no inputs"
    );

    let input: InputMessageData = serde_json::from_value(json!({
        "blocks": [
            {"type":"raw","text":"<dim-state>a</dim-state>","key":"state:a"},
            {"type":"raw","text":"<dim-rule>ended</dim-rule>","key":"rule:a","retire":true},
            {"type":"raw","text":"once"}
        ]
    }))
    .unwrap();
    assert!(input.user.is_none());
    assert_eq!(
        serde_json::to_value(&input).unwrap()["blocks"][2],
        json!({"type":"raw","text":"once"})
    );
    assert!(matches!(
        &input.blocks[1],
        InputBlock::Raw { retire: true, .. }
    ));
    for retired in [
        json!({"state": [{"op":"set","source":"s","key":"k","content":"c"}]}),
        json!({"blocks": [{"type":"notification","source":"exec"}]}),
    ] {
        assert!(serde_json::from_value::<InputMessageData>(retired).is_err());
    }
    assert!(serde_json::from_value::<ToolResult>(json!({"content":"ok","prompts":[]})).is_err());
}

#[test]
fn v1_boundary_rejects_new_fields_and_hides_new_events() {
    let legacy_input = json!({
        "id":"1","sequence":1,"create_at":1,
        "type":"input","name":"message","data":{"text":"hello","context":[]}
    });
    assert!(serde_json::from_value::<v1::AgentEvent>(legacy_input).is_err());

    let event = AgentEvent {
        id: "1".into(),
        sequence: 1,
        create_at: 1,
        tags: None,
        parent_call_id: None,
        kind: EventKind::PromptChanged(PromptChangedData {
            timeline: "main".into(),
            revision: "r1".into(),
            previous: None,
            reason: PromptChangeReason::Initialize,
            changes: Vec::new(),
            inputs: Vec::new(),
        }),
    };
    assert!(v1::EventRef::new(&event).is_none());
}

#[test]
fn permission_history_ignores_removed_policy_keys_and_keeps_the_envelope_strict() {
    let policy = json!({"preset":"full-access","allowedTools":["read"],"disallowedTools":["exec"]});
    let mut legacy = policy.clone();
    legacy["fileAccess"] = json!("read-only");
    legacy["toolApproval"] = json!("ask");
    let value = json!({"type":"permission","name":"changed","data":{"policy":legacy}});
    let draft: EventDraft = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(draft).unwrap()["data"]["policy"],
        policy
    );
    let mut invalid = value;
    invalid["data"]["unknown"] = json!(true);
    assert!(serde_json::from_value::<EventDraft>(invalid).is_err());
}

#[test]
fn an_admission_call_cannot_carry_mcp_into_a_persisted_approval() {
    let call = serde_json::from_value::<ApprovalCallData>(json!({
        "name": "exec",
        "input": {"command": "cargo test"}
    }))
    .unwrap();
    assert!(
        serde_json::to_value(&call).unwrap().get("mcp").is_none(),
        "the persisted call has no projection-only identity"
    );
    assert!(
        serde_json::from_value::<ApprovalCallData>(json!({
            "name": "exec",
            "input": {},
            "mcp": {"serverId": "docs", "toolName": "lookup/item"}
        }))
        .is_err(),
        "an extension cannot smuggle mcp through the persisted call type"
    );
}

#[test]
fn approval_respond_reason_normalization_and_backward_compatibility() {
    let legacy = json!({"approval_id": "a1", "decision": "deny"});
    let decoded: ApprovalRespondData = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(
        decoded,
        ApprovalRespondData {
            approval_id: "a1".into(),
            decision: ApprovalDecision::Deny,
            reason: None,
        }
    );
    assert_eq!(serde_json::to_value(&decoded).unwrap(), legacy);

    let with_reason = json!({
        "approval_id": "a2",
        "decision": "deny",
        "reason": "do not edit migration files"
    });
    let decoded: ApprovalRespondData = serde_json::from_value(with_reason.clone()).unwrap();
    assert_eq!(
        decoded.reason.as_deref(),
        Some("do not edit migration files")
    );
    assert_eq!(serde_json::to_value(&decoded).unwrap(), with_reason);

    assert_eq!(
        ApprovalRespondData::normalize_reason(ApprovalDecision::Deny, None),
        Ok(None)
    );
    assert_eq!(
        ApprovalRespondData::normalize_reason(ApprovalDecision::Deny, Some("".into())),
        Ok(None)
    );
    assert_eq!(
        ApprovalRespondData::normalize_reason(ApprovalDecision::Deny, Some("  \n\t  ".into())),
        Ok(None)
    );
    assert_eq!(
        ApprovalRespondData::normalize_reason(
            ApprovalDecision::Deny,
            Some("  use `pnpm` instead of `npm`  ".into()),
        ),
        Ok(Some("use `pnpm` instead of `npm`".into()))
    );
    let exact = "x".repeat(ApprovalRespondData::MAX_REASON_BYTES);
    assert_eq!(
        ApprovalRespondData::normalize_reason(ApprovalDecision::Deny, Some(format!("  {exact}  ")),),
        Ok(Some(exact))
    );
    let too_long = "x".repeat(ApprovalRespondData::MAX_REASON_BYTES + 1);
    assert!(
        ApprovalRespondData::normalize_reason(ApprovalDecision::Deny, Some(too_long.clone()))
            .is_err(),
        "a denial reason exceeding MAX_REASON_BYTES must be rejected"
    );
    assert!(
        ApprovalRespondData::normalize_reason(ApprovalDecision::Allow, Some(too_long)).is_err(),
        "the 2 KiB limit applies before allow discards the reason"
    );
    assert_eq!(
        ApprovalRespondData::normalize_reason(ApprovalDecision::Allow, Some("looks good".into())),
        Ok(None)
    );
    assert_eq!(
        ApprovalRespondData::normalize_reason(ApprovalDecision::Allow, Some("   ".into())),
        Ok(None)
    );
}

#[test]
fn turn_approval_source_is_closed_and_does_not_extend_branch_sources() {
    let source = ApprovalSource::Turn {
        turn_id: "t1".into(),
    };
    let wire = json!({"kind":"turn","turn_id":"t1"});
    assert_eq!(serde_json::to_value(&source).unwrap(), wire);
    assert_eq!(
        serde_json::from_value::<ApprovalSource>(wire.clone()).unwrap(),
        source
    );
    assert!(serde_json::from_value::<BranchSource>(wire).is_err());
    for invalid in [
        json!({"kind":"turn","turn_id":"t1","call_id":"invented"}),
        json!({"kind":"turn","turn_id":"t1","request_id":"invented"}),
        json!({"kind":"unknown","turn_id":"t1"}),
    ] {
        assert!(serde_json::from_value::<ApprovalSource>(invalid).is_err());
    }
}
