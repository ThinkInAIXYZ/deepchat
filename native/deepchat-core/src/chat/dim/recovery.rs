//! Reconcile a lost desktop binding without ever activating an unfinished
//! Dim line. Only committed events can prove a dispatch or a terminal result.
use super::*;
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Default)]
pub(crate) struct Recovery {
    pub terminal: Option<&'static str>,
    pub parked: bool,
}

fn error(e: rusqlite::Error) -> String {
    e.to_string()
}

// All writes here participate in the same transaction as message settlement.
pub(crate) fn advance(db: &Connection, sid: &str, message: &str, run: &str) -> Result<(), String> {
    let changed = db
        .execute(
            "UPDATE deepchat_dim_sessions SET through_order=(
            SELECT order_seq FROM deepchat_messages WHERE id=?1 AND session_id=?2
         ), open_run=NULL WHERE session_id=?2 AND open_run=?3",
            params![message, sid, run],
        )
        .map_err(error)?;
    if changed != 1 {
        return Err("Dim run no longer owns this message".into());
    }
    Ok(())
}

fn park(db: &Connection, id: &str, run: &str, corrupt: bool) -> Result<(), String> {
    // Preserve evidence in an inert segment. Desktop branch lookup never
    // opens this segment, even after a later edit or explicit new input.
    db.execute(
        "UPDATE deepchat_dim_events SET branch=?1
        WHERE dim_id=?2 AND branch=?3 AND (run_id=?4 OR ?5)",
        params![
            format!("parked/{run}"),
            id,
            types::ROOT_BRANCH_ID,
            run,
            corrupt
        ],
    )
    .map_err(error)?;
    Ok(())
}

pub(crate) fn reconcile(
    db: &Connection,
    sid: &str,
    message: &str,
    meta: &mut Value,
    blocks: &mut Vec<Value>,
) -> Result<Recovery, String> {
    let Some(run) = meta["dimRunId"].as_str().map(str::to_owned) else {
        return Ok(Recovery::default());
    };
    let id: Option<String> = db
        .query_row(
            "SELECT dim_id FROM deepchat_dim_sessions WHERE session_id=?1 AND open_run=?2",
            params![sid, run],
            |r| r.get(0),
        )
        .optional()
        .map_err(error)?;
    let Some(id) = id else {
        meta["dimRecovery"] = json!({"state":"not_dispatched","parked":false});
        return Ok(Recovery::default());
    };
    let (first, count): (i64, i64) = db
        .query_row(
            "SELECT coalesce(min(sequence),1), count(*) FROM deepchat_dim_events
         WHERE dim_id=?1 AND branch=?2 AND run_id=?3",
            params![id, types::ROOT_BRANCH_ID, run],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(error)?;
    let (first, count) = (usize::try_from(first).unwrap_or(0), count as usize);
    let records = timeline::read_events(db, &id)?;
    let mut corrupt = id != sha256_hex(sid)
        || records.as_ref().is_none_or(|rows| {
            count > 0 && (first == 0 || (first - 1).checked_add(count) != Some(rows.len()))
        });
    let mut projection = Projection {
        message_id: message.to_owned(),
        ..Default::default()
    };
    let mut inflight = std::collections::BTreeSet::new();
    let mut dispatched = false;
    let mut calls = HashSet::new();
    let mut open_model = false;
    let mut steers = HashSet::new();
    if !corrupt && count > 0 {
        let rows = &records.as_ref().unwrap()[first - 1..];
        for row in rows {
            let event = &row.event;
            match &event.kind {
                EventKind::InputMessage(data) if data.effective_mode() != InputMode::Append => {
                    projection.outcome = None;
                    if data.user.is_some() && data.mode == Some(InputMode::Steer) {
                        steers.insert(event.id.as_str());
                    }
                }
                EventKind::InputConsumed(data) if steers.contains(data.input_id.as_str()) => {
                    projection.blocks.clear();
                    projection.rounds = 0;
                    projection.calls = 0;
                    projection.usage = Default::default();
                }
                EventKind::ModelCall(_) => {
                    projection.step += 1;
                    projection.rounds += 1;
                    projection.outcome = None;
                    open_model = true;
                }
                EventKind::ModelUsage(data) => projection.add_usage(&data.usage),
                EventKind::Text(d) | EventKind::Thinking(d) => {
                    projection.delta(&d.delta, matches!(event.kind, EventKind::Thinking(_)));
                }
                EventKind::ModelOutputEnd(_) => {
                    open_model = false;
                    projection.close_delta();
                }
                EventKind::ToolCall(data) => {
                    projection.calls += data.calls.len();
                    for call in &data.calls {
                        if !calls.insert(call.id.as_str()) {
                            corrupt = true;
                        }
                        if crate::tools::is_dim_native_harness_tool(&call.name) {
                            inflight.insert(call.id.as_str());
                            dispatched = true;
                        }
                    }
                }
                EventKind::Extension(ext) if ext.key() == "deepchat/tool-dispatch" => {
                    let call = ext.data()["callId"].as_str().unwrap_or_default();
                    if !calls.contains(call) || !inflight.insert(call) {
                        corrupt = true;
                    }
                    dispatched = true;
                }
                EventKind::Extension(ext) if ext.key() == "deepchat/tool-display" => {
                    if !inflight.remove(ext.data()["callId"].as_str().unwrap_or_default()) {
                        corrupt = true;
                    }
                }
                EventKind::ToolResult(data) => {
                    for result in &data.results {
                        inflight.remove(result.call_id.as_str());
                        if let Some(block) = blocks.iter_mut().find(|b| {
                            b["type"] == "tool_call"
                                && b["tool_call"]["id"] == result.call_id
                                && b["status"] == "loading"
                        }) {
                            block["tool_call"]["response"] =
                                json!(model::tool_text(&result.result.content));
                            block["status"] = json!(if result.result.is_error == Some(true) {
                                "error"
                            } else {
                                "success"
                            });
                        }
                    }
                }
                EventKind::TurnEnd(data) => projection.outcome = Some(data.outcome.clone()),
                _ => {}
            }
        }
    }
    let state = if corrupt {
        "corrupt"
    } else if !inflight.is_empty() || (open_model && projection.outcome.is_none()) {
        "effect_unknown"
    } else if projection.outcome.is_some() || dispatched {
        "completed"
    } else {
        "not_dispatched"
    };
    let parked = matches!(state, "effect_unknown" | "corrupt");
    meta["dimRecovery"] = json!({"state":state,"parked":parked, "unsettledToolCallIds":inflight});
    if !corrupt {
        projection.close_delta();
        let mut projected = blocks
            .iter()
            .filter(|b| matches!(b["type"].as_str(), Some("content" | "reasoning_content")))
            .count();
        for block in projection.blocks {
            if projected > 0 {
                projected -= 1;
            } else {
                blocks.push(block);
            }
        }
        write_usage(meta, &projection.usage, projection.rounds, projection.calls);
    }
    if !parked
        && !message.is_empty()
        && let Some(outcome) = projection.outcome
    {
        let (status, label) = match outcome {
            TurnOutcome::Completed { .. } => ("sent", "completed"),
            TurnOutcome::Cancelled { .. } => ("sent", "cancelled"),
            TurnOutcome::Failed { error } => {
                blocks.push(json!({
                    "id": format!("{message}-err"),
                    "type": "error",
                    "content": error,
                    "status": "error",
                    "timestamp": now_ms(),
                }));
                ("error", "error")
            }
        };
        meta["runOutcome"] = json!(label);
        return Ok(Recovery {
            terminal: Some(status),
            parked: false,
        });
    }
    if parked {
        park(db, &id, &run, corrupt)?;
    }
    db.execute(
        "UPDATE deepchat_dim_sessions SET open_run=NULL, invalidated=1,
         head=(SELECT coalesce(max(sequence),0) FROM deepchat_dim_events WHERE dim_id=?1 AND branch=?2)
         WHERE dim_id=?1 AND open_run=?3",
        params![id, types::ROOT_BRANCH_ID, run],
    ).map_err(error)?;
    Ok(Recovery {
        terminal: None,
        parked,
    })
}

// The process may have closed before registering the assistant or while
// importing a transcript for a context command.
pub(crate) fn release_orphans(db: &Connection) -> Result<(), String> {
    // The outbox must not auto-replay an input whose consumption receipt
    // was interrupted. Let the user explicitly retry it after restart.
    db.execute(
        "UPDATE deepchat_messages SET metadata=json_set(metadata,'$.inputReceipt.delivery','unknown')
         WHERE role='user' AND instr(metadata,'inputReceipt')>0 AND json_valid(metadata)
           AND json_extract(metadata,'$.inputReceipt.mode')='steer'
           AND json_extract(metadata,'$.inputReceipt.delivery')='accepted'",
        [],
    ).map_err(error)?;
    db.execute(
        "UPDATE deepchat_pending_inputs SET state='retry_required',mode='queue',updated_at=?1
         WHERE state='claimed' AND mode='steer'",
        [now_ms()],
    )
    .map_err(error)?;
    let open = db
        .prepare("SELECT session_id,open_run FROM deepchat_dim_sessions WHERE open_run IS NOT NULL")
        .and_then(|mut q| {
            q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .map_err(error)?;
    for (sid, run) in open {
        reconcile(db, &sid, "", &mut json!({"dimRunId":run}), &mut vec![])?;
    }
    Ok(())
}
