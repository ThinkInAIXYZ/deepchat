use dim_agent_capabilities::environment::MountTarget;
use dim_agent_capabilities::host_platform::{TaskFailure, WaitReply, WaitStatus};
use dim_agent_capabilities::workspace_tools::background::{
    remote_stop_report_for_test, remote_wait_owner_for_test,
};
use dim_agent_capabilities::workspace_tools::exec::cancel_after_retention_for_test;
use rutis_bridge::session::{Error, HostDispatch, Reply, Value};
use serde_json::{Value as JsonValue, json};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

struct StopDispatch {
    reply: WaitReply,
}

impl HostDispatch for StopDispatch {
    fn methods(&self) -> Option<JsonValue> {
        Some(json!({"wait": "async", "kill": "async", "settle": "async"}))
    }

    fn invoke(&self, method: &str, _args: Value) -> Reply {
        match method {
            "wait" => Ok(Value::from(serde_json::to_value(&self.reply).unwrap())),
            "kill" | "settle" => Ok(Value::from(JsonValue::Null)),
            other => Err(Error::value(format!("unexpected method {other}"))),
        }
    }
}

async fn remote_stop(status: WaitStatus, failure: Option<TaskFailure>) -> &'static str {
    remote_stop_report_for_test(
        MountTarget::remote("stop-remote").unwrap(),
        Arc::new(StopDispatch {
            reply: WaitReply {
                status,
                text: None,
                exit_code: None,
                signal: None,
                duration_ms: 0,
                output_path: None,
                output_bytes: 0,
                output_truncated: false,
                preview: String::new(),
                preview_truncated: false,
                failure,
                failure_note: None,
            },
        }),
        "remote",
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_stop_counts_only_a_cancelled_terminal_as_stopped() {
    assert_eq!(remote_stop(WaitStatus::Cancelled, None).await, "stopped");
    assert_eq!(remote_stop(WaitStatus::Exited, None).await, "ended");
    assert_eq!(remote_stop(WaitStatus::Running, None).await, "unconfirmed");
    assert_eq!(
        remote_stop(WaitStatus::Failed, Some(TaskFailure::OwnerUnloaded)).await,
        "disconnected"
    );
    assert_eq!(
        remote_stop(WaitStatus::Failed, Some(TaskFailure::CommandFailed)).await,
        "ended"
    );
}

#[tokio::test]
async fn owner_unload_is_a_disconnect() {
    assert_eq!(
        remote_stop(WaitStatus::Cancelled, Some(TaskFailure::OwnerUnloaded)).await,
        "disconnected"
    );
}

struct WaitDispatch {
    replies: Mutex<VecDeque<Result<WaitReply, Error>>>,
}

impl HostDispatch for WaitDispatch {
    fn methods(&self) -> Option<JsonValue> {
        Some(json!({"wait": "async", "kill": "async", "settle": "async"}))
    }

    fn invoke(&self, method: &str, _args: Value) -> Reply {
        match method {
            "wait" => match self.replies.lock().unwrap().pop_front().unwrap() {
                Ok(reply) => Ok(Value::from(serde_json::to_value(reply).unwrap())),
                Err(error) => Err(error),
            },
            "kill" | "settle" => Ok(Value::from(JsonValue::Null)),
            other => Err(Error::value(format!("unexpected method {other}"))),
        }
    }
}

fn wait_reply(status: WaitStatus, failure: Option<TaskFailure>) -> WaitReply {
    WaitReply {
        status,
        text: None,
        exit_code: None,
        signal: None,
        duration_ms: 0,
        output_path: None,
        output_bytes: 0,
        output_truncated: false,
        preview: String::new(),
        preview_truncated: false,
        failure,
        failure_note: None,
    }
}

async fn remote_wait(replies: Vec<Result<WaitReply, Error>>, cancelled: bool) -> &'static str {
    remote_wait_owner_for_test(
        MountTarget::remote("stop-remote").unwrap(),
        Arc::new(WaitDispatch {
            replies: Mutex::new(replies.into()),
        }),
        "remote",
        cancelled,
    )
    .await
    .0
}

#[tokio::test]
async fn requested_stop_reports_disconnect_when_first_wait_returns_owner_unloaded() {
    assert_eq!(
        remote_wait(
            vec![Ok(wait_reply(
                WaitStatus::Cancelled,
                Some(TaskFailure::OwnerUnloaded),
            ))],
            true,
        )
        .await,
        "disconnected"
    );
}

#[tokio::test]
async fn requested_stop_reports_disconnect_when_second_wait_returns_cancelled_owner_unloaded() {
    assert_eq!(
        remote_wait(
            vec![
                Err(Error::binding("cancelled", "cancelled".into(), None)),
                Ok(wait_reply(
                    WaitStatus::Cancelled,
                    Some(TaskFailure::OwnerUnloaded),
                )),
            ],
            true,
        )
        .await,
        "disconnected"
    );
}

#[tokio::test]
async fn requested_stop_reports_disconnect_when_second_wait_returns_failed_owner_unloaded() {
    assert_eq!(
        remote_wait(
            vec![
                Err(Error::binding("cancelled", "cancelled".into(), None)),
                Ok(wait_reply(
                    WaitStatus::Failed,
                    Some(TaskFailure::OwnerUnloaded),
                )),
            ],
            true,
        )
        .await,
        "disconnected"
    );
}

#[tokio::test]
async fn requested_stop_with_a_healthy_remote_stays_cancelled() {
    assert_eq!(
        remote_wait(vec![Ok(wait_reply(WaitStatus::Cancelled, None))], true).await,
        "cancelled"
    );
}

struct PendingDispatch {
    calls: AtomicUsize,
}

impl HostDispatch for PendingDispatch {
    fn methods(&self) -> Option<JsonValue> {
        Some(json!({"wait": "async", "kill": "async", "settle": "async"}))
    }

    fn invoke(&self, method: &str, _args: Value) -> Reply {
        match method {
            "wait" => {
                if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err(Error::binding("cancelled", "cancelled".into(), None))
                } else {
                    Ok(Value::from(
                        serde_json::to_value(wait_reply(WaitStatus::Cancelled, None)).unwrap(),
                    ))
                }
            }
            "kill" => Err(Error::binding("failed", "kill failed".into(), None)),
            "settle" => Ok(Value::from(JsonValue::Null)),
            other => Err(Error::value(format!("unexpected method {other}"))),
        }
    }
}

#[tokio::test]
async fn non_disconnect_kill_failure_notifies_pending_immediately() {
    let (kind, pending) = remote_wait_owner_for_test(
        MountTarget::remote("pending").unwrap(),
        Arc::new(PendingDispatch {
            calls: AtomicUsize::new(0),
        }),
        "remote",
        true,
    )
    .await;
    assert_eq!(kind, "cancelled");
    assert!(pending);
}

struct CancelDispatch {
    disconnected: bool,
}

impl HostDispatch for CancelDispatch {
    fn methods(&self) -> Option<JsonValue> {
        Some(json!({"wait": "async", "kill": "async", "settle": "async"}))
    }

    fn invoke(&self, method: &str, _args: Value) -> Reply {
        if self.disconnected {
            return match method {
                "wait" | "kill" => Err(Error::Transport("the remote environment went away".into())),
                "settle" => Ok(Value::from(JsonValue::Null)),
                other => Err(Error::value(format!("unexpected method {other}"))),
            };
        }
        match method {
            "wait" => Ok(Value::from(
                serde_json::to_value(wait_reply(WaitStatus::Cancelled, None)).unwrap(),
            )),
            "kill" | "settle" => Ok(Value::from(JsonValue::Null)),
            other => Err(Error::value(format!("unexpected method {other}"))),
        }
    }
}

#[tokio::test]
async fn cancel_after_retention_reports_disconnect_when_stop_loses_remote() {
    let target = MountTarget::remote("retention").unwrap();
    let (text, structured) =
        cancel_after_retention_for_test(target, Arc::new(CancelDispatch { disconnected: true }))
            .await;
    assert!(text.contains("Environment `retention`"), "{text}");
    assert!(text.contains("its outcome is unknown"), "{text}");
    assert!(!text.to_lowercase().contains("cancel"), "{text}");
    assert_eq!(structured.as_ref().unwrap()["code"], "env_offline");
}

#[tokio::test]
async fn cancel_after_retention_keeps_cancelled_when_stop_is_healthy() {
    let target = MountTarget::remote("retention").unwrap();
    let (text, _) = cancel_after_retention_for_test(
        target,
        Arc::new(CancelDispatch {
            disconnected: false,
        }),
    )
    .await;
    assert_eq!(text, "Tool execution cancelled.");
}

struct RefusedKill {
    disconnected: bool,
}

impl HostDispatch for RefusedKill {
    fn methods(&self) -> Option<JsonValue> {
        Some(json!({"wait": "async", "kill": "async", "settle": "async"}))
    }

    fn invoke(&self, method: &str, _args: Value) -> Reply {
        match method {
            "kill" if self.disconnected => Err(Error::Transport("lost on kill".into())),
            "kill" => Err(Error::binding("failed", "kill refused".into(), None)),
            "wait" => Ok(Value::future(std::future::pending::<Reply>())),
            "settle" => Err(Error::binding("task_running", "still running".into(), None)),
            other => panic!("unexpected method {other}"),
        }
    }
}

async fn handoff_interrupted_with_unsettled_wait(disconnected: bool) {
    let target = MountTarget::remote("remote").unwrap();
    let dispatch = Arc::new(RefusedKill { disconnected });
    let (text, _) = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        cancel_after_retention_for_test(target, dispatch),
    )
    .await
    .expect("cleanup never replied after a failed kill");
    if disconnected {
        assert!(text.contains("its outcome is unknown"), "{text}");
    } else {
        assert!(
            text.contains("The command in environment `remote` was not confirmed to stop."),
            "{text}"
        );
        assert!(text.contains("its outcome is unknown"), "{text}");
        assert!(text.contains("may still be running"), "{text}");
        assert!(!text.contains("Tool execution cancelled."), "{text}");
        assert!(!text.to_lowercase().contains("disconnect"), "{text}");
        assert!(!text.to_lowercase().contains("reconnect"), "{text}");
    }
}

#[tokio::test]
async fn handoff_interrupt_after_rejected_kill() {
    handoff_interrupted_with_unsettled_wait(false).await;
}

#[tokio::test]
async fn handoff_interrupt_after_disconnected_kill() {
    handoff_interrupted_with_unsettled_wait(true).await;
}

struct SettleRunning;

impl HostDispatch for SettleRunning {
    fn methods(&self) -> Option<JsonValue> {
        Some(json!({"wait": "async", "kill": "async", "settle": "async"}))
    }

    fn invoke(&self, method: &str, _args: Value) -> Reply {
        match method {
            "kill" => Ok(Value::from(JsonValue::Null)),
            "wait" => Ok(Value::future(std::future::pending::<Reply>())),
            "settle" => Err(Error::binding("task_running", "still running".into(), None)),
            other => panic!("unexpected method {other}"),
        }
    }
}

#[tokio::test]
async fn handoff_interrupt_after_settle_remains_running_is_unconfirmed() {
    let target = MountTarget::remote("remote").unwrap();
    let (text, structured) = cancel_after_retention_for_test(target, Arc::new(SettleRunning)).await;
    assert!(
        text.contains("The command in environment `remote` was not confirmed to stop."),
        "{text}"
    );
    assert!(text.contains("its outcome is unknown"), "{text}");
    assert!(text.contains("may still be running"), "{text}");
    assert!(!text.contains("Tool execution cancelled."), "{text}");
    assert!(!text.to_lowercase().contains("disconnect"), "{text}");
    assert!(!text.to_lowercase().contains("reconnect"), "{text}");
    assert_ne!(structured.as_ref().unwrap()["code"], "env_offline");
}

#[tokio::test]
async fn disconnected_stop_does_not_wait_for_a_terminal() {
    let target = MountTarget::remote("remote").unwrap();
    let report = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        remote_stop_report_for_test(
            target,
            Arc::new(RefusedKill { disconnected: true }),
            "remote",
        ),
    )
    .await
    .expect("stop waited after a disconnected kill");
    assert_eq!(report, "disconnected");
}
