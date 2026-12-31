use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::now_ms;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use futures_util::{SinkExt, StreamExt};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

const DEFAULT_NAV_TIMEOUT_MS: u64 = 15_000;
const DEFAULT_CDP_CMD_TIMEOUT_MS: u64 = 15_000;
const PREVIEW_INTERVAL_MS: u64 = 500;
const MAX_PREVIEW_FRAME_BYTES: usize = 512 * 1024;
const IMPORT_STAGE_TTL_MS: i64 = 5 * 60 * 1000;
const CHROME_EPOCH_OFFSET_SECS: i64 = 11_644_473_600;
const DESTROYED_TARGET_TTL_SECS: u64 = 60;
const RECENT_WINDOW_OPEN_TTL_MS: u64 = 4_000;
const REDACTED_VALUE: &str = "[redacted]";

fn owned_chrome_pids() -> &'static Mutex<HashSet<u32>> {
    static PIDS: std::sync::OnceLock<Mutex<HashSet<u32>>> = std::sync::OnceLock::new();
    PIDS.get_or_init(|| Mutex::new(HashSet::new()))
}

#[cfg(unix)]
mod unix_proc {
    use std::ffi::c_int;
    use std::sync::Once;
    use std::time::{Duration, Instant};

    pub const SIGTERM: c_int = 15;
    pub const SIGKILL: c_int = 9;
    const WNOHANG: c_int = 1;

    unsafe extern "C" {
        fn atexit(cb: extern "C" fn()) -> c_int;
        fn kill(pid: i32, sig: c_int) -> c_int;
        fn waitpid(pid: i32, status: *mut c_int, options: c_int) -> i32;
    }

    pub fn signal_process_group_and_pid(pid: u32, sig: c_int) {
        if pid == 0 || pid > i32::MAX as u32 {
            return;
        }
        let pid_i32 = pid as i32;
        unsafe {
            // Signal ONLY the dedicated Chrome process group (spawned with process_group(0))
            // and its exact child PID — never by process name and never user Chrome.
            let _ = kill(-pid_i32, sig);
            let _ = kill(pid_i32, sig);
        }
    }

    pub fn ensure_atexit_cleanup_registered() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| unsafe {
            let _ = atexit(cleanup_owned_chrome_on_exit);
        });
    }

    extern "C" fn cleanup_owned_chrome_on_exit() {
        let pids: Vec<u32> = match super::owned_chrome_pids().try_lock() {
            Ok(mut guard) => guard.drain().collect(),
            Err(_) => return,
        };
        if pids.is_empty() {
            return;
        }
        for &pid in &pids {
            signal_process_group_and_pid(pid, SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_millis(150);
        let mut alive = pids;
        while !alive.is_empty() && Instant::now() < deadline {
            alive.retain(|&pid| {
                let mut status: c_int = 0;
                let ret = unsafe { waitpid(pid as i32, &mut status, WNOHANG) };
                ret == 0
            });
            if !alive.is_empty() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        for &pid in &alive {
            signal_process_group_and_pid(pid, SIGKILL);
            let mut status: c_int = 0;
            let _ = unsafe { waitpid(pid as i32, &mut status, 0) };
        }
    }
}

fn terminate_and_reap_child(mut child: Child) {
    let pid = child.id();
    if matches!(child.try_wait(), Ok(Some(_))) {
        if let Ok(mut pids) = owned_chrome_pids().lock() {
            pids.remove(&pid);
        }
        return;
    }
    #[cfg(unix)]
    {
        unix_proc::signal_process_group_and_pid(pid, unix_proc::SIGTERM);
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut exited = false;
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if !exited {
            unix_proc::signal_process_group_and_pid(pid, unix_proc::SIGKILL);
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Ok(mut pids) = owned_chrome_pids().lock() {
        pids.remove(&pid);
    }
}

#[derive(Debug, Clone)]
struct BrowserRuntime {
    debug_port: u16,
    owned_child: bool,
}

type PendingCdpReplies = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

#[derive(Debug, Clone)]
struct CdpConnection {
    shutdown: tokio_util::sync::CancellationToken,
    tx: mpsc::UnboundedSender<String>,
    pending: PendingCdpReplies,
    next_id: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
}

impl CdpConnection {
    // A popup changes the active page, but a promise already dispatched to its
    // opener can still complete. Stop accepting new commands and drain replies.
    fn retire(self) {
        self.alive.store(false, Ordering::SeqCst);
        if self.pending.lock().map_or(true, |map| map.is_empty()) {
            self.close();
            return;
        }
        tokio::spawn(async move {
            let deadline = Instant::now() + Duration::from_millis(DEFAULT_CDP_CMD_TIMEOUT_MS);
            while Instant::now() < deadline && self.pending.lock().is_ok_and(|map| !map.is_empty())
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            self.close();
        });
    }

    fn close(&self) {
        self.shutdown.cancel();
        self.alive.store(false, Ordering::SeqCst);
        if let Ok(mut map) = self.pending.lock() {
            for (_, resp_tx) in map.drain() {
                let _ = resp_tx.send(Err("CDP connection closed".into()));
            }
        }
    }

    async fn send_command(
        &self,
        method: &str,
        params: Value,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        if !self.alive.load(Ordering::SeqCst) {
            return Err("CDP WebSocket connection is closed".into());
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (resp_tx, resp_rx) = oneshot::channel();
        {
            let mut map = self
                .pending
                .lock()
                .map_err(|_| "CDP pending map poisoned".to_string())?;
            if !self.alive.load(Ordering::SeqCst) {
                return Err("CDP WebSocket connection is closed".into());
            }
            map.insert(id, resp_tx);
        }
        let payload = json!({
            "id": id,
            "method": method,
            "params": params,
        })
        .to_string();

        if self.tx.send(payload).is_err() {
            if let Ok(mut map) = self.pending.lock() {
                map.remove(&id);
            }
            return Err("CDP WebSocket send channel closed".into());
        }

        match tokio::time::timeout(Duration::from_millis(timeout_ms), resp_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("CDP command cancelled (connection closed)".into()),
            Err(_) => {
                if let Ok(mut map) = self.pending.lock() {
                    map.remove(&id);
                }
                Err(format!(
                    "CDP command `{method}` timed out after {timeout_ms}ms"
                ))
            }
        }
    }
}

// === B01: DOM-verified `yo_browser_type` snapshot & classification ===

#[derive(Debug, Clone, Default)]
struct TypeInputEvent {
    input_type: String,
    data: Option<String>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct TypeBeforeSnapshot {
    editable: bool,
    tag: String,
    kind: String, // "input" | "textarea" | "contenteditable"
    input_type: String,
    disabled: bool,
    read_only: bool,
    is_sensitive: bool,
    cross_origin_frame: bool,
    value: String,
    sel_start: Option<usize>,
    sel_end: Option<usize>,
    max_length: Option<i64>,
    bad_input: bool,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct TypeAfterSnapshot {
    token_matched: bool,
    connected: bool,
    still_focused: bool,
    value: String,
    sel_start: Option<usize>,
    sel_end: Option<usize>,
    bad_input: bool,
    input_fired: bool,
    before_input_prevented: bool,
    input_events: Vec<TypeInputEvent>,
    value_at_input_capture: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TypeClassification {
    ok: bool,
    status: &'static str, // "written" | "not_written" | "partial" | "rewritten" | "unverifiable"
    typed: usize,
    requested_length: usize,
    expected_length: usize,
    actual_length: Option<usize>,
    expected: Option<String>,
    actual: Option<String>,
    value_changed: bool,
    page_modified: bool,
    sensitive: bool,
    whitespace_normalized: bool,
    reason: Option<String>,
    target_tag: String,
}

impl TypeClassification {
    /// Builds a concise summary that NEVER includes raw expected/actual field text
    /// (safe for password and other sensitive inputs).
    fn safe_summary(&self) -> String {
        let reason_part = self
            .reason
            .as_deref()
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        let len_part = match self.actual_length {
            Some(act_len) => format!(
                "actualLength={act_len}, expectedLength={}",
                self.expected_length
            ),
            None => format!(
                "actualLength=unknown, expectedLength={}",
                self.expected_length
            ),
        };
        if self.ok {
            format!(
                "yo_browser_type wrote {}/{} chars into {} ({len_part})",
                self.typed, self.requested_length, self.target_tag
            )
        } else {
            format!(
                "yo_browser_type failed [{}]{reason_part}: typed {}/{} chars into {} ({len_part})",
                self.status, self.typed, self.requested_length, self.target_tag
            )
        }
    }

    fn to_json(&self) -> Value {
        let summary = self.safe_summary();
        let mut obj = serde_json::Map::new();
        obj.insert("ok".into(), json!(self.ok));
        obj.insert("isError".into(), json!(!self.ok));
        obj.insert("status".into(), json!(self.status));
        obj.insert("typed".into(), json!(self.typed));
        obj.insert("requestedLength".into(), json!(self.requested_length));
        obj.insert("expectedLength".into(), json!(self.expected_length));
        if let Some(act_len) = self.actual_length {
            obj.insert("actualLength".into(), json!(act_len));
        } else {
            obj.insert("actualLength".into(), Value::Null);
        }
        if let Some(ref exp) = self.expected {
            obj.insert("expected".into(), json!(exp));
        } else {
            obj.insert("expected".into(), Value::Null);
        }
        if let Some(ref act) = self.actual {
            obj.insert("actual".into(), json!(act));
        } else {
            obj.insert("actual".into(), Value::Null);
        }
        obj.insert("valueChanged".into(), json!(self.value_changed));
        obj.insert("pageModified".into(), json!(self.page_modified));
        obj.insert("sensitive".into(), json!(self.sensitive));
        if self.sensitive {
            obj.insert("redacted".into(), json!(true));
        }
        if self.whitespace_normalized {
            obj.insert("whitespaceNormalized".into(), json!(true));
        }
        if let Some(ref reason) = self.reason {
            obj.insert("reason".into(), json!(reason));
        }
        obj.insert("summary".into(), json!(summary));
        if !self.ok {
            obj.insert("error".into(), json!(summary));
        }
        obj.insert("targetTag".into(), json!(self.target_tag));
        Value::Object(obj)
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn utf16_slice(s: &str, start: usize, end: usize) -> Option<String> {
    let units: Vec<u16> = s.encode_utf16().collect();
    if start > end || end > units.len() {
        return None;
    }
    String::from_utf16(&units[start..end]).ok()
}

fn matches_with_optional_nbsp(expected: &str, actual: &str) -> bool {
    if expected == actual {
        return true;
    }
    let exp_chars: Vec<char> = expected.chars().collect();
    let act_chars: Vec<char> = actual.chars().collect();
    if exp_chars.len() != act_chars.len() {
        return false;
    }
    exp_chars
        .iter()
        .zip(act_chars.iter())
        .all(|(&e, &a)| e == a || (e == ' ' && a == '\u{00A0}') || (e == '\u{00A0}' && a == ' '))
}

fn starts_with_optional_nbsp(expected: &str, actual_prefix: &str, allow_nbsp: bool) -> bool {
    if !allow_nbsp {
        return expected.starts_with(actual_prefix);
    }
    let exp_chars: Vec<char> = expected.chars().collect();
    let act_chars: Vec<char> = actual_prefix.chars().collect();
    if act_chars.len() > exp_chars.len() {
        return false;
    }
    exp_chars
        .iter()
        .zip(act_chars.iter())
        .all(|(&e, &a)| e == a || (e == ' ' && a == '\u{00A0}') || (e == '\u{00A0}' && a == ' '))
}

fn extract_inserted_input_data(events: &[TypeInputEvent], is_multiline: bool) -> Option<String> {
    let insert_events: Vec<&TypeInputEvent> = events
        .iter()
        .filter(|ev| ev.input_type.is_empty() || ev.input_type.starts_with("insert"))
        .collect();
    if insert_events.is_empty() {
        return None;
    }
    let mut out = String::new();
    for ev in insert_events {
        if let Some(ref data) = ev.data {
            out.push_str(data);
        } else if is_multiline
            && matches!(
                ev.input_type.as_str(),
                "insertParagraph" | "insertLineBreak" | "insertText"
            )
        {
            out.push('\n');
        } else {
            return None;
        }
    }
    Some(out)
}

/// Computes pure insertion diff when `after` preserves all characters of `before` (no deletions).
/// Returns `None` if characters from `before` were deleted/replaced (prevents W17 false-positive
/// suffix collisions like `"250"` -> `"100"` appearing to insert `"10"`).
fn compute_pure_insertion_diff(before: &str, after: &str) -> Option<String> {
    let b_chars: Vec<char> = before.chars().collect();
    let a_chars: Vec<char> = after.chars().collect();
    if a_chars.len() < b_chars.len() {
        return None;
    }
    let mut lcp = 0usize;
    while lcp < b_chars.len() && b_chars[lcp] == a_chars[lcp] {
        lcp += 1;
    }
    let mut lcs = 0usize;
    while lcs < b_chars.len() - lcp
        && b_chars[b_chars.len() - 1 - lcs] == a_chars[a_chars.len() - 1 - lcs]
    {
        lcs += 1;
    }
    if lcp + lcs != b_chars.len() {
        return None;
    }
    Some(a_chars[lcp..a_chars.len() - lcs].iter().collect())
}

fn classify_type_outcome(
    requested_text: &str,
    before: &TypeBeforeSnapshot,
    after: Option<&TypeAfterSnapshot>,
) -> TypeClassification {
    let is_multiline = before.tag == "TEXTAREA" || before.kind == "contenteditable";
    let expected_text = if is_multiline {
        requested_text.replace("\r\n", "\n")
    } else {
        requested_text.to_string()
    };
    let requested_len = expected_text.chars().count();
    let is_sensitive = before.is_sensitive;
    let is_ce = before.kind == "contenteditable";

    // Compute selection-aware prefix/suffix using UTF-16 code-unit offsets (matching JS selectionStart/End).
    let before_utf16 = utf16_len(&before.value);
    let sel_parts = match (before.sel_start, before.sel_end) {
        (Some(start), Some(end)) if start <= end && end <= before_utf16 => {
            match (
                utf16_slice(&before.value, 0, start),
                utf16_slice(&before.value, end, before_utf16),
            ) {
                (Some(prefix), Some(suffix)) => Some((start, end, prefix, suffix)),
                _ => None,
            }
        }
        _ => None,
    };

    let expected_full_raw = if let Some((_, _, ref prefix, ref suffix)) = sel_parts {
        format!("{prefix}{expected_text}{suffix}")
    } else {
        expected_text.clone()
    };
    let expected_full_len = expected_full_raw.chars().count();

    let redact_opt = |val: Option<&str>| -> Option<String> {
        if is_sensitive {
            Some(REDACTED_VALUE.to_string())
        } else {
            val.map(String::from)
        }
    };

    let make_res = |ok: bool,
                    status: &'static str,
                    typed: usize,
                    actual_raw: Option<&str>,
                    value_changed: bool,
                    page_modified: bool,
                    whitespace_normalized: bool,
                    reason: Option<&str>| {
        TypeClassification {
            ok,
            status,
            typed,
            requested_length: requested_len,
            expected_length: expected_full_len,
            actual_length: actual_raw.map(|s| s.chars().count()),
            expected: redact_opt(Some(&expected_full_raw)),
            actual: redact_opt(actual_raw),
            value_changed,
            page_modified,
            sensitive: is_sensitive,
            whitespace_normalized,
            reason: reason.map(String::from),
            target_tag: before.tag.clone(),
        }
    };

    if before.cross_origin_frame {
        return make_res(
            false,
            "unverifiable",
            0,
            None,
            false,
            false,
            false,
            Some("cross_origin_iframe"),
        );
    }

    if before.disabled {
        return make_res(
            false,
            "not_written",
            0,
            Some(&before.value),
            false,
            false,
            false,
            Some("disabled"),
        );
    }

    if before.read_only {
        return make_res(
            false,
            "not_written",
            0,
            Some(&before.value),
            false,
            false,
            false,
            Some("readonly"),
        );
    }

    if requested_len == 0 {
        let actual_ref = after.map(|a| a.value.as_str()).unwrap_or(&before.value);
        return make_res(
            true,
            "written",
            0,
            Some(actual_ref),
            false,
            false,
            false,
            None,
        );
    }

    let Some(after) = after else {
        return make_res(
            false,
            "unverifiable",
            0,
            None,
            false,
            false,
            false,
            Some("target_navigated_or_lost"),
        );
    };

    if !after.token_matched {
        return make_res(
            false,
            "unverifiable",
            0,
            None,
            false,
            false,
            false,
            Some("target_navigated_or_lost"),
        );
    }

    if !after.connected {
        return make_res(
            false,
            "unverifiable",
            0,
            None,
            false,
            false,
            false,
            Some("target_detached"),
        );
    }

    if !after.still_focused {
        return make_res(
            false,
            "unverifiable",
            0,
            Some(&after.value),
            after.value != before.value,
            false,
            false,
            Some("focus_moved"),
        );
    }

    let value_changed = after.value != before.value;
    let page_modified = after
        .value_at_input_capture
        .as_deref()
        .is_some_and(|captured| captured != after.value);
    let inserted_data = extract_inserted_input_data(&after.input_events, is_multiline);

    if after.before_input_prevented && !after.input_fired {
        if !value_changed {
            return make_res(
                false,
                "not_written",
                0,
                Some(&after.value),
                false,
                false,
                false,
                Some("beforeinput_prevented"),
            );
        }
        return make_res(
            false,
            "rewritten",
            0,
            Some(&after.value),
            true,
            true,
            false,
            Some("page_rewrote_value"),
        );
    }

    // Branch A: Selection range known (`input[type=text|search|password|...]`, `textarea`, `contenteditable`).
    if let Some((sel_start, sel_end, prefix, suffix)) = sel_parts {
        let expected_full = format!("{prefix}{expected_text}{suffix}");
        if after.value == expected_full {
            if value_changed || after.input_fired {
                return make_res(
                    true,
                    "written",
                    requested_len,
                    Some(&after.value),
                    value_changed,
                    false,
                    false,
                    None,
                );
            }
            return make_res(
                false,
                "not_written",
                0,
                Some(&after.value),
                false,
                false,
                false,
                Some("unchanged_without_input"),
            );
        }

        if is_ce
            && matches_with_optional_nbsp(&expected_full, &after.value)
            && (value_changed || after.input_fired)
        {
            return make_res(
                true,
                "written",
                requested_len,
                Some(&after.value),
                value_changed,
                false,
                true,
                None,
            );
        }

        if !value_changed && !after.input_fired {
            return make_res(
                false,
                "not_written",
                0,
                Some(&after.value),
                false,
                false,
                false,
                Some("unchanged_without_input"),
            );
        }

        let after_chars: Vec<char> = after.value.chars().collect();
        let prefix_chars_len = prefix.chars().count();
        let suffix_chars_len = suffix.chars().count();
        let affixes_match = if after_chars.len() >= prefix_chars_len + suffix_chars_len {
            let after_prefix: String = after_chars[..prefix_chars_len].iter().collect();
            let after_suffix: String = after_chars[after_chars.len() - suffix_chars_len..]
                .iter()
                .collect();
            let p_ok = after_prefix == prefix
                || (is_ce && matches_with_optional_nbsp(&prefix, &after_prefix));
            let s_ok = after_suffix == suffix
                || (is_ce && matches_with_optional_nbsp(&suffix, &after_suffix));
            p_ok && s_ok
        } else {
            false
        };

        if affixes_match {
            let actual_inserted: String = after_chars
                [prefix_chars_len..after_chars.len() - suffix_chars_len]
                .iter()
                .collect();
            let inserted_chars = actual_inserted.chars().count();

            if !value_changed {
                if sel_start == sel_end {
                    return make_res(
                        false,
                        "not_written",
                        0,
                        Some(&after.value),
                        false,
                        page_modified,
                        false,
                        Some("unchanged"),
                    );
                }
                if inserted_data.as_deref() == Some(actual_inserted.as_str())
                    && inserted_chars > 0
                    && inserted_chars < requested_len
                    && starts_with_optional_nbsp(&expected_text, &actual_inserted, is_ce)
                {
                    return make_res(
                        false,
                        "partial",
                        inserted_chars,
                        Some(&after.value),
                        false,
                        page_modified,
                        false,
                        Some("truncated"),
                    );
                }
                if page_modified {
                    return make_res(
                        false,
                        "rewritten",
                        0,
                        Some(&after.value),
                        false,
                        true,
                        false,
                        Some("page_rewrote_value"),
                    );
                }
                return make_res(
                    false,
                    "not_written",
                    0,
                    Some(&after.value),
                    false,
                    false,
                    false,
                    Some("unchanged"),
                );
            }

            // Here value_changed == true!
            if inserted_chars == 0 {
                // W19: selection deleted and page JS filtered out all inserted chars.
                return make_res(
                    false,
                    "rewritten",
                    0,
                    Some(&after.value),
                    true,
                    true,
                    false,
                    Some("page_filtered_input"),
                );
            }

            if actual_inserted == expected_text {
                return make_res(
                    true,
                    "written",
                    requested_len,
                    Some(&after.value),
                    true,
                    false,
                    false,
                    None,
                );
            }

            if is_ce && matches_with_optional_nbsp(&expected_text, &actual_inserted) {
                return make_res(
                    true,
                    "written",
                    requested_len,
                    Some(&after.value),
                    true,
                    false,
                    true,
                    None,
                );
            }

            if inserted_chars < requested_len
                && starts_with_optional_nbsp(&expected_text, &actual_inserted, is_ce)
            {
                let max_len_hint = before
                    .max_length
                    .filter(|&m| m >= 0)
                    .map(|_| "maxlength_or_truncated")
                    .unwrap_or("truncated");
                return make_res(
                    false,
                    "partial",
                    inserted_chars,
                    Some(&after.value),
                    true,
                    page_modified,
                    false,
                    Some(max_len_hint),
                );
            }

            return make_res(
                false,
                "rewritten",
                0,
                Some(&after.value),
                true,
                true,
                false,
                Some("page_rewrote_value"),
            );
        }

        // Prefix/suffix did not match: page JS rewrote value outside the selection.
        return make_res(
            false,
            "rewritten",
            0,
            Some(&after.value),
            value_changed,
            true,
            false,
            Some("page_rewrote_value"),
        );
    }

    // Branch B: Controls without selectionStart/selectionEnd (e.g. <input type="number">, <input type="email">).
    if after.bad_input && (!value_changed || after.value.is_empty()) {
        return make_res(
            false,
            "not_written",
            0,
            Some(&after.value),
            value_changed,
            false,
            false,
            Some("invalid_input_for_control"),
        );
    }

    if !value_changed && !after.input_fired {
        return make_res(
            false,
            "not_written",
            0,
            Some(&after.value),
            false,
            false,
            false,
            Some("rejected_by_control"),
        );
    }

    if page_modified {
        if after.value == expected_text && (before.value.is_empty() || value_changed) {
            return make_res(
                true,
                "written",
                requested_len,
                Some(&after.value),
                value_changed,
                true,
                false,
                None,
            );
        }
        return make_res(
            false,
            "rewritten",
            0,
            Some(&after.value),
            value_changed,
            true,
            false,
            Some("page_rewrote_value"),
        );
    }

    if !value_changed {
        if after.value == expected_text {
            return make_res(
                true,
                "written",
                requested_len,
                Some(&after.value),
                false,
                false,
                false,
                None,
            );
        }
        let after_len = after.value.chars().count();
        if after_len > 0 && after_len < requested_len && expected_text.starts_with(&after.value) {
            return make_res(
                false,
                "partial",
                after_len,
                Some(&after.value),
                false,
                false,
                false,
                Some("truncated"),
            );
        }
        return make_res(
            false,
            "not_written",
            0,
            Some(&after.value),
            false,
            false,
            false,
            Some("unchanged"),
        );
    }

    // value_changed == true && !page_modified
    if after.value == expected_text {
        return make_res(
            true,
            "written",
            requested_len,
            Some(&after.value),
            true,
            false,
            false,
            None,
        );
    }

    if is_ce && matches_with_optional_nbsp(&expected_text, &after.value) {
        return make_res(
            true,
            "written",
            requested_len,
            Some(&after.value),
            true,
            false,
            true,
            None,
        );
    }

    if let Some(diff) = compute_pure_insertion_diff(&before.value, &after.value) {
        if diff == expected_text {
            return make_res(
                true,
                "written",
                requested_len,
                Some(&after.value),
                true,
                false,
                false,
                None,
            );
        }
        if is_ce && matches_with_optional_nbsp(&expected_text, &diff) {
            return make_res(
                true,
                "written",
                requested_len,
                Some(&after.value),
                true,
                false,
                true,
                None,
            );
        }
        let diff_len = diff.chars().count();
        if diff_len > 0
            && diff_len < requested_len
            && starts_with_optional_nbsp(&expected_text, &diff, is_ce)
        {
            return make_res(
                false,
                "partial",
                diff_len,
                Some(&after.value),
                true,
                false,
                false,
                Some("truncated"),
            );
        }
    }

    let after_len = after.value.chars().count();
    if before.value.is_empty()
        && after_len > 0
        && after_len < requested_len
        && starts_with_optional_nbsp(&expected_text, &after.value, is_ce)
    {
        return make_res(
            false,
            "partial",
            after_len,
            Some(&after.value),
            true,
            false,
            false,
            Some("truncated"),
        );
    }

    make_res(
        false,
        "rewritten",
        0,
        Some(&after.value),
        true,
        true,
        false,
        Some("page_rewrote_value"),
    )
}

// === B02, B03 & B09: Target Ownership Graph & Generation Tracking ===

#[derive(Debug, Default, Clone)]
struct SessionTargets {
    active_target_id: String,
    owned_targets: HashSet<String>,
    target_stack: Vec<String>,
    opener_of: HashMap<String, String>,
    popup_seq: u64,
    target_generation: u64,
    previous_target_id: Option<String>,
    last_target_change_reason: Option<String>,
    last_action_target_id: Option<String>,
    last_action_target_generation: Option<u64>,
    destroying: bool,
}

#[derive(Debug, Clone)]
struct SessionTargetMetadata {
    target_id: String,
    target_generation: u64,
    previous_target_id: Option<String>,
    last_target_change_reason: Option<String>,
    target_changed_since_last_action: bool,
}

struct PreparedPageAction {
    sess: Arc<BrowserSession>,
    cdp: CdpConnection,
    meta: SessionTargetMetadata,
    url: String,
    settled: bool,
}

enum PageActionPrep {
    Ready(PreparedPageAction),
    TargetChanged(Value),
}

fn attach_target_metadata(
    payload: &mut Value,
    meta: &SessionTargetMetadata,
    url: Option<&str>,
    settled: bool,
    force_changed: bool,
) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    let changed = force_changed || meta.target_changed_since_last_action;
    obj.insert("targetId".into(), json!(meta.target_id));
    obj.insert("targetGeneration".into(), json!(meta.target_generation));
    if let Some(u) = url.filter(|s| !s.is_empty()) {
        obj.entry("url".to_string()).or_insert_with(|| json!(u));
    }
    obj.insert("targetChanged".into(), json!(changed));
    obj.insert("targetChangedSinceLastAction".into(), json!(changed));
    obj.insert("settled".into(), json!(settled));
    if changed {
        if let Some(ref prev) = meta.previous_target_id {
            obj.insert("previousTargetId".into(), json!(prev));
        }
        if let Some(ref reason) = meta.last_target_change_reason {
            obj.insert("targetChangeReason".into(), json!(reason));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetCreatedAction {
    Ignore,
    CloseOrphan(String),
    SwitchToPopup {
        session_id: String,
        new_target_id: String,
        popup_seq: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetDestroyedAction {
    Ignore,
    BackgroundTargetRemoved {
        session_id: String,
    },
    FallbackToParent {
        session_id: String,
        target_id: String,
    },
    SessionLostAllTargets {
        session_id: String,
    },
}

#[derive(Debug, Default)]
struct TargetOwnershipGraph {
    by_session: HashMap<String, SessionTargets>,
    destroyed_targets: HashMap<String, Instant>,
}

impl TargetOwnershipGraph {
    fn prune_destroyed(&mut self) {
        let ttl = Duration::from_secs(DESTROYED_TARGET_TTL_SECS);
        self.destroyed_targets.retain(|_, ts| ts.elapsed() < ttl);
    }

    fn is_destroyed_target(&mut self, target_id: &str) -> bool {
        self.prune_destroyed();
        self.destroyed_targets.contains_key(target_id)
    }

    fn register_initial_target(&mut self, session_id: &str, target_id: &str) {
        self.prune_destroyed();
        self.destroyed_targets.remove(target_id);
        let entry = self.by_session.entry(session_id.to_string()).or_default();
        entry.destroying = false;
        let changed = !entry.active_target_id.is_empty() && entry.active_target_id != target_id;
        if entry.target_generation == 0 {
            entry.target_generation = 1;
            entry.last_target_change_reason = Some("initial".into());
        } else if changed {
            entry.previous_target_id = Some(entry.active_target_id.clone());
            entry.target_generation = entry.target_generation.saturating_add(1);
            entry.last_target_change_reason = Some("target_created".into());
        }
        entry.active_target_id = target_id.to_string();
        entry.owned_targets.insert(target_id.to_string());
    }

    fn target_metadata_of(&self, session_id: &str) -> Option<SessionTargetMetadata> {
        let st = self.by_session.get(session_id)?;
        if st.destroying {
            return None;
        }
        let target_gen = st.target_generation.max(1);
        let changed_since_last_action = match (
            st.last_action_target_id.as_deref(),
            st.last_action_target_generation,
        ) {
            (Some(last_tid), Some(last_gen)) => {
                last_tid != st.active_target_id || last_gen != target_gen
            }
            _ => false,
        };
        let prev_for_change = if changed_since_last_action {
            st.previous_target_id
                .clone()
                .or_else(|| st.last_action_target_id.clone())
        } else {
            st.previous_target_id.clone()
        };
        Some(SessionTargetMetadata {
            target_id: st.active_target_id.clone(),
            target_generation: target_gen,
            previous_target_id: prev_for_change,
            last_target_change_reason: st.last_target_change_reason.clone(),
            target_changed_since_last_action: changed_since_last_action,
        })
    }

    fn record_action_target(&mut self, session_id: &str, target_id: &str, target_generation: u64) {
        if let Some(st) = self.by_session.get_mut(session_id)
            && !st.destroying
            && !target_id.is_empty()
        {
            st.last_action_target_id = Some(target_id.to_string());
            st.last_action_target_generation = Some(target_generation.max(1));
        }
    }

    fn is_known_owned_target(&self, target_id: &str) -> bool {
        self.by_session.values().any(|st| {
            !st.destroying
                && (st.active_target_id == target_id || st.owned_targets.contains(target_id))
        })
    }

    fn find_session_by_owned_target(&self, target_id: &str) -> Option<String> {
        self.by_session.iter().find_map(|(sid, st)| {
            if !st.destroying
                && (st.active_target_id == target_id || st.owned_targets.contains(target_id))
            {
                Some(sid.clone())
            } else {
                None
            }
        })
    }

    fn find_session_by_active_target(&self, target_id: &str) -> Option<String> {
        self.by_session.iter().find_map(|(sid, st)| {
            if !st.destroying && st.active_target_id == target_id {
                Some(sid.clone())
            } else {
                None
            }
        })
    }

    fn active_target_of(&self, session_id: &str) -> Option<String> {
        self.by_session
            .get(session_id)
            .filter(|st| !st.destroying && !st.active_target_id.is_empty())
            .map(|st| st.active_target_id.clone())
    }

    fn popup_seq_of(&self, session_id: &str) -> u64 {
        self.by_session
            .get(session_id)
            .map(|st| st.popup_seq)
            .unwrap_or(0)
    }

    fn owned_targets_of(&self, session_id: &str) -> HashSet<String> {
        self.by_session
            .get(session_id)
            .map(|st| st.owned_targets.clone())
            .unwrap_or_default()
    }

    fn on_target_created(
        &mut self,
        target_id: &str,
        opener_id: Option<&str>,
        fallback_session_id: Option<&str>,
    ) -> TargetCreatedAction {
        if target_id.is_empty() {
            return TargetCreatedAction::Ignore;
        }
        self.prune_destroyed();

        if self.is_known_owned_target(target_id) {
            return TargetCreatedAction::Ignore;
        }

        if let Some(oid) = opener_id {
            let opener_is_destroying = self.by_session.values().any(|st| {
                st.destroying && (st.active_target_id == oid || st.owned_targets.contains(oid))
            });
            if self.destroyed_targets.contains_key(oid) || opener_is_destroying {
                self.destroyed_targets
                    .insert(target_id.to_string(), Instant::now());
                return TargetCreatedAction::CloseOrphan(target_id.to_string());
            }
        }

        let owner_sid = opener_id
            .and_then(|oid| self.find_session_by_owned_target(oid))
            .or_else(|| {
                fallback_session_id.and_then(|sid| {
                    self.by_session
                        .get(sid)
                        .filter(|st| !st.destroying)
                        .map(|_| sid.to_string())
                })
            });

        let Some(sid) = owner_sid else {
            return TargetCreatedAction::Ignore;
        };

        let Some(entry) = self.by_session.get_mut(&sid) else {
            return TargetCreatedAction::Ignore;
        };
        if entry.destroying {
            self.destroyed_targets
                .insert(target_id.to_string(), Instant::now());
            return TargetCreatedAction::CloseOrphan(target_id.to_string());
        }

        let prev_tid = if !entry.active_target_id.is_empty() && entry.active_target_id != target_id
        {
            Some(entry.active_target_id.clone())
        } else {
            None
        };
        if let Some(ref prev) = prev_tid
            && entry.owned_targets.contains(prev)
        {
            entry.target_stack.retain(|id| id != prev);
            entry.target_stack.push(prev.clone());
        }
        entry.owned_targets.insert(target_id.to_string());
        if let Some(oid) = opener_id {
            entry
                .opener_of
                .insert(target_id.to_string(), oid.to_string());
        }
        entry.active_target_id = target_id.to_string();
        entry.popup_seq = entry.popup_seq.saturating_add(1);
        entry.target_generation = entry.target_generation.max(1).saturating_add(1);
        if let Some(prev) = prev_tid {
            entry.previous_target_id = Some(prev);
        }
        entry.last_target_change_reason = Some("popup_opened".into());

        TargetCreatedAction::SwitchToPopup {
            session_id: sid,
            new_target_id: target_id.to_string(),
            popup_seq: entry.popup_seq,
        }
    }

    fn on_target_destroyed(&mut self, target_id: &str) -> TargetDestroyedAction {
        if target_id.is_empty() {
            return TargetDestroyedAction::Ignore;
        }
        let owner_sid = self.by_session.iter().find_map(|(sid, st)| {
            if st.active_target_id == target_id || st.owned_targets.contains(target_id) {
                Some(sid.clone())
            } else {
                None
            }
        });

        let Some(sid) = owner_sid else {
            return TargetDestroyedAction::Ignore;
        };
        let Some(entry) = self.by_session.get_mut(&sid) else {
            return TargetDestroyedAction::Ignore;
        };

        entry.owned_targets.remove(target_id);
        entry.target_stack.retain(|id| id != target_id);
        entry.opener_of.remove(target_id);

        if entry.destroying {
            return TargetDestroyedAction::Ignore;
        }

        if entry.active_target_id != target_id {
            return TargetDestroyedAction::BackgroundTargetRemoved { session_id: sid };
        }

        while let Some(fallback_id) = entry.target_stack.pop() {
            if entry.owned_targets.contains(&fallback_id) {
                entry.previous_target_id = Some(target_id.to_string());
                entry.active_target_id = fallback_id.clone();
                entry.target_generation = entry.target_generation.max(1).saturating_add(1);
                entry.last_target_change_reason = Some("target_closed_fallback".into());
                return TargetDestroyedAction::FallbackToParent {
                    session_id: sid,
                    target_id: fallback_id,
                };
            }
        }

        entry.previous_target_id = Some(target_id.to_string());
        entry.active_target_id.clear();
        entry.target_generation = entry.target_generation.max(1).saturating_add(1);
        entry.last_target_change_reason = Some("target_closed".into());
        TargetDestroyedAction::SessionLostAllTargets { session_id: sid }
    }

    fn begin_destroy(&mut self, session_id: &str) -> Vec<String> {
        self.prune_destroyed();
        let Some(mut entry) = self.by_session.remove(session_id) else {
            return Vec::new();
        };
        entry.destroying = true;

        // Collect children before parents so closing order is cleanest.
        let mut seen = HashSet::new();
        let mut ordered = Vec::new();
        if !entry.active_target_id.is_empty() && seen.insert(entry.active_target_id.clone()) {
            ordered.push(entry.active_target_id.clone());
        }
        for id in entry.target_stack.iter().rev() {
            if !id.is_empty() && seen.insert(id.clone()) {
                ordered.push(id.clone());
            }
        }
        for id in &entry.owned_targets {
            if !id.is_empty() && seen.insert(id.clone()) {
                ordered.push(id.clone());
            }
        }

        let now = Instant::now();
        for id in &ordered {
            self.destroyed_targets.insert(id.clone(), now);
        }
        ordered
    }
}

// === B04: Navigation Generation State Machine ===

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavCommandKind {
    Navigate,
    Reload,
    History,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NavOutcome {
    Completed,
    TimedOut,
    Superseded,
    Aborted,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NavEventEffect {
    Ignored,
    StateUpdated {
        should_refresh_history_flags: bool,
    },
    LoadCompleted {
        generation: u64,
        settle_waiter: bool,
        complete_reload_activity: bool,
    },
    LoadFailed {
        generation: u64,
        error_url: String,
    },
}

#[derive(Debug, Clone, Default)]
struct RefreshedMetadata {
    url: Option<String>,
    title: Option<String>,
    ready_state: Option<String>,
    can_go_back: Option<bool>,
    can_go_forward: Option<bool>,
    viewport: Option<(u32, u32)>,
    mark_ready_if_complete: bool,
}

#[derive(Debug, Clone)]
struct SessionSnapshot {
    page_id: String,
    target_id: String,
    main_frame_id: Option<String>,
    nav_generation: u64,
    completed_generation: u64,
    frame_loading: bool,
    document_loading: bool,
    cross_doc_committed: bool,
    saw_commit: bool,
    require_commit: bool,
    pending_reload_gen: Option<u64>,
    url: String,
    title: Option<String>,
    favicon: Option<String>,
    page_status: String, // "idle" | "loading" | "ready" | "error" | "closed"
    initialized: bool,
    visible: bool,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
    owner: Option<String>,
    agent_run_id: Option<String>,
    viewport_width: u32,
    viewport_height: u32,
    created_at: i64,
    updated_at: i64,
}

impl SessionSnapshot {
    fn uninitialized() -> Self {
        let now = now_ms();
        Self {
            page_id: String::new(),
            target_id: String::new(),
            main_frame_id: None,
            nav_generation: 0,
            completed_generation: 0,
            frame_loading: false,
            document_loading: false,
            cross_doc_committed: false,
            saw_commit: false,
            require_commit: false,
            pending_reload_gen: None,
            url: String::new(),
            title: None,
            favicon: None,
            page_status: "idle".into(),
            initialized: false,
            visible: false,
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            owner: None,
            agent_run_id: None,
            viewport_width: 1280,
            viewport_height: 800,
            created_at: now,
            updated_at: now,
        }
    }

    fn begin_navigation(&mut self, kind: NavCommandKind, tentative_url: Option<&str>) -> u64 {
        self.nav_generation = self.nav_generation.saturating_add(1);
        self.loading = true;
        self.frame_loading = true;
        self.document_loading = true;
        self.cross_doc_committed = false;
        self.saw_commit = false;
        self.require_commit = true;
        self.page_status = "loading".into();
        self.title = None;
        if let Some(u) = tentative_url {
            self.url = u.to_string();
        }
        self.pending_reload_gen = if kind == NavCommandKind::Reload {
            Some(self.nav_generation)
        } else {
            None
        };
        self.updated_at = now_ms();
        self.nav_generation
    }

    fn on_target_switched(&mut self, new_target_id: &str, expected_url: Option<&str>) -> u64 {
        self.nav_generation = self.nav_generation.saturating_add(1);
        self.target_id = new_target_id.to_string();
        self.main_frame_id = None;
        self.title = None;
        self.loading = false;
        self.frame_loading = false;
        self.document_loading = false;
        self.cross_doc_committed = false;
        self.saw_commit = false;
        self.require_commit = false;
        self.pending_reload_gen = None;
        self.initialized = true;
        self.page_status = "ready".into();
        if let Some(u) = expected_url.filter(|s| !s.is_empty() && *s != "about:blank") {
            self.url = u.to_string();
        }
        self.updated_at = now_ms();
        self.nav_generation
    }

    fn on_frame_started_loading(
        &mut self,
        target_id: &str,
        frame_id: Option<&str>,
    ) -> NavEventEffect {
        if self.target_id != target_id {
            return NavEventEffect::Ignored;
        }
        if let (Some(main), Some(fid)) = (self.main_frame_id.as_deref(), frame_id)
            && main != fid
        {
            return NavEventEffect::Ignored;
        }
        self.loading = true;
        self.frame_loading = true;
        self.page_status = "loading".into();
        self.updated_at = now_ms();
        NavEventEffect::StateUpdated {
            should_refresh_history_flags: false,
        }
    }

    fn on_frame_navigated(
        &mut self,
        target_id: &str,
        frame_id: Option<&str>,
        is_subframe: bool,
        url: &str,
        unreachable_url: Option<&str>,
        nav_type: Option<&str>,
    ) -> NavEventEffect {
        if self.target_id != target_id || is_subframe {
            return NavEventEffect::Ignored;
        }
        if let Some(fid) = frame_id.filter(|s| !s.is_empty()) {
            self.main_frame_id = Some(fid.to_string());
        }

        let is_error = unreachable_url.is_some() || url.starts_with("chrome-error://");
        if is_error {
            let err_url = unreachable_url.unwrap_or(url).to_string();
            self.url = err_url.clone();
            self.saw_commit = true;
            self.loading = false;
            self.frame_loading = false;
            self.document_loading = false;
            self.cross_doc_committed = false;
            self.require_commit = false;
            self.page_status = "error".into();
            self.pending_reload_gen = None;
            self.completed_generation = self.nav_generation;
            self.updated_at = now_ms();
            return NavEventEffect::LoadFailed {
                generation: self.nav_generation,
                error_url: err_url,
            };
        }

        if !url.is_empty() {
            self.url = url.to_string();
        }
        self.saw_commit = true;

        if nav_type == Some("BackForwardCacheRestore") {
            self.loading = false;
            self.frame_loading = false;
            self.document_loading = false;
            self.cross_doc_committed = false;
            self.require_commit = false;
            self.page_status = "ready".into();
            self.completed_generation = self.nav_generation;
            let complete_reload = self.pending_reload_gen.take() == Some(self.nav_generation);
            self.updated_at = now_ms();
            return NavEventEffect::LoadCompleted {
                generation: self.nav_generation,
                settle_waiter: true,
                complete_reload_activity: complete_reload,
            };
        }

        // Cross-document commit: if unsolicited (link click / script nav), bump generation.
        if !self.loading {
            self.nav_generation = self.nav_generation.saturating_add(1);
            self.require_commit = false;
        }
        self.title = None;
        self.loading = true;
        self.frame_loading = true;
        self.document_loading = true;
        self.cross_doc_committed = true;
        self.page_status = "loading".into();
        self.updated_at = now_ms();
        NavEventEffect::StateUpdated {
            should_refresh_history_flags: true,
        }
    }

    fn on_navigated_within_document(
        &mut self,
        target_id: &str,
        frame_id: Option<&str>,
        url: &str,
    ) -> NavEventEffect {
        if self.target_id != target_id {
            return NavEventEffect::Ignored;
        }
        if let (Some(main), Some(fid)) = (self.main_frame_id.as_deref(), frame_id)
            && main != fid
        {
            return NavEventEffect::Ignored;
        }
        if !url.is_empty() {
            self.url = url.to_string();
        }
        self.saw_commit = true;
        self.updated_at = now_ms();

        // If a cross-document load is actively streaming resources (W11), keep loading=true.
        if self.cross_doc_committed {
            return NavEventEffect::StateUpdated {
                should_refresh_history_flags: true,
            };
        }

        // Same-document SPA navigation (pushState/popstate/hash): bump generation if not already in-flight.
        if !self.loading {
            self.nav_generation = self.nav_generation.saturating_add(1);
        }
        self.loading = false;
        self.frame_loading = false;
        self.document_loading = false;
        self.require_commit = false;
        if self.page_status != "error" {
            self.page_status = "ready".into();
        }
        self.completed_generation = self.nav_generation;
        self.updated_at = now_ms();
        NavEventEffect::LoadCompleted {
            generation: self.nav_generation,
            settle_waiter: true,
            complete_reload_activity: false,
        }
    }

    fn on_dom_content_event_fired(&mut self, target_id: &str) -> NavEventEffect {
        if self.target_id != target_id {
            return NavEventEffect::Ignored;
        }
        // Keep loading=true until loadEventFired / frameStoppedLoading so slow images/subresources
        // are not falsely reported complete.
        NavEventEffect::Ignored
    }

    fn on_load_or_stop(
        &mut self,
        target_id: &str,
        frame_id: Option<&str>,
        is_frame_stopped: bool,
    ) -> NavEventEffect {
        if self.target_id != target_id {
            return NavEventEffect::Ignored;
        }
        if is_frame_stopped
            && let (Some(main), Some(fid)) = (self.main_frame_id.as_deref(), frame_id)
            && main != fid
        {
            return NavEventEffect::Ignored;
        }
        // Ignore stale stop/load from previous document before new navigation commits.
        if self.require_commit && !self.saw_commit {
            return NavEventEffect::Ignored;
        }
        // Deduplicate back-to-back loadEventFired + frameStoppedLoading for same generation.
        if !self.loading
            && self.completed_generation == self.nav_generation
            && self.nav_generation > 0
        {
            return NavEventEffect::Ignored;
        }

        self.loading = false;
        self.frame_loading = false;
        self.document_loading = false;
        self.cross_doc_committed = false;
        self.require_commit = false;
        if self.page_status != "error" {
            self.page_status = "ready".into();
        }
        self.completed_generation = self.nav_generation;
        let complete_reload = self.pending_reload_gen.take() == Some(self.nav_generation);
        self.updated_at = now_ms();
        NavEventEffect::LoadCompleted {
            generation: self.nav_generation,
            settle_waiter: true,
            complete_reload_activity: complete_reload,
        }
    }

    fn on_stop_loading(&mut self) -> (u64, bool) {
        let had_pending_reload = self.pending_reload_gen.take().is_some();
        self.nav_generation = self.nav_generation.saturating_add(1);
        self.loading = false;
        self.frame_loading = false;
        self.document_loading = false;
        self.cross_doc_committed = false;
        self.require_commit = false;
        if self.page_status == "loading" {
            self.page_status = "ready".into();
        }
        self.completed_generation = self.nav_generation;
        self.updated_at = now_ms();
        (self.nav_generation, had_pending_reload)
    }

    /// Applies refreshed DOM/history metadata ONLY if both `target_id` and `nav_generation` still match.
    fn apply_refreshed_metadata(
        &mut self,
        expected_target_id: &str,
        expected_generation: u64,
        meta: RefreshedMetadata,
    ) -> bool {
        if self.target_id != expected_target_id || self.nav_generation != expected_generation {
            return false;
        }
        if let Some(back) = meta.can_go_back {
            self.can_go_back = back;
        }
        if let Some(fwd) = meta.can_go_forward {
            self.can_go_forward = fwd;
        }
        if let Some(url) = meta.url
            && !url.is_empty()
            && (!url.starts_with("chrome-error://") || self.page_status == "error")
        {
            self.url = url;
        }
        if let Some(title) = meta.title {
            self.title = if title.is_empty() { None } else { Some(title) };
        }
        if let Some((w, h)) = meta.viewport
            && w > 0
            && h > 0
        {
            self.viewport_width = w.clamp(1, 1920);
            self.viewport_height = h.clamp(1, 1200);
        }
        if meta.mark_ready_if_complete && meta.ready_state.as_deref() == Some("complete") {
            self.loading = false;
            self.frame_loading = false;
            self.document_loading = false;
            self.cross_doc_committed = false;
            self.require_commit = false;
            if self.page_status != "error" {
                self.page_status = "ready".into();
            }
            self.completed_generation = self.nav_generation;
        }
        self.updated_at = now_ms();
        true
    }

    fn to_status_json(&self) -> Value {
        let page = if self.initialized && !self.page_id.is_empty() {
            let mut obj = serde_json::Map::new();
            obj.insert("id".into(), json!(self.page_id));
            obj.insert("url".into(), json!(self.url));
            if let Some(ref title) = self.title
                && !title.is_empty()
            {
                obj.insert("title".into(), json!(title));
            }
            if let Some(ref fav) = self.favicon
                && !fav.is_empty()
            {
                obj.insert("favicon".into(), json!(fav));
            }
            obj.insert("status".into(), json!(self.page_status));
            obj.insert("createdAt".into(), json!(self.created_at));
            obj.insert("updatedAt".into(), json!(self.updated_at));
            Value::Object(obj)
        } else {
            Value::Null
        };

        let mut status = serde_json::Map::new();
        status.insert("initialized".into(), json!(self.initialized));
        status.insert("page".into(), page);
        status.insert("canGoBack".into(), json!(self.can_go_back));
        status.insert("canGoForward".into(), json!(self.can_go_forward));
        status.insert("visible".into(), json!(self.visible));
        status.insert("loading".into(), json!(self.loading));
        if let Some(ref owner) = self.owner
            && (owner == "agent" || owner == "user")
        {
            status.insert("owner".into(), json!(owner));
        }
        if let Some(ref run_id) = self.agent_run_id
            && !run_id.is_empty()
        {
            status.insert("agentRunId".into(), json!(run_id));
        }
        Value::Object(status)
    }
}

struct NavWaiterEntry {
    generation: u64,
    target_id: String,
    tx: Option<oneshot::Sender<NavOutcome>>,
}

struct BrowserSession {
    session_id: String,
    state: Arc<Mutex<SessionSnapshot>>,
    cdp: Mutex<Option<CdpConnection>>,
    nav_waiter: Mutex<Option<NavWaiterEntry>>,
    preview_stop: Mutex<Option<oneshot::Sender<()>>>,
    preview_run_id: Mutex<Option<String>>,
    preview_sequence: Arc<AtomicU64>,
    switching_lock: AsyncMutex<()>,
    switching_inflight: AtomicUsize,
    switching_notify: Notify,
}

impl BrowserSession {
    fn new(session_id: String, snap: SessionSnapshot) -> Self {
        Self {
            session_id,
            state: Arc::new(Mutex::new(snap)),
            cdp: Mutex::new(None),
            nav_waiter: Mutex::new(None),
            preview_stop: Mutex::new(None),
            preview_run_id: Mutex::new(None),
            preview_sequence: Arc::new(AtomicU64::new(0)),
            switching_lock: AsyncMutex::new(()),
            switching_inflight: AtomicUsize::new(0),
            switching_notify: Notify::new(),
        }
    }

    fn current_cdp(&self) -> Option<CdpConnection> {
        self.cdp
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .filter(|c| c.alive.load(Ordering::SeqCst))
    }

    fn set_nav_waiter(&self, generation: u64, target_id: String) -> oneshot::Receiver<NavOutcome> {
        let (tx, rx) = oneshot::channel();
        if let Ok(mut guard) = self.nav_waiter.lock() {
            if let Some(mut prev) = guard.take()
                && let Some(prev_tx) = prev.tx.take()
            {
                let _ = prev_tx.send(NavOutcome::Superseded);
            }
            *guard = Some(NavWaiterEntry {
                generation,
                target_id,
                tx: Some(tx),
            });
        }
        rx
    }

    fn settle_nav_waiter(
        &self,
        expected_target_id: Option<&str>,
        expected_gen: Option<u64>,
        outcome: NavOutcome,
    ) {
        if let Ok(mut guard) = self.nav_waiter.lock() {
            let matches = match guard.as_ref() {
                Some(entry) => {
                    expected_target_id.is_none_or(|tid| entry.target_id == tid)
                        && expected_gen.is_none_or(|g| entry.generation == g)
                }
                None => false,
            };
            if matches
                && let Some(mut entry) = guard.take()
                && let Some(tx) = entry.tx.take()
            {
                let _ = tx.send(outcome);
            }
        }
    }

    async fn wait_for_switching_idle(&self, timeout_ms: u64) {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        while self.switching_inflight.load(Ordering::SeqCst) > 0 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let notified = self.switching_notify.notified();
            if self.switching_inflight.load(Ordering::SeqCst) == 0 {
                break;
            }
            let _ = tokio::time::timeout(remaining, notified).await;
        }
    }
}

struct SwitchingInflightGuard {
    sess: Arc<BrowserSession>,
}

impl Drop for SwitchingInflightGuard {
    fn drop(&mut self) {
        self.sess.switching_inflight.fetch_sub(1, Ordering::SeqCst);
        self.sess.switching_notify.notify_waiters();
    }
}

#[derive(Debug, Clone)]
struct RecentWindowOpen {
    session_id: String,
    url: String,
    created_at: Instant,
}

#[derive(Default)]
struct BrowserRegistry {
    sessions: HashMap<String, Arc<BrowserSession>>,
    ownership: TargetOwnershipGraph,
    recent_window_opens: Vec<RecentWindowOpen>,
    creating_isolated_target_count: usize,
}

impl BrowserRegistry {
    fn prune_recent_window_opens(&mut self) {
        let ttl = Duration::from_millis(RECENT_WINDOW_OPEN_TTL_MS);
        self.recent_window_opens
            .retain(|entry| entry.created_at.elapsed() < ttl);
    }

    fn record_window_open(&mut self, session_id: String, url: String) {
        self.prune_recent_window_opens();
        self.recent_window_opens.push(RecentWindowOpen {
            session_id,
            url,
            created_at: Instant::now(),
        });
    }

    fn has_recent_window_open(&mut self, session_id: &str) -> bool {
        self.prune_recent_window_opens();
        self.recent_window_opens
            .iter()
            .any(|e| e.session_id == session_id)
    }

    fn has_matching_window_open_for_session(&mut self, session_id: &str, target_url: &str) -> bool {
        self.prune_recent_window_opens();
        self.recent_window_opens.iter().any(|entry| {
            if entry.session_id != session_id {
                return false;
            }
            if target_url.is_empty()
                || target_url == "about:blank"
                || entry.url.is_empty()
                || entry.url == "about:blank"
            {
                return entry.created_at.elapsed() <= Duration::from_millis(2_000);
            }
            entry.url == target_url
                || target_url.starts_with(&entry.url)
                || entry.url.starts_with(target_url)
                || target_url.ends_with(&entry.url)
        })
    }

    fn consume_matching_window_open(
        &mut self,
        target_url: &str,
        restrict_session: Option<&str>,
    ) -> Option<RecentWindowOpen> {
        self.prune_recent_window_opens();
        let idx = self.recent_window_opens.iter().position(|entry| {
            if let Some(sid) = restrict_session
                && entry.session_id != sid
            {
                return false;
            }
            if target_url.is_empty()
                || target_url == "about:blank"
                || entry.url.is_empty()
                || entry.url == "about:blank"
            {
                return entry.created_at.elapsed() <= Duration::from_millis(2_000);
            }
            entry.url == target_url
                || target_url.starts_with(&entry.url)
                || entry.url.starts_with(target_url)
                || target_url.ends_with(&entry.url)
        })?;
        Some(self.recent_window_opens.remove(idx))
    }
}

struct BrowserShared {
    ctx: Arc<CoreRuntimeContext>,
    runtime: Mutex<Option<BrowserRuntime>>,
    browser_cdp: AsyncMutex<Option<(u16, CdpConnection)>>,
    registry: Mutex<BrowserRegistry>,
}

struct CreatingTargetGuard {
    shared: Arc<BrowserShared>,
}

impl Drop for CreatingTargetGuard {
    fn drop(&mut self) {
        if let Ok(mut reg) = self.shared.registry.lock() {
            reg.creating_isolated_target_count =
                reg.creating_isolated_target_count.saturating_sub(1);
        }
    }
}

impl BrowserShared {
    fn debug_port(&self) -> Option<u16> {
        self.runtime
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|r| r.debug_port))
    }

    fn emit_status_changed(&self, session_id: &str, reason: &str, status: Option<Value>) {
        let visible = status
            .as_ref()
            .and_then(|s| s.get("visible"))
            .and_then(Value::as_bool);
        let mut payload = json!({
            "sessionId": session_id,
            "reason": reason,
            "windowId": 1,
            "status": status.unwrap_or(Value::Null),
            "version": now_ms(),
        });
        if let Some(vis) = visible {
            payload["visible"] = json!(vis);
        }
        self.ctx.emit("browser.status.changed", payload);
    }

    fn emit_activity(
        &self,
        session_id: &str,
        page_id: Option<&str>,
        kind: &str,
        action: &str,
        phase: &str,
        extra: Option<Value>,
    ) {
        let mut payload = json!({
            "id": format!("bact-{}", uuid::Uuid::new_v4()),
            "sessionId": session_id,
            "windowId": 1,
            "kind": kind,
            "action": action,
            "phase": phase,
            "timestamp": now_ms(),
        });
        if let Some(pid) = page_id.filter(|s| !s.is_empty()) {
            payload["pageId"] = json!(pid);
        }
        if let Some(Value::Object(map)) = extra
            && let Some(obj) = payload.as_object_mut()
        {
            for (k, v) in map {
                obj.insert(k, v);
            }
        }
        self.ctx.emit("browser.activity.changed", payload);
    }

    fn is_session_current(&self, sess: &Arc<BrowserSession>) -> bool {
        self.registry
            .lock()
            .ok()
            .and_then(|reg| reg.sessions.get(&sess.session_id).cloned())
            .is_some_and(|cur| Arc::ptr_eq(&cur, sess))
    }

    async fn close_target_best_effort(&self, target_id: &str) {
        if target_id.is_empty() {
            return;
        }
        let browser_conn = {
            let guard = self.browser_cdp.lock().await;
            guard
                .as_ref()
                .filter(|(_, c)| c.alive.load(Ordering::SeqCst))
                .map(|(_, c)| c.clone())
        };
        let mut closed_via_cdp = false;
        if let Some(conn) = browser_conn
            && conn
                .send_command(
                    "Target.closeTarget",
                    json!({ "targetId": target_id }),
                    2_000,
                )
                .await
                .is_ok_and(|result| result["success"] != false)
        {
            closed_via_cdp = true;
        }
        if !closed_via_cdp && let Some(port) = self.debug_port() {
            let client = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap_or_default();
            let url = format!("http://127.0.0.1:{port}/json/close/{target_id}");
            let _ = client.get(&url).send().await;
        }
    }

    async fn ensure_browser_cdp(self: &Arc<Self>, port: u16) -> Option<CdpConnection> {
        {
            let guard = self.browser_cdp.lock().await;
            if let Some((p, ref conn)) = *guard
                && p == port
                && conn.alive.load(Ordering::SeqCst)
            {
                return Some(conn.clone());
            }
        }

        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_default();
        let version_url = format!("http://127.0.0.1:{port}/json/version");
        let version: Value = client
            .get(&version_url)
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        let ws_url = version
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)?
            .to_string();
        if ws_url.is_empty() {
            return None;
        }

        let (ws_stream, _) = tokio_tungstenite::connect_async(&ws_url).await.ok()?;
        let (mut write, mut read) = ws_stream.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let pending: PendingCdpReplies = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));

        let alive_writer = Arc::clone(&alive);
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if write.send(Message::Text(msg.into())).await.is_err() {
                    break;
                }
            }
            alive_writer.store(false, Ordering::SeqCst);
        });

        let pending_reader = Arc::clone(&pending);
        let alive_reader = Arc::clone(&alive);
        let shared_reader = Arc::clone(self);
        tokio::spawn(async move {
            while let Some(frame) = read.next().await {
                let text = match frame {
                    Ok(Message::Text(t)) => t.to_string(),
                    Ok(Message::Binary(b)) => match String::from_utf8(b.to_vec()) {
                        Ok(s) => s,
                        Err(_) => continue,
                    },
                    Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => continue,
                    Ok(Message::Close(_)) | Err(_) => break,
                    _ => continue,
                };
                let Ok(val) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if let Some(id) = val.get("id").and_then(Value::as_u64) {
                    let tx_opt = pending_reader.lock().ok().and_then(|mut g| g.remove(&id));
                    if let Some(resp_tx) = tx_opt {
                        if let Some(err) = val.get("error") {
                            let msg = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("CDP protocol error")
                                .to_string();
                            let _ = resp_tx.send(Err(msg));
                        } else {
                            let _ =
                                resp_tx.send(Ok(val.get("result").cloned().unwrap_or(json!({}))));
                        }
                    }
                    continue;
                }
                let Some(method) = val.get("method").and_then(Value::as_str) else {
                    continue;
                };
                let params = val.get("params").unwrap_or(&Value::Null);
                shared_reader.handle_browser_cdp_event(method, params);
            }
            alive_reader.store(false, Ordering::SeqCst);
            if let Ok(mut map) = pending_reader.lock() {
                for (_, resp_tx) in map.drain() {
                    let _ = resp_tx.send(Err("Browser CDP connection closed".into()));
                }
            }
        });

        let conn = CdpConnection {
            tx,
            pending,
            next_id: Arc::new(AtomicU64::new(1)),
            shutdown: Default::default(),
            alive,
        };
        let _ = conn
            .send_command(
                "Target.setDiscoverTargets",
                json!({ "discover": true }),
                3_000,
            )
            .await;

        {
            let mut guard = self.browser_cdp.lock().await;
            if let Some((_, old)) = guard.replace((port, conn.clone())) {
                old.close();
            }
        }
        Some(conn)
    }

    fn handle_browser_cdp_event(self: &Arc<Self>, method: &str, params: &Value) {
        match method {
            "Target.targetCreated" => {
                let Some(info) = params.get("targetInfo") else {
                    return;
                };
                if info.get("type").and_then(Value::as_str) != Some("page") {
                    return;
                }
                let target_id = info.get("targetId").and_then(Value::as_str).unwrap_or("");
                if target_id.is_empty() {
                    return;
                }
                let opener_id = info
                    .get("openerId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let raw_url = info.get("url").and_then(Value::as_str).unwrap_or("");

                let (action, expected_url, switch_sess) = {
                    let Ok(mut reg) = self.registry.lock() else {
                        return;
                    };
                    if reg.ownership.is_known_owned_target(target_id) {
                        return;
                    }
                    let mut exp_url = raw_url.to_string();
                    let mut fallback_sid: Option<String> = None;

                    if let Some(oid) = opener_id {
                        if let Some(owner_sid) = reg.ownership.find_session_by_owned_target(oid)
                            && let Some(matched) =
                                reg.consume_matching_window_open(raw_url, Some(&owner_sid))
                            && (exp_url.is_empty() || exp_url == "about:blank")
                        {
                            exp_url = matched.url;
                        }
                    } else if reg.creating_isolated_target_count == 0
                        && let Some(matched) = reg.consume_matching_window_open(raw_url, None)
                    {
                        fallback_sid = Some(matched.session_id);
                        if exp_url.is_empty() || exp_url == "about:blank" {
                            exp_url = matched.url;
                        }
                    }

                    let act = reg.ownership.on_target_created(
                        target_id,
                        opener_id,
                        fallback_sid.as_deref(),
                    );
                    let sess_opt = match &act {
                        TargetCreatedAction::SwitchToPopup { session_id, .. } => {
                            let s = reg.sessions.get(session_id).cloned();
                            if let Some(ref sess) = s {
                                sess.switching_inflight.fetch_add(1, Ordering::SeqCst);
                            }
                            s
                        }
                        _ => None,
                    };
                    (act, exp_url, sess_opt)
                };

                match action {
                    TargetCreatedAction::Ignore => {}
                    TargetCreatedAction::CloseOrphan(orphan_id) => {
                        let shared = Arc::clone(self);
                        tokio::spawn(async move {
                            shared.close_target_best_effort(&orphan_id).await;
                        });
                    }
                    TargetCreatedAction::SwitchToPopup { new_target_id, .. } => {
                        if let Some(sess) = switch_sess {
                            let shared = Arc::clone(self);
                            tokio::spawn(async move {
                                let _guard = SwitchingInflightGuard {
                                    sess: Arc::clone(&sess),
                                };
                                shared
                                    .switch_session_to_target(
                                        sess,
                                        new_target_id,
                                        Some(expected_url),
                                        true,
                                    )
                                    .await;
                            });
                        }
                    }
                }
            }
            "Target.targetInfoChanged" => {
                let Some(info) = params.get("targetInfo") else {
                    return;
                };
                if info.get("type").and_then(Value::as_str) != Some("page") {
                    return;
                }
                let target_id = info.get("targetId").and_then(Value::as_str).unwrap_or("");
                let url = info.get("url").and_then(Value::as_str).unwrap_or("");
                let title = info.get("title").and_then(Value::as_str);
                if target_id.is_empty() || url.starts_with("chrome-error://") {
                    return;
                }

                let refresh_args = {
                    let Ok(reg) = self.registry.lock() else {
                        return;
                    };
                    let Some(sid) = reg.ownership.find_session_by_active_target(target_id) else {
                        return;
                    };
                    let Some(sess) = reg.sessions.get(&sid).cloned() else {
                        return;
                    };
                    let cdp = sess.current_cdp();
                    let snap_check = sess.state.lock().ok().and_then(|snap| {
                        if snap.target_id != target_id
                            || snap.loading
                            || snap.page_status == "error"
                        {
                            return None;
                        }
                        let changed = title.is_some_and(|t| snap.title.as_deref() != Some(t));
                        if changed {
                            Some(snap.nav_generation)
                        } else {
                            None
                        }
                    });
                    match (cdp, snap_check) {
                        (Some(c), Some(nav_gen)) => Some((sess, c, target_id.to_string(), nav_gen)),
                        _ => None,
                    }
                };

                if let Some((sess, cdp, tid, nav_gen)) = refresh_args {
                    let shared = Arc::clone(self);
                    tokio::spawn(async move {
                        shared
                            .refresh_and_emit_for_generation(&sess, &cdp, &tid, nav_gen, false)
                            .await;
                    });
                }
            }
            "Target.targetDestroyed" => {
                let target_id = params.get("targetId").and_then(Value::as_str).unwrap_or("");
                if target_id.is_empty() {
                    return;
                }
                self.handle_target_destroyed(target_id);
            }
            _ => {}
        }
    }

    fn handle_target_destroyed(self: &Arc<Self>, target_id: &str) {
        let (action, sess_opt) = {
            let Ok(mut reg) = self.registry.lock() else {
                return;
            };
            let act = reg.ownership.on_target_destroyed(target_id);
            let sess = match &act {
                TargetDestroyedAction::FallbackToParent { session_id, .. } => {
                    let s = reg.sessions.get(session_id).cloned();
                    if let Some(ref sess) = s {
                        sess.switching_inflight.fetch_add(1, Ordering::SeqCst);
                    }
                    s
                }
                TargetDestroyedAction::SessionLostAllTargets { session_id } => {
                    reg.sessions.get(session_id).cloned()
                }
                _ => None,
            };
            (act, sess)
        };

        match action {
            TargetDestroyedAction::Ignore
            | TargetDestroyedAction::BackgroundTargetRemoved { .. } => {}
            TargetDestroyedAction::FallbackToParent {
                target_id: fallback_id,
                ..
            } => {
                if let Some(sess) = sess_opt {
                    let shared = Arc::clone(self);
                    tokio::spawn(async move {
                        let _guard = SwitchingInflightGuard {
                            sess: Arc::clone(&sess),
                        };
                        shared
                            .switch_session_to_target(sess, fallback_id, None, false)
                            .await;
                    });
                }
            }
            TargetDestroyedAction::SessionLostAllTargets { session_id } => {
                if let Some(sess) = sess_opt {
                    if let Ok(mut cdp_slot) = sess.cdp.lock()
                        && let Some(old) = cdp_slot.take()
                    {
                        old.close();
                    }
                    sess.settle_nav_waiter(None, None, NavOutcome::Aborted);
                    if let Ok(mut snap) = sess.state.lock() {
                        snap.target_id.clear();
                        snap.main_frame_id = None;
                        snap.initialized = false;
                        snap.loading = false;
                        snap.frame_loading = false;
                        snap.document_loading = false;
                        snap.cross_doc_committed = false;
                        snap.page_status = "closed".into();
                        snap.updated_at = now_ms();
                    }
                }
                self.emit_status_changed(&session_id, "closed", None);
            }
        }
    }

    async fn resolve_target_ws_url(&self, port: u16, target_id: &str) -> String {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap_or_default();
        let list_url = format!("http://127.0.0.1:{port}/json/list");
        let deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < deadline {
            if let Ok(resp) = client.get(&list_url).send().await
                && let Ok(items) = resp.json::<Vec<Value>>().await
            {
                for item in items {
                    if item.get("id").and_then(Value::as_str) == Some(target_id)
                        && let Some(ws) = item
                            .get("webSocketDebuggerUrl")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                    {
                        return ws.to_string();
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        format!("ws://127.0.0.1:{port}/devtools/page/{target_id}")
    }

    async fn connect_page_cdp_ws(
        self: &Arc<Self>,
        sess: Arc<BrowserSession>,
        target_id: String,
        ws_url: &str,
    ) -> Result<CdpConnection, String> {
        let (ws_stream, _) = tokio_tungstenite::connect_async(ws_url)
            .await
            .map_err(|e| format!("failed connecting CDP WebSocket {ws_url}: {e}"))?;
        let (mut write, mut read) = ws_stream.split();

        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let pending: PendingCdpReplies = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));

        let alive_writer = Arc::clone(&alive);
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if write.send(Message::Text(msg.into())).await.is_err() {
                    break;
                }
            }
            alive_writer.store(false, Ordering::SeqCst);
        });

        let conn = CdpConnection {
            tx,
            pending: Arc::clone(&pending),
            next_id: Arc::new(AtomicU64::new(1)),
            shutdown: Default::default(),
            alive: Arc::clone(&alive),
        };

        let conn_reader = conn.clone();
        let pending_reader = Arc::clone(&pending);
        let alive_reader = Arc::clone(&alive);
        let shared_reader = Arc::clone(self);
        let sess_reader = Arc::clone(&sess);
        let tid_reader = target_id.clone();

        tokio::spawn(async move {
            while let Some(frame) = tokio::select! {
                _ = conn_reader.shutdown.cancelled() => None,
                frame = read.next() => frame,
            } {
                let text = match frame {
                    Ok(Message::Text(t)) => t.to_string(),
                    Ok(Message::Binary(b)) => match String::from_utf8(b.to_vec()) {
                        Ok(s) => s,
                        Err(_) => continue,
                    },
                    Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => continue,
                    Ok(Message::Close(_)) | Err(_) => break,
                    _ => continue,
                };

                let Ok(val) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };

                if let Some(id) = val.get("id").and_then(Value::as_u64) {
                    let tx_opt = pending_reader.lock().ok().and_then(|mut g| g.remove(&id));
                    if let Some(resp_tx) = tx_opt {
                        if let Some(err) = val.get("error") {
                            let msg = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("CDP protocol error")
                                .to_string();
                            let _ = resp_tx.send(Err(msg));
                        } else {
                            let _ =
                                resp_tx.send(Ok(val.get("result").cloned().unwrap_or(json!({}))));
                        }
                    }
                    continue;
                }

                let Some(method) = val.get("method").and_then(Value::as_str) else {
                    continue;
                };
                let params = val.get("params").unwrap_or(&Value::Null);

                // Ignore events from superseded page WebSockets.
                let is_current_conn = sess_reader
                    .cdp
                    .lock()
                    .ok()
                    .and_then(|g| g.as_ref().map(|c| Arc::ptr_eq(&c.alive, &alive_reader)))
                    .unwrap_or(false);
                if !is_current_conn || !shared_reader.is_session_current(&sess_reader) {
                    continue;
                }

                shared_reader.handle_page_cdp_event(
                    &sess_reader,
                    &conn_reader,
                    &tid_reader,
                    method,
                    params,
                );
            }

            alive_reader.store(false, Ordering::SeqCst);
            if let Ok(mut map) = pending_reader.lock() {
                for (_, resp_tx) in map.drain() {
                    let _ = resp_tx.send(Err("CDP connection closed".into()));
                }
            }

            // If this WS was still the session's active connection, treat as unexpected tab close.
            let was_active = sess_reader
                .cdp
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|c| Arc::ptr_eq(&c.alive, &alive_reader)))
                .unwrap_or(false);
            if was_active && shared_reader.is_session_current(&sess_reader) {
                shared_reader.handle_target_destroyed(&tid_reader);
            }
        });

        let _ = conn.send_command("Page.enable", json!({}), 5_000).await;
        let _ = conn.send_command("Runtime.enable", json!({}), 5_000).await;
        let _ = conn.send_command("Network.enable", json!({}), 5_000).await;

        Ok(conn)
    }

    fn handle_page_cdp_event(
        self: &Arc<Self>,
        sess: &Arc<BrowserSession>,
        cdp: &CdpConnection,
        target_id: &str,
        method: &str,
        params: &Value,
    ) {
        if method == "Page.windowOpen" {
            let url = params
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Ok(mut reg) = self.registry.lock() {
                reg.record_window_open(sess.session_id.clone(), url);
            }
            return;
        }

        let (effect, status_after, page_id) = {
            let Ok(mut snap) = sess.state.lock() else {
                return;
            };
            let eff = match method {
                "Page.frameStartedLoading" => {
                    let fid = params.get("frameId").and_then(Value::as_str);
                    snap.on_frame_started_loading(target_id, fid)
                }
                "Page.frameNavigated" => {
                    let Some(frame) = params.get("frame") else {
                        return;
                    };
                    let is_subframe = frame.get("parentId").is_some();
                    let fid = frame.get("id").and_then(Value::as_str);
                    let url = frame.get("url").and_then(Value::as_str).unwrap_or("");
                    let unreachable = frame
                        .get("unreachableUrl")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    let nav_type = params.get("type").and_then(Value::as_str);
                    snap.on_frame_navigated(target_id, fid, is_subframe, url, unreachable, nav_type)
                }
                "Page.navigatedWithinDocument" => {
                    let fid = params.get("frameId").and_then(Value::as_str);
                    let url = params.get("url").and_then(Value::as_str).unwrap_or("");
                    snap.on_navigated_within_document(target_id, fid, url)
                }
                "Page.domContentEventFired" => snap.on_dom_content_event_fired(target_id),
                "Page.loadEventFired" => snap.on_load_or_stop(target_id, None, false),
                "Page.frameStoppedLoading" => {
                    let fid = params.get("frameId").and_then(Value::as_str);
                    snap.on_load_or_stop(target_id, fid, true)
                }
                _ => NavEventEffect::Ignored,
            };
            let st = match &eff {
                NavEventEffect::Ignored => None,
                _ => Some(snap.to_status_json()),
            };
            (eff, st, snap.page_id.clone())
        };

        match effect {
            NavEventEffect::Ignored => {}
            NavEventEffect::StateUpdated {
                should_refresh_history_flags,
            } => {
                if let Some(st) = status_after {
                    self.emit_status_changed(&sess.session_id, "updated", Some(st));
                }
                if should_refresh_history_flags {
                    let shared = Arc::clone(self);
                    let sess_c = Arc::clone(sess);
                    let cdp_c = cdp.clone();
                    let tid = target_id.to_string();
                    let nav_gen = sess_c.state.lock().map(|s| s.nav_generation).unwrap_or(0);
                    tokio::spawn(async move {
                        shared
                            .refresh_history_flags_only(&sess_c, &cdp_c, &tid, nav_gen)
                            .await;
                    });
                }
            }
            NavEventEffect::LoadCompleted {
                generation,
                settle_waiter,
                complete_reload_activity,
            } => {
                if settle_waiter {
                    sess.settle_nav_waiter(
                        Some(target_id),
                        Some(generation),
                        NavOutcome::Completed,
                    );
                }
                let shared = Arc::clone(self);
                let sess_c = Arc::clone(sess);
                let cdp_c = cdp.clone();
                let tid = target_id.to_string();
                tokio::spawn(async move {
                    shared
                        .refresh_and_emit_for_generation(
                            &sess_c,
                            &cdp_c,
                            &tid,
                            generation,
                            complete_reload_activity,
                        )
                        .await;
                });
            }
            NavEventEffect::LoadFailed {
                generation,
                error_url,
            } => {
                sess.settle_nav_waiter(
                    Some(target_id),
                    Some(generation),
                    NavOutcome::Failed(format!("Failed to load {error_url}")),
                );
                if let Some(st) = status_after {
                    self.emit_status_changed(&sess.session_id, "updated", Some(st));
                }
                let _ = page_id;
            }
        }
    }

    async fn switch_session_to_target(
        self: &Arc<Self>,
        sess: Arc<BrowserSession>,
        next_target_id: String,
        expected_url: Option<String>,
        is_popup_open: bool,
    ) {
        let _switch_guard = sess.switching_lock.lock().await;

        if !self.is_session_current(&sess) {
            return;
        }
        let still_active_target = self
            .registry
            .lock()
            .ok()
            .and_then(|reg| reg.ownership.active_target_of(&sess.session_id))
            .is_some_and(|tid| tid == next_target_id);
        if !still_active_target {
            return;
        }

        let Some(port) = self.debug_port() else {
            return;
        };
        let ws_url = self.resolve_target_ws_url(port, &next_target_id).await;
        let Ok(new_cdp) = self
            .connect_page_cdp_ws(Arc::clone(&sess), next_target_id.clone(), &ws_url)
            .await
        else {
            return;
        };

        // Re-check ownership after async connect; if destroyed or superseded, close new WS immediately.
        let still_valid = self.is_session_current(&sess)
            && self
                .registry
                .lock()
                .ok()
                .and_then(|reg| reg.ownership.active_target_of(&sess.session_id))
                .is_some_and(|tid| tid == next_target_id);
        if !still_valid {
            new_cdp.close();
            return;
        }

        let new_gen = sess
            .state
            .lock()
            .map(|mut snap| snap.on_target_switched(&next_target_id, expected_url.as_deref()))
            .unwrap_or(0);
        sess.settle_nav_waiter(None, None, NavOutcome::Superseded);

        // Swap active CDP connection BEFORE closing old WS so old WS close handler ignores disconnect.
        let old_cdp = sess
            .cdp
            .lock()
            .ok()
            .and_then(|mut slot| slot.replace(new_cdp.clone()));
        if let Some(old) = old_cdp {
            old.retire();
        }

        if is_popup_open {
            let mut expect_real_url = expected_url
                .as_deref()
                .is_some_and(|u| !u.is_empty() && u != "about:blank");
            let start = Instant::now();
            let mut deadline =
                start + Duration::from_millis(if expect_real_url { 4_000 } else { 300 });
            while Instant::now() < deadline {
                if !self.is_session_current(&sess) || !new_cdp.alive.load(Ordering::SeqCst) {
                    return;
                }
                if let Ok(eval) = new_cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": "JSON.stringify({ href: location.href || '', readyState: document.readyState || '' })",
                            "returnByValue": true,
                        }),
                        1_000,
                    )
                    .await
                    && let Some(raw) = eval.pointer("/result/value").and_then(Value::as_str)
                        && let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                            let href = parsed.get("href").and_then(Value::as_str).unwrap_or("");
                            let rs = parsed.get("readyState").and_then(Value::as_str).unwrap_or("");
                            if !href.is_empty() && href != "about:blank" && !expect_real_url {
                                expect_real_url = true;
                                deadline = start + Duration::from_millis(4_000);
                            }
                            let href_ready = !expect_real_url || (!href.is_empty() && href != "about:blank");
                            if href_ready && rs == "complete"
                                && (expect_real_url || start.elapsed() >= Duration::from_millis(120)) {
                                    break;
                                }
                        }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }

        self.refresh_and_emit_for_generation(&sess, &new_cdp, &next_target_id, new_gen, false)
            .await;
    }

    async fn query_live_metadata(&self, cdp: &CdpConnection) -> RefreshedMetadata {
        let mut meta = RefreshedMetadata::default();
        let mut history_url: Option<String> = None;
        let mut history_title: Option<String> = None;

        if let Ok(hist) = cdp
            .send_command("Page.getNavigationHistory", json!({}), 3_000)
            .await
        {
            let current_idx = hist
                .get("currentIndex")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let entries = hist
                .get("entries")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let first_real_idx = entries
                .iter()
                .position(|e| {
                    e.get("url")
                        .and_then(Value::as_str)
                        .is_some_and(|u| !u.is_empty() && u != "about:blank")
                })
                .map(|i| i as i64)
                .unwrap_or(0);
            meta.can_go_back = Some(current_idx > first_real_idx);
            meta.can_go_forward =
                Some(current_idx >= 0 && ((current_idx as usize) + 1) < entries.len());
            if let Some(cur) = entries.get(current_idx.max(0) as usize) {
                history_url = cur
                    .get("url")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                history_title = cur
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
            }
        }

        // Always query live DOM metadata (document.title, location.href, document.readyState, viewport)
        // so dynamically updated titles (B04: "DONE") replace stale navigation-history titles.
        if let Ok(eval) = cdp
            .send_command(
                "Runtime.evaluate",
                json!({
                    "expression": "JSON.stringify({ title: document.title || '', href: location.href || '', readyState: document.readyState || '', w: window.innerWidth || 0, h: window.innerHeight || 0 })",
                    "returnByValue": true,
                }),
                3_000,
            )
            .await
            && let Some(raw) = eval.pointer("/result/value").and_then(Value::as_str)
                && let Ok(parsed) = serde_json::from_str::<Value>(raw) {
                    let dom_href = parsed
                        .get("href")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                    let dom_title = parsed
                        .get("title")
                        .and_then(Value::as_str)
                        .map(String::from);
                    let ready_state = parsed
                        .get("readyState")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                    let vw = parsed.get("w").and_then(Value::as_u64).unwrap_or(0) as u32;
                    let vh = parsed.get("h").and_then(Value::as_u64).unwrap_or(0) as u32;

                    meta.url = dom_href.or(history_url);
                    meta.title = match dom_title {
                        Some(t) if !t.is_empty() => Some(t),
                        Some(_) => history_title.or_else(|| Some(String::new())),
                        None => history_title,
                    };
                    meta.ready_state = ready_state;
                    if vw > 0 && vh > 0 {
                        meta.viewport = Some((vw, vh));
                    }
                    return meta;
                }

        meta.url = history_url;
        meta.title = history_title;
        meta
    }

    async fn refresh_history_flags_only(
        &self,
        sess: &Arc<BrowserSession>,
        cdp: &CdpConnection,
        expected_target_id: &str,
        expected_gen: u64,
    ) {
        if !self.is_session_current(sess) || !cdp.alive.load(Ordering::SeqCst) {
            return;
        }
        let Ok(hist) = cdp
            .send_command("Page.getNavigationHistory", json!({}), 3_000)
            .await
        else {
            return;
        };
        let current_idx = hist
            .get("currentIndex")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let entries = hist
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let first_real_idx = entries
            .iter()
            .position(|e| {
                e.get("url")
                    .and_then(Value::as_str)
                    .is_some_and(|u| !u.is_empty() && u != "about:blank")
            })
            .map(|i| i as i64)
            .unwrap_or(0);
        let meta = RefreshedMetadata {
            can_go_back: Some(current_idx > first_real_idx),
            can_go_forward: Some(current_idx >= 0 && ((current_idx as usize) + 1) < entries.len()),
            ..Default::default()
        };
        let updated_status = sess.state.lock().ok().and_then(|mut snap| {
            if snap.apply_refreshed_metadata(expected_target_id, expected_gen, meta) {
                Some(snap.to_status_json())
            } else {
                None
            }
        });
        if let Some(st) = updated_status {
            self.emit_status_changed(&sess.session_id, "updated", Some(st));
        }
    }

    async fn refresh_and_emit_for_generation(
        &self,
        sess: &Arc<BrowserSession>,
        cdp: &CdpConnection,
        expected_target_id: &str,
        expected_gen: u64,
        complete_reload_activity: bool,
    ) -> bool {
        if !self.is_session_current(sess) || !cdp.alive.load(Ordering::SeqCst) {
            return false;
        }
        let mut meta = self.query_live_metadata(cdp).await;
        meta.mark_ready_if_complete = true;

        let (applied, status_opt, page_id) = {
            let Ok(mut snap) = sess.state.lock() else {
                return false;
            };
            let ok = snap.apply_refreshed_metadata(expected_target_id, expected_gen, meta);
            if ok {
                (true, Some(snap.to_status_json()), snap.page_id.clone())
            } else {
                (false, None, String::new())
            }
        };

        if !applied || !self.is_session_current(sess) {
            return false;
        }
        if complete_reload_activity {
            self.emit_activity(
                &sess.session_id,
                Some(&page_id),
                "navigation",
                "reload",
                "completed",
                None,
            );
        }
        if let Some(st) = status_opt {
            self.emit_status_changed(&sess.session_id, "updated", Some(st));
        }
        true
    }
}

#[derive(Debug, Clone)]
struct DiscoveredProfile {
    id: String,
    browser: &'static str, // "chrome" | "arc"
    browser_name: &'static str,
    profile_name: String,
    cookie_path: PathBuf,
}

impl DiscoveredProfile {
    fn to_public_json(&self) -> Value {
        json!({
            "id": self.id,
            "browser": self.browser,
            "browserName": self.browser_name,
            "profileName": self.profile_name,
            "supported": true,
        })
    }
}

#[derive(Debug, Clone)]
struct StagedImport {
    created_at: i64,
    profile: DiscoveredProfile,
    skipped_empty: usize,
    skipped_expired: usize,
    skipped_partitioned: usize,
    cookies: Vec<Value>,
}

struct ImportCdpLease {
    cdp: CdpConnection,
    close_ws_on_release: bool,
    close_target_id: Option<String>,
}

/// Pure-Rust External Chromium CDP Browser Service (zero bundled Chromium / zero Node daemon).
/// Discovers system Chrome/Edge/Chromium/Brave, launches with an isolated profile directory,
/// speaks CDP directly over `tokio-tungstenite`, streams JPEG preview frames, and implements
/// all 16 `browser.*` routes plus agent browser tool actions.
pub struct BrowserService {
    shared: Arc<BrowserShared>,
    profile_dir: PathBuf,
    launch_lock: AsyncMutex<()>,
    child: Mutex<Option<Child>>,
    staged_imports: Mutex<HashMap<String, StagedImport>>,
    #[cfg(all(test, target_os = "macos"))]
    import_home_override: Mutex<Option<PathBuf>>,
}

impl Drop for BrowserService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl BrowserService {
    pub fn new(ctx: Arc<CoreRuntimeContext>) -> Self {
        let profile_dir = ctx.user_data_dir.join("external-cdp-profile");
        let shared = Arc::new(BrowserShared {
            ctx,
            runtime: Mutex::new(None),
            browser_cdp: AsyncMutex::new(None),
            registry: Mutex::new(BrowserRegistry::default()),
        });
        Self {
            shared,
            profile_dir,
            launch_lock: AsyncMutex::new(()),
            child: Mutex::new(None),
            staged_imports: Mutex::new(HashMap::new()),
            #[cfg(all(test, target_os = "macos"))]
            import_home_override: Mutex::new(None),
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    fn set_import_home_override(&self, home: Option<PathBuf>) {
        if let Ok(mut guard) = self.import_home_override.lock() {
            *guard = home;
        }
    }

    #[cfg(test)]
    fn owned_child_pid(&self) -> Option<u32> {
        self.child
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(Child::id))
    }

    /// Cleanly terminates any spawned external browser process and preview capture loops.
    pub fn shutdown(&self) {
        if let Ok(mut reg) = self.shared.registry.lock() {
            for (_, sess) in reg.sessions.drain() {
                if let Ok(mut stop) = sess.preview_stop.lock()
                    && let Some(tx) = stop.take()
                {
                    let _ = tx.send(());
                }
                sess.settle_nav_waiter(None, None, NavOutcome::Aborted);
                if let Ok(mut cdp_slot) = sess.cdp.lock()
                    && let Some(cdp) = cdp_slot.take()
                {
                    cdp.close();
                }
            }
            reg.ownership = TargetOwnershipGraph::default();
            reg.recent_window_opens.clear();
        }
        if let Ok(mut bcdp) = self.shared.browser_cdp.try_lock()
            && let Some((_, conn)) = bcdp.take()
        {
            conn.close();
        }
        self.kill_child_process();
    }

    fn kill_child_process(&self) {
        // `self.child` ONLY ever stores the dedicated Chrome process that THIS
        // `BrowserService` spawned (never an external user Chrome attached via CDP endpoint).
        let owned_child = self.child.lock().ok().and_then(|mut guard| guard.take());
        let had_owned_child = owned_child.is_some();
        if let Some(child) = owned_child {
            terminate_and_reap_child(child);
        }
        let runtime_owned = self
            .shared
            .runtime
            .lock()
            .ok()
            .and_then(|r| r.as_ref().map(|x| x.owned_child))
            .unwrap_or(false);
        if (had_owned_child || runtime_owned)
            && let Ok(mut bcdp) = self.shared.browser_cdp.try_lock()
            && let Some((_, conn)) = bcdp.take()
        {
            conn.close();
        }
        if let Ok(mut rt) = self.shared.runtime.lock() {
            *rt = None;
        }
    }

    pub fn detect_chromium_binary() -> Option<PathBuf> {
        if let Ok(env_bin) = std::env::var("DEEPCHAT_EXTERNAL_BROWSER_BIN") {
            let trimmed = env_bin.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if p.exists() {
                    return Some(p);
                }
            }
        }

        #[cfg(target_os = "macos")]
        let candidates: &[&str] = &[
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        ];

        #[cfg(target_os = "windows")]
        let candidates: &[&str] = &[
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
        ];

        #[cfg(all(unix, not(target_os = "macos")))]
        let candidates: &[&str] = &[
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/usr/bin/microsoft-edge",
            "/usr/bin/brave-browser",
        ];

        for candidate in candidates {
            let p = PathBuf::from(candidate);
            if p.exists() {
                return Some(p);
            }
        }
        None
    }

    async fn ensure_browser_running(&self) -> Result<u16, String> {
        let _guard = self.launch_lock.lock().await;

        // Check existing runtime health
        let existing_port = self.shared.debug_port();
        if let Some(port) = existing_port {
            if self.probe_cdp_port(port).await {
                let _ = self.shared.ensure_browser_cdp(port).await;
                return Ok(port);
            }
            self.kill_child_process();
        }

        // Optional external CDP endpoint override (e.g. http://127.0.0.1:9222)
        if let Ok(endpoint) = std::env::var("DEEPCHAT_EXTERNAL_CDP_ENDPOINT") {
            let trimmed = endpoint.trim();
            if !trimmed.is_empty()
                && let Ok(parsed) = url::Url::parse(trimmed)
                && let Some(port) = parsed.port()
                && self.probe_cdp_port(port).await
            {
                if let Ok(mut rt) = self.shared.runtime.lock() {
                    *rt = Some(BrowserRuntime {
                        debug_port: port,
                        owned_child: false,
                    });
                }
                let _ = self.shared.ensure_browser_cdp(port).await;
                return Ok(port);
            }
        }

        let binary = Self::detect_chromium_binary().ok_or_else(|| {
            "External Chromium browser not found. Install Google Chrome, Chromium, Edge, or Brave, or set DEEPCHAT_EXTERNAL_BROWSER_BIN.".to_string()
        })?;

        std::fs::create_dir_all(&self.profile_dir)
            .map_err(|e| format!("failed creating external CDP profile dir: {e}"))?;
        let port_file = self.profile_dir.join("DevToolsActivePort");
        let _ = std::fs::remove_file(&port_file);

        let headless = std::env::var("DEEPCHAT_EXTERNAL_BROWSER_HEADLESS")
            .map(|v| v.trim() != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(true);

        let mut cmd = Command::new(&binary);
        cmd.arg(format!("--user-data-dir={}", self.profile_dir.display()))
            .arg("--remote-debugging-port=0")
            .arg("--remote-allow-origins=*")
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-background-networking")
            .arg("--disable-sync")
            .arg("--disable-translate")
            .arg("--disable-default-apps")
            .arg("--window-size=1280,800")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if headless {
            cmd.arg("--headless=new");
        }
        // NSH tests link the core as a library, without cfg(test).
        #[cfg(target_os = "macos")]
        if cfg!(test)
            || std::env::var("DEEPCHAT_DISABLE_OS_KEYCHAIN").as_deref() == Ok("1")
            || std::env::var_os("DEEPCHAT_TEST_MASTER_KEY").is_some_and(|key| !key.is_empty())
        {
            cmd.arg("--use-mock-keychain");
        }
        cmd.arg("about:blank");
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("failed spawning external browser {}: {e}", binary.display()))?;
        let child_pid = child.id();
        #[cfg(unix)]
        unix_proc::ensure_atexit_cleanup_registered();
        if let Ok(mut pids) = owned_chrome_pids().lock() {
            pids.insert(child_pid);
        }
        if let Ok(mut guard) = self.child.lock()
            && let Some(prev) = guard.replace(child)
        {
            terminate_and_reap_child(prev);
        }

        // Cold Chrome launches on shared Linux runners can outlast the desktop budget.
        // Keep polling for a live CDP endpoint; never retry an action or skip a control.
        let startup_secs =
            if cfg!(all(test, target_os = "linux")) && std::env::var_os("CI").is_some() {
                30
            } else {
                10
            };
        let deadline = Instant::now() + Duration::from_secs(startup_secs);
        let mut discovered_port: Option<u16> = None;
        while Instant::now() < deadline {
            if let Ok(raw) = std::fs::read_to_string(&port_file)
                && let Some(first_line) = raw.lines().next()
                && let Ok(port) = first_line.trim().parse::<u16>()
                && port > 0
                && self.probe_cdp_port(port).await
            {
                discovered_port = Some(port);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let Some(port) = discovered_port else {
            let exit = self
                .child
                .lock()
                .ok()
                .and_then(|mut child| child.as_mut()?.try_wait().ok().flatten());
            let reason = match exit {
                Some(status) => format!("browser exited with {status}"),
                None if !port_file.exists() => "DevToolsActivePort was not created".into(),
                None => "DevToolsActivePort exists but /json/version is unavailable".into(),
            };
            self.kill_child_process();
            return Err(format!(
                "External Chromium browser CDP port did not become ready within {startup_secs}s ({reason})"
            ));
        };

        if let Ok(mut rt) = self.shared.runtime.lock() {
            *rt = Some(BrowserRuntime {
                debug_port: port,
                owned_child: true,
            });
        }
        let _ = self.shared.ensure_browser_cdp(port).await;
        Ok(port)
    }

    async fn probe_cdp_port(&self, port: u16) -> bool {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap_or_default();
        let url = format!("http://127.0.0.1:{port}/json/version");
        matches!(client.get(&url).send().await, Ok(resp) if resp.status().is_success())
    }

    async fn create_cdp_target(&self, port: u16) -> Result<(String, String), String> {
        // Prefer browser-level Target.createTarget when connected so new blank targets
        // work across every modern Chromium version without relying on HTTP PUT quirks.
        let browser_conn = {
            let guard = self.shared.browser_cdp.lock().await;
            guard
                .as_ref()
                .filter(|(p, c)| *p == port && c.alive.load(Ordering::SeqCst))
                .map(|(_, c)| c.clone())
        };
        if let Some(conn) = browser_conn
            && let Ok(res) = conn
                .send_command(
                    "Target.createTarget",
                    json!({ "url": "about:blank" }),
                    5_000,
                )
                .await
            && let Some(tid) = res
                .get("targetId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            let ws_url = self.shared.resolve_target_ws_url(port, tid).await;
            return Ok((tid.to_string(), ws_url));
        }

        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_default();

        // Modern Chromium requires PUT /json/new?about:blank; older versions accept GET.
        let new_url = format!("http://127.0.0.1:{port}/json/new?about:blank");
        let resp = match client.put(&new_url).send().await {
            Ok(r) if r.status().is_success() => Some(r),
            _ => match client.get(&new_url).send().await {
                Ok(r) if r.status().is_success() => Some(r),
                _ => None,
            },
        };

        if let Some(r) = resp
            && let Ok(v) = r.json::<Value>().await
        {
            let target_id = v
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let ws_url = v
                .get("webSocketDebuggerUrl")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if !target_id.is_empty() && !ws_url.is_empty() {
                return Ok((target_id, ws_url));
            }
        }

        // Only fall back to an existing blank page when we own the Chrome child process
        // (never hijack a user's pre-existing external browser tab).
        let owned_child = self
            .shared
            .runtime
            .lock()
            .ok()
            .and_then(|r| r.as_ref().map(|x| x.owned_child))
            .unwrap_or(false);
        if owned_child {
            let list_url = format!("http://127.0.0.1:{port}/json/list");
            let list: Vec<Value> = client
                .get(&list_url)
                .send()
                .await
                .map_err(|e| format!("failed querying CDP targets: {e}"))?
                .json()
                .await
                .map_err(|e| format!("invalid CDP target list: {e}"))?;
            let owned_already: HashSet<String> = self
                .shared
                .registry
                .lock()
                .ok()
                .map(|reg| {
                    reg.ownership
                        .by_session
                        .values()
                        .flat_map(|st| st.owned_targets.iter().cloned())
                        .chain(reg.ownership.destroyed_targets.keys().cloned())
                        .collect()
                })
                .unwrap_or_default();
            for item in list {
                if item.get("type").and_then(Value::as_str) == Some("page") {
                    let target_id = item
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let ws_url = item
                        .get("webSocketDebuggerUrl")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if !target_id.is_empty()
                        && !ws_url.is_empty()
                        && !owned_already.contains(&target_id)
                    {
                        return Ok((target_id, ws_url));
                    }
                }
            }
        }

        Err("No usable CDP page target available".into())
    }

    async fn ensure_session_cdp(
        &self,
        session_id: &str,
        owner: Option<&str>,
    ) -> Result<(Arc<BrowserSession>, CdpConnection), String> {
        let existing_sess = self
            .shared
            .registry
            .lock()
            .ok()
            .and_then(|reg| reg.sessions.get(session_id).cloned());
        if let Some(sess) = existing_sess {
            self.reconcile_pending_popups(&sess).await;
            if let Some(cdp) = sess.current_cdp() {
                return Ok((sess, cdp));
            }
        }

        let port = self.ensure_browser_running().await?;
        {
            if let Ok(mut reg) = self.shared.registry.lock() {
                reg.creating_isolated_target_count += 1;
            }
        }
        let _creating_guard = CreatingTargetGuard {
            shared: Arc::clone(&self.shared),
        };
        let (target_id, ws_url) = self.create_cdp_target(port).await?;

        let sess = {
            let mut reg = self
                .shared
                .registry
                .lock()
                .map_err(|_| "browser registry lock poisoned".to_string())?;
            let sess = reg
                .sessions
                .entry(session_id.to_string())
                .or_insert_with(|| {
                    let mut snap = SessionSnapshot::uninitialized();
                    snap.page_id = format!("page-{}", uuid::Uuid::new_v4());
                    Arc::new(BrowserSession::new(session_id.to_string(), snap))
                })
                .clone();
            if let Ok(mut snap) = sess.state.lock() {
                if snap.page_id.is_empty() {
                    snap.page_id = format!("page-{}", uuid::Uuid::new_v4());
                }
                snap.target_id = target_id.clone();
                snap.main_frame_id = None;
                snap.initialized = true;
                snap.page_status = "ready".into();
                if let Some(o) = owner {
                    snap.owner = Some(o.to_string());
                }
                snap.updated_at = now_ms();
            }
            reg.ownership
                .register_initial_target(session_id, &target_id);
            sess
        };

        let cdp = self
            .shared
            .connect_page_cdp_ws(Arc::clone(&sess), target_id.clone(), &ws_url)
            .await?;

        if let Ok(mut slot) = sess.cdp.lock()
            && let Some(old) = slot.replace(cdp.clone())
        {
            old.retire();
        }

        let status = sess
            .state
            .lock()
            .map(|s| s.to_status_json())
            .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json());
        self.shared
            .emit_status_changed(session_id, "created", Some(status));

        Ok((sess, cdp))
    }

    fn emit_open_requested(&self, session_id: &str, url: &str, source: &str) {
        self.shared.ctx.emit(
            "browser.open.requested",
            json!({
                "sessionId": session_id,
                "windowId": 1,
                "url": url,
                "source": source,
                "version": now_ms(),
            }),
        );
    }

    fn emit_preview_surface(&self, session_id: &str, run_id: &str, surface: &str) {
        self.shared.ctx.emit(
            "browser.preview.surface.changed",
            json!({
                "windowId": 1,
                "sessionId": session_id,
                "runId": run_id,
                "surface": surface,
                "version": now_ms(),
            }),
        );
    }

    async fn get_status(&self, session_id: &str) -> Value {
        let sess_opt = self
            .shared
            .registry
            .lock()
            .ok()
            .and_then(|reg| reg.sessions.get(session_id).cloned());
        if let Some(sess) = sess_opt {
            sess.wait_for_switching_idle(2_000).await;
            if let Ok(snap) = sess.state.lock() {
                return snap.to_status_json();
            }
        }
        SessionSnapshot::uninitialized().to_status_json()
    }

    async fn finalize_navigation_outcome(
        &self,
        sess: &Arc<BrowserSession>,
        cdp: &CdpConnection,
        target_id: &str,
        nav_gen: u64,
        outcome: NavOutcome,
        activity_action: Option<&str>,
    ) -> Result<Value, String> {
        let page_id = sess.state.lock().ok().map(|s| s.page_id.clone());

        if matches!(outcome, NavOutcome::Superseded | NavOutcome::Aborted) {
            let status = sess
                .state
                .lock()
                .map(|s| s.to_status_json())
                .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json());
            return Ok(status);
        }

        // Check whether generation/target already changed while awaiting.
        let still_current = sess
            .state
            .lock()
            .map(|s| s.target_id == target_id && s.nav_generation == nav_gen)
            .unwrap_or(false);
        if !still_current {
            let status = sess
                .state
                .lock()
                .map(|s| s.to_status_json())
                .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json());
            return Ok(status);
        }

        if let NavOutcome::Failed(err_msg) = outcome {
            if let Ok(mut snap) = sess.state.lock()
                && snap.target_id == target_id
                && snap.nav_generation == nav_gen
            {
                snap.loading = false;
                snap.frame_loading = false;
                snap.document_loading = false;
                snap.cross_doc_committed = false;
                snap.require_commit = false;
                snap.page_status = "error".into();
                snap.pending_reload_gen = None;
                snap.updated_at = now_ms();
            }
            if let Some(act) = activity_action {
                self.shared.emit_activity(
                    &sess.session_id,
                    page_id.as_deref(),
                    "navigation",
                    act,
                    "failed",
                    None,
                );
            }
            let status = sess
                .state
                .lock()
                .map(|s| s.to_status_json())
                .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json());
            self.shared
                .emit_status_changed(&sess.session_id, "updated", Some(status));
            return Err(err_msg);
        }

        let mut meta = self.shared.query_live_metadata(cdp).await;
        if outcome == NavOutcome::TimedOut {
            // B04: On timeout, check actual document.readyState. If still loading,
            // keep loading=true and do NOT emit `completed` until the real load event fires!
            let is_complete = meta.ready_state.as_deref() == Some("complete");
            meta.mark_ready_if_complete = is_complete;
            let (applied, status_opt, should_complete_reload) = {
                let Ok(mut snap) = sess.state.lock() else {
                    return Ok(SessionSnapshot::uninitialized().to_status_json());
                };
                let ok = snap.apply_refreshed_metadata(target_id, nav_gen, meta);
                if ok {
                    let complete_reload = if is_complete {
                        snap.pending_reload_gen.take() == Some(nav_gen)
                    } else {
                        snap.loading = true;
                        snap.page_status = "loading".into();
                        false
                    };
                    (true, Some(snap.to_status_json()), complete_reload)
                } else {
                    (false, None, false)
                }
            };
            if applied {
                if is_complete
                    && let Some(act) = activity_action
                    && (act != "reload" || should_complete_reload)
                {
                    self.shared.emit_activity(
                        &sess.session_id,
                        page_id.as_deref(),
                        "navigation",
                        act,
                        "completed",
                        None,
                    );
                }
                if let Some(st) = status_opt {
                    self.shared
                        .emit_status_changed(&sess.session_id, "updated", Some(st.clone()));
                    return Ok(st);
                }
            }
            let status = sess
                .state
                .lock()
                .map(|s| s.to_status_json())
                .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json());
            return Ok(status);
        }

        // NavOutcome::Completed: refresh live DOM title/URL/history flags and mark ready!
        meta.mark_ready_if_complete = true;
        let (applied, status_opt, should_complete_reload) = {
            let Ok(mut snap) = sess.state.lock() else {
                return Ok(SessionSnapshot::uninitialized().to_status_json());
            };
            let ok = snap.apply_refreshed_metadata(target_id, nav_gen, meta);
            if ok {
                snap.loading = false;
                snap.frame_loading = false;
                snap.document_loading = false;
                snap.cross_doc_committed = false;
                snap.require_commit = false;
                if snap.page_status != "error" {
                    snap.page_status = "ready".into();
                }
                snap.completed_generation = nav_gen;
                let complete_reload = snap.pending_reload_gen.take() == Some(nav_gen);
                (true, Some(snap.to_status_json()), complete_reload)
            } else {
                (false, None, false)
            }
        };

        if applied {
            if let Some(act) = activity_action
                && (act != "reload" || should_complete_reload)
            {
                self.shared.emit_activity(
                    &sess.session_id,
                    page_id.as_deref(),
                    "navigation",
                    act,
                    "completed",
                    None,
                );
            }
            if let Some(st) = status_opt {
                self.shared
                    .emit_status_changed(&sess.session_id, "updated", Some(st.clone()));
                return Ok(st);
            }
        }

        let status = sess
            .state
            .lock()
            .map(|s| s.to_status_json())
            .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json());
        Ok(status)
    }

    async fn load_url(
        &self,
        session_id: &str,
        raw_url: &str,
        timeout_ms: u64,
        owner: Option<&str>,
    ) -> Result<Value, String> {
        let url = normalize_nav_url(raw_url)?;
        self.shared
            .emit_activity(session_id, None, "navigation", "navigate", "started", None);
        if owner == Some("agent") {
            self.emit_open_requested(session_id, &url, "agent");
        }

        let (sess, cdp) = match self.ensure_session_cdp(session_id, owner).await {
            Ok(pair) => pair,
            Err(err) => {
                self.shared.emit_activity(
                    session_id,
                    None,
                    "navigation",
                    "navigate",
                    "failed",
                    None,
                );
                return Err(err);
            }
        };

        let (page_id, target_id, nav_gen, accepted_status) = {
            let Ok(mut snap) = sess.state.lock() else {
                return Err("session state poisoned".into());
            };
            if let Some(o) = owner {
                snap.owner = Some(o.to_string());
            }
            let nav_gen = snap.begin_navigation(NavCommandKind::Navigate, Some(&url));
            (
                snap.page_id.clone(),
                snap.target_id.clone(),
                nav_gen,
                snap.to_status_json(),
            )
        };
        let nav_rx = sess.set_nav_waiter(nav_gen, target_id.clone());
        self.shared
            .emit_status_changed(session_id, "updated", Some(accepted_status));

        let nav_res = cdp
            .send_command("Page.navigate", json!({ "url": url }), timeout_ms)
            .await;

        match nav_res {
            Ok(res) => {
                if let Some(err_text) = res.get("errorText").and_then(Value::as_str) {
                    sess.settle_nav_waiter(
                        Some(&target_id),
                        Some(nav_gen),
                        NavOutcome::Failed(format!("Navigation failed: {err_text}")),
                    );
                    return self
                        .finalize_navigation_outcome(
                            &sess,
                            &cdp,
                            &target_id,
                            nav_gen,
                            NavOutcome::Failed(format!("Navigation failed: {err_text}")),
                            Some("navigate"),
                        )
                        .await;
                }

                // If Page.navigate returns no loaderId, Chrome performed a same-document
                // navigation (e.g. hash change) and will not emit loadEventFired.
                let has_loader = res
                    .get("loaderId")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());
                let outcome = if !has_loader {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    NavOutcome::Completed
                } else {
                    let wait_ms = timeout_ms.clamp(500, 30_000);
                    match tokio::time::timeout(Duration::from_millis(wait_ms), nav_rx).await {
                        Ok(Ok(out)) => out,
                        Ok(Err(_)) => NavOutcome::Aborted,
                        Err(_) => NavOutcome::TimedOut,
                    }
                };

                self.finalize_navigation_outcome(
                    &sess,
                    &cdp,
                    &target_id,
                    nav_gen,
                    outcome,
                    Some("navigate"),
                )
                .await
            }
            Err(err) => {
                sess.settle_nav_waiter(
                    Some(&target_id),
                    Some(nav_gen),
                    NavOutcome::Failed(err.clone()),
                );
                if let Ok(mut snap) = sess.state.lock()
                    && snap.target_id == target_id
                    && snap.nav_generation == nav_gen
                {
                    snap.loading = false;
                    snap.frame_loading = false;
                    snap.document_loading = false;
                    snap.page_status = "error".into();
                    snap.updated_at = now_ms();
                }
                self.shared.emit_activity(
                    session_id,
                    Some(&page_id),
                    "navigation",
                    "navigate",
                    "failed",
                    None,
                );
                Err(err)
            }
        }
    }

    async fn navigate_history(
        &self,
        session_id: &str,
        delta: isize,
        timeout_ms: u64,
    ) -> Result<Value, String> {
        let sess_opt = self
            .shared
            .registry
            .lock()
            .ok()
            .and_then(|reg| reg.sessions.get(session_id).cloned());
        let Some(sess) = sess_opt else {
            return Ok(SessionSnapshot::uninitialized().to_status_json());
        };
        sess.wait_for_switching_idle(4_000).await;
        let Some(cdp) = sess.current_cdp() else {
            return Ok(sess
                .state
                .lock()
                .map(|s| s.to_status_json())
                .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json()));
        };

        let hist = cdp
            .send_command("Page.getNavigationHistory", json!({}), 5_000)
            .await?;
        let current_idx = hist
            .get("currentIndex")
            .and_then(Value::as_i64)
            .unwrap_or(0) as isize;
        let entries = hist
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let first_real_idx = entries
            .iter()
            .position(|e| {
                e.get("url")
                    .and_then(Value::as_str)
                    .is_some_and(|u| !u.is_empty() && u != "about:blank")
            })
            .map(|i| i as isize)
            .unwrap_or(0);
        let target_idx = current_idx + delta;

        if target_idx < first_real_idx || target_idx >= entries.len() as isize {
            let (target_id, nav_gen) = sess
                .state
                .lock()
                .map(|s| (s.target_id.clone(), s.nav_generation))
                .unwrap_or_default();
            let _ = self
                .shared
                .refresh_and_emit_for_generation(&sess, &cdp, &target_id, nav_gen, false)
                .await;
            return Ok(sess
                .state
                .lock()
                .map(|s| s.to_status_json())
                .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json()));
        }

        let Some(entry_id) = entries[target_idx as usize]
            .get("id")
            .and_then(Value::as_i64)
        else {
            return Ok(sess
                .state
                .lock()
                .map(|s| s.to_status_json())
                .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json()));
        };
        let target_url = entries[target_idx as usize]
            .get("url")
            .and_then(Value::as_str);

        let (target_id, nav_gen, accepted_status) = {
            let Ok(mut snap) = sess.state.lock() else {
                return Err("session state poisoned".into());
            };
            let nav_gen = snap.begin_navigation(NavCommandKind::History, target_url);
            (snap.target_id.clone(), nav_gen, snap.to_status_json())
        };
        let nav_rx = sess.set_nav_waiter(nav_gen, target_id.clone());
        self.shared
            .emit_status_changed(session_id, "updated", Some(accepted_status));

        cdp.send_command(
            "Page.navigateToHistoryEntry",
            json!({ "entryId": entry_id }),
            timeout_ms,
        )
        .await?;

        let wait_ms = timeout_ms.clamp(250, 30_000);
        let outcome = match tokio::time::timeout(Duration::from_millis(wait_ms), nav_rx).await {
            Ok(Ok(out)) => out,
            Ok(Err(_)) => NavOutcome::Aborted,
            Err(_) => NavOutcome::TimedOut,
        };

        self.finalize_navigation_outcome(&sess, &cdp, &target_id, nav_gen, outcome, None)
            .await
    }

    async fn reload_session(&self, session_id: &str, timeout_ms: u64) -> Result<Value, String> {
        let sess_opt = self
            .shared
            .registry
            .lock()
            .ok()
            .and_then(|reg| reg.sessions.get(session_id).cloned());
        let Some(sess) = sess_opt else {
            return Ok(SessionSnapshot::uninitialized().to_status_json());
        };
        sess.wait_for_switching_idle(4_000).await;
        let Some(cdp) = sess.current_cdp() else {
            return Ok(sess
                .state
                .lock()
                .map(|s| s.to_status_json())
                .unwrap_or_else(|_| SessionSnapshot::uninitialized().to_status_json()));
        };

        let (page_id, target_id, nav_gen, accepted_status) = {
            let Ok(mut snap) = sess.state.lock() else {
                return Err("session state poisoned".into());
            };
            let nav_gen = snap.begin_navigation(NavCommandKind::Reload, None);
            (
                snap.page_id.clone(),
                snap.target_id.clone(),
                nav_gen,
                snap.to_status_json(),
            )
        };
        let nav_rx = sess.set_nav_waiter(nav_gen, target_id.clone());

        self.shared.emit_activity(
            session_id,
            Some(&page_id),
            "navigation",
            "reload",
            "started",
            None,
        );
        self.shared
            .emit_status_changed(session_id, "updated", Some(accepted_status));

        if let Err(err) = cdp.send_command("Page.reload", json!({}), timeout_ms).await {
            sess.settle_nav_waiter(
                Some(&target_id),
                Some(nav_gen),
                NavOutcome::Failed(err.clone()),
            );
            if let Ok(mut snap) = sess.state.lock()
                && snap.target_id == target_id
                && snap.nav_generation == nav_gen
            {
                snap.loading = false;
                snap.frame_loading = false;
                snap.document_loading = false;
                snap.pending_reload_gen = None;
                snap.page_status = "error".into();
                snap.updated_at = now_ms();
            }
            self.shared.emit_activity(
                session_id,
                Some(&page_id),
                "navigation",
                "reload",
                "failed",
                None,
            );
            return Err(err);
        }

        let wait_ms = timeout_ms.clamp(250, 30_000);
        let outcome = match tokio::time::timeout(Duration::from_millis(wait_ms), nav_rx).await {
            Ok(Ok(out)) => out,
            Ok(Err(_)) => NavOutcome::Aborted,
            Err(_) => NavOutcome::TimedOut,
        };

        self.finalize_navigation_outcome(&sess, &cdp, &target_id, nav_gen, outcome, Some("reload"))
            .await
    }

    async fn stop_loading(&self, session_id: &str) -> Result<Value, String> {
        let sess_opt = self
            .shared
            .registry
            .lock()
            .ok()
            .and_then(|reg| reg.sessions.get(session_id).cloned());
        let Some(sess) = sess_opt else {
            return Ok(SessionSnapshot::uninitialized().to_status_json());
        };
        let cdp_opt = sess.current_cdp();
        if let Some(ref cdp) = cdp_opt {
            let _ = cdp.send_command("Page.stopLoading", json!({}), 5_000).await;
        }
        sess.settle_nav_waiter(None, None, NavOutcome::Aborted);

        let (page_id, had_pending_reload, status) = {
            let Ok(mut snap) = sess.state.lock() else {
                return Ok(SessionSnapshot::uninitialized().to_status_json());
            };
            let (_, had_reload) = snap.on_stop_loading();
            (snap.page_id.clone(), had_reload, snap.to_status_json())
        };
        if had_pending_reload {
            self.shared.emit_activity(
                session_id,
                Some(&page_id),
                "navigation",
                "reload",
                "failed",
                None,
            );
        }
        self.shared
            .emit_status_changed(session_id, "updated", Some(status.clone()));
        Ok(status)
    }

    async fn capture_screenshot(
        &self,
        session_id: &str,
        full_page: bool,
        format: &str,
        quality: Option<u8>,
    ) -> Result<Value, String> {
        let (sess, cdp) = self.ensure_session_cdp(session_id, None).await?;
        let page_id = sess.state.lock().ok().map(|s| s.page_id.clone());
        self.shared.emit_activity(
            session_id,
            page_id.as_deref(),
            "vision",
            "screenshot",
            "started",
            None,
        );

        let mut params = json!({
            "format": if format == "jpeg" { "jpeg" } else { "png" },
            "captureBeyondViewport": full_page,
        });
        if format == "jpeg" {
            params["quality"] = json!(quality.unwrap_or(72).clamp(10, 100));
        }

        let res = cdp
            .send_command("Page.captureScreenshot", params, DEFAULT_CDP_CMD_TIMEOUT_MS)
            .await;
        match res {
            Ok(v) => {
                let data = v
                    .get("data")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "CDP captureScreenshot returned no data".to_string())?
                    .to_string();
                let mime = if format == "jpeg" {
                    "image/jpeg"
                } else {
                    "image/png"
                };
                self.shared.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "vision",
                    "screenshot",
                    "completed",
                    None,
                );
                Ok(json!({
                    "imageBase64": data,
                    "mimeType": mime,
                    "dataUrl": format!("data:{mime};base64,{data}"),
                }))
            }
            Err(err) => {
                self.shared.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "vision",
                    "screenshot",
                    "failed",
                    None,
                );
                Err(err)
            }
        }
    }

    async fn set_preview_mode(
        &self,
        session_id: &str,
        mode: &str,
        run_id_opt: Option<&str>,
    ) -> Result<Value, String> {
        let run_id = run_id_opt
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("preview-{session_id}"));

        let sess_opt = self
            .shared
            .registry
            .lock()
            .ok()
            .and_then(|reg| reg.sessions.get(session_id).cloned());

        if mode == "stopped" {
            let emit_run = if let Some(sess) = sess_opt {
                if let Ok(mut stop) = sess.preview_stop.lock()
                    && let Some(tx) = stop.take()
                {
                    let _ = tx.send(());
                }
                sess.preview_run_id
                    .lock()
                    .ok()
                    .and_then(|mut g| g.take())
                    .unwrap_or(run_id)
            } else {
                run_id
            };
            self.emit_preview_surface(session_id, &emit_run, "none");
            return Ok(json!({ "updated": true, "surface": "none" }));
        }

        // "capturing" or "rendering"
        let Some(sess) = sess_opt else {
            return Ok(json!({ "updated": false, "surface": "none" }));
        };
        if sess.current_cdp().is_none() {
            return Ok(json!({ "updated": false, "surface": "none" }));
        }
        if let Ok(mut stop) = sess.preview_stop.lock()
            && let Some(tx) = stop.take()
        {
            let _ = tx.send(());
        }
        if let Ok(mut rid) = sess.preview_run_id.lock() {
            *rid = Some(run_id.clone());
        }

        let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
        if let Ok(mut stop) = sess.preview_stop.lock() {
            *stop = Some(stop_tx);
        }

        let ctx_clone = Arc::clone(&self.shared.ctx);
        let sess_clone = Arc::clone(&sess);
        let sid_owned = session_id.to_string();
        let run_id_owned = run_id.clone();

        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(PREVIEW_INTERVAL_MS));
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    _ = interval.tick() => {
                        let Some(cdp) = sess_clone.current_cdp() else {
                            if sess_clone.switching_inflight.load(Ordering::SeqCst) > 0 {
                                continue;
                            }
                            break;
                        };
                        let cap = cdp
                            .send_command(
                                "Page.captureScreenshot",
                                json!({ "format": "jpeg", "quality": 65 }),
                                4_000,
                            )
                            .await;
                        let Ok(val) = cap else { continue };
                        let Some(b64) = val.get("data").and_then(Value::as_str) else { continue };
                        let Ok(raw_bytes) = BASE64.decode(b64) else { continue };

                        let (default_w, default_h) = sess_clone
                            .state
                            .lock()
                            .map(|s| (s.viewport_width.clamp(1, 1920), s.viewport_height.clamp(1, 1200)))
                            .unwrap_or((1280, 800));

                        let (final_b64, w, h) = if raw_bytes.len() > MAX_PREVIEW_FRAME_BYTES
                            || default_w > 1920
                            || default_h > 1200
                        {
                            match deepchat_infra::imaging::resize_jpeg(&raw_bytes, 1280, 800, 60) {
                                Ok((jpeg, rw, rh)) if jpeg.len() <= MAX_PREVIEW_FRAME_BYTES => {
                                    (BASE64.encode(&jpeg), rw.clamp(1, 1920), rh.clamp(1, 1200))
                                }
                                _ => continue,
                            }
                        } else {
                            let (mw, mh) = deepchat_infra::imaging::read_metadata(&raw_bytes)
                                .map(|m| (m.width.clamp(1, 1920), m.height.clamp(1, 1200)))
                                .unwrap_or((default_w, default_h));
                            (b64.to_string(), mw, mh)
                        };

                        let seq = sess_clone.preview_sequence.fetch_add(1, Ordering::SeqCst);
                        ctx_clone.emit(
                            "browser.preview.frame",
                            json!({
                                "sessionId": sid_owned,
                                "runId": run_id_owned,
                                "sequence": seq,
                                "width": w,
                                "height": h,
                                "mimeType": "image/jpeg",
                                "data": final_b64,
                                "timestamp": now_ms(),
                            }),
                        );
                    }
                }
            }
        });

        self.emit_preview_surface(session_id, &run_id, "renderer-canvas");
        Ok(json!({ "updated": true, "surface": "renderer-canvas" }))
    }

    async fn destroy_session(&self, session_id: &str) -> bool {
        // B03: Atomically detach session from registry and mark all owned targets destroying
        // so late CDP events cannot revive the session and any late child popups are auto-closed.
        let (removed, targets_to_close) = {
            let Ok(mut reg) = self.shared.registry.lock() else {
                return true;
            };
            let sess = reg.sessions.remove(session_id);
            let mut targets = reg.ownership.begin_destroy(session_id);
            reg.recent_window_opens
                .retain(|entry| entry.session_id != session_id);
            if let Some(ref s) = sess
                && let Ok(snap) = s.state.lock()
                && !snap.target_id.is_empty()
                && !targets.contains(&snap.target_id)
            {
                targets.push(snap.target_id.clone());
            }
            (sess, targets)
        };

        let Some(sess) = removed else {
            self.shared.emit_status_changed(session_id, "closed", None);
            return true;
        };

        if let Ok(mut stop) = sess.preview_stop.lock()
            && let Some(tx) = stop.take()
        {
            let _ = tx.send(());
        }
        sess.settle_nav_waiter(None, None, NavOutcome::Aborted);

        let debug_port = self.shared.debug_port();
        let old_cdp = sess.cdp.lock().ok().and_then(|mut slot| slot.take());
        // Close EVERY owned target (children + parent) via browser CDP Target.closeTarget
        // (with fallback to page CDP / HTTP /json/close/<id>).
        for target_id in &targets_to_close {
            let mut closed = false;
            if let Some(ref bcdp) = {
                let guard = self.shared.browser_cdp.lock().await;
                guard
                    .as_ref()
                    .filter(|(_, c)| c.alive.load(Ordering::SeqCst))
                    .map(|(_, c)| c.clone())
            } && bcdp
                .send_command(
                    "Target.closeTarget",
                    json!({ "targetId": target_id }),
                    2_000,
                )
                .await
                .is_ok_and(|result| result["success"] != false)
            {
                closed = true;
            }
            if !closed
                && let Some(ref cdp) = old_cdp
                && cdp.alive.load(Ordering::SeqCst)
                && cdp
                    .send_command(
                        "Target.closeTarget",
                        json!({ "targetId": target_id }),
                        2_000,
                    )
                    .await
                    .is_ok_and(|result| result["success"] != false)
            {
                closed = true;
            }
            if !closed {
                self.shared.close_target_best_effort(target_id).await;
            }
        }

        if let Some(cdp) = old_cdp {
            cdp.close();
        }

        // Target.closeTarget acknowledges the request before Chrome removes the page.
        // Check only this session's IDs, never URLs shared with other sessions.
        let confirmed = match debug_port {
            Some(port) if !targets_to_close.is_empty() => {
                let client = reqwest::Client::builder()
                    .no_proxy()
                    .build()
                    .unwrap_or_default();
                let url = format!("http://127.0.0.1:{port}/json/list");
                tokio::time::timeout(Duration::from_secs(2), async {
                    loop {
                        if let Ok(response) = client.get(&url).send().await
                            && let Ok(pages) = response.json::<Vec<Value>>().await
                            && !pages.iter().any(|page| {
                                targets_to_close.iter().any(|id| page["id"] == id.as_str())
                            })
                        {
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(40)).await;
                    }
                })
                .await
                .is_ok()
            }
            _ => true,
        };
        self.shared.emit_status_changed(session_id, "closed", None);

        // If no sessions remain, cleanly stop owned Chrome process (never kill external user browser).
        let empty = self
            .shared
            .registry
            .lock()
            .ok()
            .map(|reg| reg.sessions.is_empty())
            .unwrap_or(false);
        if empty {
            let owned = self.child.lock().is_ok_and(|child| child.is_some());
            self.kill_child_process();
            return confirmed || owned;
        }
        confirmed
    }

    async fn reconcile_pending_popups(&self, sess: &Arc<BrowserSession>) {
        sess.wait_for_switching_idle(4_000).await;

        let browser_conn = {
            let guard = self.shared.browser_cdp.lock().await;
            guard
                .as_ref()
                .filter(|(_, c)| c.alive.load(Ordering::SeqCst))
                .map(|(_, c)| c.clone())
        };
        let Some(bconn) = browser_conn else {
            return;
        };

        // Up to 4 passes to also catch chained/nested popups (parent -> child -> grandchild).
        for _ in 0..4 {
            let Ok(res) = bconn
                .send_command("Target.getTargets", json!({}), 1_500)
                .await
            else {
                break;
            };
            let Some(infos) = res.get("targetInfos").and_then(Value::as_array) else {
                break;
            };

            let mut discovered: Vec<Value> = Vec::new();
            {
                let Ok(mut reg) = self.shared.registry.lock() else {
                    break;
                };
                let owned = reg.ownership.owned_targets_of(&sess.session_id);
                let creating_isolated = reg.creating_isolated_target_count > 0;
                for info in infos {
                    if info.get("type").and_then(Value::as_str) != Some("page") {
                        continue;
                    }
                    let tid = info.get("targetId").and_then(Value::as_str).unwrap_or("");
                    if tid.is_empty()
                        || reg.ownership.is_known_owned_target(tid)
                        || reg.ownership.is_destroyed_target(tid)
                    {
                        continue;
                    }
                    let oid = info
                        .get("openerId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    let raw_url = info.get("url").and_then(Value::as_str).unwrap_or("");
                    let belongs_to_session = match oid {
                        Some(opener) => owned.contains(opener),
                        None => {
                            !creating_isolated
                                && reg
                                    .has_matching_window_open_for_session(&sess.session_id, raw_url)
                        }
                    };
                    if belongs_to_session {
                        discovered.push(info.clone());
                    }
                }
            }

            if discovered.is_empty() {
                break;
            }
            for info in discovered {
                self.shared.handle_browser_cdp_event(
                    "Target.targetCreated",
                    &json!({ "targetInfo": info }),
                );
            }
            sess.wait_for_switching_idle(5_000).await;
        }
    }

    fn mark_action_target(&self, session_id: &str, target_id: &str, target_generation: u64) {
        if let Ok(mut reg) = self.shared.registry.lock() {
            reg.ownership
                .record_action_target(session_id, target_id, target_generation);
        }
    }

    async fn prepare_page_action(
        &self,
        session_id: &str,
        tool_name: &str,
        args: &Value,
    ) -> Result<PageActionPrep, String> {
        let sess_opt = self
            .shared
            .registry
            .lock()
            .ok()
            .and_then(|reg| reg.sessions.get(session_id).cloned());
        let Some(sess) = sess_opt else {
            return Err(format!(
                "No active webpage is open for this session. Call yo_browser_navigate first before calling {tool_name}."
            ));
        };

        self.reconcile_pending_popups(&sess).await;

        let Some(cdp) = sess.current_cdp() else {
            return Err(format!(
                "No active webpage is open for this session. Call yo_browser_navigate first before calling {tool_name}."
            ));
        };

        let (initialized, snap_tid, url, title, loading) = sess
            .state
            .lock()
            .map(|s| {
                (
                    s.initialized && !s.url.is_empty() && s.url != "about:blank",
                    s.target_id.clone(),
                    s.url.clone(),
                    s.title.clone(),
                    s.loading,
                )
            })
            .unwrap_or((false, String::new(), String::new(), None, false));
        if !initialized {
            return Err(format!(
                "No active webpage is open for this session. Call yo_browser_navigate first before calling {tool_name}."
            ));
        }

        let (mut meta, has_pending_window_open) = self
            .shared
            .registry
            .lock()
            .ok()
            .map(|mut reg| {
                let m = reg
                    .ownership
                    .target_metadata_of(session_id)
                    .unwrap_or_else(|| SessionTargetMetadata {
                        target_id: snap_tid.clone(),
                        target_generation: 1,
                        previous_target_id: None,
                        last_target_change_reason: None,
                        target_changed_since_last_action: false,
                    });
                let pending = reg.has_recent_window_open(session_id);
                (m, pending)
            })
            .unwrap_or_else(|| {
                (
                    SessionTargetMetadata {
                        target_id: snap_tid.clone(),
                        target_generation: 1,
                        previous_target_id: None,
                        last_target_change_reason: None,
                        target_changed_since_last_action: false,
                    },
                    false,
                )
            });
        if meta.target_id.is_empty() {
            meta.target_id = snap_tid;
        }
        let settled = sess.switching_inflight.load(Ordering::SeqCst) == 0
            && !has_pending_window_open
            && !loading;

        let expected_tid = args
            .get("expectedTargetId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        let expected_gen = args.get("expectedTargetGeneration").and_then(Value::as_u64);

        let tid_mismatch = expected_tid.is_some_and(|exp| exp != meta.target_id);
        let gen_mismatch = expected_gen.is_some_and(|exp| exp != meta.target_generation);
        if tid_mismatch || gen_mismatch {
            let mut payload = json!({
                "ok": false,
                "isError": true,
                "reason": "target_changed",
                "error": format!(
                    "Active browser target changed before {tool_name} (expected target={} generation={}, actual target={} generation={}, url={}). Re-inspect the new page before continuing.",
                    expected_tid.unwrap_or("*"),
                    expected_gen
                        .map(|g| g.to_string())
                        .unwrap_or_else(|| "*".to_string()),
                    meta.target_id,
                    meta.target_generation,
                    url
                ),
                "expectedTargetId": expected_tid.map(|s| json!(s)).unwrap_or(Value::Null),
                "actualTargetId": meta.target_id,
                "expectedTargetGeneration": expected_gen.map(|g| json!(g)).unwrap_or(Value::Null),
                "actualTargetGeneration": meta.target_generation,
                "targetId": meta.target_id,
                "targetGeneration": meta.target_generation,
                "url": url,
                "title": title.as_deref().map(|t| json!(t)).unwrap_or(Value::Null),
                "targetChanged": true,
                "targetChangedSinceLastAction": true,
                "settled": settled,
            });
            if let Some(ref prev) = meta.previous_target_id {
                payload["previousTargetId"] = json!(prev);
            }
            if let Some(ref reason) = meta.last_target_change_reason {
                payload["targetChangeReason"] = json!(reason);
            }
            return Ok(PageActionPrep::TargetChanged(payload));
        }

        Ok(PageActionPrep::Ready(PreparedPageAction {
            sess,
            cdp,
            meta,
            url,
            settled,
        }))
    }

    async fn wait_for_click_popup_settle(
        &self,
        sess: &Arc<BrowserSession>,
        before_popup_seq: u64,
        before_target_id: &str,
        existing_targets: &HashSet<String>,
        requested_wait_ms: Option<u64>,
    ) {
        let start = Instant::now();
        let base_ms = requested_wait_ms.unwrap_or(150);
        let base_window = Duration::from_millis(base_ms);
        let extended_window = Duration::from_millis(base_ms.saturating_add(500).clamp(650, 2_500));

        loop {
            let popup_seq = self
                .shared
                .registry
                .lock()
                .ok()
                .map(|reg| reg.ownership.popup_seq_of(&sess.session_id))
                .unwrap_or(before_popup_seq);
            let switching = sess.switching_inflight.load(Ordering::SeqCst) > 0;
            if popup_seq > before_popup_seq || switching {
                break;
            }

            let saw_window_open = self
                .shared
                .registry
                .lock()
                .ok()
                .map(|mut reg| reg.has_recent_window_open(&sess.session_id))
                .unwrap_or(false);
            let limit = if saw_window_open {
                extended_window
            } else {
                base_window
            };
            if start.elapsed() >= limit {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // Belt-and-suspenders: if browser WS didn't deliver Target.targetCreated yet, query
        // Target.getTargets once for any new page whose openerId matches the clicked target.
        let popup_seq_now = self
            .shared
            .registry
            .lock()
            .ok()
            .map(|reg| reg.ownership.popup_seq_of(&sess.session_id))
            .unwrap_or(before_popup_seq);
        if popup_seq_now == before_popup_seq && sess.switching_inflight.load(Ordering::SeqCst) == 0
        {
            let browser_conn = {
                let guard = self.shared.browser_cdp.lock().await;
                guard
                    .as_ref()
                    .filter(|(_, c)| c.alive.load(Ordering::SeqCst))
                    .map(|(_, c)| c.clone())
            };
            if let Some(bconn) = browser_conn
                && let Ok(res) = bconn
                    .send_command("Target.getTargets", json!({}), 1_500)
                    .await
                && let Some(infos) = res.get("targetInfos").and_then(Value::as_array)
            {
                for info in infos {
                    if info.get("type").and_then(Value::as_str) != Some("page") {
                        continue;
                    }
                    let tid = info.get("targetId").and_then(Value::as_str).unwrap_or("");
                    let oid = info.get("openerId").and_then(Value::as_str);
                    if !tid.is_empty()
                        && !existing_targets.contains(tid)
                        && oid == Some(before_target_id)
                    {
                        self.shared.handle_browser_cdp_event(
                            "Target.targetCreated",
                            &json!({ "targetInfo": info }),
                        );
                        break;
                    }
                }
            }
        }

        // Wait for any in-flight popup target handoff & initial load to complete.
        sess.wait_for_switching_idle(5_000).await;
    }

    /// Helper invoked by Agent browser tools (`yo_browser_*`) to interact with external CDP pages.
    pub async fn evaluate_or_action(&self, action: &str, args: &Value) -> Result<Value, String> {
        let session_id = args
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("default-agent-browser");

        match action {
            "navigate" | "loadUrl" | "yo_browser_navigate" => {
                let url = args
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "browser navigate requires `url`".to_string())?;
                let timeout = args
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_NAV_TIMEOUT_MS);
                let status = self
                    .load_url(session_id, url, timeout, Some("agent"))
                    .await?;
                let title = status
                    .pointer("/page/title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let has_title = !title.is_empty();
                let (vw, vh, snap_tid, loading, switching_idle) = self
                    .shared
                    .registry
                    .lock()
                    .ok()
                    .and_then(|reg| reg.sessions.get(session_id).cloned())
                    .map(|s| {
                        let idle = s.switching_inflight.load(Ordering::SeqCst) == 0;
                        let (w, h, tid, ld) = s
                            .state
                            .lock()
                            .map(|st| {
                                (
                                    st.viewport_width,
                                    st.viewport_height,
                                    st.target_id.clone(),
                                    st.loading,
                                )
                            })
                            .unwrap_or((1280, 800, String::new(), false));
                        (w, h, tid, ld, idle)
                    })
                    .unwrap_or((1280, 800, String::new(), false, true));
                let (mut meta, has_pending_window_open) = self
                    .shared
                    .registry
                    .lock()
                    .ok()
                    .map(|mut reg| {
                        let m = reg
                            .ownership
                            .target_metadata_of(session_id)
                            .unwrap_or_else(|| SessionTargetMetadata {
                                target_id: snap_tid.clone(),
                                target_generation: 1,
                                previous_target_id: None,
                                last_target_change_reason: None,
                                target_changed_since_last_action: false,
                            });
                        let pending = reg.has_recent_window_open(session_id);
                        (m, pending)
                    })
                    .unwrap_or_else(|| {
                        (
                            SessionTargetMetadata {
                                target_id: snap_tid.clone(),
                                target_generation: 1,
                                previous_target_id: None,
                                last_target_change_reason: None,
                                target_changed_since_last_action: false,
                            },
                            false,
                        )
                    });
                if meta.target_id.is_empty() {
                    meta.target_id = snap_tid;
                }
                let page_url = status
                    .pointer("/page/url")
                    .and_then(Value::as_str)
                    .unwrap_or(url);
                let page_is_error =
                    status.pointer("/page/status").and_then(Value::as_str) == Some("error");
                let mut out = json!({
                    "ok": !page_is_error,
                    "isError": page_is_error,
                    "status": status,
                    "snapshotAt": now_ms(),
                    "viewport": { "width": vw, "height": vh },
                    "titleState": if has_title { "populated" } else { "empty_at_load_snapshot" },
                });
                let settled = switching_idle && !has_pending_window_open && !loading;
                attach_target_metadata(&mut out, &meta, Some(page_url), settled, false);
                if !meta.target_id.is_empty() {
                    self.mark_action_target(session_id, &meta.target_id, meta.target_generation);
                }
                if page_is_error {
                    out["error"] = json!("Browser navigation ended on an error page");
                }
                if !has_title {
                    out["note"] = json!(
                        "document.title was empty at the initial load snapshot. Client-side scripts may set it asynchronously; re-check with yo_browser_get_content or yo_browser_evaluate(\"document.title\") before concluding the page is untitled."
                    );
                }
                Ok(out)
            }
            "screenshot" | "yo_browser_screenshot" => {
                let prep = match self.prepare_page_action(session_id, action, args).await? {
                    PageActionPrep::Ready(p) => p,
                    PageActionPrep::TargetChanged(v) => return Ok(v),
                };
                let sess = prep.sess;
                let cdp = prep.cdp;
                let full_page = args
                    .get("fullPage")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let format = args.get("format").and_then(Value::as_str).unwrap_or("png");
                let quality = args.get("quality").and_then(Value::as_u64).map(|q| q as u8);
                let page_id = sess.state.lock().ok().map(|s| s.page_id.clone());
                self.shared.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "vision",
                    "screenshot",
                    "started",
                    None,
                );
                let mut params = json!({
                    "format": if format == "jpeg" { "jpeg" } else { "png" },
                    "captureBeyondViewport": full_page,
                });
                if format == "jpeg" {
                    params["quality"] = json!(quality.unwrap_or(72).clamp(10, 100));
                }
                let res = cdp
                    .send_command("Page.captureScreenshot", params, DEFAULT_CDP_CMD_TIMEOUT_MS)
                    .await;
                match res {
                    Ok(v) => {
                        let data = v
                            .get("data")
                            .and_then(Value::as_str)
                            .ok_or_else(|| "CDP captureScreenshot returned no data".to_string())?
                            .to_string();
                        let mime = if format == "jpeg" {
                            "image/jpeg"
                        } else {
                            "image/png"
                        };
                        let (w, h) = BASE64
                            .decode(&data)
                            .ok()
                            .and_then(|bytes| deepchat_infra::imaging::read_metadata(&bytes).ok())
                            .map(|m| (m.width, m.height))
                            .unwrap_or_else(|| {
                                sess.state
                                    .lock()
                                    .map(|s| (s.viewport_width, s.viewport_height))
                                    .unwrap_or((1280, 800))
                            });
                        self.shared.emit_activity(
                            session_id,
                            page_id.as_deref(),
                            "vision",
                            "screenshot",
                            "completed",
                            None,
                        );
                        self.mark_action_target(
                            session_id,
                            &prep.meta.target_id,
                            prep.meta.target_generation,
                        );
                        let mut out = json!({
                            "ok": true,
                            "mimeType": mime,
                            "width": w,
                            "height": h,
                            "fullPage": full_page,
                            "dataBase64": data,
                        });
                        attach_target_metadata(
                            &mut out,
                            &prep.meta,
                            Some(&prep.url),
                            prep.settled,
                            false,
                        );
                        Ok(out)
                    }
                    Err(err) => {
                        self.shared.emit_activity(
                            session_id,
                            page_id.as_deref(),
                            "vision",
                            "screenshot",
                            "failed",
                            None,
                        );
                        Err(err)
                    }
                }
            }
            "evaluate" | "yo_browser_evaluate" => {
                let expr = args
                    .get("expression")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "browser evaluate requires `expression`".to_string())?;
                let prep = match self.prepare_page_action(session_id, action, args).await? {
                    PageActionPrep::Ready(p) => p,
                    PageActionPrep::TargetChanged(v) => return Ok(v),
                };
                let sess = prep.sess;
                let cdp = prep.cdp;
                let page_id = sess.state.lock().ok().map(|s| s.page_id.clone());
                self.shared.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "navigation",
                    "runtime",
                    "started",
                    None,
                );
                let res = cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": expr,
                            "returnByValue": true,
                            "awaitPromise": true,
                        }),
                        DEFAULT_CDP_CMD_TIMEOUT_MS,
                    )
                    .await;
                match res {
                    Ok(v) => {
                        if let Some(exc) = v.get("exceptionDetails") {
                            let msg = exc
                                .pointer("/exception/description")
                                .or_else(|| exc.get("text"))
                                .and_then(Value::as_str)
                                .unwrap_or("JavaScript evaluation failed")
                                .to_string();
                            self.shared.emit_activity(
                                session_id,
                                page_id.as_deref(),
                                "navigation",
                                "runtime",
                                "failed",
                                None,
                            );
                            return Err(msg);
                        }
                        self.shared.emit_activity(
                            session_id,
                            page_id.as_deref(),
                            "navigation",
                            "runtime",
                            "completed",
                            None,
                        );
                        let still_current = self.shared.registry.lock().is_ok_and(|mut reg| {
                            let same =
                                reg.ownership
                                    .target_metadata_of(session_id)
                                    .is_some_and(|meta| {
                                        meta.target_id == prep.meta.target_id
                                            && meta.target_generation == prep.meta.target_generation
                                    });
                            if same {
                                reg.ownership.record_action_target(
                                    session_id,
                                    &prep.meta.target_id,
                                    prep.meta.target_generation,
                                );
                            }
                            same
                        });
                        let mut out = json!({
                            "ok": true,
                            "value": v.pointer("/result/value").cloned().unwrap_or(Value::Null),
                            "type": v.pointer("/result/type").and_then(Value::as_str).unwrap_or("undefined"),
                        });
                        attach_target_metadata(
                            &mut out,
                            &prep.meta,
                            Some(&prep.url),
                            prep.settled && still_current,
                            !still_current,
                        );
                        Ok(out)
                    }
                    Err(e) => {
                        self.shared.emit_activity(
                            session_id,
                            page_id.as_deref(),
                            "navigation",
                            "runtime",
                            "failed",
                            None,
                        );
                        if e.contains("timed out")
                            || e.contains("connection closed")
                            || e.contains("Execution context was destroyed")
                        {
                            let mut out = json!({
                                "ok": false, "isError": true, "reason": "execution_unconfirmed",
                                "summary": "Evaluation may have executed. Inspect the original page before retrying.",
                                "retryable": false,
                            });
                            attach_target_metadata(
                                &mut out,
                                &prep.meta,
                                Some(&prep.url),
                                false,
                                false,
                            );
                            return Ok(out);
                        }
                        Err(e)
                    }
                }
            }
            "click" | "yo_browser_click" => {
                let x = args
                    .get("x")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| "browser click requires numeric `x`".to_string())?;
                let y = args
                    .get("y")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| "browser click requires numeric `y`".to_string())?;
                let requested_wait_ms: Option<u64> = args
                    .get("waitForPopupMs")
                    .and_then(|v| {
                        v.as_u64().or_else(|| {
                            v.as_f64()
                                .filter(|n| n.is_finite() && *n >= 0.0)
                                .map(|n| n.round() as u64)
                        })
                    })
                    .map(|ms| ms.clamp(0, 2_000));
                let prep = match self.prepare_page_action(session_id, action, args).await? {
                    PageActionPrep::Ready(p) => p,
                    PageActionPrep::TargetChanged(v) => return Ok(v),
                };
                let sess = prep.sess;
                let cdp = prep.cdp;
                let before_meta = prep.meta;
                let page_id = sess.state.lock().ok().map(|s| s.page_id.clone());

                // Verify coordinates lie within current viewport bounds before dispatching mouse events
                if let Ok(vp_eval) = cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": "JSON.stringify({ w: window.innerWidth || 0, h: window.innerHeight || 0 })",
                            "returnByValue": true,
                        }),
                        3_000,
                    )
                    .await
                    && let Some(raw) = vp_eval.pointer("/result/value").and_then(Value::as_str)
                        && let Ok(vp) = serde_json::from_str::<Value>(raw) {
                            let vw = vp.get("w").and_then(Value::as_f64).unwrap_or(1280.0);
                            let vh = vp.get("h").and_then(Value::as_f64).unwrap_or(800.0);
                            if vw > 0.0 && vh > 0.0 && (x < 0.0 || y < 0.0 || x >= vw || y >= vh) {
                                return Err(format!(
                                    "Click coordinates ({x}, {y}) are outside current viewport ({vw}x{vh}). Scroll the target into view first (with yo_browser_scroll or yo_browser_evaluate) and re-measure viewport coordinates."
                                ));
                            }
                        }

                // B02 / B09: Record (session_id, current_target_id, target_gen, popup_seq, existing_targets) BEFORE click
                let before_target_id = before_meta.target_id.clone();
                let before_target_gen = before_meta.target_generation;
                let (before_popup_seq, existing_targets) = self
                    .shared
                    .registry
                    .lock()
                    .ok()
                    .map(|reg| {
                        let seq = reg.ownership.popup_seq_of(session_id);
                        let owned = reg.ownership.owned_targets_of(session_id);
                        (seq, owned)
                    })
                    .unwrap_or_default();

                self.shared.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "pointer",
                    "mouse_click",
                    "started",
                    Some(json!({ "point": { "x": x, "y": y } })),
                );

                if self
                    .shared
                    .registry
                    .lock()
                    .map(|r| r.sessions.len() > 1)
                    .unwrap_or(false)
                {
                    let _ = cdp
                        .send_command("Page.bringToFront", json!({}), 2_000)
                        .await;
                }

                // Dispatch click ONCE (never replay mouse events if popup switches mid-click!).
                let _ = cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mouseMoved", "x": x, "y": y }),
                        5_000,
                    )
                    .await;
                let press_res = cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                        5_000,
                    )
                    .await;
                let click_res = match press_res {
                    Ok(_) => {
                        cdp.send_command(
                            "Input.dispatchMouseEvent",
                            json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 }),
                            10_000,
                        )
                        .await
                    }
                    Err(e) => Err(e),
                };

                if let Err(err) = click_res {
                    // W25 / B02: If the opener called window.open() then ran synchronous busy work
                    // on its main thread, Target.targetCreated may switch the session to the popup
                    // before mouseReleased resolves on the opener WS. Treat popup handoff as success
                    // without replaying mouse events!
                    let switched_to_popup = self
                        .shared
                        .registry
                        .lock()
                        .ok()
                        .map(|reg| reg.ownership.popup_seq_of(session_id) > before_popup_seq)
                        .unwrap_or(false)
                        || sess.switching_inflight.load(Ordering::SeqCst) > 0;
                    if !switched_to_popup {
                        self.shared.emit_activity(
                            session_id,
                            page_id.as_deref(),
                            "pointer",
                            "mouse_click",
                            "failed",
                            Some(json!({ "point": { "x": x, "y": y } })),
                        );
                        return Err(err);
                    }
                }

                self.wait_for_click_popup_settle(
                    &sess,
                    before_popup_seq,
                    &before_target_id,
                    &existing_targets,
                    requested_wait_ms,
                )
                .await;

                // Refresh live metadata on the CURRENT active target (which is the new popup if opened!)
                if let Some(active_cdp) = sess.current_cdp() {
                    let (active_tid, active_gen) = sess
                        .state
                        .lock()
                        .map(|s| (s.target_id.clone(), s.nav_generation))
                        .unwrap_or_default();
                    let _ = self
                        .shared
                        .refresh_and_emit_for_generation(
                            &sess,
                            &active_cdp,
                            &active_tid,
                            active_gen,
                            false,
                        )
                        .await;
                }

                let (status, active_target_id, loading) = sess
                    .state
                    .lock()
                    .map(|s| (s.to_status_json(), s.target_id.clone(), s.loading))
                    .unwrap_or_else(|_| {
                        (
                            SessionSnapshot::uninitialized().to_status_json(),
                            String::new(),
                            false,
                        )
                    });
                let (after_popup_seq, after_meta, has_pending_window_open) = self
                    .shared
                    .registry
                    .lock()
                    .ok()
                    .map(|mut reg| {
                        let seq = reg.ownership.popup_seq_of(session_id);
                        let m = reg
                            .ownership
                            .target_metadata_of(session_id)
                            .unwrap_or_else(|| SessionTargetMetadata {
                                target_id: active_target_id.clone(),
                                target_generation: before_target_gen,
                                previous_target_id: None,
                                last_target_change_reason: None,
                                target_changed_since_last_action: false,
                            });
                        let pending = reg.has_recent_window_open(session_id);
                        (seq, m, pending)
                    })
                    .unwrap_or_else(|| {
                        (
                            before_popup_seq,
                            SessionTargetMetadata {
                                target_id: active_target_id.clone(),
                                target_generation: before_target_gen,
                                previous_target_id: None,
                                last_target_change_reason: None,
                                target_changed_since_last_action: false,
                            },
                            false,
                        )
                    });

                let opened_new_page = after_popup_seq > before_popup_seq;
                let changed_during_click = opened_new_page
                    || after_meta.target_id != before_target_id
                    || after_meta.target_generation != before_target_gen;
                let target_changed =
                    changed_during_click || before_meta.target_changed_since_last_action;
                let settled = sess.switching_inflight.load(Ordering::SeqCst) == 0
                    && !has_pending_window_open
                    && !loading;
                let final_tid = if !after_meta.target_id.is_empty() {
                    after_meta.target_id.clone()
                } else {
                    active_target_id.clone()
                };
                self.mark_action_target(session_id, &final_tid, after_meta.target_generation);

                self.shared.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "pointer",
                    "mouse_click",
                    "completed",
                    Some(json!({ "point": { "x": x, "y": y } })),
                );
                let mut out = json!({
                    "ok": true,
                    "clicked": true,
                    "openedNewPage": opened_new_page,
                    "targetChanged": target_changed,
                    "targetChangedSinceLastAction": target_changed,
                    "settled": settled,
                    "x": x,
                    "y": y,
                    "url": status.pointer("/page/url").cloned().unwrap_or(Value::Null),
                    "title": status.pointer("/page/title").cloned().unwrap_or(Value::Null),
                    "targetId": final_tid,
                    "targetGeneration": after_meta.target_generation,
                });
                if target_changed {
                    let prev_tid = if changed_during_click {
                        Some(before_target_id)
                    } else {
                        before_meta.previous_target_id
                    };
                    if let Some(prev) = prev_tid.filter(|s| !s.is_empty() && s != &final_tid) {
                        out["previousTargetId"] = json!(prev);
                    }
                    if let Some(ref reason) = after_meta.last_target_change_reason {
                        out["targetChangeReason"] = json!(reason);
                    }
                }
                if let Some(wait_ms) = requested_wait_ms {
                    out["waitForPopupMs"] = json!(wait_ms);
                }
                Ok(out)
            }
            "type" | "yo_browser_type" => {
                let text = args
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "browser type requires `text`".to_string())?;
                let prep = match self.prepare_page_action(session_id, action, args).await? {
                    PageActionPrep::Ready(p) => p,
                    PageActionPrep::TargetChanged(v) => return Ok(v),
                };
                let sess = prep.sess;
                let cdp = prep.cdp;
                let page_id = sess.state.lock().ok().map(|s| s.page_id.clone());

                let probe_token = format!("dctype-{}", uuid::Uuid::new_v4());
                let before_expr = build_type_before_probe_js(&probe_token);
                let before_eval = cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": before_expr,
                            "returnByValue": true,
                        }),
                        5_000,
                    )
                    .await
                    .map_err(|e| format!("failed probing active editable element: {e}"))?;

                let before_snap = parse_type_before_snapshot(&before_eval)?;
                if before_snap.cross_origin_frame {
                    self.shared.emit_activity(
                        session_id,
                        page_id.as_deref(),
                        "keyboard",
                        "key",
                        "failed",
                        None,
                    );
                    self.mark_action_target(
                        session_id,
                        &prep.meta.target_id,
                        prep.meta.target_generation,
                    );
                    let mut out = classify_type_outcome(text, &before_snap, None).to_json();
                    attach_target_metadata(
                        &mut out,
                        &prep.meta,
                        Some(&prep.url),
                        prep.settled,
                        false,
                    );
                    return Ok(out);
                }
                if !before_snap.editable {
                    return Err(format!(
                        "No editable element is focused (activeElement: {}). Focus an input, textarea, or editable region with yo_browser_click before calling yo_browser_type.",
                        before_snap.tag
                    ));
                }
                // B01: Immediately reject disabled/readonly targets without dispatching Input.insertText
                if before_snap.disabled || before_snap.read_only {
                    self.shared.emit_activity(
                        session_id,
                        page_id.as_deref(),
                        "keyboard",
                        "key",
                        "failed",
                        None,
                    );
                    self.mark_action_target(
                        session_id,
                        &prep.meta.target_id,
                        prep.meta.target_generation,
                    );
                    let mut out = classify_type_outcome(text, &before_snap, None).to_json();
                    attach_target_metadata(
                        &mut out,
                        &prep.meta,
                        Some(&prep.url),
                        prep.settled,
                        false,
                    );
                    return Ok(out);
                }

                self.shared.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "keyboard",
                    "key",
                    "started",
                    None,
                );

                // Dispatch Input.insertText ONCE (never repeat to mask failure!).
                let insert_res = cdp
                    .send_command("Input.insertText", json!({ "text": text }), 10_000)
                    .await;

                // Always run after-probe (rAF + macrotask settle) to clean up listeners & verify DOM!
                let after_expr = build_type_after_probe_js(&probe_token);
                let after_snap = cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": after_expr,
                            "returnByValue": true,
                            "awaitPromise": true,
                        }),
                        5_000,
                    )
                    .await
                    .ok()
                    .and_then(|v| parse_type_after_snapshot(&v));

                if let Err(err) = insert_res {
                    self.shared.emit_activity(
                        session_id,
                        page_id.as_deref(),
                        "keyboard",
                        "key",
                        "failed",
                        None,
                    );
                    return Err(err);
                }

                let outcome = classify_type_outcome(text, &before_snap, after_snap.as_ref());
                self.shared.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "keyboard",
                    "key",
                    if outcome.ok { "completed" } else { "failed" },
                    None,
                );
                self.mark_action_target(
                    session_id,
                    &prep.meta.target_id,
                    prep.meta.target_generation,
                );
                let mut out = outcome.to_json();
                attach_target_metadata(&mut out, &prep.meta, Some(&prep.url), prep.settled, false);
                Ok(out)
            }
            "scroll" | "yo_browser_scroll" => {
                let raw_dx = args
                    .get("deltaX")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite());
                let raw_dy = args
                    .get("deltaY")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite());
                let (dx, dy) = match (raw_dx, raw_dy) {
                    (Some(x), Some(y)) => (x, y),
                    (Some(x), None) => (x, 0.0),
                    (None, Some(y)) => (0.0, y),
                    (None, None) => (0.0, 400.0),
                };
                let parse_optional_coord = |key: &str| -> Result<Option<f64>, String> {
                    match args.get(key) {
                        None | Some(Value::Null) => Ok(None),
                        Some(v) => match v.as_f64().filter(|n| n.is_finite()) {
                            Some(n) => Ok(Some(n)),
                            None => Err(format!("browser scroll `{key}` must be a finite number")),
                        },
                    }
                };
                let requested_x = match parse_optional_coord("x") {
                    Ok(v) => v,
                    Err(msg) => {
                        return Ok(json!({
                            "ok": false,
                            "isError": true,
                            "reason": "invalid_coordinates",
                            "error": msg,
                            "dispatched": false,
                            "moved": false,
                            "scrolled": false,
                        }));
                    }
                };
                let requested_y = match parse_optional_coord("y") {
                    Ok(v) => v,
                    Err(msg) => {
                        return Ok(json!({
                            "ok": false,
                            "isError": true,
                            "reason": "invalid_coordinates",
                            "error": msg,
                            "dispatched": false,
                            "moved": false,
                            "scrolled": false,
                        }));
                    }
                };
                let prep = match self.prepare_page_action(session_id, action, args).await? {
                    PageActionPrep::Ready(p) => p,
                    PageActionPrep::TargetChanged(v) => return Ok(v),
                };
                let sess = prep.sess;
                let cdp = prep.cdp;
                let page_id = sess.state.lock().ok().map(|s| s.page_id.clone());
                let dir = if dy > 0.0 {
                    "down"
                } else if dy < 0.0 {
                    "up"
                } else if dx > 0.0 {
                    "right"
                } else {
                    "left"
                };

                // B06 / B10: Validate optional (x, y) against live viewport bounds [0, vw] x [0, vh]
                // and capture window + hit scrollable containers BEFORE dispatching the wheel event.
                // Default (x, y) to viewport center when omitted.
                let scroll_token = format!("dcscroll-{}", uuid::Uuid::new_v4());
                let before_expr = build_scroll_before_probe_js(
                    &scroll_token,
                    requested_x,
                    requested_y,
                    if cfg!(any(target_os = "linux", windows)) && dy == 0.0 {
                        dx
                    } else {
                        0.0
                    },
                );
                let (fallback_vw, fallback_vh) = sess
                    .state
                    .lock()
                    .map(|s| (s.viewport_width as f64, s.viewport_height as f64))
                    .unwrap_or((1280.0, 800.0));

                let before_point = cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": before_expr,
                            "returnByValue": true,
                        }),
                        3_000,
                    )
                    .await
                    .ok()
                    .and_then(|v| {
                        v.pointer("/result/value")
                            .and_then(Value::as_str)
                            .map(String::from)
                    })
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok());

                let live_vw = before_point
                    .as_ref()
                    .and_then(|v| v.get("viewportWidth").and_then(Value::as_f64))
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(fallback_vw);
                let live_vh = before_point
                    .as_ref()
                    .and_then(|v| v.get("viewportHeight").and_then(Value::as_f64))
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(fallback_vh);
                let default_x = requested_x.unwrap_or((live_vw / 2.0).floor().max(1.0));
                let default_y = requested_y.unwrap_or((live_vh / 2.0).floor().max(1.0));
                let target_x = before_point
                    .as_ref()
                    .and_then(|v| v.get("targetX").and_then(Value::as_f64))
                    .filter(|v| v.is_finite())
                    .unwrap_or(default_x);
                let target_y = before_point
                    .as_ref()
                    .and_then(|v| v.get("targetY").and_then(Value::as_f64))
                    .filter(|v| v.is_finite())
                    .unwrap_or(default_y);
                let out_of_bounds = before_point
                    .as_ref()
                    .and_then(|v| v.get("outOfBounds").and_then(Value::as_bool))
                    .unwrap_or_else(|| {
                        requested_x.is_some_and(|x| x < 0.0 || x > live_vw)
                            || requested_y.is_some_and(|y| y < 0.0 || y > live_vh)
                    });
                if out_of_bounds {
                    self.mark_action_target(
                        session_id,
                        &prep.meta.target_id,
                        prep.meta.target_generation,
                    );
                    let mut out = json!({
                        "ok": false,
                        "isError": true,
                        "reason": "coordinates_out_of_bounds",
                        "error": format!(
                            "Scroll coordinates ({target_x}, {target_y}) are outside current viewport bounds [0, {live_vw}] x [0, {live_vh}]."
                        ),
                        "dispatched": false,
                        "moved": false,
                        "scrolled": false,
                        "point": {
                            "x": round_scroll_metric(target_x),
                            "y": round_scroll_metric(target_y)
                        },
                        "viewport": {
                            "width": round_scroll_metric(live_vw),
                            "height": round_scroll_metric(live_vh)
                        },
                    });
                    attach_target_metadata(
                        &mut out,
                        &prep.meta,
                        Some(&prep.url),
                        prep.settled,
                        false,
                    );
                    return Ok(out);
                }

                let dispatch_x = before_point
                    .as_ref()
                    .and_then(|v| v.get("probeX").and_then(Value::as_f64))
                    .filter(|v| v.is_finite())
                    .unwrap_or(target_x);
                let dispatch_y = before_point
                    .as_ref()
                    .and_then(|v| v.get("probeY").and_then(Value::as_f64))
                    .filter(|v| v.is_finite())
                    .unwrap_or(target_y);

                self.shared.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "scroll",
                    "mouse_wheel",
                    "started",
                    Some(json!({ "direction": dir })),
                );

                if self
                    .shared
                    .registry
                    .lock()
                    .map(|r| r.sessions.len() > 1)
                    .unwrap_or(false)
                {
                    let _ = cdp
                        .send_command("Page.bringToFront", json!({}), 2_000)
                        .await;
                }

                let wheel_res = cdp
                    .send_command(
                        "Input.dispatchMouseEvent",
                        json!({
                            "type": "mouseWheel",
                            "x": dispatch_x,
                            "y": dispatch_y,
                            "deltaX": dx,
                            "deltaY": dy
                        }),
                        5_000,
                    )
                    .await;
                if let Err(err) = wheel_res {
                    let _ = cdp
                        .send_command(
                            "Runtime.evaluate",
                            json!({
                                "expression": "try { delete globalThis.__dcScrollProbe; } catch (_) {}",
                                "returnByValue": true,
                            }),
                            1_000,
                        )
                        .await;
                    self.shared.emit_activity(
                        session_id,
                        page_id.as_deref(),
                        "scroll",
                        "mouse_wheel",
                        "failed",
                        Some(json!({ "direction": dir })),
                    );
                    return Err(err);
                }

                // Wait for scroll position to settle across consecutive frames rather than a blind sleep.
                let after_expr = build_scroll_after_probe_js(&scroll_token);
                let after_probe = cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": after_expr,
                            "returnByValue": true,
                            "awaitPromise": true,
                        }),
                        5_000,
                    )
                    .await
                    .ok()
                    .and_then(|v| parse_scroll_after_probe(&v));

                self.shared.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "scroll",
                    "mouse_wheel",
                    "completed",
                    Some(json!({ "direction": dir })),
                );

                self.mark_action_target(
                    session_id,
                    &prep.meta.target_id,
                    prep.meta.target_generation,
                );
                let mut out =
                    classify_scroll_outcome(dx, dy, target_x, target_y, after_probe.as_ref());
                attach_target_metadata(&mut out, &prep.meta, Some(&prep.url), prep.settled, false);
                Ok(out)
            }
            "getStatus" => Ok(json!({ "status": self.get_status(session_id).await })),
            "goBack" => {
                let timeout = args
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_NAV_TIMEOUT_MS);
                Ok(json!({ "status": self.navigate_history(session_id, -1, timeout).await? }))
            }
            "goForward" => {
                let timeout = args
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_NAV_TIMEOUT_MS);
                Ok(json!({ "status": self.navigate_history(session_id, 1, timeout).await? }))
            }
            "reload" => {
                let timeout = args
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_NAV_TIMEOUT_MS);
                Ok(json!({ "status": self.reload_session(session_id, timeout).await? }))
            }
            "dom" | "getContent" | "yo_browser_get_content" => {
                let prep = match self.prepare_page_action(session_id, action, args).await? {
                    PageActionPrep::Ready(p) => p,
                    PageActionPrep::TargetChanged(v) => return Ok(v),
                };
                let sess = prep.sess;
                let cdp = prep.cdp;
                let page_id = sess.state.lock().ok().map(|s| s.page_id.clone());
                let max_chars = crate::tools::character_budget(args, 24_000, 64_000)?;
                self.shared.emit_activity(
                    session_id,
                    page_id.as_deref(),
                    "navigation",
                    "dom",
                    "started",
                    None,
                );
                let expr = format!(
                    "(() => {{\
                        const text = (document.body?.innerText || '').trim();\
                        let content = '', count = 0;\
                        for (const ch of text) {{ if (++count > {max_chars}) break; content += ch; }}\
                        const links = Array.from(document.querySelectorAll('a[href]'))\
                            .slice(0, 40)\
                            .map((a) => ({{\
                                text: (a.innerText || a.getAttribute('aria-label') || '').trim().slice(0, 120),\
                                href: a.href\
                            }}))\
                            .filter((item) => item.href && /^https?:/i.test(item.href));\
                        return JSON.stringify({{\
                            url: location.href,\
                            title: document.title || '',\
                            viewport: {{ width: window.innerWidth || 0, height: window.innerHeight || 0 }},\
                            text: content,\
                            truncated: count > {max_chars},\
                            links\
                        }});\
                    }})()"
                );
                let eval_res = cdp
                    .send_command(
                        "Runtime.evaluate",
                        json!({
                            "expression": expr,
                            "returnByValue": true,
                            "awaitPromise": true,
                        }),
                        DEFAULT_CDP_CMD_TIMEOUT_MS,
                    )
                    .await;
                match eval_res {
                    Ok(v) => {
                        self.shared.emit_activity(
                            session_id,
                            page_id.as_deref(),
                            "navigation",
                            "dom",
                            "completed",
                            None,
                        );
                        self.mark_action_target(
                            session_id,
                            &prep.meta.target_id,
                            prep.meta.target_generation,
                        );
                        if let Some(raw) = v.pointer("/result/value").and_then(Value::as_str)
                            && let Ok(mut parsed) = serde_json::from_str::<Value>(raw)
                        {
                            if let Some(obj) = parsed.as_object_mut() {
                                obj.entry("ok").or_insert_with(|| json!(true));
                            }
                            attach_target_metadata(
                                &mut parsed,
                                &prep.meta,
                                Some(&prep.url),
                                prep.settled,
                                false,
                            );
                            return Ok(parsed);
                        }
                        let mut out = json!({
                            "ok": true,
                            "value": v.pointer("/result/value").cloned().unwrap_or(Value::Null),
                        });
                        attach_target_metadata(
                            &mut out,
                            &prep.meta,
                            Some(&prep.url),
                            prep.settled,
                            false,
                        );
                        Ok(out)
                    }
                    Err(err) => {
                        self.shared.emit_activity(
                            session_id,
                            page_id.as_deref(),
                            "navigation",
                            "dom",
                            "failed",
                            None,
                        );
                        Err(err)
                    }
                }
            }
            other => Err(format!("Unsupported browser action: {other}")),
        }
    }

    // === Browser Profile Cookie Import (macOS Chrome / Arc) ===

    fn discover_local_profiles(&self) -> Vec<DiscoveredProfile> {
        #[cfg(not(target_os = "macos"))]
        {
            Vec::new()
        }
        #[cfg(target_os = "macos")]
        {
            #[cfg(test)]
            let home_override = self
                .import_home_override
                .lock()
                .ok()
                .and_then(|g| g.clone());
            #[cfg(not(test))]
            let home_override: Option<PathBuf> = None;

            let Some(home) = home_override.or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            else {
                return Vec::new();
            };
            let sources: [(&'static str, &'static str, PathBuf); 2] = [
                (
                    "chrome",
                    "Google Chrome",
                    home.join("Library/Application Support/Google/Chrome"),
                ),
                (
                    "arc",
                    "Arc",
                    home.join("Library/Application Support/Arc/User Data"),
                ),
            ];
            let mut profiles = Vec::new();
            for (browser_id, browser_name, user_data_dir) in sources {
                let Ok(entries) = std::fs::read_dir(&user_data_dir) else {
                    continue;
                };
                let profile_names = read_chromium_profile_names(&user_data_dir);
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_dir() {
                        continue;
                    }
                    let Some(dir_name) = path.file_name().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    let is_profile_dir = dir_name == "Default"
                        || dir_name.strip_prefix("Profile ").is_some_and(|rest| {
                            !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
                        });
                    if !is_profile_dir {
                        continue;
                    }
                    let net_cookies = path.join("Network").join("Cookies");
                    let legacy_cookies = path.join("Cookies");
                    let cookie_path = if net_cookies.is_file() {
                        net_cookies
                    } else if legacy_cookies.is_file() {
                        legacy_cookies
                    } else {
                        continue;
                    };
                    let display_name = profile_names
                        .get(dir_name)
                        .cloned()
                        .unwrap_or_else(|| dir_name.to_string());
                    profiles.push(DiscoveredProfile {
                        id: format!("{browser_id}:{dir_name}"),
                        browser: browser_id,
                        browser_name,
                        profile_name: display_name,
                        cookie_path,
                    });
                }
            }
            profiles.sort_by(|a, b| a.id.cmp(&b.id));
            profiles
        }
    }

    fn scan_import_sources(&self) -> Value {
        if !cfg!(target_os = "macos") {
            return json!({
                "platformSupported": false,
                "profiles": [],
                "reason": "platform_unsupported",
            });
        }
        let discovered = self.discover_local_profiles();
        let profiles: Vec<Value> = discovered
            .iter()
            .map(DiscoveredProfile::to_public_json)
            .collect();
        if profiles.is_empty() {
            json!({
                "platformSupported": true,
                "profiles": [],
                "reason": "browser_not_found",
            })
        } else {
            json!({
                "platformSupported": true,
                "profiles": profiles,
            })
        }
    }

    fn preview_import(&self, profile_id: &str) -> Result<Value, String> {
        if !cfg!(target_os = "macos") {
            return Err("browser_import_platform_unsupported".into());
        }
        self.prune_expired_imports();
        let profile = self
            .discover_local_profiles()
            .into_iter()
            .find(|p| p.id == profile_id)
            .ok_or_else(|| "browser_import_profile_unavailable".to_string())?;

        // Snapshot SQLite file to a private temporary copy to avoid locking live browser DB
        let tmp_path = std::env::temp_dir().join(format!(
            "deepchat-cookie-preview-{}.sqlite",
            uuid::Uuid::new_v4()
        ));
        std::fs::copy(&profile.cookie_path, &tmp_path)
            .map_err(|e| format!("failed snapshotting browser cookie DB: {e}"))?;
        let scan_res = inspect_cookie_snapshot(&tmp_path);
        let _ = std::fs::remove_file(&tmp_path);
        let scan = scan_res?;

        let token = format!("bimp-{}", uuid::Uuid::new_v4());
        let cookie_count = scan.cookies.len();
        let skipped_empty = scan.skipped_empty;
        let skipped_expired = scan.skipped_expired;
        let skipped_partitioned = scan.skipped_partitioned;
        let skipped_count = skipped_empty + skipped_expired + skipped_partitioned;
        let staged = StagedImport {
            created_at: now_ms(),
            profile: profile.clone(),
            skipped_empty,
            skipped_expired,
            skipped_partitioned,
            cookies: scan.cookies,
        };
        if let Ok(mut guard) = self.staged_imports.lock() {
            guard.insert(token.clone(), staged);
        }

        Ok(json!({
            "token": token,
            "profile": profile.to_public_json(),
            "cookieCount": cookie_count,
            "skippedEmpty": skipped_empty,
            "skippedExpired": skipped_expired,
            "skippedPartitioned": skipped_partitioned,
            "skippedCount": skipped_count,
        }))
    }

    async fn connect_raw_cdp_ws(&self, ws_url: &str) -> Result<CdpConnection, String> {
        let (ws_stream, _) = tokio_tungstenite::connect_async(ws_url)
            .await
            .map_err(|e| format!("failed connecting raw CDP WebSocket {ws_url}: {e}"))?;
        let (mut write, mut read) = ws_stream.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let pending: PendingCdpReplies = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));

        let alive_writer = Arc::clone(&alive);
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if write.send(Message::Text(msg.into())).await.is_err() {
                    break;
                }
            }
            alive_writer.store(false, Ordering::SeqCst);
        });

        let pending_reader = Arc::clone(&pending);
        let alive_reader = Arc::clone(&alive);
        tokio::spawn(async move {
            while let Some(frame) = read.next().await {
                let text = match frame {
                    Ok(Message::Text(t)) => t.to_string(),
                    Ok(Message::Binary(b)) => match String::from_utf8(b.to_vec()) {
                        Ok(s) => s,
                        Err(_) => continue,
                    },
                    Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => continue,
                    Ok(Message::Close(_)) | Err(_) => break,
                    _ => continue,
                };
                let Ok(val) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if let Some(id) = val.get("id").and_then(Value::as_u64) {
                    let tx_opt = pending_reader.lock().ok().and_then(|mut g| g.remove(&id));
                    if let Some(resp_tx) = tx_opt {
                        if let Some(err) = val.get("error") {
                            let msg = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("CDP protocol error")
                                .to_string();
                            let _ = resp_tx.send(Err(msg));
                        } else {
                            let _ =
                                resp_tx.send(Ok(val.get("result").cloned().unwrap_or(json!({}))));
                        }
                    }
                }
            }
            alive_reader.store(false, Ordering::SeqCst);
            if let Ok(mut map) = pending_reader.lock() {
                for (_, resp_tx) in map.drain() {
                    let _ = resp_tx.send(Err("CDP connection closed".into()));
                }
            }
        });

        Ok(CdpConnection {
            tx,
            pending,
            next_id: Arc::new(AtomicU64::new(1)),
            shutdown: Default::default(),
            alive,
        })
    }

    async fn open_import_cdp_lease(&self, port: u16) -> Result<ImportCdpLease, String> {
        // Reuse ONE live session CDP connection when available so cookies are written ONCE
        // into the shared isolated browser cookie store (never double-counted across sessions).
        let existing_cdp = self
            .shared
            .registry
            .lock()
            .ok()
            .and_then(|reg| reg.sessions.values().find_map(|s| s.current_cdp()));
        if let Some(cdp) = existing_cdp {
            return Ok(ImportCdpLease {
                cdp,
                close_ws_on_release: false,
                close_target_id: None,
            });
        }

        // Cold start (no active sessions yet): open a temporary isolated target on the running
        // DeepChat Chrome process, write & verify cookies, then close ONLY our temporary target.
        if let Ok(mut reg) = self.shared.registry.lock() {
            reg.creating_isolated_target_count += 1;
        }
        let _creating_guard = CreatingTargetGuard {
            shared: Arc::clone(&self.shared),
        };

        let mut created_new = false;
        let mut target_pair: Option<(String, String)> = None;

        let browser_conn = {
            let guard = self.shared.browser_cdp.lock().await;
            guard
                .as_ref()
                .filter(|(p, c)| *p == port && c.alive.load(Ordering::SeqCst))
                .map(|(_, c)| c.clone())
        };
        if let Some(conn) = browser_conn
            && let Ok(res) = conn
                .send_command(
                    "Target.createTarget",
                    json!({ "url": "about:blank" }),
                    5_000,
                )
                .await
            && let Some(tid) = res
                .get("targetId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            let ws_url = self.shared.resolve_target_ws_url(port, tid).await;
            target_pair = Some((tid.to_string(), ws_url));
            created_new = true;
        }

        if target_pair.is_none() {
            let client = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap_or_default();
            let new_url = format!("http://127.0.0.1:{port}/json/new?about:blank");
            let resp = match client.put(&new_url).send().await {
                Ok(r) if r.status().is_success() => Some(r),
                _ => match client.get(&new_url).send().await {
                    Ok(r) if r.status().is_success() => Some(r),
                    _ => None,
                },
            };
            if let Some(r) = resp
                && let Ok(v) = r.json::<Value>().await
            {
                let tid = v
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let ws_url = v
                    .get("webSocketDebuggerUrl")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !tid.is_empty() && !ws_url.is_empty() {
                    target_pair = Some((tid, ws_url));
                    created_new = true;
                }
            }
        }

        if target_pair.is_none() {
            let owned_child = self
                .shared
                .runtime
                .lock()
                .ok()
                .and_then(|r| r.as_ref().map(|x| x.owned_child))
                .unwrap_or(false);
            if owned_child {
                let client = reqwest::Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(5))
                    .build()
                    .unwrap_or_default();
                if let Ok(resp) = client
                    .get(format!("http://127.0.0.1:{port}/json/list"))
                    .send()
                    .await
                    && let Ok(list) = resp.json::<Vec<Value>>().await
                {
                    for item in list {
                        if item.get("type").and_then(Value::as_str) == Some("page") {
                            let tid = item
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let ws_url = item
                                .get("webSocketDebuggerUrl")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            if !tid.is_empty() && !ws_url.is_empty() {
                                target_pair = Some((tid, ws_url));
                                created_new = false;
                                break;
                            }
                        }
                    }
                }
            }
        }

        let Some((target_id, ws_url)) = target_pair else {
            return Err("No usable CDP target available for cookie import".into());
        };
        let cdp = match self.connect_raw_cdp_ws(&ws_url).await {
            Ok(c) => c,
            Err(e) => {
                if created_new {
                    self.shared.close_target_best_effort(&target_id).await;
                }
                return Err(e);
            }
        };
        Ok(ImportCdpLease {
            cdp,
            close_ws_on_release: true,
            close_target_id: if created_new { Some(target_id) } else { None },
        })
    }

    async fn apply_import(&self, token: &str) -> Result<Value, String> {
        self.prune_expired_imports();
        let staged = self
            .staged_imports
            .lock()
            .ok()
            .and_then(|mut g| g.remove(token))
            .ok_or_else(|| "browser_import_preview_expired".to_string())?;

        // Defensively re-filter & deduplicate staged cookies by unique (domain, path, name) key.
        let now_secs = now_ms() / 1000;
        let mut skipped_empty = staged.skipped_empty;
        let mut skipped_expired = staged.skipped_expired;
        let skipped_partitioned = staged.skipped_partitioned;

        let mut unique_cookies: Vec<((String, String, String), Value)> = Vec::new();
        let mut seen_idx: HashMap<(String, String, String), usize> = HashMap::new();
        for cookie in staged.cookies {
            let name = cookie.get("name").and_then(Value::as_str).unwrap_or("");
            let value = cookie.get("value").and_then(Value::as_str).unwrap_or("");
            let domain = cookie.get("domain").and_then(Value::as_str).unwrap_or("");
            let path = cookie
                .get("path")
                .and_then(Value::as_str)
                .filter(|p| !p.is_empty())
                .unwrap_or("/");
            if value.is_empty() || name.trim().is_empty() || domain.trim().is_empty() {
                skipped_empty += 1;
                continue;
            }
            if let Some(exp) = cookie.get("expires").and_then(Value::as_f64)
                && exp <= now_secs as f64
            {
                skipped_expired += 1;
                continue;
            }
            let key = (
                domain.to_ascii_lowercase(),
                path.to_string(),
                name.to_string(),
            );
            if let Some(&idx) = seen_idx.get(&key) {
                unique_cookies[idx] = (key, cookie);
            } else {
                let idx = unique_cookies.len();
                seen_idx.insert(key.clone(), idx);
                unique_cookies.push((key, cookie));
            }
        }

        let mut unconfirmed_count = 0usize;
        let mut verified_keys: HashSet<(String, String, String)> = HashSet::new();
        let mut failed_count = 0usize;
        let mut failure_reasons: Vec<String> = Vec::new();

        if !unique_cookies.is_empty() {
            // B07: Ensure isolated DeepChat Chrome context/CDP is launched BEFORE writing cookies
            // (so cold-start apply actually persists cookies instead of faking success!).
            let port = self.ensure_browser_running().await.map_err(|e| {
                format!("browser_import_context_unavailable: failed initializing isolated browser context: {e}")
            })?;
            let lease = self.open_import_cdp_lease(port).await.map_err(|e| {
                format!("browser_import_context_unavailable: failed acquiring CDP target: {e}")
            })?;

            // Write each unique cookie via a single target CDP connection and verify every result.
            for (key, cookie_val) in unique_cookies {
                match set_import_cookie(&lease.cdp, &key, cookie_val).await {
                    Ok(()) => {
                        verified_keys.insert(key);
                    }
                    Err(reason) => {
                        if reason == "cookie_write_unconfirmed" {
                            unconfirmed_count += 1;
                        } else {
                            failed_count += 1;
                        }
                        push_unique_reason(&mut failure_reasons, reason);
                    }
                }
            }

            if lease.close_ws_on_release {
                lease.cdp.close();
            }
            if let Some(tid) = lease.close_target_id {
                self.shared.close_target_best_effort(&tid).await;
            }
        }

        let imported_cookies = verified_keys.len();
        let skipped_count = skipped_empty + skipped_expired + skipped_partitioned;
        let synced_at = now_ms();

        // Update persisted metadata ONLY AFTER verified writes complete, using the actual
        // verified imported count (NEVER cookie values and NEVER the staged preview count!).
        let _ = std::fs::create_dir_all(&self.profile_dir);
        let meta_path = self.profile_dir.join("imported-cookies-meta.json");
        let _ = std::fs::write(
            &meta_path,
            serde_json::to_string_pretty(&json!({
                "profileId": staged.profile.id,
                "importedCookies": imported_cookies,
                "skippedEmpty": skipped_empty,
                "skippedExpired": skipped_expired,
                "skippedPartitioned": skipped_partitioned,
                "skippedCount": skipped_count,
                "failedCount": failed_count,
                "unconfirmedCount": unconfirmed_count,
                "failureReasons": failure_reasons,
                "syncedAt": synced_at,
            }))
            .unwrap_or_default(),
        );

        Ok(json!({
            "importedCookies": imported_cookies,
            "skippedEmpty": skipped_empty,
            "skippedExpired": skipped_expired,
            "skippedPartitioned": skipped_partitioned,
            "skippedCount": skipped_count,
            "failedCount": failed_count,
            "unconfirmedCount": unconfirmed_count,
            "failureReasons": failure_reasons,
            "syncedAt": synced_at,
        }))
    }

    fn prune_expired_imports(&self) {
        let cutoff = now_ms() - IMPORT_STAGE_TTL_MS;
        if let Ok(mut guard) = self.staged_imports.lock() {
            guard.retain(|_, v| v.created_at >= cutoff);
        }
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        if !route.starts_with("browser.") {
            return None;
        }
        let session_id = input
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();

        match route {
            "browser.getStatus" => {
                if session_id.is_empty() {
                    return Some(Err("browser.getStatus requires sessionId".into()));
                }
                let status = self.get_status(session_id).await;
                Some(Ok(json!({ "status": status })))
            }
            "browser.loadUrl" => {
                if session_id.is_empty() {
                    return Some(Err("browser.loadUrl requires sessionId".into()));
                }
                let url = input.get("url").and_then(Value::as_str).unwrap_or("");
                let timeout_ms = input
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_NAV_TIMEOUT_MS);
                Some(
                    self.load_url(session_id, url, timeout_ms, Some("user"))
                        .await
                        .map(|status| json!({ "status": status })),
                )
            }
            "browser.goBack" => {
                if session_id.is_empty() {
                    return Some(Err("browser.goBack requires sessionId".into()));
                }
                let timeout_ms = input
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_NAV_TIMEOUT_MS);
                Some(
                    self.navigate_history(session_id, -1, timeout_ms)
                        .await
                        .map(|status| json!({ "status": status })),
                )
            }
            "browser.goForward" => {
                if session_id.is_empty() {
                    return Some(Err("browser.goForward requires sessionId".into()));
                }
                let timeout_ms = input
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_NAV_TIMEOUT_MS);
                Some(
                    self.navigate_history(session_id, 1, timeout_ms)
                        .await
                        .map(|status| json!({ "status": status })),
                )
            }
            "browser.reload" => {
                if session_id.is_empty() {
                    return Some(Err("browser.reload requires sessionId".into()));
                }
                let timeout_ms = input
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_NAV_TIMEOUT_MS);
                Some(
                    self.reload_session(session_id, timeout_ms)
                        .await
                        .map(|status| json!({ "status": status })),
                )
            }
            "browser.stop" => {
                if session_id.is_empty() {
                    return Some(Err("browser.stop requires sessionId".into()));
                }
                Some(
                    self.stop_loading(session_id)
                        .await
                        .map(|status| json!({ "status": status })),
                )
            }
            "browser.screenshot" => {
                if session_id.is_empty() {
                    return Some(Err("browser.screenshot requires sessionId".into()));
                }
                let full_page = input
                    .get("fullPage")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let format = input.get("format").and_then(Value::as_str).unwrap_or("png");
                let quality = input
                    .get("quality")
                    .and_then(Value::as_u64)
                    .map(|q| q as u8);
                Some(
                    self.capture_screenshot(session_id, full_page, format, quality)
                        .await,
                )
            }
            "browser.attachCurrentWindow" => {
                if session_id.is_empty() {
                    return Some(Err("browser.attachCurrentWindow requires sessionId".into()));
                }
                let status = {
                    let mut reg = match self.shared.registry.lock() {
                        Ok(g) => g,
                        Err(_) => return Some(Err("browser registry lock poisoned".into())),
                    };
                    let entry = reg
                        .sessions
                        .entry(session_id.to_string())
                        .or_insert_with(|| {
                            Arc::new(BrowserSession::new(
                                session_id.to_string(),
                                SessionSnapshot::uninitialized(),
                            ))
                        });
                    if let Ok(mut snap) = entry.state.lock() {
                        snap.visible = true;
                        snap.updated_at = now_ms();
                        snap.to_status_json()
                    } else {
                        SessionSnapshot::uninitialized().to_status_json()
                    }
                };
                self.shared
                    .emit_status_changed(session_id, "visibility", Some(status));
                Some(Ok(json!({ "attached": true })))
            }
            "browser.updateCurrentWindowBounds" => {
                if session_id.is_empty() {
                    return Some(Err(
                        "browser.updateCurrentWindowBounds requires sessionId".into()
                    ));
                }
                let visible = input
                    .get("visible")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let width = input
                    .pointer("/bounds/width")
                    .and_then(Value::as_f64)
                    .map(|v| (v.round() as u32).clamp(320, 1920))
                    .unwrap_or(1280);
                let height = input
                    .pointer("/bounds/height")
                    .and_then(Value::as_f64)
                    .map(|v| (v.round() as u32).clamp(240, 1200))
                    .unwrap_or(800);

                let (cdp_opt, status) = {
                    let mut reg = match self.shared.registry.lock() {
                        Ok(g) => g,
                        Err(_) => return Some(Err("browser registry lock poisoned".into())),
                    };
                    let entry = reg
                        .sessions
                        .entry(session_id.to_string())
                        .or_insert_with(|| {
                            Arc::new(BrowserSession::new(
                                session_id.to_string(),
                                SessionSnapshot::uninitialized(),
                            ))
                        });
                    let st = if let Ok(mut snap) = entry.state.lock() {
                        snap.visible = visible;
                        snap.viewport_width = width;
                        snap.viewport_height = height;
                        snap.updated_at = now_ms();
                        snap.to_status_json()
                    } else {
                        SessionSnapshot::uninitialized().to_status_json()
                    };
                    (entry.current_cdp(), st)
                };

                if let Some(cdp) = cdp_opt {
                    let _ = cdp
                        .send_command(
                            "Emulation.setDeviceMetricsOverride",
                            json!({
                                "width": width,
                                "height": height,
                                "deviceScaleFactor": 1,
                                "mobile": false,
                            }),
                            3_000,
                        )
                        .await;
                }
                self.shared
                    .emit_status_changed(session_id, "visibility", Some(status));
                Some(Ok(json!({ "updated": true })))
            }
            "browser.detach" => {
                if session_id.is_empty() {
                    return Some(Err("browser.detach requires sessionId".into()));
                }
                let status = {
                    let reg = match self.shared.registry.lock() {
                        Ok(g) => g,
                        Err(_) => return Some(Err("browser registry lock poisoned".into())),
                    };
                    if let Some(sess) = reg.sessions.get(session_id) {
                        if let Ok(mut stop) = sess.preview_stop.lock()
                            && let Some(tx) = stop.take()
                        {
                            let _ = tx.send(());
                        }
                        if let Ok(mut snap) = sess.state.lock() {
                            snap.visible = false;
                            snap.updated_at = now_ms();
                            Some(snap.to_status_json())
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some(st) = status {
                    self.shared
                        .emit_status_changed(session_id, "visibility", Some(st));
                }
                Some(Ok(json!({ "detached": true })))
            }
            "browser.destroy" => {
                if session_id.is_empty() {
                    return Some(Err("browser.destroy requires sessionId".into()));
                }
                let destroyed = self.destroy_session(session_id).await;
                Some(Ok(json!({ "destroyed": destroyed })))
            }
            "browser.focusContent" => {
                if session_id.is_empty() {
                    return Some(Err("browser.focusContent requires sessionId".into()));
                }
                let (cdp_opt, status_opt) = {
                    let reg = match self.shared.registry.lock() {
                        Ok(g) => g,
                        Err(_) => return Some(Err("browser registry lock poisoned".into())),
                    };
                    match reg.sessions.get(session_id) {
                        Some(s) => (
                            s.current_cdp(),
                            s.state
                                .lock()
                                .ok()
                                .filter(|st| st.initialized)
                                .map(|st| st.to_status_json()),
                        ),
                        None => (None, None),
                    }
                };
                if let Some(cdp) = cdp_opt {
                    let _ = cdp
                        .send_command("Page.bringToFront", json!({}), 3_000)
                        .await;
                }
                let focused = status_opt.is_some();
                if let Some(st) = status_opt {
                    self.shared
                        .emit_status_changed(session_id, "focused", Some(st));
                }
                Some(Ok(json!({ "focused": focused })))
            }
            "browser.setPreviewMode" => {
                if session_id.is_empty() {
                    return Some(Err("browser.setPreviewMode requires sessionId".into()));
                }
                let mode = input
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("stopped");
                let run_id = input.get("runId").and_then(Value::as_str);
                Some(self.set_preview_mode(session_id, mode, run_id).await)
            }
            "browser.dismissPreview" => {
                if session_id.is_empty() {
                    return Some(Err("browser.dismissPreview requires sessionId".into()));
                }
                let run_id = input
                    .get("runId")
                    .and_then(Value::as_str)
                    .unwrap_or("preview");
                let _ = self
                    .set_preview_mode(session_id, "stopped", Some(run_id))
                    .await;
                Some(Ok(json!({ "dismissed": true })))
            }
            "browser.clearSandboxData" => {
                let sids: Vec<String> = self
                    .shared
                    .registry
                    .lock()
                    .ok()
                    .map(|reg| reg.sessions.keys().cloned().collect())
                    .unwrap_or_default();
                for sid in sids {
                    let _ = self.destroy_session(&sid).await;
                }
                self.kill_child_process();
                if self.profile_dir.exists() {
                    let _ = std::fs::remove_dir_all(&self.profile_dir);
                }
                Some(Ok(json!({ "cleared": true })))
            }
            "browser.import.scan" => Some(Ok(self.scan_import_sources())),
            "browser.import.preview" => {
                let profile_id = input.get("profileId").and_then(Value::as_str).unwrap_or("");
                Some(self.preview_import(profile_id))
            }
            "browser.import.apply" => {
                let token = input.get("token").and_then(Value::as_str).unwrap_or("");
                Some(self.apply_import(token).await)
            }
            _ => None,
        }
    }
}

fn build_type_before_probe_js(token: &str) -> String {
    let token_json = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(() => {{
  const TOKEN = {token_json};
  try {{
    if (globalThis.__dcTypeProbe && typeof globalThis.__dcTypeProbe.cleanup === 'function') {{
      globalThis.__dcTypeProbe.cleanup();
    }}
  }} catch (_) {{}}
  delete globalThis.__dcTypeProbe;

  const SENSITIVE_AUTOCOMPLETE = new Set([
    'current-password', 'new-password', 'one-time-code',
    'cc-number', 'cc-csc', 'cc-exp', 'cc-exp-month', 'cc-exp-year'
  ]);
  const NON_TEXT_INPUT_TYPES = new Set([
    'button', 'submit', 'reset', 'checkbox', 'radio',
    'file', 'image', 'hidden', 'range', 'color'
  ]);
  const BLOCK_TAGS = new Set([
    'DIV', 'P', 'LI', 'BLOCKQUOTE', 'PRE', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'TR'
  ]);

  function resolveDeepActive(doc) {{
    let curDoc = doc;
    let curWin = (doc && doc.defaultView) || window;
    let el = curDoc ? curDoc.activeElement : null;
    let depth = 0;
    while (el && depth < 16) {{
      depth += 1;
      if (el.shadowRoot && el.shadowRoot.activeElement) {{
        el = el.shadowRoot.activeElement;
        continue;
      }}
      const tag = (el.tagName || '').toUpperCase();
      if (tag === 'IFRAME' || tag === 'FRAME') {{
        try {{
          const innerDoc = el.contentDocument;
          if (!innerDoc) {{
            return {{ crossOriginFrame: true, el, doc: curDoc, win: curWin }};
          }}
          curDoc = innerDoc;
          curWin = el.contentWindow || curWin;
          el = innerDoc.activeElement;
          continue;
        }} catch (_) {{
          return {{ crossOriginFrame: true, el, doc: curDoc, win: curWin }};
        }}
      }}
      break;
    }}
    return {{ crossOriginFrame: false, el, doc: curDoc, win: curWin }};
  }}

  function findEditingHost(node) {{
    let cur = node;
    while (cur && cur.parentElement && cur.parentElement.isContentEditable) {{
      cur = cur.parentElement;
    }}
    return cur;
  }}

  function readContentEditableText(root) {{
    let out = '';
    function walk(node, isBlock) {{
      let hasInline = false;
      let prevBlock = false;
      const children = node.childNodes || [];
      for (let i = 0; i < children.length; i += 1) {{
        const child = children[i];
        if (child.nodeType === 3) {{
          const txt = child.nodeValue || '';
          if (txt.length > 0) {{
            if (prevBlock) {{ out += '\n'; prevBlock = false; }}
            out += txt;
            hasInline = true;
          }}
        }} else if (child.nodeType === 1) {{
          const cTag = (child.tagName || '').toUpperCase();
          if (cTag === 'BR') {{
            const isPlaceholder = isBlock && i === children.length - 1 && !hasInline && !prevBlock;
            if (!isPlaceholder) {{
              if (prevBlock) {{ out += '\n'; prevBlock = false; }}
              out += '\n';
              hasInline = true;
            }}
          }} else if (BLOCK_TAGS.has(cTag)) {{
            if (hasInline || prevBlock) out += '\n';
            walk(child, true);
            hasInline = false;
            prevBlock = true;
          }} else {{
            if (prevBlock) {{ out += '\n'; prevBlock = false; }}
            walk(child, false);
            hasInline = true;
          }}
        }}
      }}
    }}
    walk(root, true);
    return out;
  }}

  function readContentEditableSelection(root, win) {{
    try {{
      const sel = win && typeof win.getSelection === 'function' ? win.getSelection() : null;
      if (!sel || sel.rangeCount === 0) return {{ selStart: null, selEnd: null }};
      const range = sel.getRangeAt(0);
      if (!root.contains(range.startContainer) || !root.contains(range.endContainer)) {{
        return {{ selStart: null, selEnd: null }};
      }}
      const doc = root.ownerDocument || document;
      const preStart = doc.createRange();
      preStart.selectNodeContents(root);
      preStart.setEnd(range.startContainer, range.startOffset);
      const startLen = readContentEditableText(preStart.cloneContents()).length;
      const preEnd = doc.createRange();
      preEnd.selectNodeContents(root);
      preEnd.setEnd(range.endContainer, range.endOffset);
      const endLen = readContentEditableText(preEnd.cloneContents()).length;
      return {{ selStart: startLen, selEnd: Math.max(startLen, endLen) }};
    }} catch (_) {{
      return {{ selStart: null, selEnd: null }};
    }}
  }}

  function readSnapshot(el, kind, win) {{
    if (kind === 'contenteditable') {{
      const value = readContentEditableText(el);
      const sel = readContentEditableSelection(el, win);
      return {{ value, selStart: sel.selStart, selEnd: sel.selEnd, badInput: false }};
    }}
    const value = typeof el.value === 'string' ? el.value : '';
    let selStart = null;
    let selEnd = null;
    try {{
      if (typeof el.selectionStart === 'number' && typeof el.selectionEnd === 'number') {{
        selStart = el.selectionStart;
        selEnd = el.selectionEnd;
      }}
    }} catch (_) {{}}
    let badInput = false;
    try {{
      badInput = Boolean(el.validity && el.validity.badInput);
    }} catch (_) {{}}
    return {{ value, selStart, selEnd, badInput }};
  }}

  const resolved = resolveDeepActive(document);
  if (resolved.crossOriginFrame) {{
    return JSON.stringify({{
      editable: false,
      crossOriginFrame: true,
      tag: 'IFRAME',
      kind: '',
      inputType: '',
      disabled: false,
      readOnly: false,
      isSensitive: false,
      value: '',
      selStart: null,
      selEnd: null,
      maxLength: null,
      badInput: false
    }});
  }}

  let el = resolved.el;
  const targetWin = resolved.win || window;
  if (!el) {{
    return JSON.stringify({{
      editable: false,
      crossOriginFrame: false,
      tag: 'NONE',
      kind: '',
      inputType: '',
      disabled: false,
      readOnly: false,
      isSensitive: false,
      value: '',
      selStart: null,
      selEnd: null,
      maxLength: null,
      badInput: false
    }});
  }}

  let tag = (el.tagName || '').toUpperCase();
  let kind = '';
  let inputType = '';
  if (tag === 'INPUT') {{
    inputType = String(el.getAttribute ? (el.getAttribute('type') || el.type || 'text') : (el.type || 'text')).toLowerCase();
    if (NON_TEXT_INPUT_TYPES.has(inputType)) {{
      return JSON.stringify({{
        editable: false,
        crossOriginFrame: false,
        tag,
        kind: '',
        inputType,
        disabled: Boolean(el.disabled),
        readOnly: Boolean(el.readOnly),
        isSensitive: false,
        value: '',
        selStart: null,
        selEnd: null,
        maxLength: null,
        badInput: false
      }});
    }}
    kind = 'input';
  }} else if (tag === 'TEXTAREA') {{
    kind = 'textarea';
  }} else if (el.isContentEditable) {{
    el = findEditingHost(el);
    tag = (el.tagName || '').toUpperCase();
    kind = 'contenteditable';
  }} else {{
    return JSON.stringify({{
      editable: false,
      crossOriginFrame: false,
      tag,
      kind: '',
      inputType: '',
      disabled: false,
      readOnly: false,
      isSensitive: false,
      value: '',
      selStart: null,
      selEnd: null,
      maxLength: null,
      badInput: false
    }});
  }}

  const disabled = Boolean(el.disabled) || Boolean(el.getAttribute && el.getAttribute('aria-disabled') === 'true');
  const readOnly = Boolean(el.readOnly) || Boolean(el.getAttribute && el.getAttribute('aria-readonly') === 'true');
  const acTokens = String(el.getAttribute ? (el.getAttribute('autocomplete') || '') : '')
    .toLowerCase()
    .trim()
    .split(/\s+/)
    .filter(Boolean);
  const isSensitive =
    (tag === 'INPUT' && inputType === 'password') ||
    acTokens.some((tok) => SENSITIVE_AUTOCOMPLETE.has(tok));
  const maxLength = typeof el.maxLength === 'number' && el.maxLength >= 0 ? el.maxLength : null;
  const beforeSnap = readSnapshot(el, kind, targetWin);

  if (!disabled && !readOnly) {{
    const tracker = {{
      token: TOKEN,
      el,
      elRef: typeof WeakRef === 'function' ? new WeakRef(el) : null,
      kind,
      win: targetWin,
      resolveDeepActive,
      readSnapshot,
      inputFired: false,
      beforeInputPrevented: false,
      inputEvents: [],
      valueAtInputCapture: null,
      cleanup: () => {{}}
    }};

    const matchesTarget = (ev) => {{
      if (ev.target === el) return true;
      if (typeof ev.composedPath === 'function') {{
        const path = ev.composedPath();
        if (Array.isArray(path) && path.includes(el)) return true;
      }}
      if (kind === 'contenteditable' && ev.target && typeof el.contains === 'function') {{
        try {{ return el.contains(ev.target); }} catch (_) {{}}
      }}
      return false;
    }};

    const onBeforeInput = (ev) => {{
      if (matchesTarget(ev) && ev.defaultPrevented) {{
        tracker.beforeInputPrevented = true;
      }}
    }};
    const onInputCapture = (ev) => {{
      if (matchesTarget(ev)) {{
        tracker.valueAtInputCapture = readSnapshot(el, kind, targetWin).value;
      }}
    }};
    const onInput = (ev) => {{
      if (matchesTarget(ev)) {{
        tracker.inputFired = true;
        tracker.inputEvents.push({{
          inputType: typeof ev.inputType === 'string' ? ev.inputType : '',
          data: typeof ev.data === 'string' ? ev.data : null
        }});
      }}
    }};

    targetWin.addEventListener('input', onInputCapture, true);
    targetWin.addEventListener('beforeinput', onBeforeInput, false);
    el.addEventListener('beforeinput', onBeforeInput, false);
    el.addEventListener('input', onInput, false);

    tracker.cleanup = () => {{
      targetWin.removeEventListener('input', onInputCapture, true);
      targetWin.removeEventListener('beforeinput', onBeforeInput, false);
      el.removeEventListener('beforeinput', onBeforeInput, false);
      el.removeEventListener('input', onInput, false);
    }};

    globalThis.__dcTypeProbe = tracker;
  }}

  return JSON.stringify({{
    editable: true,
    crossOriginFrame: false,
    tag,
    kind,
    inputType,
    disabled,
    readOnly,
    isSensitive,
    value: beforeSnap.value,
    selStart: beforeSnap.selStart,
    selEnd: beforeSnap.selEnd,
    maxLength,
    badInput: beforeSnap.badInput
  }});
}})()"#
    )
}

fn build_type_after_probe_js(token: &str) -> String {
    let token_json = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(async () => {{
  const TOKEN = {token_json};
  await Promise.race([
    new Promise((resolve) => {{
      if (typeof requestAnimationFrame === 'function') {{
        requestAnimationFrame(() => resolve());
      }} else {{
        setTimeout(resolve, 16);
      }}
    }}),
    new Promise((resolve) => setTimeout(resolve, 50))
  ]);
  await new Promise((resolve) => setTimeout(resolve, 20));

  const tracker = globalThis.__dcTypeProbe;
  if (!tracker || tracker.token !== TOKEN) {{
    return JSON.stringify({{ tokenMatched: false }});
  }}
  try {{ tracker.cleanup(); }} catch (_) {{}}
  delete globalThis.__dcTypeProbe;

  const el = tracker.elRef && typeof tracker.elRef.deref === 'function'
    ? (tracker.elRef.deref() || tracker.el)
    : tracker.el;
  const connected = Boolean(el && el.isConnected);
  const activeRes = tracker.resolveDeepActive(document);
  let stillFocused = false;
  if (connected && !activeRes.crossOriginFrame && activeRes.el) {{
    const curEl = activeRes.el;
    if (curEl === el) {{
      stillFocused = true;
    }} else if (tracker.kind === 'contenteditable' && typeof el.contains === 'function') {{
      try {{ stillFocused = el.contains(curEl); }} catch (_) {{}}
    }}
  }}

  const snap = connected
    ? tracker.readSnapshot(el, tracker.kind, tracker.win)
    : {{ value: '', selStart: null, selEnd: null, badInput: false }};

  return JSON.stringify({{
    tokenMatched: true,
    connected,
    stillFocused,
    value: snap.value,
    selStart: snap.selStart,
    selEnd: snap.selEnd,
    badInput: snap.badInput,
    inputFired: Boolean(tracker.inputFired),
    beforeInputPrevented: Boolean(tracker.beforeInputPrevented),
    inputEvents: Array.isArray(tracker.inputEvents) ? tracker.inputEvents : [],
    valueAtInputCapture: typeof tracker.valueAtInputCapture === 'string' ? tracker.valueAtInputCapture : null
  }});
}})()"#
    )
}

fn parse_type_before_snapshot(eval_res: &Value) -> Result<TypeBeforeSnapshot, String> {
    let raw = eval_res
        .pointer("/result/value")
        .and_then(Value::as_str)
        .ok_or_else(|| "type pre-probe returned non-string result".to_string())?;
    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("invalid type pre-probe JSON: {e}"))?;
    Ok(TypeBeforeSnapshot {
        editable: val
            .get("editable")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        tag: val
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or("NONE")
            .to_string(),
        kind: val
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        input_type: val
            .get("inputType")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        disabled: val
            .get("disabled")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        read_only: val
            .get("readOnly")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_sensitive: val
            .get("isSensitive")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        cross_origin_frame: val
            .get("crossOriginFrame")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        value: val
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        sel_start: val
            .get("selStart")
            .and_then(Value::as_u64)
            .map(|n| n as usize),
        sel_end: val
            .get("selEnd")
            .and_then(Value::as_u64)
            .map(|n| n as usize),
        max_length: val.get("maxLength").and_then(Value::as_i64),
        bad_input: val
            .get("badInput")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn parse_type_after_snapshot(eval_res: &Value) -> Option<TypeAfterSnapshot> {
    let raw = eval_res.pointer("/result/value").and_then(Value::as_str)?;
    let val: Value = serde_json::from_str(raw).ok()?;
    let input_events = val
        .get("inputEvents")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|item| TypeInputEvent {
                    input_type: item
                        .get("inputType")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    data: item.get("data").and_then(Value::as_str).map(String::from),
                })
                .collect()
        })
        .unwrap_or_default();

    Some(TypeAfterSnapshot {
        token_matched: val
            .get("tokenMatched")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        connected: val
            .get("connected")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        still_focused: val
            .get("stillFocused")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        value: val
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        sel_start: val
            .get("selStart")
            .and_then(Value::as_u64)
            .map(|n| n as usize),
        sel_end: val
            .get("selEnd")
            .and_then(Value::as_u64)
            .map(|n| n as usize),
        bad_input: val
            .get("badInput")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        input_fired: val
            .get("inputFired")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        before_input_prevented: val
            .get("beforeInputPrevented")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        input_events,
        value_at_input_capture: val
            .get("valueAtInputCapture")
            .and_then(Value::as_str)
            .map(String::from),
    })
}

fn normalize_nav_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL cannot be empty".into());
    }
    let with_scheme = if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed == "about:blank"
    {
        trimmed.to_string()
    } else if !trimmed.contains("://") {
        format!("https://{trimmed}")
    } else {
        return Err(format!(
            "Unsupported URL scheme for external browser: {trimmed}"
        ));
    };
    if with_scheme != "about:blank" {
        let parsed =
            url::Url::parse(&with_scheme).map_err(|e| format!("Invalid URL `{trimmed}`: {e}"))?;
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(format!("Disallowed URL scheme: {}", parsed.scheme()));
        }
    }
    Ok(with_scheme)
}

#[cfg(target_os = "macos")]
fn read_chromium_profile_names(user_data_dir: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(raw) = std::fs::read_to_string(user_data_dir.join("Local State")) else {
        return out;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return out;
    };
    if let Some(map) = parsed
        .pointer("/profile/info_cache")
        .and_then(Value::as_object)
    {
        for (dir_name, val) in map {
            if let Some(name) = val.get("name").and_then(Value::as_str).map(str::trim)
                && !name.is_empty()
            {
                out.insert(dir_name.clone(), name.to_string());
            }
        }
    }
    out
}

// === B06: Real movement, boundary, and nested container scroll probe ===

#[derive(Debug, Clone)]
struct ScrollWindowMetrics {
    scroll_x: f64,
    scroll_y: f64,
    inner_width: f64,
    inner_height: f64,
    scroll_width: f64,
    scroll_height: f64,
    max_scroll_x: f64,
    max_scroll_y: f64,
    at_top: bool,
    at_bottom: bool,
    at_left: bool,
    at_right: bool,
}

#[derive(Debug, Clone)]
struct ScrollContainerMetrics {
    tag: String,
    id: Option<String>,
    scroll_left: f64,
    scroll_top: f64,
    client_width: f64,
    client_height: f64,
    scroll_width: f64,
    scroll_height: f64,
    max_scroll_left: f64,
    max_scroll_top: f64,
    at_top: bool,
    at_bottom: bool,
    at_left: bool,
    at_right: bool,
}

impl ScrollContainerMetrics {
    fn to_json(&self) -> Value {
        json!({
            "tag": self.tag,
            "id": self.id,
            "scrollLeft": round_scroll_metric(self.scroll_left),
            "scrollTop": round_scroll_metric(self.scroll_top),
            "clientWidth": round_scroll_metric(self.client_width),
            "clientHeight": round_scroll_metric(self.client_height),
            "scrollWidth": round_scroll_metric(self.scroll_width),
            "scrollHeight": round_scroll_metric(self.scroll_height),
            "maxScrollLeft": round_scroll_metric(self.max_scroll_left),
            "maxScrollTop": round_scroll_metric(self.max_scroll_top),
            "atTop": self.at_top,
            "atBottom": self.at_bottom,
            "atLeft": self.at_left,
            "atRight": self.at_right,
        })
    }
}

#[derive(Debug, Clone)]
struct ScrollTrackedContainer {
    can_scroll_x: bool,
    can_scroll_y: bool,
    connected: bool,
    before: ScrollContainerMetrics,
    after: Option<ScrollContainerMetrics>,
}

#[derive(Debug, Clone)]
struct ScrollAfterProbe {
    token_matched: bool,
    settled: bool,
    before_window: ScrollWindowMetrics,
    after_window: ScrollWindowMetrics,
    containers: Vec<ScrollTrackedContainer>,
}

fn round_scroll_metric(v: f64) -> Value {
    if !v.is_finite() || v.abs() <= 0.01 {
        return json!(0);
    }
    if (v - v.round()).abs() < 0.01 {
        json!(v.round() as i64)
    } else {
        json!((v * 100.0).round() / 100.0)
    }
}

fn build_scroll_before_probe_js(
    token: &str,
    requested_x: Option<f64>,
    requested_y: Option<f64>,
    horizontal_dx: f64,
) -> String {
    let token_json = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string());
    let req_x = requested_x
        .map(|v| format!("{v}"))
        .unwrap_or_else(|| "null".to_string());
    let req_y = requested_y
        .map(|v| format!("{v}"))
        .unwrap_or_else(|| "null".to_string());
    format!(
        r#"(() => {{
  const TOKEN = {token_json};
  const REQ_X = {req_x};
  const REQ_Y = {req_y};
  try {{ delete globalThis.__dcScrollProbe; }} catch (_) {{}}

  const se = document.scrollingElement || document.documentElement || document.body;
  const vw = window.innerWidth || (se ? se.clientWidth : 0) || 800;
  const vh = window.innerHeight || (se ? se.clientHeight : 0) || 600;
  const targetX = typeof REQ_X === 'number' && Number.isFinite(REQ_X)
    ? REQ_X
    : Math.max(1, Math.floor(vw / 2));
  const targetY = typeof REQ_Y === 'number' && Number.isFinite(REQ_Y)
    ? REQ_Y
    : Math.max(1, Math.floor(vh / 2));

  const outOfBounds =
    (typeof REQ_X === 'number' && (REQ_X < 0 || REQ_X > vw)) ||
    (typeof REQ_Y === 'number' && (REQ_Y < 0 || REQ_Y > vh));
  if (outOfBounds) {{
    return JSON.stringify({{
      outOfBounds: true,
      viewportWidth: vw,
      viewportHeight: vh,
      targetX,
      targetY,
      probeX: targetX,
      probeY: targetY,
      containerCount: 0
    }});
  }}
  const probeX = vw > 0 ? Math.max(0, Math.min(targetX, vw - 1)) : targetX;
  const probeY = vh > 0 ? Math.max(0, Math.min(targetY, vh - 1)) : targetY;

  function readWindowMetrics() {{
    const el = document.scrollingElement || document.documentElement || document.body;
    const scrollX = typeof window.scrollX === 'number' ? window.scrollX : (el ? el.scrollLeft : 0);
    const scrollY = typeof window.scrollY === 'number' ? window.scrollY : (el ? el.scrollTop : 0);
    const innerWidth = window.innerWidth || (el ? el.clientWidth : 0) || 0;
    const innerHeight = window.innerHeight || (el ? el.clientHeight : 0) || 0;
    const clientWidth = (el && el.clientWidth) ? el.clientWidth : innerWidth;
    const clientHeight = (el && el.clientHeight) ? el.clientHeight : innerHeight;
    const scrollWidth = (el && el.scrollWidth) ? el.scrollWidth : innerWidth;
    const scrollHeight = (el && el.scrollHeight) ? el.scrollHeight : innerHeight;
    const maxScrollX = Math.max(0, scrollWidth - clientWidth);
    const maxScrollY = Math.max(0, scrollHeight - clientHeight);
    return {{
      scrollX,
      scrollY,
      innerWidth,
      innerHeight,
      scrollWidth,
      scrollHeight,
      maxScrollX,
      maxScrollY,
      atTop: scrollY <= 0.5,
      atBottom: maxScrollY <= 0.5 || scrollY >= maxScrollY - 1,
      atLeft: scrollX <= 0.5,
      atRight: maxScrollX <= 0.5 || scrollX >= maxScrollX - 1
    }};
  }}

  function readContainerMetrics(el) {{
    const scrollLeft = el.scrollLeft || 0;
    const scrollTop = el.scrollTop || 0;
    const clientWidth = el.clientWidth || 0;
    const clientHeight = el.clientHeight || 0;
    const scrollWidth = el.scrollWidth || 0;
    const scrollHeight = el.scrollHeight || 0;
    const maxScrollLeft = Math.max(0, scrollWidth - clientWidth);
    const maxScrollTop = Math.max(0, scrollHeight - clientHeight);
    return {{
      tag: (el.tagName || '').toUpperCase(),
      id: typeof el.id === 'string' && el.id ? el.id : null,
      scrollLeft,
      scrollTop,
      clientWidth,
      clientHeight,
      scrollWidth,
      scrollHeight,
      maxScrollLeft,
      maxScrollTop,
      atTop: scrollTop <= 0.5,
      atBottom: maxScrollTop <= 0.5 || scrollTop >= maxScrollTop - 1,
      atLeft: scrollLeft <= 0.5,
      atRight: maxScrollLeft <= 0.5 || scrollLeft >= maxScrollLeft - 1
    }};
  }}

  function deepElementFromPoint(x, y) {{
    let el = document.elementFromPoint ? document.elementFromPoint(x, y) : null;
    let depth = 0;
    while (el && el.shadowRoot && typeof el.shadowRoot.elementFromPoint === 'function' && depth < 16) {{
      const inner = el.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === el) break;
      el = inner;
      depth += 1;
    }}
    return el;
  }}

  const containers = [];
  const seen = new Set();
  let cur = deepElementFromPoint(probeX, probeY);
  while (cur && containers.length < 16) {{
    if (cur !== se && !seen.has(cur) && cur.nodeType === 1) {{
      seen.add(cur);
      try {{
        const style = window.getComputedStyle(cur);
        const oy = style ? style.overflowY : '';
        const ox = style ? style.overflowX : '';
        const allowsY = oy === 'auto' || oy === 'scroll' || oy === 'overlay';
        const allowsX = ox === 'auto' || ox === 'scroll' || ox === 'overlay';
        const canScrollY = allowsY && (cur.scrollHeight - cur.clientHeight > 0);
        const canScrollX = allowsX && (cur.scrollWidth - cur.clientWidth > 0);
        if (canScrollY || canScrollX) {{
          containers.push({{
            el: cur,
            canScrollX,
            canScrollY,
            before: readContainerMetrics(cur)
          }});
        }}
      }} catch (_) {{}}
    }}
    if (cur.parentElement) {{
      cur = cur.parentElement;
    }} else if (typeof cur.getRootNode === 'function') {{
      const root = cur.getRootNode();
      cur = root && root.host ? root.host : null;
    }} else {{
      break;
    }}
  }}

  const beforeWindow = readWindowMetrics();
  const probe = globalThis.__dcScrollProbe = {{
    token: TOKEN,
    beforeWindow,
    containers,
    readWindowMetrics,
    readContainerMetrics
  }};

  // Chromium on Linux and Windows can deliver a wheel without applying the horizontal delta.
  // Observe one event on the main thread, including cancellation by page handlers.
  const dx = {horizontal_dx};
  if (dx && !containers.length && beforeWindow.maxScrollX > 0) {{
    const target = deepElementFromPoint(probeX, probeY);
    window.addEventListener('wheel', (e) => {{
      if (e.isTrusted && e.deltaX === dx && !e.deltaY && e.target === target) {{
        probe.horizontalWheel = e;
      }}
    }}, {{ capture: true, once: true, passive: false, signal: AbortSignal.timeout(5000) }});
  }}

  return JSON.stringify({{
    outOfBounds: false,
    viewportWidth: vw,
    viewportHeight: vh,
    targetX,
    targetY,
    probeX,
    probeY,
    containerCount: containers.length
  }});
}})()"#
    )
}

fn build_scroll_after_probe_js(token: &str) -> String {
    let token_json = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(async () => {{
  const TOKEN = {token_json};
  const probe = globalThis.__dcScrollProbe;
  if (!probe || probe.token !== TOKEN) {{
    return JSON.stringify({{ tokenMatched: false }});
  }}

  const nextStep = async (ms) => {{
    await new Promise((resolve) => setTimeout(resolve, ms));
    await Promise.race([
      new Promise((resolve) => {{
        if (typeof requestAnimationFrame === 'function') {{
          requestAnimationFrame(() => resolve());
        }} else {{
          setTimeout(resolve, 16);
        }}
      }}),
      new Promise((resolve) => setTimeout(resolve, 40))
    ]);
  }};

  const t0 = performance.now();
  await nextStep(45);

  let prevKey = null;
  let stableSamples = 0;
  let settled = false;
  let afterWindow = probe.readWindowMetrics();
  let containerSnaps = [];

  for (let i = 0; i < 8; i += 1) {{
    afterWindow = probe.readWindowMetrics();
    containerSnaps = probe.containers.map((entry) => {{
      const connected = Boolean(entry.el && entry.el.isConnected);
      const after = connected ? probe.readContainerMetrics(entry.el) : null;
      return {{
        canScrollX: Boolean(entry.canScrollX),
        canScrollY: Boolean(entry.canScrollY),
        connected,
        before: entry.before,
        after
      }};
    }});

    const keyParts = [
      Math.round(afterWindow.scrollX * 100),
      Math.round(afterWindow.scrollY * 100)
    ];
    let anyMoved =
      Math.abs(afterWindow.scrollX - probe.beforeWindow.scrollX) > 0.01 ||
      Math.abs(afterWindow.scrollY - probe.beforeWindow.scrollY) > 0.01;
    for (const c of containerSnaps) {{
      if (c.after) {{
        keyParts.push(Math.round(c.after.scrollLeft * 100), Math.round(c.after.scrollTop * 100));
        if (
          Math.abs(c.after.scrollLeft - c.before.scrollLeft) > 0.01 ||
          Math.abs(c.after.scrollTop - c.before.scrollTop) > 0.01
        ) {{
          anyMoved = true;
        }}
      }}
    }}
    const curKey = keyParts.join(',');
    if (curKey === prevKey) {{
      stableSamples += 1;
    }} else {{
      stableSamples = 0;
      prevKey = curKey;
    }}

    const elapsed = performance.now() - t0;
    if (stableSamples >= 1 && (anyMoved || elapsed >= 140)) {{
      settled = true;
      break;
    }}
    if (elapsed >= 400) {{
      break;
    }}
    await nextStep(45);
  }}

  const wheel = probe.horizontalWheel;
  if (wheel && settled && !wheel.defaultPrevented && wheel.target.isConnected &&
      globalThis.__dcScrollProbe === probe && !containerSnaps.length &&
      afterWindow.scrollX === probe.beforeWindow.scrollX &&
      afterWindow.scrollY === probe.beforeWindow.scrollY &&
      afterWindow.maxScrollX === probe.beforeWindow.maxScrollX) {{
    const root = document.scrollingElement;
    const style = root && getComputedStyle(root);
    if (style && style.direction === 'ltr' && !['hidden', 'clip'].includes(style.overflowX)) {{
      // Absolute offset, never a second wheel or an additive retry.
      const left = Math.min(afterWindow.maxScrollX, Math.max(0, afterWindow.scrollX + wheel.deltaX));
      if (left !== afterWindow.scrollX) {{
        window.scrollTo({{ left, behavior: 'instant' }});
        afterWindow = probe.readWindowMetrics();
      }}
    }}
  }}
  try {{ delete globalThis.__dcScrollProbe; }} catch (_) {{}}

  return JSON.stringify({{
    tokenMatched: true,
    settled,
    beforeWindow: probe.beforeWindow,
    afterWindow,
    containers: containerSnaps
  }});
}})()"#
    )
}

fn parse_scroll_window_metrics(v: &Value) -> Option<ScrollWindowMetrics> {
    Some(ScrollWindowMetrics {
        scroll_x: v.get("scrollX").and_then(Value::as_f64)?,
        scroll_y: v.get("scrollY").and_then(Value::as_f64)?,
        inner_width: v.get("innerWidth").and_then(Value::as_f64).unwrap_or(0.0),
        inner_height: v.get("innerHeight").and_then(Value::as_f64).unwrap_or(0.0),
        scroll_width: v.get("scrollWidth").and_then(Value::as_f64).unwrap_or(0.0),
        scroll_height: v.get("scrollHeight").and_then(Value::as_f64).unwrap_or(0.0),
        max_scroll_x: v.get("maxScrollX").and_then(Value::as_f64).unwrap_or(0.0),
        max_scroll_y: v.get("maxScrollY").and_then(Value::as_f64).unwrap_or(0.0),
        at_top: v.get("atTop").and_then(Value::as_bool).unwrap_or(false),
        at_bottom: v.get("atBottom").and_then(Value::as_bool).unwrap_or(false),
        at_left: v.get("atLeft").and_then(Value::as_bool).unwrap_or(false),
        at_right: v.get("atRight").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn parse_scroll_container_metrics(v: &Value) -> Option<ScrollContainerMetrics> {
    Some(ScrollContainerMetrics {
        tag: v
            .get("tag")
            .and_then(Value::as_str)
            .unwrap_or("DIV")
            .to_string(),
        id: v.get("id").and_then(Value::as_str).map(String::from),
        scroll_left: v.get("scrollLeft").and_then(Value::as_f64)?,
        scroll_top: v.get("scrollTop").and_then(Value::as_f64)?,
        client_width: v.get("clientWidth").and_then(Value::as_f64).unwrap_or(0.0),
        client_height: v.get("clientHeight").and_then(Value::as_f64).unwrap_or(0.0),
        scroll_width: v.get("scrollWidth").and_then(Value::as_f64).unwrap_or(0.0),
        scroll_height: v.get("scrollHeight").and_then(Value::as_f64).unwrap_or(0.0),
        max_scroll_left: v
            .get("maxScrollLeft")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        max_scroll_top: v.get("maxScrollTop").and_then(Value::as_f64).unwrap_or(0.0),
        at_top: v.get("atTop").and_then(Value::as_bool).unwrap_or(false),
        at_bottom: v.get("atBottom").and_then(Value::as_bool).unwrap_or(false),
        at_left: v.get("atLeft").and_then(Value::as_bool).unwrap_or(false),
        at_right: v.get("atRight").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn parse_scroll_after_probe(eval_res: &Value) -> Option<ScrollAfterProbe> {
    let raw = eval_res.pointer("/result/value").and_then(Value::as_str)?;
    let val: Value = serde_json::from_str(raw).ok()?;
    let token_matched = val
        .get("tokenMatched")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !token_matched {
        return None;
    }
    let before_window = parse_scroll_window_metrics(val.get("beforeWindow")?)?;
    let after_window = parse_scroll_window_metrics(val.get("afterWindow")?)?;
    let containers = val
        .get("containers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let before = parse_scroll_container_metrics(item.get("before")?)?;
                    let after = item.get("after").and_then(parse_scroll_container_metrics);
                    Some(ScrollTrackedContainer {
                        can_scroll_x: item
                            .get("canScrollX")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        can_scroll_y: item
                            .get("canScrollY")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        connected: item
                            .get("connected")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        before,
                        after,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Some(ScrollAfterProbe {
        token_matched,
        settled: val.get("settled").and_then(Value::as_bool).unwrap_or(false),
        before_window,
        after_window,
        containers,
    })
}

fn classify_scroll_outcome(
    dx: f64,
    dy: f64,
    target_x: f64,
    target_y: f64,
    probe: Option<&ScrollAfterProbe>,
) -> Value {
    let Some(probe) = probe.filter(|p| p.token_matched) else {
        return json!({
            "ok": true,
            "dispatched": true,
            "moved": false,
            "scrolled": false,
            "state": "unknown",
            "settled": false,
            "target": "unknown",
            "point": { "x": round_scroll_metric(target_x), "y": round_scroll_metric(target_y) },
            "deltaX": dx,
            "deltaY": dy,
            "deltaAppliedX": 0,
            "deltaAppliedY": 0,
            "atTop": Value::Null,
            "atBottom": Value::Null,
            "atLeft": Value::Null,
            "atRight": Value::Null,
            "position": Value::Null,
            "container": Value::Null,
        });
    };

    // 1. Check whether any hit scrollable container actually moved (innermost first).
    let moved_container = probe.containers.iter().find_map(|entry| {
        if !entry.connected {
            return None;
        }
        let after = entry.after.as_ref()?;
        let cdx = after.scroll_left - entry.before.scroll_left;
        let cdy = after.scroll_top - entry.before.scroll_top;
        if cdx.abs() > 0.01 || cdy.abs() > 0.01 {
            Some((after, cdx, cdy))
        } else {
            None
        }
    });

    let win_dx = probe.after_window.scroll_x - probe.before_window.scroll_x;
    let win_dy = probe.after_window.scroll_y - probe.before_window.scroll_y;
    let win_moved = win_dx.abs() > 0.01 || win_dy.abs() > 0.01;

    let (
        target,
        delta_applied_x,
        delta_applied_y,
        moved,
        at_top,
        at_bottom,
        at_left,
        at_right,
        container_json,
    ) = if let Some((c_after, cdx, cdy)) = moved_container {
        (
            "container",
            cdx,
            cdy,
            true,
            c_after.at_top,
            c_after.at_bottom,
            c_after.at_left,
            c_after.at_right,
            c_after.to_json(),
        )
    } else if win_moved {
        let innermost_json = probe
            .containers
            .iter()
            .find_map(|c| {
                if c.connected {
                    c.after.as_ref().map(ScrollContainerMetrics::to_json)
                } else {
                    None
                }
            })
            .unwrap_or(Value::Null);
        (
            "window",
            win_dx,
            win_dy,
            true,
            probe.after_window.at_top,
            probe.after_window.at_bottom,
            probe.after_window.at_left,
            probe.after_window.at_right,
            innermost_json,
        )
    } else {
        // Zero movement: report boundary state for the innermost hit container matching the
        // requested scroll axis if present, otherwise for the window/document scroller.
        let axis_container = probe.containers.iter().find_map(|entry| {
            if !entry.connected {
                return None;
            }
            let matches_axis =
                (dy.abs() > 0.0 && entry.can_scroll_y) || (dx.abs() > 0.0 && entry.can_scroll_x);
            if matches_axis {
                entry.after.as_ref()
            } else {
                None
            }
        });
        if let Some(c_after) = axis_container {
            (
                "container",
                0.0,
                0.0,
                false,
                c_after.at_top,
                c_after.at_bottom,
                c_after.at_left,
                c_after.at_right,
                c_after.to_json(),
            )
        } else {
            let innermost_json = probe
                .containers
                .iter()
                .find_map(|c| {
                    if c.connected {
                        c.after.as_ref().map(ScrollContainerMetrics::to_json)
                    } else {
                        None
                    }
                })
                .unwrap_or(Value::Null);
            (
                "window",
                0.0,
                0.0,
                false,
                probe.after_window.at_top,
                probe.after_window.at_bottom,
                probe.after_window.at_left,
                probe.after_window.at_right,
                innermost_json,
            )
        }
    };

    let win = &probe.after_window;
    let position = json!({
        "scrollX": round_scroll_metric(win.scroll_x),
        "scrollY": round_scroll_metric(win.scroll_y),
        "scrollWidth": round_scroll_metric(win.scroll_width),
        "scrollHeight": round_scroll_metric(win.scroll_height),
        "innerWidth": round_scroll_metric(win.inner_width),
        "innerHeight": round_scroll_metric(win.inner_height),
        "maxScrollX": round_scroll_metric(win.max_scroll_x),
        "maxScrollY": round_scroll_metric(win.max_scroll_y),
    });

    json!({
        "ok": true,
        "dispatched": true,
        "moved": moved,
        "scrolled": moved,
        "state": if moved { "moved" } else { "unchanged" },
        "settled": probe.settled,
        "target": target,
        "point": { "x": round_scroll_metric(target_x), "y": round_scroll_metric(target_y) },
        "deltaX": dx,
        "deltaY": dy,
        "deltaAppliedX": round_scroll_metric(delta_applied_x),
        "deltaAppliedY": round_scroll_metric(delta_applied_y),
        "atTop": at_top,
        "atBottom": at_bottom,
        "atLeft": at_left,
        "atRight": at_right,
        "scrollX": round_scroll_metric(win.scroll_x),
        "scrollY": round_scroll_metric(win.scroll_y),
        "innerWidth": round_scroll_metric(win.inner_width),
        "innerHeight": round_scroll_metric(win.inner_height),
        "scrollWidth": round_scroll_metric(win.scroll_width),
        "scrollHeight": round_scroll_metric(win.scroll_height),
        "maxScrollX": round_scroll_metric(win.max_scroll_x),
        "maxScrollY": round_scroll_metric(win.max_scroll_y),
        "position": position,
        "container": container_json,
    })
}

fn push_unique_reason(reasons: &mut Vec<String>, reason: &str) {
    if reasons.len() < 16 && !reasons.iter().any(|r| r == reason) {
        reasons.push(reason.to_string());
    }
}

async fn set_import_cookie(
    cdp: &CdpConnection,
    key: &(String, String, String),
    expected: Value,
) -> Result<(), &'static str> {
    match cdp
        .send_command("Network.setCookie", expected.clone(), 5_000)
        .await
    {
        Ok(reply) if reply["success"] == true => Ok(()),
        Ok(_) => Err("cookie_rejected_by_browser"),
        Err(err) => {
            let reason = sanitize_cookie_import_error(&err);
            if !matches!(reason, "cdp_timeout" | "cdp_connection_closed") {
                return Err(reason);
            }
            // The write can outlive its acknowledgement. Never replay it or log values.
            let url = format!("https://{}{}", key.0.trim_start_matches('.'), key.1);
            let readback = cdp
                .send_command("Network.getCookies", json!({ "urls": [url] }), 2_000)
                .await;
            if readback
                .as_ref()
                .is_ok_and(|reply| cookie_confirmed(reply, key, &expected))
            {
                Ok(())
            } else {
                Err("cookie_write_unconfirmed")
            }
        }
    }
}

fn cookie_confirmed(result: &Value, key: &(String, String, String), expected: &Value) -> bool {
    result["cookies"].as_array().is_some_and(|cookies| {
        cookies.iter().any(|cookie| {
            cookie.get("partitionKey").is_none()
                && cookie["domain"]
                    .as_str()
                    .is_some_and(|domain| domain.eq_ignore_ascii_case(&key.0))
                && cookie["path"] == key.1
                && cookie["name"] == key.2
                && cookie["value"] == expected["value"]
                && ["secure", "httpOnly"].iter().all(|field| {
                    cookie[*field].as_bool() == Some(expected[*field].as_bool().unwrap_or(false))
                })
                && match expected["expires"].as_f64() {
                    Some(expires) => {
                        cookie["session"] == false
                            && cookie["expires"]
                                .as_f64()
                                .is_some_and(|actual| actual.floor() == expires.floor())
                    }
                    None => {
                        cookie["session"] == true
                            && cookie["expires"]
                                .as_f64()
                                .is_some_and(|actual| actual <= 0.0)
                    }
                }
        })
    })
}

fn sanitize_cookie_import_error(err: &str) -> &'static str {
    let lower = err.to_ascii_lowercase();
    if lower.contains("timed out") {
        "cdp_timeout"
    } else if lower.contains("closed") || lower.contains("cancelled") {
        "cdp_connection_closed"
    } else if lower.contains("invalid") || lower.contains("param") || lower.contains("cookie") {
        "invalid_cookie_parameters"
    } else {
        "cdp_protocol_error"
    }
}

struct CookieSnapshotScan {
    cookies: Vec<Value>,
    skipped_empty: usize,
    skipped_expired: usize,
    skipped_partitioned: usize,
}

fn inspect_cookie_snapshot(db_path: &Path) -> Result<CookieSnapshotScan, String> {
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("failed opening cookie snapshot: {e}"))?;

    let mut has_top_frame = false;
    if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(cookies)")
        && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1))
    {
        for col in rows.flatten() {
            if col == "top_frame_site_key" {
                has_top_frame = true;
            }
        }
    }

    let sql = if has_top_frame {
        "SELECT host_key, COALESCE(top_frame_site_key, ''), name, COALESCE(value, ''), path, expires_utc, is_secure, is_httponly FROM cookies"
    } else {
        "SELECT host_key, '', name, COALESCE(value, ''), path, expires_utc, is_secure, is_httponly FROM cookies"
    };

    let mut stmt = conn
        .prepare(sql)
        .map_err(|e| format!("failed reading cookies table: {e}"))?;
    let now_secs = now_ms() / 1000;
    let mut cookies: Vec<Value> = Vec::new();
    let mut seen_idx: HashMap<(String, String, String), usize> = HashMap::new();
    let mut skipped_empty = 0usize;
    let mut skipped_expired = 0usize;
    let mut skipped_partitioned = 0usize;

    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, i64>(7)?,
            ))
        })
        .map_err(|e| format!("failed querying cookies: {e}"))?;

    for row in rows.flatten() {
        let (host_key, top_frame, name, value, path, expires_utc, is_secure, is_httponly) = row;
        if !top_frame.is_empty() {
            skipped_partitioned += 1;
            continue;
        }
        let mut unix_expires: Option<i64> = None;
        if expires_utc > 0 {
            let unix_secs = (expires_utc / 1_000_000) - CHROME_EPOCH_OFFSET_SECS;
            if unix_secs <= now_secs {
                skipped_expired += 1;
                continue;
            }
            unix_expires = Some(unix_secs);
        }
        if value.is_empty() || name.trim().is_empty() || host_key.trim().is_empty() {
            skipped_empty += 1;
            continue;
        }
        let norm_path = if path.is_empty() {
            "/".to_string()
        } else {
            path
        };
        let mut cookie = json!({
            "name": name,
            "value": value,
            "domain": host_key,
            "path": norm_path,
            "secure": is_secure != 0,
            "httpOnly": is_httponly != 0,
        });
        if let Some(exp) = unix_expires {
            cookie["expires"] = json!(exp as f64);
        }
        let key = (host_key.to_ascii_lowercase(), norm_path, name);
        if let Some(&idx) = seen_idx.get(&key) {
            cookies[idx] = cookie;
        } else {
            let idx = cookies.len();
            seen_idx.insert(key, idx);
            cookies.push(cookie);
        }
    }

    Ok(CookieSnapshotScan {
        cookies,
        skipped_empty,
        skipped_expired,
        skipped_partitioned,
    })
}

// Concurrent Chrome startups compete for CPU and CDP readiness on small CI runners.
// Serialize only live browser fixtures, keeping multi-session scenarios concurrent within a test.
#[cfg(test)]
pub(crate) static LIVE_CHROME_TEST: AsyncMutex<()> = AsyncMutex::const_new(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime_ctx::StandaloneHostBridge;
    use crate::sessions::CoreEventSink;

    fn make_text_before(value: &str, sel: Option<(usize, usize)>) -> TypeBeforeSnapshot {
        TypeBeforeSnapshot {
            editable: true,
            tag: "INPUT".into(),
            kind: "input".into(),
            input_type: "text".into(),
            disabled: false,
            read_only: false,
            is_sensitive: false,
            cross_origin_frame: false,
            value: value.into(),
            sel_start: sel.map(|s| s.0),
            sel_end: sel.map(|s| s.1),
            max_length: None,
            bad_input: false,
        }
    }

    fn make_after(
        value: &str,
        input_fired: bool,
        before_input_prevented: bool,
        value_at_capture: Option<&str>,
    ) -> TypeAfterSnapshot {
        TypeAfterSnapshot {
            token_matched: true,
            connected: true,
            still_focused: true,
            value: value.into(),
            sel_start: None,
            sel_end: None,
            bad_input: false,
            input_fired,
            before_input_prevented,
            input_events: if input_fired {
                vec![TypeInputEvent {
                    input_type: "insertText".into(),
                    data: Some(value.into()),
                }]
            } else {
                vec![]
            },
            value_at_input_capture: value_at_capture.map(String::from),
        }
    }

    // === B01 Unit Tests ===

    #[test]
    fn b01_classify_plain_maxlength_beforeinput_number_and_rewritten() {
        // 1. Plain text input: "hello" -> written (5)
        let before = make_text_before("", Some((0, 0)));
        let after = make_after("hello", true, false, Some("hello"));
        let res = classify_type_outcome("hello", &before, Some(&after));
        assert!(res.ok);
        assert_eq!(res.status, "written");
        assert_eq!(res.typed, 5);
        assert_eq!(res.expected.as_deref(), Some("hello"));
        assert_eq!(res.actual.as_deref(), Some("hello"));

        // 2. maxlength=2 truncating "12345" -> "12": partial (2)
        let mut before_max = make_text_before("", Some((0, 0)));
        before_max.max_length = Some(2);
        let after_max = make_after("12", true, false, Some("12"));
        let res_max = classify_type_outcome("12345", &before_max, Some(&after_max));
        assert!(!res_max.ok);
        assert_eq!(res_max.status, "partial");
        assert_eq!(res_max.typed, 2);
        assert_eq!(res_max.actual.as_deref(), Some("12"));

        // 3. beforeinput.preventDefault(): "STOP" -> "" : not_written (0)
        let after_prev = make_after("", false, true, None);
        let res_prev = classify_type_outcome("STOP", &before, Some(&after_prev));
        assert!(!res_prev.ok);
        assert_eq!(res_prev.status, "not_written");
        assert_eq!(res_prev.typed, 0);
        assert_eq!(res_prev.actual.as_deref(), Some(""));
        assert_eq!(res_prev.reason.as_deref(), Some("beforeinput_prevented"));

        // 4. <input type="number"> rejecting "hello": not_written (0)
        let mut before_num = make_text_before("", None);
        before_num.input_type = "number".into();
        let after_num = make_after("", false, false, None);
        let res_num = classify_type_outcome("hello", &before_num, Some(&after_num));
        assert!(!res_num.ok);
        assert_eq!(res_num.status, "not_written");
        assert_eq!(res_num.typed, 0);

        // 4b. <input type="number"> with badInput (e.g. "-"): not_written (0)
        let mut after_bad = make_after("", true, false, Some(""));
        after_bad.bad_input = true;
        let res_bad = classify_type_outcome("-", &before_num, Some(&after_bad));
        assert!(!res_bad.ok);
        assert_eq!(res_bad.status, "not_written");
        assert_eq!(res_bad.typed, 0);

        // 5. input event rewriting "11" -> "changed": rewritten (0)
        let after_rw = make_after("changed", true, false, Some("11"));
        let res_rw = classify_type_outcome("11", &before, Some(&after_rw));
        assert!(!res_rw.ok);
        assert_eq!(res_rw.status, "rewritten");
        assert_eq!(res_rw.typed, 0);
        assert!(res_rw.page_modified);
        assert_eq!(res_rw.actual.as_deref(), Some("changed"));

        // 5b. W17: number input clamping "250" -> "100" when typing "10" must be rewritten, NOT written!
        let mut before_clamp = make_text_before("250", None);
        before_clamp.input_type = "number".into();
        let after_clamp = make_after("100", true, false, Some("100"));
        let res_clamp = classify_type_outcome("10", &before_clamp, Some(&after_clamp));
        assert!(!res_clamp.ok);
        assert_eq!(res_clamp.status, "rewritten");
        assert_eq!(res_clamp.typed, 0);
    }

    #[test]
    fn b01_classify_selection_same_value_cjk_emoji_and_contenteditable() {
        // 6. Selection replacement: "A-old-Z" [2..5] + "123" -> "A-123-Z"
        let before_sel = make_text_before("A-old-Z", Some((2, 5)));
        let after_sel = make_after("A-123-Z", true, false, Some("A-123-Z"));
        let res_sel = classify_type_outcome("123", &before_sel, Some(&after_sel));
        assert!(res_sel.ok);
        assert_eq!(res_sel.status, "written");
        assert_eq!(res_sel.typed, 3);

        // 6b. W19: destructive selection filter ("A-old-Z" [2..5] + "123" -> "A--Z") is rewritten, not not_written
        let after_filt = make_after("A--Z", true, false, Some("A-123-Z"));
        let res_filt = classify_type_outcome("123", &before_sel, Some(&after_filt));
        assert!(!res_filt.ok);
        assert_eq!(res_filt.status, "rewritten");
        assert!(res_filt.value_changed);
        assert!(res_filt.page_modified);

        // 7. Same-value replacement: "abc" [0..3] + "abc" -> "abc" with inputFired=true
        let before_same = make_text_before("abc", Some((0, 3)));
        let after_same = make_after("abc", true, false, Some("abc"));
        let res_same = classify_type_outcome("abc", &before_same, Some(&after_same));
        assert!(res_same.ok);
        assert_eq!(res_same.status, "written");
        assert_eq!(res_same.typed, 3);

        // 7b. W08: Same-value maxlength truncation ("abc" [0..3] + "abcde" -> "abc", data="abc")
        let mut after_same_trunc = make_after("abc", true, false, Some("abc"));
        after_same_trunc.input_events = vec![TypeInputEvent {
            input_type: "insertText".into(),
            data: Some("abc".into()),
        }];
        let res_same_trunc = classify_type_outcome("abcde", &before_same, Some(&after_same_trunc));
        assert!(!res_same_trunc.ok);
        assert_eq!(res_same_trunc.status, "partial");
        assert_eq!(res_same_trunc.typed, 3);

        // 8. CJK insertion
        let before_cjk = make_text_before("前缀", Some((2, 2)));
        let after_cjk = make_after("前缀你好世界", true, false, Some("前缀你好世界"));
        let res_cjk = classify_type_outcome("你好世界", &before_cjk, Some(&after_cjk));
        assert!(res_cjk.ok);
        assert_eq!(res_cjk.status, "written");
        assert_eq!(res_cjk.typed, 4);

        // 9. Emoji UTF-16 selection replacement: "a😀b" has UTF-16 offsets [1..3] for '😀'
        let before_emoji = make_text_before("a😀b", Some((1, 3)));
        let after_emoji = make_after("a🚀b", true, false, Some("a🚀b"));
        let res_emoji = classify_type_outcome("🚀", &before_emoji, Some(&after_emoji));
        assert!(res_emoji.ok);
        assert_eq!(res_emoji.status, "written");
        assert_eq!(res_emoji.typed, 1);
        assert_eq!(res_emoji.actual.as_deref(), Some("a🚀b"));

        // 10. Rich-text contenteditable NBSP space conversion
        let mut before_ce = make_text_before("", Some((0, 0)));
        before_ce.tag = "DIV".into();
        before_ce.kind = "contenteditable".into();
        let after_ce = make_after("a\u{00A0}b", true, false, Some("a\u{00A0}b"));
        let res_ce = classify_type_outcome("a b", &before_ce, Some(&after_ce));
        assert!(res_ce.ok);
        assert_eq!(res_ce.status, "written");
        assert_eq!(res_ce.typed, 3);
        assert!(res_ce.whitespace_normalized);
    }

    #[test]
    fn b01_classify_readonly_disabled_unverifiable_and_password_redacted() {
        // 11. Disabled & ReadOnly rejected immediately
        let mut before_dis = make_text_before("orig", Some((0, 0)));
        before_dis.disabled = true;
        let res_dis = classify_type_outcome("abc", &before_dis, None);
        assert!(!res_dis.ok);
        assert_eq!(res_dis.status, "not_written");
        assert_eq!(res_dis.typed, 0);
        assert_eq!(res_dis.reason.as_deref(), Some("disabled"));

        let mut before_ro = make_text_before("orig", Some((0, 0)));
        before_ro.read_only = true;
        let res_ro = classify_type_outcome("abc", &before_ro, None);
        assert!(!res_ro.ok);
        assert_eq!(res_ro.status, "not_written");
        assert_eq!(res_ro.typed, 0);
        assert_eq!(res_ro.reason.as_deref(), Some("readonly"));

        // 12. Focus moved away / detached / navigated / cross-origin iframe -> unverifiable
        let before = make_text_before("", Some((0, 0)));
        let mut after_blur = make_after("abc", true, false, Some("abc"));
        after_blur.still_focused = false;
        let res_blur = classify_type_outcome("abc", &before, Some(&after_blur));
        assert!(!res_blur.ok);
        assert_eq!(res_blur.status, "unverifiable");
        assert_eq!(res_blur.reason.as_deref(), Some("focus_moved"));

        let mut after_det = make_after("", false, false, None);
        after_det.connected = false;
        let res_det = classify_type_outcome("abc", &before, Some(&after_det));
        assert!(!res_det.ok);
        assert_eq!(res_det.status, "unverifiable");
        assert_eq!(res_det.reason.as_deref(), Some("target_detached"));

        let res_nav = classify_type_outcome("abc", &before, None);
        assert!(!res_nav.ok);
        assert_eq!(res_nav.status, "unverifiable");

        let mut before_xorigin = make_text_before("", None);
        before_xorigin.cross_origin_frame = true;
        before_xorigin.tag = "IFRAME".into();
        let res_xorigin = classify_type_outcome("abc", &before_xorigin, None);
        assert!(!res_xorigin.ok);
        assert_eq!(res_xorigin.status, "unverifiable");
        assert_eq!(res_xorigin.reason.as_deref(), Some("cross_origin_iframe"));

        // 13. Password / sensitive redaction: NEVER echo plaintext in any status!
        let mut before_pw = make_text_before("", Some((0, 0)));
        before_pw.input_type = "password".into();
        before_pw.is_sensitive = true;

        for (after_val, expected_status) in [
            ("SuperSecret!42", "written"),
            ("Super", "partial"),
            ("mutated-secret", "rewritten"),
            ("", "not_written"),
        ] {
            let after_pw = make_after(
                after_val,
                !after_val.is_empty(),
                after_val.is_empty(),
                Some("SuperSecret!42"),
            );
            let res_pw = classify_type_outcome("SuperSecret!42", &before_pw, Some(&after_pw));
            assert_eq!(res_pw.status, expected_status);
            assert!(res_pw.sensitive);
            assert_eq!(res_pw.expected.as_deref(), Some(REDACTED_VALUE));
            assert_eq!(res_pw.actual.as_deref(), Some(REDACTED_VALUE));
            let serialized = res_pw.to_json().to_string();
            assert!(!serialized.contains("SuperSecret"));
            assert!(!serialized.contains("mutated-secret"));
            assert!(serialized.contains(REDACTED_VALUE));
        }
    }

    // === B02 & B03 Unit Tests ===

    #[test]
    fn b02_b03_target_ownership_popups_nested_destroy_orphan_and_manual_close() {
        let mut graph = TargetOwnershipGraph::default();
        graph.register_initial_target("sess-A", "t-A-root");
        graph.register_initial_target("sess-B", "t-B-root");

        // Pre-existing user tab (no opener, no fallback) must be ignored
        assert_eq!(
            graph.on_target_created("t-user-preexisting", None, None),
            TargetCreatedAction::Ignore
        );

        // Popup opened by sess-A switches sess-A to child and preserves root on stack
        assert_eq!(
            graph.on_target_created("t-A-child1", Some("t-A-root"), None),
            TargetCreatedAction::SwitchToPopup {
                session_id: "sess-A".into(),
                new_target_id: "t-A-child1".into(),
                popup_seq: 1,
            }
        );
        assert_eq!(
            graph.active_target_of("sess-A").as_deref(),
            Some("t-A-child1")
        );
        assert_eq!(
            graph.active_target_of("sess-B").as_deref(),
            Some("t-B-root")
        );

        // Nested popup opened by child1 (grandchild) inherits sess-A ownership
        assert_eq!(
            graph.on_target_created("t-A-grandchild", Some("t-A-child1"), None),
            TargetCreatedAction::SwitchToPopup {
                session_id: "sess-A".into(),
                new_target_id: "t-A-grandchild".into(),
                popup_seq: 2,
            }
        );
        assert_eq!(
            graph.owned_targets_of("sess-A"),
            HashSet::from([
                "t-A-root".to_string(),
                "t-A-child1".to_string(),
                "t-A-grandchild".to_string(),
            ])
        );

        // Manual close of grandchild falls back cleanly to child1
        assert_eq!(
            graph.on_target_destroyed("t-A-grandchild"),
            TargetDestroyedAction::FallbackToParent {
                session_id: "sess-A".into(),
                target_id: "t-A-child1".into(),
            }
        );
        assert_eq!(
            graph.active_target_of("sess-A").as_deref(),
            Some("t-A-child1")
        );

        // Open another nested popup, then manually close root (background parent) -> child2 stays active!
        assert_eq!(
            graph.on_target_created("t-A-child2", Some("t-A-child1"), None),
            TargetCreatedAction::SwitchToPopup {
                session_id: "sess-A".into(),
                new_target_id: "t-A-child2".into(),
                popup_seq: 3,
            }
        );
        assert_eq!(
            graph.on_target_destroyed("t-A-root"),
            TargetDestroyedAction::BackgroundTargetRemoved {
                session_id: "sess-A".into(),
            }
        );
        assert_eq!(
            graph.active_target_of("sess-A").as_deref(),
            Some("t-A-child2")
        );

        // Destroy sess-A returns ALL remaining owned targets (child2 + child1) and preserves sess-B!
        let closed = graph.begin_destroy("sess-A");
        assert_eq!(
            closed,
            vec!["t-A-child2".to_string(), "t-A-child1".to_string()]
        );
        assert!(graph.active_target_of("sess-A").is_none());
        assert_eq!(
            graph.active_target_of("sess-B").as_deref(),
            Some("t-B-root")
        );

        // Repeated destroy is idempotent
        assert!(graph.begin_destroy("sess-A").is_empty());

        // Late orphan popup spawned by destroyed child2 must be immediately closed, NEVER reviving sess-A!
        assert_eq!(
            graph.on_target_created("t-A-late-orphan", Some("t-A-child2"), None),
            TargetCreatedAction::CloseOrphan("t-A-late-orphan".into())
        );
        assert!(graph.active_target_of("sess-A").is_none());
        // Even a nested popup spawned by that orphan is closed!
        assert_eq!(
            graph.on_target_created("t-A-late-orphan-child", Some("t-A-late-orphan"), None),
            TargetCreatedAction::CloseOrphan("t-A-late-orphan-child".into())
        );

        // Session B remains completely functional (including noopener fallback & manual close)
        assert_eq!(
            graph.on_target_created("t-B-noopener", None, Some("sess-B")),
            TargetCreatedAction::SwitchToPopup {
                session_id: "sess-B".into(),
                new_target_id: "t-B-noopener".into(),
                popup_seq: 1,
            }
        );
        assert_eq!(
            graph.on_target_destroyed("t-B-noopener"),
            TargetDestroyedAction::FallbackToParent {
                session_id: "sess-B".into(),
                target_id: "t-B-root".into(),
            }
        );
        assert_eq!(
            graph.on_target_destroyed("t-B-root"),
            TargetDestroyedAction::SessionLostAllTargets {
                session_id: "sess-B".into(),
            }
        );
    }

    // === B04 Unit Tests ===

    #[test]
    fn b04_navigation_generation_reload_goback_stale_guard_and_pushstate() {
        let mut snap = SessionSnapshot::uninitialized();
        snap.page_id = "page-1".into();
        snap.target_id = "t-1".into();
        snap.initialized = true;
        snap.url = "http://127.0.0.1/slow".into();
        snap.title = Some("/slow".into());
        snap.page_status = "ready".into();

        // 1. Reload increments generation, marks loading=true, clears stale title
        let reload_gen = snap.begin_navigation(NavCommandKind::Reload, None);
        assert_eq!(reload_gen, 1);
        assert!(snap.loading);
        assert_eq!(snap.page_status, "loading");
        assert_eq!(snap.title, None);

        // Stale frameStoppedLoading BEFORE frameNavigated commit is ignored!
        assert_eq!(
            snap.on_load_or_stop("t-1", Some("f-main"), true),
            NavEventEffect::Ignored
        );
        assert!(snap.loading);

        // Main frame commits -> still loading=true while slow script runs
        assert_eq!(
            snap.on_frame_navigated(
                "t-1",
                Some("f-main"),
                false,
                "http://127.0.0.1/slow",
                None,
                None
            ),
            NavEventEffect::StateUpdated {
                should_refresh_history_flags: true,
            }
        );
        assert!(snap.loading);

        // Subframe load stop is ignored
        assert_eq!(
            snap.on_load_or_stop("t-1", Some("f-iframe"), true),
            NavEventEffect::Ignored
        );
        assert!(snap.loading);

        // DOMContentLoaded keeps loading=true (slow image/resources may still be loading)
        assert_eq!(
            snap.on_dom_content_event_fired("t-1"),
            NavEventEffect::Ignored
        );
        assert!(snap.loading);

        // Actual loadEventFired finishes generation 1 and triggers reload completed + final metadata refresh
        assert_eq!(
            snap.on_load_or_stop("t-1", None, false),
            NavEventEffect::LoadCompleted {
                generation: 1,
                settle_waiter: true,
                complete_reload_activity: true,
            }
        );
        assert!(!snap.loading);

        // Duplicate frameStoppedLoading right after loadEventFired is deduplicated
        assert_eq!(
            snap.on_load_or_stop("t-1", Some("f-main"), true),
            NavEventEffect::Ignored
        );

        // Applying refreshed metadata for generation 1 sets final title "DONE"
        assert!(snap.apply_refreshed_metadata(
            "t-1",
            1,
            RefreshedMetadata {
                url: Some("http://127.0.0.1/slow".into()),
                title: Some("DONE".into()),
                ready_state: Some("complete".into()),
                can_go_back: Some(false),
                can_go_forward: Some(false),
                viewport: Some((1280, 800)),
                mark_ready_if_complete: true,
            },
        ));
        assert_eq!(snap.title.as_deref(), Some("DONE"));
        assert!(!snap.loading);

        // 2. Navigate to /other (gen 2), then goBack to /slow (gen 3), then switch to /fast (gen 4):
        //    stale metadata from gen 3 MUST NOT overwrite /fast!
        let _gen2 = snap.begin_navigation(NavCommandKind::Navigate, Some("http://127.0.0.1/other"));
        let gen3 = snap.begin_navigation(NavCommandKind::History, Some("http://127.0.0.1/slow"));
        assert_eq!(gen3, 3);
        assert!(snap.loading);

        let gen4 = snap.begin_navigation(NavCommandKind::Navigate, Some("http://127.0.0.1/fast"));
        assert_eq!(gen4, 4);
        snap.on_frame_navigated(
            "t-1",
            Some("f-main"),
            false,
            "http://127.0.0.1/fast",
            None,
            None,
        );
        assert_eq!(
            snap.on_load_or_stop("t-1", None, false),
            NavEventEffect::LoadCompleted {
                generation: 4,
                settle_waiter: true,
                complete_reload_activity: false,
            }
        );
        assert!(snap.apply_refreshed_metadata(
            "t-1",
            4,
            RefreshedMetadata {
                url: Some("http://127.0.0.1/fast".into()),
                title: Some("FAST".into()),
                ready_state: Some("complete".into()),
                ..Default::default()
            },
        ));

        // Late/stale completion metadata from gen3 ("/slow") MUST be rejected!
        assert!(!snap.apply_refreshed_metadata(
            "t-1",
            gen3,
            RefreshedMetadata {
                url: Some("http://127.0.0.1/slow".into()),
                title: Some("STALE_DONE".into()),
                ready_state: Some("complete".into()),
                ..Default::default()
            },
        ));
        assert_eq!(snap.url, "http://127.0.0.1/fast");
        assert_eq!(snap.title.as_deref(), Some("FAST"));

        // 3. Same-document SPA pushState updates immediately
        let spa_eff =
            snap.on_navigated_within_document("t-1", Some("f-main"), "http://127.0.0.1/fast#step2");
        assert!(matches!(
            spa_eff,
            NavEventEffect::LoadCompleted {
                settle_waiter: true,
                complete_reload_activity: false,
                ..
            }
        ));
        assert_eq!(snap.url, "http://127.0.0.1/fast#step2");
        assert!(!snap.loading);

        // 4. Target switch invalidates events from old target
        let gen_t2 = snap.on_target_switched("t-2", Some("http://127.0.0.1/popup"));
        assert_eq!(
            snap.on_load_or_stop("t-1", None, false),
            NavEventEffect::Ignored
        );
        assert!(!snap.apply_refreshed_metadata(
            "t-1",
            gen_t2,
            RefreshedMetadata {
                title: Some("OLD_TAB".into()),
                ..Default::default()
            },
        ));
    }

    // === Live Real-Chrome Integration Tests (B01, B02, B03, B04) ===

    type CapturedBrowserEvents = Arc<Mutex<Vec<(String, Value)>>>;

    fn make_test_browser(tmp: &Path) -> (BrowserService, CapturedBrowserEvents) {
        let events: CapturedBrowserEvents = Arc::new(Mutex::new(Vec::new()));
        let events_c = Arc::clone(&events);
        let sink: CoreEventSink = Arc::new(move |name, payload| {
            if let Ok(mut g) = events_c.lock() {
                g.push((name, payload));
            }
        });
        let ctx = Arc::new(CoreRuntimeContext::new(
            tmp.to_path_buf(),
            tmp.to_path_buf(),
            tmp.to_path_buf(),
            "test".into(),
            None,
            sink,
            Arc::new(StandaloneHostBridge),
        ));
        (BrowserService::new(ctx), events)
    }

    #[tokio::test]
    async fn live_chrome_b01_type_verification_all_controls() {
        let _chrome = LIVE_CHROME_TEST.lock().await;
        if BrowserService::detect_chromium_binary().is_none() {
            return;
        }
        use axum::routing::get;

        let html = r#"<!doctype html>
<html>
<head><meta charset="utf-8"><title>B01 Test</title></head>
<body>
  <input id="plain" type="text" />
  <input id="max2" type="text" maxlength="2" />
  <input id="prevented" type="text" onbeforeinput="event.preventDefault()" />
  <input id="num" type="number" />
  <input id="rewrite" type="text" oninput="this.value='changed'" />
  <input id="delayed" type="text" oninput="setTimeout(() => { this.value='delayed-val'; }, 0)" />
  <input id="sel" type="text" value="A-old-Z" />
  <input id="same" type="text" value="abc" />
  <input id="emoji" type="text" value="a😀b" />
  <input id="ro" type="text" value="keep" readonly />
  <input id="pw" type="password" />
  <div id="ce" contenteditable="true" style="width:200px;height:40px"></div>
</body>
</html>"#;

        let app = axum::Router::new().route(
            "/",
            get(move || async move {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    html,
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let url = format!("http://127.0.0.1:{port}/");

        let tmp = tempfile::tempdir().unwrap();
        let (browser, _) = make_test_browser(tmp.path());
        let sid = "b01-live";
        browser
            .evaluate_or_action(
                "yo_browser_navigate",
                &json!({ "sessionId": sid, "url": url }),
            )
            .await
            .unwrap();

        let focus_and_type = |focus_js: &'static str, text: &'static str| {
            let b = &browser;
            async move {
                b.evaluate_or_action(
                    "yo_browser_evaluate",
                    &json!({ "sessionId": sid, "expression": focus_js }),
                )
                .await
                .unwrap();
                b.evaluate_or_action(
                    "yo_browser_type",
                    &json!({ "sessionId": sid, "text": text }),
                )
                .await
                .unwrap()
            }
        };

        // 1. Plain
        let r1 = focus_and_type("document.getElementById('plain').focus()", "hello").await;
        assert_eq!(r1["ok"], true);
        assert_eq!(r1["status"], "written");
        assert_eq!(r1["typed"], 5);
        assert_eq!(r1["actual"], "hello");

        // 2. maxlength=2
        let r2 = focus_and_type("document.getElementById('max2').focus()", "12345").await;
        assert_eq!(r2["ok"], false);
        assert_eq!(r2["status"], "partial");
        assert_eq!(r2["typed"], 2);
        assert_eq!(r2["actual"], "12");

        // 3. beforeinput preventDefault
        let r3 = focus_and_type("document.getElementById('prevented').focus()", "STOP").await;
        assert_eq!(r3["ok"], false);
        assert_eq!(r3["status"], "not_written");
        assert_eq!(r3["typed"], 0);
        assert_eq!(r3["actual"], "");

        // 4. number input rejecting "hello"
        let r4 = focus_and_type("document.getElementById('num').focus()", "hello").await;
        assert_eq!(r4["ok"], false);
        assert_eq!(r4["status"], "not_written");
        assert_eq!(r4["typed"], 0);

        // 5. input event rewriting "11" -> "changed"
        let r5 = focus_and_type("document.getElementById('rewrite').focus()", "11").await;
        assert_eq!(r5["ok"], false);
        assert_eq!(r5["status"], "rewritten");
        assert_eq!(r5["typed"], 0);
        assert_eq!(r5["actual"], "changed");

        // 6. delayed setTimeout rewrite
        let r6 = focus_and_type("document.getElementById('delayed').focus()", "init").await;
        assert_eq!(r6["ok"], false);
        assert_eq!(r6["status"], "rewritten");
        assert_eq!(r6["actual"], "delayed-val");

        // 7. selection replacement
        let r7 = focus_and_type(
            "(() => { const e = document.getElementById('sel'); e.focus(); e.setSelectionRange(2, 5); })()",
            "123",
        )
        .await;
        assert_eq!(r7["ok"], true);
        assert_eq!(r7["status"], "written");
        assert_eq!(r7["typed"], 3);
        assert_eq!(r7["actual"], "A-123-Z");

        // 8. same-value replacement
        let r8 = focus_and_type(
            "(() => { const e = document.getElementById('same'); e.focus(); e.select(); })()",
            "abc",
        )
        .await;
        assert_eq!(r8["ok"], true);
        assert_eq!(r8["status"], "written");
        assert_eq!(r8["typed"], 3);

        // 9. Emoji UTF-16 selection replacement
        let r9 = focus_and_type(
            "(() => { const e = document.getElementById('emoji'); e.focus(); e.setSelectionRange(1, 3); })()",
            "你好🚀",
        )
        .await;
        assert_eq!(r9["ok"], true);
        assert_eq!(r9["status"], "written");
        assert_eq!(r9["typed"], 3);
        assert_eq!(r9["actual"], "a你好🚀b");

        // 10. readonly rejected without writing
        let r10 = focus_and_type("document.getElementById('ro').focus()", "nope").await;
        assert_eq!(r10["ok"], false);
        assert_eq!(r10["status"], "not_written");
        assert_eq!(r10["reason"], "readonly");
        assert_eq!(r10["actual"], "keep");

        // 11. password redacted
        let r11 = focus_and_type("document.getElementById('pw').focus()", "TopSecret99!").await;
        assert_eq!(r11["ok"], true);
        assert_eq!(r11["status"], "written");
        assert_eq!(r11["typed"], 12);
        assert_eq!(r11["sensitive"], true);
        assert_eq!(r11["expected"], REDACTED_VALUE);
        assert_eq!(r11["actual"], REDACTED_VALUE);
        assert!(!r11.to_string().contains("TopSecret99!"));

        // 12. contenteditable
        let r12 = focus_and_type("document.getElementById('ce').focus()", "hello 富文本").await;
        assert_eq!(r12["ok"], true);
        assert_eq!(r12["status"], "written");
        assert_eq!(r12["typed"], 9);

        browser.destroy_session(sid).await;
    }

    #[tokio::test]
    async fn live_chrome_b02_b03_popup_handoff_busy_wait_and_clean_destroy() {
        let _chrome = LIVE_CHROME_TEST.lock().await;
        if BrowserService::detect_chromium_binary().is_none() {
            return;
        }
        use axum::http::Uri;
        use axum::routing::get;

        let child_hits = Arc::new(AtomicUsize::new(0));
        let child_hits_c = Arc::clone(&child_hits);

        let app = axum::Router::new()
            .route(
                "/parent",
                get(|uri: Uri| async move {
                    let ms: u64 = uri
                        .query()
                        .unwrap_or("")
                        .split('&')
                        .find_map(|kv| kv.strip_prefix("ms="))
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0)
                        .min(600);
                    let html = format!(
                        r#"<!doctype html><html><head><title>Parent</title></head>
<body style="margin:0;padding:0">
  <button id="open" style="width:180px;height:65px" onclick="window.open('/child'); const t = performance.now(); while (performance.now() - t < {ms}) {{}}">Open</button>
</body></html>"#
                    );
                    ([(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
                }),
            )
            .route(
                "/child",
                get(move || {
                    let hits = Arc::clone(&child_hits_c);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                            "<!doctype html><html><head><title>Child Page</title></head><body><h1>Child</h1></body></html>",
                        )
                    }
                }),
            )
            .route(
                "/other",
                get(|| async {
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                        "<!doctype html><html><head><title>Other B</title></head><body><h1>B</h1></body></html>",
                    )
                }),
            );

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let base = format!("http://127.0.0.1:{port}");

        let tmp = tempfile::tempdir().unwrap();
        let (browser, _) = make_test_browser(tmp.path());

        // Session B stays on /other the entire time
        browser
            .evaluate_or_action(
                "yo_browser_navigate",
                &json!({ "sessionId": "sess-b", "url": format!("{base}/other") }),
            )
            .await
            .unwrap();

        let debug_port = browser.shared.debug_port().expect("Chrome debug port");
        let http_client = reqwest::Client::builder().no_proxy().build().unwrap();

        for (idx, delay_ms) in [0u64, 50, 250, 500].iter().enumerate() {
            let sid = format!("sess-a-{idx}");
            let before_hits = child_hits.load(Ordering::SeqCst);
            browser
                .evaluate_or_action(
                    "yo_browser_navigate",
                    &json!({ "sessionId": sid, "url": format!("{base}/parent?ms={delay_ms}") }),
                )
                .await
                .unwrap();

            let click_res = browser
                .evaluate_or_action(
                    "yo_browser_click",
                    &json!({ "sessionId": sid, "x": 22, "y": 25 }),
                )
                .await
                .unwrap();
            assert_eq!(click_res["clicked"], true, "delay={delay_ms}");
            assert_eq!(click_res["openedNewPage"], true, "delay={delay_ms}");
            assert_eq!(click_res["title"], "Child Page", "delay={delay_ms}");
            assert!(
                click_res["url"].as_str().unwrap_or("").ends_with("/child"),
                "delay={delay_ms} url={}",
                click_res["url"]
            );

            // Must have fetched /child ONCE (never replayed click!)
            assert_eq!(
                child_hits.load(Ordering::SeqCst),
                before_hits + 1,
                "delay={delay_ms}"
            );

            // Subsequent evaluate operates on child page, NOT parent
            let eval_a = browser
                .evaluate_or_action(
                    "yo_browser_evaluate",
                    &json!({ "sessionId": sid, "expression": "location.pathname" }),
                )
                .await
                .unwrap();
            assert_eq!(eval_a["value"], "/child", "delay={delay_ms}");

            // B03: Destroy session A -> ALL targets (/parent + /child) must be closed while B survives!
            assert!(browser.destroy_session(&sid).await, "delay={delay_ms}");

            let targets: Vec<Value> = http_client
                .get(format!("http://127.0.0.1:{debug_port}/json/list"))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let leaked: Vec<String> = targets
                .iter()
                .filter(|t| t.get("type").and_then(Value::as_str) == Some("page"))
                .filter_map(|t| t.get("url").and_then(Value::as_str).map(String::from))
                .filter(|u| u.contains("/parent") || u.contains("/child"))
                .collect();
            assert!(
                leaked.is_empty(),
                "delay={delay_ms}: leaked targets after destroy: {leaked:?}"
            );

            // Session B still healthy on /other
            let eval_b = browser
                .evaluate_or_action(
                    "yo_browser_evaluate",
                    &json!({ "sessionId": "sess-b", "expression": "location.pathname" }),
                )
                .await
                .unwrap();
            assert_eq!(eval_b["value"], "/other");
        }

        browser.destroy_session("sess-b").await;
    }

    #[tokio::test]
    async fn live_chrome_b04_slow_reload_and_goback_final_title_done() {
        let _chrome = LIVE_CHROME_TEST.lock().await;
        if BrowserService::detect_chromium_binary().is_none() {
            return;
        }
        use axum::routing::get;

        let slow_hits = Arc::new(AtomicUsize::new(0));
        let slow_hits_c = Arc::clone(&slow_hits);
        let app = axum::Router::new()
            .route(
                "/slow",
                get(|| async {
                    (
                        [
                            (axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8"),
                            (axum::http::header::CACHE_CONTROL, "no-store"),
                        ],
                        r#"<!doctype html><html><head><title>/slow</title></head><body><h1>Slow</h1><script src="/slow.js"></script></body></html>"#,
                    )
                }),
            )
            .route(
                "/slow.js",
                get(move || {
                    let h = Arc::clone(&slow_hits_c);
                    async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(900)).await;
                        (
                            [
                                (axum::http::header::CONTENT_TYPE, "application/javascript"),
                                (axum::http::header::CACHE_CONTROL, "no-store"),
                            ],
                            "document.title = 'DONE';",
                        )
                    }
                }),
            )
            .route(
                "/other",
                get(|| async {
                    (
                        [
                            (axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8"),
                            (axum::http::header::CACHE_CONTROL, "no-store"),
                            (axum::http::header::SET_COOKIE, "b04_bust=1; Path=/"),
                        ],
                        r#"<!doctype html><html><head><title>OTHER</title></head><body><h1>Other</h1></body></html>"#,
                    )
                }),
            );

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let base = format!("http://127.0.0.1:{port}");

        let tmp = tempfile::tempdir().unwrap();
        let (browser, events) = make_test_browser(tmp.path());
        let sid = "b04-live";

        // 1. Initial navigate to /slow -> DONE
        let nav_st = browser
            .load_url(sid, &format!("{base}/slow"), 10_000, Some("user"))
            .await
            .unwrap();
        assert_eq!(nav_st["loading"], false);
        assert_eq!(nav_st["page"]["title"], "DONE");

        // 2. Reload /slow -> waits for slow script and returns DONE (not stale /slow!)
        let rel_st = browser.reload_session(sid, 10_000).await.unwrap();
        assert_eq!(rel_st["loading"], false);
        assert_eq!(rel_st["page"]["title"], "DONE");
        assert_eq!(browser.get_status(sid).await["page"]["title"], "DONE");

        // 3. Reload /slow with SHORT timeout (300ms): returns loading=true WITHOUT reload completed,
        //    then after slow script finishes, async completion refreshes title to DONE & loading=false!
        events.lock().unwrap().clear();
        let early_st = browser.reload_session(sid, 300).await.unwrap();
        assert_eq!(early_st["loading"], true);
        {
            let evs = events.lock().unwrap();
            let premature_completed = evs.iter().any(|(n, p)| {
                n == "browser.activity.changed"
                    && p["action"] == "reload"
                    && p["phase"] == "completed"
            });
            assert!(
                !premature_completed,
                "reload must NOT emit completed while still loading!"
            );
        }

        // Wait for async load completion to arrive and refresh final title "DONE"
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let st = browser.get_status(sid).await;
            if st["loading"] == false && st["page"]["title"] == "DONE" {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Expected async completion to refresh title to DONE, got: {st}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        {
            let evs = events.lock().unwrap();
            assert!(
                evs.iter().any(|(n, p)| {
                    n == "browser.activity.changed"
                        && p["action"] == "reload"
                        && p["phase"] == "completed"
                }),
                "Expected reload completed activity after actual load finished"
            );
        }

        // 4. Navigate to /other then goBack to /slow (bfcache disabled via unload listener):
        //    even with short 300ms timeout, async load completion must update getStatus to DONE!
        let other_st = browser
            .load_url(sid, &format!("{base}/other"), 10_000, Some("user"))
            .await
            .unwrap();
        assert_eq!(other_st["page"]["title"], "OTHER");
        assert_eq!(other_st["canGoBack"], true);

        let hits_before_back = slow_hits.load(Ordering::SeqCst);
        let early_back = browser.navigate_history(sid, -1, 300).await.unwrap();
        assert_eq!(early_back["loading"], true);
        let back_deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let st = browser.get_status(sid).await;
            if st["loading"] == false && st["page"]["title"] == "DONE" {
                break;
            }
            assert!(
                Instant::now() < back_deadline,
                "Expected goBack async completion to refresh title to DONE, got: {st}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            slow_hits.load(Ordering::SeqCst) > hits_before_back,
            "Expected non-bfcache slow goBack to re-fetch /slow.js"
        );

        // 5. goForward back to /other -> OTHER, then full-wait goBack to /slow -> DONE
        let fwd_st = browser.navigate_history(sid, 1, 10_000).await.unwrap();
        assert_eq!(fwd_st["loading"], false);
        assert_eq!(fwd_st["page"]["title"], "OTHER");

        let back_st = browser.navigate_history(sid, -1, 10_000).await.unwrap();
        assert_eq!(back_st["loading"], false);
        assert_eq!(back_st["page"]["title"], "DONE");
        assert_eq!(browser.get_status(sid).await["page"]["title"], "DONE");

        browser.destroy_session(sid).await;
    }

    // === B05 Unit Tests ===

    #[test]
    fn b05_type_failure_payload_fields_and_password_redaction() {
        // 1. Success payload has ok=true, isError=false, expectedLength/actualLength, safe summary
        let before = make_text_before("", Some((0, 0)));
        let after_ok = make_after("hello", true, false, Some("hello"));
        let ok_json = classify_type_outcome("hello", &before, Some(&after_ok)).to_json();
        assert_eq!(ok_json["ok"], true);
        assert_eq!(ok_json["isError"], false);
        assert_eq!(ok_json["status"], "written");
        assert_eq!(ok_json["expectedLength"], 5);
        assert_eq!(ok_json["actualLength"], 5);
        assert!(
            ok_json["summary"]
                .as_str()
                .unwrap_or("")
                .contains("wrote 5/5")
        );
        assert!(ok_json.get("error").is_none());

        // 2. Partial truncation (maxlength=2): ok=false, isError=true, lengths + reason + error + summary
        let mut before_max = make_text_before("", Some((0, 0)));
        before_max.max_length = Some(2);
        let after_max = make_after("12", true, false, Some("12"));
        let partial_json = classify_type_outcome("12345", &before_max, Some(&after_max)).to_json();
        assert_eq!(partial_json["ok"], false);
        assert_eq!(partial_json["isError"], true);
        assert_eq!(partial_json["status"], "partial");
        assert_eq!(partial_json["reason"], "maxlength_or_truncated");
        assert_eq!(partial_json["typed"], 2);
        assert_eq!(partial_json["requestedLength"], 5);
        assert_eq!(partial_json["expectedLength"], 5);
        assert_eq!(partial_json["actualLength"], 2);
        assert!(
            partial_json["summary"]
                .as_str()
                .unwrap_or("")
                .contains("partial")
        );
        assert!(
            partial_json["error"]
                .as_str()
                .unwrap_or("")
                .contains("maxlength_or_truncated")
        );

        // 3. Readonly / disabled / beforeinput_prevented / rewritten / unverifiable all report ok=false & isError=true
        let mut before_ro = make_text_before("keep", Some((0, 0)));
        before_ro.read_only = true;
        let ro_json = classify_type_outcome("abc", &before_ro, None).to_json();
        assert_eq!(ro_json["ok"], false);
        assert_eq!(ro_json["isError"], true);
        assert_eq!(ro_json["status"], "not_written");
        assert_eq!(ro_json["reason"], "readonly");
        assert_eq!(ro_json["actualLength"], 4);
        assert_eq!(ro_json["expectedLength"], 7);

        let mut after_det = make_after("", false, false, None);
        after_det.connected = false;
        let det_json = classify_type_outcome("abc", &before, Some(&after_det)).to_json();
        assert_eq!(det_json["ok"], false);
        assert_eq!(det_json["isError"], true);
        assert_eq!(det_json["status"], "unverifiable");
        assert!(det_json["actualLength"].is_null());

        // 4. Password input NEVER leaks plaintext in expected, actual, summary, or error!
        let mut before_pw = make_text_before("", Some((0, 0)));
        before_pw.input_type = "password".into();
        before_pw.is_sensitive = true;
        before_pw.max_length = Some(4);
        let after_pw_partial = make_after("TopS", true, false, Some("TopS"));
        let pw_json =
            classify_type_outcome("TopSecret99!", &before_pw, Some(&after_pw_partial)).to_json();
        assert_eq!(pw_json["ok"], false);
        assert_eq!(pw_json["isError"], true);
        assert_eq!(pw_json["status"], "partial");
        assert_eq!(pw_json["sensitive"], true);
        assert_eq!(pw_json["redacted"], true);
        assert_eq!(pw_json["expected"], REDACTED_VALUE);
        assert_eq!(pw_json["actual"], REDACTED_VALUE);
        assert_eq!(pw_json["actualLength"], 4);
        assert_eq!(pw_json["expectedLength"], 12);
        let raw_serialized = pw_json.to_string();
        assert!(!raw_serialized.contains("TopSecret"));
        assert!(!raw_serialized.contains("TopS"));
    }

    // === B06 Unit & Live Chrome Tests ===

    #[test]
    fn b06_scroll_classification_boundaries_nested_and_unknown() {
        let make_win = |sx: f64, sy: f64, max_x: f64, max_y: f64| ScrollWindowMetrics {
            scroll_x: sx,
            scroll_y: sy,
            inner_width: 1280.0,
            inner_height: 713.0,
            scroll_width: 1280.0 + max_x,
            scroll_height: 713.0 + max_y,
            max_scroll_x: max_x,
            max_scroll_y: max_y,
            at_top: sy <= 0.5,
            at_bottom: max_y <= 0.5 || sy >= max_y - 1.0,
            at_left: sx <= 0.5,
            at_right: max_x <= 0.5 || sx >= max_x - 1.0,
        };

        // 1. At top with deltaY=-240 -> moved=false, scrolled=false, atTop=true
        let top_probe = ScrollAfterProbe {
            token_matched: true,
            settled: true,
            before_window: make_win(0.0, 0.0, 0.0, 2237.0),
            after_window: make_win(0.0, 0.0, 0.0, 2237.0),
            containers: vec![],
        };
        let top_res = classify_scroll_outcome(0.0, -240.0, 640.0, 356.0, Some(&top_probe));
        assert_eq!(top_res["dispatched"], true);
        assert_eq!(top_res["moved"], false);
        assert_eq!(top_res["scrolled"], false);
        assert_eq!(top_res["atTop"], true);
        assert_eq!(top_res["deltaAppliedY"], 0);
        assert_eq!(top_res["target"], "window");

        // 2. Nested container moved while window stayed at scrollY=0 -> target="container", moved=true
        let c_before = ScrollContainerMetrics {
            tag: "DIV".into(),
            id: Some("panel".into()),
            scroll_left: 0.0,
            scroll_top: 0.0,
            client_width: 300.0,
            client_height: 200.0,
            scroll_width: 300.0,
            scroll_height: 1000.0,
            max_scroll_left: 0.0,
            max_scroll_top: 800.0,
            at_top: true,
            at_bottom: false,
            at_left: true,
            at_right: true,
        };
        let mut c_after = c_before.clone();
        c_after.scroll_top = 180.0;
        c_after.at_top = false;
        let nested_probe = ScrollAfterProbe {
            token_matched: true,
            settled: true,
            before_window: make_win(0.0, 0.0, 0.0, 0.0),
            after_window: make_win(0.0, 0.0, 0.0, 0.0),
            containers: vec![ScrollTrackedContainer {
                can_scroll_x: false,
                can_scroll_y: true,
                connected: true,
                before: c_before,
                after: Some(c_after),
            }],
        };
        let nested_res = classify_scroll_outcome(0.0, 180.0, 150.0, 100.0, Some(&nested_probe));
        assert_eq!(nested_res["dispatched"], true);
        assert_eq!(nested_res["moved"], true);
        assert_eq!(nested_res["scrolled"], true);
        assert_eq!(nested_res["target"], "container");
        assert_eq!(nested_res["deltaAppliedY"], 180);
        assert_eq!(nested_res["scrollY"], 0);
        assert_eq!(nested_res["container"]["id"], "panel");
        assert_eq!(nested_res["container"]["scrollTop"], 180);

        // 3. Unknown probe (e.g. page navigated mid-scroll)
        let unk = classify_scroll_outcome(0.0, 400.0, 640.0, 400.0, None);
        assert_eq!(unk["dispatched"], true);
        assert_eq!(unk["moved"], false);
        assert_eq!(unk["scrolled"], false);
        assert_eq!(unk["state"], "unknown");
        assert_eq!(unk["target"], "unknown");
    }

    #[tokio::test]
    async fn live_chrome_b06_scroll_boundaries_horizontal_and_nested_container() {
        let _chrome = LIVE_CHROME_TEST.lock().await;
        if BrowserService::detect_chromium_binary().is_none() {
            return;
        }
        use axum::routing::get;

        let app = axum::Router::new()
            .route(
                "/tall",
                get(|| async {
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                        "<!doctype html><html><head><title>Tall</title></head><body style='margin:0;height:2950px;background:linear-gradient(#eee,#ccc)'>Top</body></html>",
                    )
                }),
            )
            .route(
                "/short",
                get(|| async {
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                        "<!doctype html><html><head><title>Short</title></head><body style='margin:0;height:200px'>Non-scrollable</body></html>",
                    )
                }),
            )
            .route(
                "/wide",
                get(|| async {
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                        // Keep the wheel target on the content and isolate boundary checks from
                        // browser history gestures when reversing direction at the left edge.
                        "<!doctype html><html style='overscroll-behavior-x:none'><head><title>Wide</title></head><body style='margin:0;width:3000px;height:100vh;background:linear-gradient(90deg,#eef,#99f)'>Wide</body></html>",
                    )
                }),
            )
            .route(
                "/nested",
                get(|| async {
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                        "<!doctype html><html><head><title>Nested</title></head><body style='margin:0;overflow:hidden;height:100vh'><div id='inner-box' style='margin:40px;width:360px;height:220px;overflow-y:auto;border:1px solid #333'><div style='height:1400px;background:linear-gradient(#efe,#9c9)'>Inner scrollable</div></div></body></html>",
                    )
                }),
            );

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let base = format!("http://127.0.0.1:{port}");

        let tmp = tempfile::tempdir().unwrap();
        let (browser, _) = make_test_browser(tmp.path());
        let sid = "b06-live";

        // 1. Tall page: top boundary, normal scroll, bottom boundary
        browser
            .evaluate_or_action(
                "yo_browser_navigate",
                &json!({ "sessionId": sid, "url": format!("{base}/tall") }),
            )
            .await
            .unwrap();

        let top_up = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "deltaY": -240 }),
            )
            .await
            .unwrap();
        assert_eq!(top_up["dispatched"], true);
        assert_eq!(top_up["moved"], false);
        assert_eq!(top_up["scrolled"], false);
        assert_eq!(top_up["atTop"], true);
        assert_eq!(top_up["deltaAppliedY"], 0);
        assert_eq!(top_up["scrollY"], 0);

        let down_400 = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "deltaY": 400 }),
            )
            .await
            .unwrap();
        assert_eq!(down_400["dispatched"], true);
        assert_eq!(down_400["moved"], true);
        assert_eq!(down_400["scrolled"], true);
        assert_eq!(down_400["target"], "window");
        assert!(down_400["deltaAppliedY"].as_f64().unwrap_or(0.0) > 0.0);
        assert!(down_400["scrollY"].as_f64().unwrap_or(0.0) > 0.0);
        assert_eq!(down_400["atTop"], false);

        let to_bottom = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "deltaY": 5000 }),
            )
            .await
            .unwrap();
        assert_eq!(to_bottom["moved"], true);
        assert_eq!(to_bottom["scrolled"], true);
        assert_eq!(to_bottom["atBottom"], true);

        let past_bottom = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "deltaY": 150 }),
            )
            .await
            .unwrap();
        assert_eq!(past_bottom["dispatched"], true);
        assert_eq!(past_bottom["moved"], false);
        assert_eq!(past_bottom["scrolled"], false);
        assert_eq!(past_bottom["atBottom"], true);
        assert_eq!(past_bottom["deltaAppliedY"], 0);

        // 2. Non-scrollable page
        browser
            .evaluate_or_action(
                "yo_browser_navigate",
                &json!({ "sessionId": sid, "url": format!("{base}/short") }),
            )
            .await
            .unwrap();
        let short_down = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "deltaY": 400 }),
            )
            .await
            .unwrap();
        assert_eq!(short_down["dispatched"], true);
        assert_eq!(short_down["moved"], false);
        assert_eq!(short_down["scrolled"], false);
        assert_eq!(short_down["atTop"], true);
        assert_eq!(short_down["atBottom"], true);
        assert_eq!(short_down["deltaAppliedY"], 0);

        // 3. Horizontal scroll (left boundary, scroll right, right boundary)
        browser
            .evaluate_or_action(
                "yo_browser_navigate",
                &json!({ "sessionId": sid, "url": format!("{base}/wide") }),
            )
            .await
            .unwrap();
        let left_bound = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "deltaX": -200 }),
            )
            .await
            .unwrap();
        assert_eq!(left_bound["moved"], false);
        assert_eq!(left_bound["scrolled"], false);
        assert_eq!(left_bound["atLeft"], true);
        assert_eq!(left_bound["atRight"], false, "{left_bound}");
        assert_eq!(left_bound["deltaAppliedX"], 0);

        let right_move = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "deltaX": 350 }),
            )
            .await
            .unwrap();
        assert_eq!(right_move["moved"], true, "{left_bound} -> {right_move}");
        assert_eq!(right_move["scrolled"], true);
        assert_eq!(right_move["target"], "window");
        assert!(right_move["deltaAppliedX"].as_f64().unwrap_or(0.0) > 0.0);
        assert!(right_move["scrollX"].as_f64().unwrap_or(0.0) > 0.0);
        assert_eq!(right_move["atLeft"], false);

        let to_right_end = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "deltaX": 5000 }),
            )
            .await
            .unwrap();
        assert_eq!(to_right_end["moved"], true);
        assert_eq!(to_right_end["atRight"], true);

        let past_right = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "deltaX": 200 }),
            )
            .await
            .unwrap();
        assert_eq!(past_right["moved"], false);
        assert_eq!(past_right["scrolled"], false);
        assert_eq!(past_right["atRight"], true);
        assert_eq!(past_right["deltaAppliedX"], 0);

        // A cancelled wheel must not move the viewport, even with room to scroll.
        browser
            .evaluate_or_action(
                "yo_browser_evaluate",
                &json!({
                    "sessionId": sid,
                    "expression": "window.addEventListener('wheel', e => e.preventDefault(), {once:true, passive:false}); true"
                }),
            )
            .await
            .unwrap();
        let cancelled = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "deltaX": -350 }),
            )
            .await
            .unwrap();
        assert_eq!(cancelled["moved"], false, "{cancelled}");
        assert_eq!(cancelled["atRight"], true);

        // 4. Nested scrollable div container (window.scrollY stays 0!)
        browser
            .evaluate_or_action(
                "yo_browser_navigate",
                &json!({ "sessionId": sid, "url": format!("{base}/nested") }),
            )
            .await
            .unwrap();
        let box_center = browser
            .evaluate_or_action(
                "yo_browser_evaluate",
                &json!({
                    "sessionId": sid,
                    "expression": "(() => { const r = document.getElementById('inner-box').getBoundingClientRect(); return { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) }; })()"
                }),
            )
            .await
            .unwrap();
        let bx = box_center["value"]["x"].as_f64().unwrap();
        let by = box_center["value"]["y"].as_f64().unwrap();

        let nested_top = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": bx, "y": by, "deltaY": -150 }),
            )
            .await
            .unwrap();
        assert_eq!(nested_top["moved"], false);
        assert_eq!(nested_top["scrolled"], false);
        assert_eq!(nested_top["target"], "container");
        assert_eq!(nested_top["atTop"], true);

        let nested_down = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": bx, "y": by, "deltaY": 240 }),
            )
            .await
            .unwrap();
        assert_eq!(nested_down["dispatched"], true);
        assert_eq!(nested_down["moved"], true);
        assert_eq!(nested_down["scrolled"], true);
        assert_eq!(nested_down["target"], "container");
        assert_eq!(nested_down["scrollY"], 0);
        assert!(nested_down["deltaAppliedY"].as_f64().unwrap_or(0.0) > 0.0);
        assert_eq!(nested_down["container"]["id"], "inner-box");
        assert!(
            nested_down["container"]["scrollTop"]
                .as_f64()
                .unwrap_or(0.0)
                > 0.0
        );

        let nested_to_bottom = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": bx, "y": by, "deltaY": 3000 }),
            )
            .await
            .unwrap();
        assert_eq!(nested_to_bottom["moved"], true);
        assert_eq!(nested_to_bottom["target"], "container");
        assert_eq!(nested_to_bottom["atBottom"], true);

        let nested_past_bottom = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": bx, "y": by, "deltaY": 200 }),
            )
            .await
            .unwrap();
        assert_eq!(nested_past_bottom["moved"], false);
        assert_eq!(nested_past_bottom["scrolled"], false);
        assert_eq!(nested_past_bottom["target"], "container");
        assert_eq!(nested_past_bottom["atBottom"], true);
        assert_eq!(nested_past_bottom["deltaAppliedY"], 0);

        browser.destroy_session(sid).await;
    }

    // === B07 Unit & Live Chrome Tests ===

    type SyntheticCookieRow<'a> = (&'a str, &'a str, &'a str, &'a str, &'a str, i64, i64, i64);

    fn write_synthetic_chrome_cookies_db(db_path: &Path, rows: &[SyntheticCookieRow<'_>]) {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let _ = std::fs::remove_file(db_path);
        let conn = Connection::open(db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE cookies (
                host_key TEXT NOT NULL,
                top_frame_site_key TEXT NOT NULL DEFAULT '',
                name TEXT NOT NULL,
                value TEXT NOT NULL DEFAULT '',
                path TEXT NOT NULL DEFAULT '/',
                expires_utc INTEGER NOT NULL DEFAULT 0,
                is_secure INTEGER NOT NULL DEFAULT 0,
                is_httponly INTEGER NOT NULL DEFAULT 0
            );",
        )
        .unwrap();
        for &(host, top_frame, name, val, path, expires_utc, secure, httponly) in rows {
            conn.execute(
                "INSERT INTO cookies (host_key, top_frame_site_key, name, value, path, expires_utc, is_secure, is_httponly)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![host, top_frame, name, val, path, expires_utc, secure, httponly],
            )
            .unwrap();
        }
    }

    #[test]
    fn b07_inspect_cookie_snapshot_filters_empty_expired_partitioned_and_deduplicates() {
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("Cookies");
        let now_secs = now_ms() / 1000;
        let future_utc = (now_secs + 3600 + CHROME_EPOCH_OFFSET_SECS) * 1_000_000;
        let past_utc = (now_secs - 3600 + CHROME_EPOCH_OFFSET_SECS) * 1_000_000;

        write_synthetic_chrome_cookies_db(
            &db_path,
            &[
                ("127.0.0.1", "", "dc_norm", "first", "/", future_utc, 0, 0),
                ("127.0.0.1", "", "dc_norm", "updated", "/", future_utc, 0, 0),
                ("127.0.0.1", "", "dc_empty", "", "/", future_utc, 0, 0),
                ("127.0.0.1", "", "dc_expired", "old", "/", past_utc, 0, 0),
                (
                    "127.0.0.1",
                    "https://site.test",
                    "dc_part",
                    "pval",
                    "/",
                    future_utc,
                    0,
                    0,
                ),
            ],
        );

        let scan = inspect_cookie_snapshot(&db_path).unwrap();
        assert_eq!(scan.cookies.len(), 1);
        assert_eq!(scan.cookies[0]["name"], "dc_norm");
        assert_eq!(scan.cookies[0]["value"], "updated");
        assert!(scan.cookies[0]["expires"].as_f64().unwrap_or(0.0) > now_secs as f64);
        assert_eq!(scan.skipped_empty, 1);
        assert_eq!(scan.skipped_expired, 1);
        assert_eq!(scan.skipped_partitioned, 1);
    }

    #[tokio::test]
    async fn cookie_timeout_is_reconciled_without_replaying_the_write() {
        let expected = json!({"domain":"example.com","path":"/a","name":"qa","value":"updated",
            "secure":true, "httpOnly":true, "expires":2_000_000_000.0});
        let mut readback = expected.clone();
        readback["session"] = json!(false);
        let key = ("example.com".into(), "/a".into(), "qa".into());
        assert!(cookie_confirmed(
            &json!({"cookies":[readback]}),
            &key,
            &expected
        ));
        for (field, value) in [
            ("partitionKey", "x"),
            ("domain", "other.com"),
            ("name", "other"),
            ("path", "/"),
            ("value", "old"),
        ] {
            let mut other = readback.clone();
            other[field] = json!(value);
            assert!(!cookie_confirmed(
                &json!({"cookies":[other]}),
                &key,
                &expected
            ));
        }
        for (field, value) in [
            ("secure", json!(false)),
            ("httpOnly", json!(false)),
            ("session", json!(true)),
            ("expires", json!(1_999_999_999.0)),
        ] {
            let mut other = readback.clone();
            other[field] = value;
            assert!(!cookie_confirmed(
                &json!({"cookies":[other]}),
                &key,
                &expected
            ));
        }
        let mut session = expected.clone();
        session.as_object_mut().unwrap().remove("expires");
        assert!(!cookie_confirmed(
            &json!({"cookies":[readback]}),
            &key,
            &session
        ));
        let mut stored_session = session.clone();
        stored_session["session"] = json!(true);
        stored_session["expires"] = json!(-1);
        assert!(cookie_confirmed(
            &json!({"cookies":[stored_session]}),
            &key,
            &session
        ));
        for value in ["updated", "old"] {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let cdp = CdpConnection {
                tx,
                pending: Default::default(),
                next_id: Arc::new(AtomicU64::new(1)),
                alive: Arc::new(AtomicBool::new(true)),
                shutdown: Default::default(),
            };
            let mut stored = readback.clone();
            stored["value"] = json!(value);
            let responder = async {
                for (method, reply) in [
                    ("Network.setCookie", Err("CDP timed out".to_string())),
                    ("Network.getCookies", Ok(json!({"cookies":[stored]}))),
                ] {
                    let request: Value = serde_json::from_str(&rx.recv().await.unwrap()).unwrap();
                    assert_eq!(request["method"], method);
                    let id = request["id"].as_u64().unwrap();
                    cdp.pending
                        .lock()
                        .unwrap()
                        .remove(&id)
                        .unwrap()
                        .send(reply)
                        .unwrap();
                }
            };
            let (result, _) =
                tokio::join!(set_import_cookie(&cdp, &key, expected.clone()), responder);
            if value == "updated" {
                assert_eq!(result, Ok(()));
            } else {
                assert_eq!(result, Err("cookie_write_unconfirmed"));
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn live_chrome_b07_cookie_import_cold_start_warm_multisession_replay_and_failure() {
        let _chrome = LIVE_CHROME_TEST.lock().await;
        if BrowserService::detect_chromium_binary().is_none() {
            return;
        }
        use axum::routing::get;

        let app = axum::Router::new().route(
            "/",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    "<!doctype html><html><head><title>Cookie Check</title></head><body>ok</body></html>",
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let page_url = format!("http://127.0.0.1:{port}/");

        let fake_home = tempfile::tempdir().unwrap();
        let cookies_db = fake_home
            .path()
            .join("Library/Application Support/Google/Chrome/Default/Network/Cookies");
        let now_secs = now_ms() / 1000;
        let future_utc = (now_secs + 7200 + CHROME_EPOCH_OFFSET_SECS) * 1_000_000;
        let past_utc = (now_secs - 7200 + CHROME_EPOCH_OFFSET_SECS) * 1_000_000;

        // 1 normal + 1 empty + 1 expired + 1 partitioned (exact B07 acceptance fixture!)
        write_synthetic_chrome_cookies_db(
            &cookies_db,
            &[
                (
                    "127.0.0.1",
                    "",
                    "dc_cold",
                    "alpha123",
                    "/",
                    future_utc,
                    0,
                    0,
                ),
                ("127.0.0.1", "", "dc_empty", "", "/", future_utc, 0, 0),
                ("127.0.0.1", "", "dc_expired", "stale", "/", past_utc, 0, 0),
                (
                    "127.0.0.1",
                    "https://example.test",
                    "dc_part",
                    "partval",
                    "/",
                    future_utc,
                    0,
                    0,
                ),
            ],
        );

        let user_data = tempfile::tempdir().unwrap();
        let (browser, _) = make_test_browser(user_data.path());
        browser.set_import_home_override(Some(fake_home.path().to_path_buf()));

        // Verify cold start: Chrome is NOT running yet!
        assert!(browser.shared.debug_port().is_none());

        let scan = browser
            .handle_route("browser.import.scan", &json!({}))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(scan["platformSupported"], true);
        let profiles = scan["profiles"].as_array().unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0]["id"], "chrome:Default");

        // Preview MUST filter empty cookies before counting: cookieCount == 1 (NOT 2!)
        let preview = browser
            .handle_route(
                "browser.import.preview",
                &json!({ "profileId": "chrome:Default" }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(preview["cookieCount"], 1);
        assert_eq!(preview["skippedEmpty"], 1);
        assert_eq!(preview["skippedExpired"], 1);
        assert_eq!(preview["skippedPartitioned"], 1);
        assert_eq!(preview["skippedCount"], 3);
        let token = preview["token"].as_str().unwrap().to_string();

        // Cold-start apply launches isolated Chrome context, writes & verifies 1 cookie
        let applied = browser
            .handle_route("browser.import.apply", &json!({ "token": token }))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(applied["importedCookies"], 1);
        assert_eq!(applied["failedCount"], 0);
        assert_eq!(applied["skippedEmpty"], 1);
        assert_eq!(applied["skippedExpired"], 1);
        assert_eq!(applied["skippedPartitioned"], 1);
        assert_eq!(applied["skippedCount"], 3);

        // Duplicate token replay MUST be rejected
        let replay_err = browser
            .handle_route("browser.import.apply", &json!({ "token": token }))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(replay_err, "browser_import_preview_expired");

        // Persisted metadata reflects verified count and NEVER contains raw cookie values
        let meta_raw = std::fs::read_to_string(
            user_data
                .path()
                .join("external-cdp-profile/imported-cookies-meta.json"),
        )
        .unwrap();
        assert!(!meta_raw.contains("alpha123"));
        let meta: Value = serde_json::from_str(&meta_raw).unwrap();
        assert_eq!(meta["importedCookies"], 1);

        // Open a real page in session 1 and verify document.cookie actually received dc_cold=alpha123!
        browser
            .evaluate_or_action(
                "yo_browser_navigate",
                &json!({ "sessionId": "b07-s1", "url": page_url }),
            )
            .await
            .unwrap();
        let c1 = browser
            .evaluate_or_action(
                "yo_browser_evaluate",
                &json!({ "sessionId": "b07-s1", "expression": "document.cookie" }),
            )
            .await
            .unwrap();
        let cookie_str_1 = c1["value"].as_str().unwrap_or("");
        assert!(
            cookie_str_1.contains("dc_cold=alpha123"),
            "Expected cold-start imported cookie in page, got: {cookie_str_1}"
        );
        assert!(!cookie_str_1.contains("dc_empty"));
        assert!(!cookie_str_1.contains("dc_expired"));
        assert!(!cookie_str_1.contains("dc_part"));

        // Open a second session to verify warm multi-session apply does NOT double-count cookies
        // AND accurately counts rejected/failed cookies!
        browser
            .evaluate_or_action(
                "yo_browser_navigate",
                &json!({ "sessionId": "b07-s2", "url": page_url }),
            )
            .await
            .unwrap();

        write_synthetic_chrome_cookies_db(
            &cookies_db,
            &[
                (
                    "127.0.0.1",
                    "",
                    "dc_cold",
                    "alpha123",
                    "/",
                    future_utc,
                    0,
                    0,
                ),
                ("127.0.0.1", "", "dc_warm", "beta456", "/", future_utc, 0, 0),
                // Invalid __Host- cookie (secure=0 and non-root path) rejected by Chromium Network.setCookie
                (
                    "127.0.0.1",
                    "",
                    "__Host-invalid",
                    "secret_fail_val",
                    "/sub",
                    future_utc,
                    0,
                    0,
                ),
                ("127.0.0.1", "", "dc_empty2", "", "/", future_utc, 0, 0),
            ],
        );

        let preview2 = browser
            .handle_route(
                "browser.import.preview",
                &json!({ "profileId": "chrome:Default" }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(preview2["cookieCount"], 3);
        assert_eq!(preview2["skippedEmpty"], 1);
        let token2 = preview2["token"].as_str().unwrap().to_string();

        let applied2 = browser
            .handle_route("browser.import.apply", &json!({ "token": token2 }))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(applied2["importedCookies"], 2);
        assert_eq!(applied2["failedCount"], 1);
        assert!(!applied2["failureReasons"].as_array().unwrap().is_empty());
        assert!(!applied2.to_string().contains("secret_fail_val"));
        assert!(!applied2.to_string().contains("beta456"));

        let meta2: Value = serde_json::from_str(
            &std::fs::read_to_string(
                user_data
                    .path()
                    .join("external-cdp-profile/imported-cookies-meta.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(meta2["importedCookies"], 2);
        assert_eq!(meta2["failedCount"], 1);

        // Both active sessions see BOTH valid imported cookies
        for sid in ["b07-s1", "b07-s2"] {
            let ev = browser
                .evaluate_or_action(
                    "yo_browser_evaluate",
                    &json!({ "sessionId": sid, "expression": "document.cookie" }),
                )
                .await
                .unwrap();
            let s = ev["value"].as_str().unwrap_or("");
            assert!(s.contains("dc_cold=alpha123"), "{sid}: {s}");
            assert!(s.contains("dc_warm=beta456"), "{sid}: {s}");
            assert!(!s.contains("__Host-invalid"), "{sid}: {s}");
        }

        browser.destroy_session("b07-s1").await;
        browser.destroy_session("b07-s2").await;
    }

    // === B08 Live Chrome Cleanup Tests ===

    #[cfg(unix)]
    fn is_pid_alive(pid: u32) -> bool {
        unsafe extern "C" {
            fn kill(pid: i32, sig: std::ffi::c_int) -> std::ffi::c_int;
        }
        if pid == 0 || pid > i32::MAX as u32 {
            return false;
        }
        unsafe { kill(pid as i32, 0) == 0 }
    }

    #[tokio::test]
    async fn live_chrome_b08_drop_and_shutdown_reap_owned_chrome_process() {
        let _chrome = LIVE_CHROME_TEST.lock().await;
        if BrowserService::detect_chromium_binary().is_none() {
            return;
        }
        use axum::routing::get;

        let app = axum::Router::new().route(
            "/",
            get(|| async {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    "<!doctype html><html><head><title>B08</title></head><body>ok</body></html>",
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let url = format!("http://127.0.0.1:{port}/");

        // 1. Dropping BrowserService WITHOUT calling shutdown() or destroy_session() MUST reap Chrome
        let tmp1 = tempfile::tempdir().unwrap();
        let pid1 = {
            let (browser1, _) = make_test_browser(tmp1.path());
            browser1
                .evaluate_or_action(
                    "yo_browser_navigate",
                    &json!({ "sessionId": "b08-drop", "url": url }),
                )
                .await
                .unwrap();
            let pid = browser1
                .owned_child_pid()
                .expect("expected owned Chrome pid");
            assert!(owned_chrome_pids().lock().unwrap().contains(&pid));
            #[cfg(unix)]
            assert!(
                is_pid_alive(pid),
                "Chrome pid {pid} should be alive before Drop"
            );
            pid
        };
        assert!(
            !owned_chrome_pids().lock().unwrap().contains(&pid1),
            "owned_chrome_pids must remove pid {pid1} after Drop"
        );
        #[cfg(unix)]
        {
            let deadline = Instant::now() + Duration::from_secs(2);
            while is_pid_alive(pid1) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert!(
                !is_pid_alive(pid1),
                "Dedicated Chrome pid {pid1} leaked after BrowserService Drop"
            );
        }

        // 2. Explicit shutdown() MUST reap owned Chrome cleanly
        let tmp2 = tempfile::tempdir().unwrap();
        let (browser2, _) = make_test_browser(tmp2.path());
        browser2
            .evaluate_or_action(
                "yo_browser_navigate",
                &json!({ "sessionId": "b08-shutdown", "url": url }),
            )
            .await
            .unwrap();
        let pid2 = browser2
            .owned_child_pid()
            .expect("expected owned Chrome pid");
        assert!(owned_chrome_pids().lock().unwrap().contains(&pid2));
        browser2.shutdown();
        assert!(browser2.owned_child_pid().is_none());
        assert!(!owned_chrome_pids().lock().unwrap().contains(&pid2));
        #[cfg(unix)]
        {
            let deadline = Instant::now() + Duration::from_secs(2);
            while is_pid_alive(pid2) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            assert!(
                !is_pid_alive(pid2),
                "Dedicated Chrome pid {pid2} leaked after BrowserService::shutdown()"
            );
        }
    }

    // === B09 Unit & Live Chrome Delayed Popup / Generation Tracking Tests ===

    #[test]
    fn b09_target_generation_monotonic_and_fallback_tracking() {
        let mut graph = TargetOwnershipGraph::default();
        graph.register_initial_target("s1", "t1");
        graph.register_initial_target("s2", "other1");

        let m1 = graph.target_metadata_of("s1").unwrap();
        assert_eq!(m1.target_id, "t1");
        assert_eq!(m1.target_generation, 1);
        assert!(!m1.target_changed_since_last_action);
        graph.record_action_target("s1", "t1", 1);

        // Popup opened: generation 1 -> 2
        let act1 = graph.on_target_created("t2", Some("t1"), None);
        assert!(matches!(
            act1,
            TargetCreatedAction::SwitchToPopup {
                ref session_id,
                ref new_target_id,
                ..
            } if session_id == "s1" && new_target_id == "t2"
        ));
        let m2 = graph.target_metadata_of("s1").unwrap();
        assert_eq!(m2.target_id, "t2");
        assert_eq!(m2.target_generation, 2);
        assert_eq!(m2.previous_target_id.as_deref(), Some("t1"));
        assert_eq!(
            m2.last_target_change_reason.as_deref(),
            Some("popup_opened")
        );
        assert!(m2.target_changed_since_last_action);
        graph.record_action_target("s1", "t2", 2);
        assert!(
            !graph
                .target_metadata_of("s1")
                .unwrap()
                .target_changed_since_last_action
        );

        // Nested popup: generation 2 -> 3
        let act2 = graph.on_target_created("t3", Some("t2"), None);
        assert!(matches!(act2, TargetCreatedAction::SwitchToPopup { .. }));
        let m3 = graph.target_metadata_of("s1").unwrap();
        assert_eq!(m3.target_id, "t3");
        assert_eq!(m3.target_generation, 3);
        assert_eq!(m3.previous_target_id.as_deref(), Some("t2"));
        graph.record_action_target("s1", "t3", 3);

        // Closing nested popup falls back to t2 with MONOTONIC generation 3 -> 4 (NOT 2!)
        let d_act = graph.on_target_destroyed("t3");
        assert_eq!(
            d_act,
            TargetDestroyedAction::FallbackToParent {
                session_id: "s1".into(),
                target_id: "t2".into(),
            }
        );
        let m4 = graph.target_metadata_of("s1").unwrap();
        assert_eq!(m4.target_id, "t2");
        assert_eq!(m4.target_generation, 4);
        assert_eq!(m4.previous_target_id.as_deref(), Some("t3"));
        assert_eq!(
            m4.last_target_change_reason.as_deref(),
            Some("target_closed_fallback")
        );
        assert!(m4.target_changed_since_last_action);

        // Session s2 remained completely isolated at generation 1
        let ms2 = graph.target_metadata_of("s2").unwrap();
        assert_eq!(ms2.target_id, "other1");
        assert_eq!(ms2.target_generation, 1);
        assert!(!ms2.target_changed_since_last_action);
    }

    #[tokio::test]
    async fn live_chrome_b09_delayed_popup_wait_generation_mismatch_nested_and_isolation() {
        let _chrome = LIVE_CHROME_TEST.lock().await;
        if BrowserService::detect_chromium_binary().is_none() {
            return;
        }
        use axum::http::Uri;
        use axum::routing::get;

        let child_hits = Arc::new(AtomicUsize::new(0));
        let child_hits_c = Arc::clone(&child_hits);

        let app = axum::Router::new()
            .route(
                "/parent",
                get(|uri: Uri| async move {
                    let query = uri.query().unwrap_or("");
                    let delay_ms: u64 = query
                        .split('&')
                        .find_map(|kv| kv.strip_prefix("delay="))
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0)
                        .min(1000);
                    let busy_ms: u64 = query
                        .split('&')
                        .find_map(|kv| kv.strip_prefix("busy="))
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0)
                        .min(600);
                    let onclick = if delay_ms == 0 {
                        format!(
                            "window.open('/child'); const t = performance.now(); while (performance.now() - t < {busy_ms}) {{}}"
                        )
                    } else {
                        format!("setTimeout(() => window.open('/child'), {delay_ms})")
                    };
                    let html = format!(
                        r#"<!doctype html><html><head><title>Parent</title></head>
<body style="margin:0;padding:0">
  <button id="open" style="width:180px;height:65px" onclick="{onclick}">Open</button>
</body></html>"#
                    );
                    ([(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")], html)
                }),
            )
            .route(
                "/nopopup",
                get(|| async {
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                        r#"<!doctype html><html><head><title>NoPopup</title></head>
<body style="margin:0;padding:0">
  <button id="inc" style="width:180px;height:65px" onclick="window.__clicks = (window.__clicks || 0) + 1">Click</button>
</body></html>"#,
                    )
                }),
            )
            .route(
                "/child",
                get(move || {
                    let hits = Arc::clone(&child_hits_c);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        (
                            [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                            r#"<!doctype html><html><head><title>Child Page</title></head>
<body style="margin:0;padding:0">
  <button id="open-grandchild" style="width:180px;height:65px" onclick="window.open('/grandchild')">Open Grandchild</button>
</body></html>"#,
                        )
                    }
                }),
            )
            .route(
                "/grandchild",
                get(|| async {
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                        r#"<!doctype html><html><head><title>Grandchild Page</title></head>
<body style="margin:0;padding:0">
  <button id="close-me" style="width:180px;height:65px" onclick="window.close()">Close</button>
</body></html>"#,
                    )
                }),
            )
            .route(
                "/other",
                get(|| async {
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                        "<!doctype html><html><head><title>Isolated Other</title></head><body>Other</body></html>",
                    )
                }),
            );

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let base = format!("http://127.0.0.1:{port}");

        let tmp = tempfile::tempdir().unwrap();
        let (browser, _) = make_test_browser(tmp.path());

        // Second isolated session stays on /other throughout the entire test
        let other_nav = browser
            .evaluate_or_action(
                "yo_browser_navigate",
                &json!({ "sessionId": "b09-other", "url": format!("{base}/other") }),
            )
            .await
            .unwrap();
        let other_tid = other_nav["targetId"].as_str().unwrap().to_string();
        assert_eq!(other_nav["targetGeneration"], 1);

        // (a) Sync popup + 500ms busy loop: opens ONCE and bumps generation 1 -> 2
        {
            let sid = "b09-sync";
            let hits_before = child_hits.load(Ordering::SeqCst);
            let nav = browser
                .evaluate_or_action(
                    "yo_browser_navigate",
                    &json!({ "sessionId": sid, "url": format!("{base}/parent?delay=0&busy=500") }),
                )
                .await
                .unwrap();
            let parent_tid = nav["targetId"].as_str().unwrap().to_string();
            assert_eq!(nav["targetGeneration"], 1);

            let click = browser
                .evaluate_or_action(
                    "yo_browser_click",
                    &json!({ "sessionId": sid, "x": 22, "y": 22 }),
                )
                .await
                .unwrap();
            assert_eq!(click["openedNewPage"], true);
            assert_eq!(click["targetChanged"], true);
            assert_eq!(click["targetGeneration"], 2);
            assert_eq!(click["previousTargetId"], parent_tid);
            assert!(click["url"].as_str().unwrap_or("").ends_with("/child"));
            assert_eq!(child_hits.load(Ordering::SeqCst), hits_before + 1);
            browser.destroy_session(sid).await;
        }

        // (b) 40ms delayed popup caught within default wait window
        {
            let sid = "b09-40ms";
            let hits_before = child_hits.load(Ordering::SeqCst);
            browser
                .evaluate_or_action(
                    "yo_browser_navigate",
                    &json!({ "sessionId": sid, "url": format!("{base}/parent?delay=40") }),
                )
                .await
                .unwrap();
            let click = browser
                .evaluate_or_action(
                    "yo_browser_click",
                    &json!({ "sessionId": sid, "x": 22, "y": 22 }),
                )
                .await
                .unwrap();
            assert_eq!(click["openedNewPage"], true);
            assert_eq!(click["targetChanged"], true);
            assert_eq!(click["targetGeneration"], 2);
            assert!(click["url"].as_str().unwrap_or("").ends_with("/child"));
            assert_eq!(child_hits.load(Ordering::SeqCst), hits_before + 1);
            browser.destroy_session(sid).await;
        }

        // (c) 220ms, 350ms, 450ms delayed popups with explicit bounded waitForPopupMs: 600
        for delay_ms in [220u64, 350, 450] {
            let sid = format!("b09-wait-{delay_ms}");
            let hits_before = child_hits.load(Ordering::SeqCst);
            let nav = browser
                .evaluate_or_action(
                    "yo_browser_navigate",
                    &json!({ "sessionId": sid, "url": format!("{base}/parent?delay={delay_ms}") }),
                )
                .await
                .unwrap();
            let parent_tid = nav["targetId"].as_str().unwrap().to_string();
            assert_eq!(nav["targetGeneration"], 1, "delay={delay_ms}");

            let click = browser
                .evaluate_or_action(
                    "yo_browser_click",
                    &json!({
                        "sessionId": sid,
                        "x": 22,
                        "y": 22,
                        "waitForPopupMs": 600
                    }),
                )
                .await
                .unwrap();
            assert_eq!(click["openedNewPage"], true, "delay={delay_ms}");
            assert_eq!(click["targetChanged"], true, "delay={delay_ms}");
            assert_eq!(click["targetGeneration"], 2, "delay={delay_ms}");
            assert_eq!(click["previousTargetId"], parent_tid, "delay={delay_ms}");
            assert_eq!(click["waitForPopupMs"], 600, "delay={delay_ms}");
            assert_eq!(click["settled"], true, "delay={delay_ms}");
            assert!(
                click["url"].as_str().unwrap_or("").ends_with("/child"),
                "delay={delay_ms} click={click}"
            );
            assert_eq!(
                child_hits.load(Ordering::SeqCst),
                hits_before + 1,
                "delay={delay_ms} should open /child exactly once"
            );

            let eval = browser
                .evaluate_or_action(
                    "yo_browser_evaluate",
                    &json!({
                        "sessionId": sid,
                        "expression": "location.pathname",
                        "expectedTargetGeneration": 2
                    }),
                )
                .await
                .unwrap();
            assert_eq!(eval["ok"], true, "delay={delay_ms}");
            assert_eq!(eval["value"], "/child", "delay={delay_ms}");
            assert_eq!(eval["targetChanged"], false, "delay={delay_ms}");
            browser.destroy_session(&sid).await;
        }

        // (d) Delayed popup exceeding default click wait (450ms) -> mismatch detection + re-inspection
        let sid_exceed = "b09-exceed";
        let hits_before = child_hits.load(Ordering::SeqCst);
        let nav_exceed = browser
            .evaluate_or_action(
                "yo_browser_navigate",
                &json!({ "sessionId": sid_exceed, "url": format!("{base}/parent?delay=450") }),
            )
            .await
            .unwrap();
        let parent_tid = nav_exceed["targetId"].as_str().unwrap().to_string();
        assert_eq!(nav_exceed["targetGeneration"], 1);

        // Default click (no waitForPopupMs) returns fast while still on /parent
        let click_early = browser
            .evaluate_or_action(
                "yo_browser_click",
                &json!({ "sessionId": sid_exceed, "x": 22, "y": 22 }),
            )
            .await
            .unwrap();
        assert_eq!(click_early["openedNewPage"], false);
        assert_eq!(click_early["targetChanged"], false);
        assert_eq!(click_early["targetId"], parent_tid);
        assert_eq!(click_early["targetGeneration"], 1);
        assert!(
            click_early["url"]
                .as_str()
                .unwrap_or("")
                .contains("/parent"),
            "click_early={click_early}"
        );

        // Immediate evaluate with expectedTargetGeneration: 1 reads /parent cleanly
        let eval_parent = browser
            .evaluate_or_action(
                "yo_browser_evaluate",
                &json!({
                    "sessionId": sid_exceed,
                    "expression": "location.pathname",
                    "expectedTargetGeneration": 1
                }),
            )
            .await
            .unwrap();
        assert_eq!(eval_parent["ok"], true);
        assert_eq!(eval_parent["value"], "/parent");
        assert_eq!(eval_parent["targetGeneration"], 1);

        let delayed = browser.evaluate_or_action("yo_browser_evaluate", &json!({
            "sessionId":sid_exceed, "expectedTargetId":parent_tid,
            "expression":"new Promise(resolve => setTimeout(() => resolve(location.pathname), 800))"
        })).await.unwrap();
        assert_eq!(delayed["value"], "/parent", "{delayed}");
        assert_eq!(delayed["targetId"], parent_tid);
        assert_eq!(delayed["targetChanged"], true);

        // Calling with stale expectedTargetGeneration: 1 MUST reject with target_changed (NOT silently read /child!)
        let mismatch = browser
            .evaluate_or_action(
                "yo_browser_evaluate",
                &json!({
                    "sessionId": sid_exceed,
                    "expression": "location.pathname",
                    "expectedTargetId": parent_tid,
                    "expectedTargetGeneration": 1
                }),
            )
            .await
            .unwrap();
        assert_eq!(mismatch["ok"], false);
        assert_eq!(mismatch["isError"], true);
        assert_eq!(mismatch["reason"], "target_changed");
        assert_eq!(mismatch["targetChanged"], true);
        assert_eq!(mismatch["expectedTargetId"], parent_tid);
        assert_eq!(mismatch["expectedTargetGeneration"], 1);
        assert_eq!(mismatch["actualTargetGeneration"], 2);
        let child_tid = mismatch["actualTargetId"].as_str().unwrap().to_string();
        assert_ne!(child_tid, parent_tid);
        assert!(mismatch["url"].as_str().unwrap_or("").ends_with("/child"));

        // Calling without expectedTargetGeneration executes on /child AND flags targetChanged + bumped generation
        let eval_child = browser
            .evaluate_or_action(
                "yo_browser_evaluate",
                &json!({
                    "sessionId": sid_exceed,
                    "expression": "location.pathname"
                }),
            )
            .await
            .unwrap();
        assert_eq!(eval_child["ok"], true);
        assert_eq!(eval_child["value"], "/child");
        assert_eq!(eval_child["targetId"], child_tid);
        assert_eq!(eval_child["targetGeneration"], 2);
        assert_eq!(eval_child["targetChanged"], true);
        assert_eq!(eval_child["targetChangedSinceLastAction"], true);
        assert_eq!(eval_child["previousTargetId"], parent_tid);
        assert!(eval_child["url"].as_str().unwrap_or("").ends_with("/child"));
        assert_eq!(child_hits.load(Ordering::SeqCst), hits_before + 1);

        // Subsequent get_content with updated expectedTargetGeneration: 2 succeeds with targetChanged: false
        let content_child = browser
            .evaluate_or_action(
                "yo_browser_get_content",
                &json!({
                    "sessionId": sid_exceed,
                    "expectedTargetGeneration": 2
                }),
            )
            .await
            .unwrap();
        assert_eq!(content_child["ok"], true);
        assert_eq!(content_child["targetGeneration"], 2);
        assert_eq!(content_child["targetChanged"], false);
        assert!(
            content_child["url"]
                .as_str()
                .unwrap_or("")
                .ends_with("/child")
        );

        // (e) Non-popup click stays fast (not blindly slowed to 1000ms)
        {
            let sid_fast = "b09-nopopup";
            browser
                .evaluate_or_action(
                    "yo_browser_navigate",
                    &json!({ "sessionId": sid_fast, "url": format!("{base}/nopopup") }),
                )
                .await
                .unwrap();
            let t0 = Instant::now();
            let fast_click = browser
                .evaluate_or_action(
                    "yo_browser_click",
                    &json!({ "sessionId": sid_fast, "x": 22, "y": 22 }),
                )
                .await
                .unwrap();
            let elapsed = t0.elapsed();
            assert_eq!(fast_click["ok"], true);
            assert_eq!(fast_click["openedNewPage"], false);
            assert_eq!(fast_click["targetChanged"], false);
            assert_eq!(fast_click["targetGeneration"], 1);
            assert_eq!(fast_click["settled"], true);
            assert!(
                elapsed < Duration::from_millis(600),
                "Non-popup click should stay fast, took {elapsed:?}"
            );
            let clicks = browser
                .evaluate_or_action(
                    "yo_browser_evaluate",
                    &json!({ "sessionId": sid_fast, "expression": "window.__clicks" }),
                )
                .await
                .unwrap();
            assert_eq!(clicks["value"], 1);
            browser.destroy_session(sid_fast).await;
        }

        // (f) Nested popup (/child -> /grandchild -> window.close() fallback to /child)
        let click_gc = browser
            .evaluate_or_action(
                "yo_browser_click",
                &json!({ "sessionId": sid_exceed, "x": 22, "y": 22 }),
            )
            .await
            .unwrap();
        assert_eq!(click_gc["openedNewPage"], true);
        assert_eq!(click_gc["targetGeneration"], 3);
        assert_eq!(click_gc["previousTargetId"], child_tid);
        assert!(
            click_gc["url"]
                .as_str()
                .unwrap_or("")
                .ends_with("/grandchild")
        );

        // Close /grandchild -> must fall back to /child and bump generation 3 -> 4
        let close_gc = browser
            .evaluate_or_action(
                "yo_browser_click",
                &json!({ "sessionId": sid_exceed, "x": 22, "y": 22 }),
            )
            .await
            .unwrap();
        assert_eq!(close_gc["ok"], true);
        // Wait briefly in case window.close() targetDestroyed arrives right after click
        let fb_deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let probe = browser
                .evaluate_or_action(
                    "yo_browser_evaluate",
                    &json!({
                        "sessionId": sid_exceed,
                        "expression": "location.pathname",
                        "expectedTargetGeneration": 3
                    }),
                )
                .await
                .unwrap();
            if probe["reason"] == "target_changed" && probe["actualTargetGeneration"] == 4 {
                assert_eq!(probe["actualTargetId"], child_tid);
                assert!(probe["url"].as_str().unwrap_or("").ends_with("/child"));
                break;
            }
            assert!(
                Instant::now() < fb_deadline,
                "Expected fallback to /child at generation 4, got: {probe}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let after_fb = browser
            .evaluate_or_action(
                "yo_browser_evaluate",
                &json!({
                    "sessionId": sid_exceed,
                    "expression": "location.pathname",
                    "expectedTargetGeneration": 4
                }),
            )
            .await
            .unwrap();
        assert_eq!(after_fb["ok"], true);
        assert_eq!(after_fb["value"], "/child");
        assert_eq!(after_fb["targetId"], child_tid);
        assert_eq!(after_fb["targetGeneration"], 4);

        // Verify isolated second session is 100% unaffected
        let other_eval = browser
            .evaluate_or_action(
                "yo_browser_evaluate",
                &json!({
                    "sessionId": "b09-other",
                    "expression": "location.pathname",
                    "expectedTargetId": other_tid,
                    "expectedTargetGeneration": 1
                }),
            )
            .await
            .unwrap();
        assert_eq!(other_eval["ok"], true);
        assert_eq!(other_eval["value"], "/other");
        assert_eq!(other_eval["targetId"], other_tid);
        assert_eq!(other_eval["targetGeneration"], 1);
        assert_eq!(other_eval["targetChanged"], false);

        browser.destroy_session(sid_exceed).await;
        browser.destroy_session("b09-other").await;
    }

    // === B10 Live Chrome Coordinate-Targeted Multi-Column Scroll Tests ===

    #[tokio::test]
    async fn live_chrome_b10_coordinate_targeted_multi_column_scroll_and_bounds() {
        let _chrome = LIVE_CHROME_TEST.lock().await;
        if BrowserService::detect_chromium_binary().is_none() {
            return;
        }
        use axum::routing::get;

        let html = r#"<!doctype html><html><head><title>MultiCol</title>
<style>
  html, body { margin: 0; padding: 0; width: 100vw; height: 100vh; overflow: hidden; }
  #left-sidebar { position: fixed; left: 0; top: 0; width: 190px; height: 290px; overflow-y: auto; border: 1px solid #aaa; }
  #center-pane { position: fixed; left: 220px; top: 0; width: 560px; height: 100vh; overflow: hidden; }
  #right-sidebar { position: fixed; left: 820px; top: 0; width: 200px; height: 290px; overflow-y: auto; overflow-x: auto; border: 1px solid #aaa; }
</style></head>
<body>
  <div id="left-sidebar"><div style="height: 2000px; width: 150px;">Left tall list</div></div>
  <div id="center-pane">Non-scrollable center</div>
  <div id="right-sidebar"><div style="height: 2000px; width: 1200px;">Right tall & wide list</div></div>
</body></html>"#;

        let app = axum::Router::new().route(
            "/cols",
            get(move || async move {
                (
                    [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    html,
                )
            }),
        );

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let url = format!("http://127.0.0.1:{port}/cols");

        let tmp = tempfile::tempdir().unwrap();
        let (browser, _) = make_test_browser(tmp.path());
        let sid = "b10-main";
        let sid_other = "b10-other";

        browser
            .evaluate_or_action(
                "yo_browser_navigate",
                &json!({ "sessionId": sid, "url": url }),
            )
            .await
            .unwrap();
        browser
            .evaluate_or_action(
                "yo_browser_navigate",
                &json!({ "sessionId": sid_other, "url": url }),
            )
            .await
            .unwrap();

        // 1. Omitting x/y hits non-scrollable center -> deltaAppliedY: 0, scrolled: false
        let center_scroll = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "deltaY": 350 }),
            )
            .await
            .unwrap();
        assert_eq!(center_scroll["ok"], true);
        assert_eq!(center_scroll["scrolled"], false);
        assert_eq!(center_scroll["moved"], false);
        assert_eq!(center_scroll["deltaAppliedY"], 0);

        // 2. Left sidebar (x: 70, y: 100) scrolls ONLY #left-sidebar by 350
        let left_scroll = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": 70, "y": 100, "deltaY": 350 }),
            )
            .await
            .unwrap();
        assert_eq!(left_scroll["ok"], true);
        assert_eq!(left_scroll["target"], "container");
        assert_eq!(left_scroll["scrolled"], true);
        assert_eq!(left_scroll["deltaAppliedY"], 350);
        assert_eq!(left_scroll["container"]["id"], "left-sidebar");
        assert_eq!(left_scroll["atTop"], false);

        let dom_after_left = browser
            .evaluate_or_action(
                "yo_browser_evaluate",
                &json!({
                    "sessionId": sid,
                    "expression": "({ left: document.getElementById('left-sidebar').scrollTop, right: document.getElementById('right-sidebar').scrollTop })"
                }),
            )
            .await
            .unwrap();
        assert_eq!(dom_after_left["value"]["left"], 350);
        assert_eq!(dom_after_left["value"]["right"], 0);

        // 3. Right sidebar (x: 900, y: 100) scrolls ONLY #right-sidebar by 350
        let right_scroll = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": 900, "y": 100, "deltaY": 350 }),
            )
            .await
            .unwrap();
        assert_eq!(right_scroll["ok"], true);
        assert_eq!(right_scroll["target"], "container");
        assert_eq!(right_scroll["scrolled"], true);
        assert_eq!(right_scroll["deltaAppliedY"], 350);
        assert_eq!(right_scroll["container"]["id"], "right-sidebar");

        let dom_after_right = browser
            .evaluate_or_action(
                "yo_browser_evaluate",
                &json!({
                    "sessionId": sid,
                    "expression": "({ left: document.getElementById('left-sidebar').scrollTop, right: document.getElementById('right-sidebar').scrollTop })"
                }),
            )
            .await
            .unwrap();
        assert_eq!(dom_after_right["value"]["left"], 350);
        assert_eq!(dom_after_right["value"]["right"], 350);

        // 4. Negative scroll back to top + top boundary + bottom boundary on #left-sidebar
        let left_up = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": 70, "y": 100, "deltaY": -500 }),
            )
            .await
            .unwrap();
        assert_eq!(left_up["scrolled"], true);
        assert_eq!(left_up["atTop"], true);

        let left_past_top = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": 70, "y": 100, "deltaY": -150 }),
            )
            .await
            .unwrap();
        assert_eq!(left_past_top["scrolled"], false);
        assert_eq!(left_past_top["atTop"], true);
        assert_eq!(left_past_top["deltaAppliedY"], 0);

        let left_to_bottom = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": 70, "y": 100, "deltaY": 5000 }),
            )
            .await
            .unwrap();
        assert_eq!(left_to_bottom["scrolled"], true);
        assert_eq!(left_to_bottom["atBottom"], true);

        let left_past_bottom = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": 70, "y": 100, "deltaY": 200 }),
            )
            .await
            .unwrap();
        assert_eq!(left_past_bottom["scrolled"], false);
        assert_eq!(left_past_bottom["atBottom"], true);
        assert_eq!(left_past_bottom["deltaAppliedY"], 0);

        // 5. Horizontal scroll + boundaries on #right-sidebar
        let right_h_left_bound = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": 900, "y": 100, "deltaX": -150 }),
            )
            .await
            .unwrap();
        assert_eq!(right_h_left_bound["scrolled"], false);
        assert_eq!(right_h_left_bound["atLeft"], true);
        assert_eq!(right_h_left_bound["deltaAppliedX"], 0);

        let right_h_move = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": 900, "y": 100, "deltaX": 250 }),
            )
            .await
            .unwrap();
        assert_eq!(right_h_move["scrolled"], true);
        assert_eq!(right_h_move["target"], "container");
        assert_eq!(right_h_move["deltaAppliedX"], 250);
        assert_eq!(right_h_move["atLeft"], false);

        let right_h_end = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": 900, "y": 100, "deltaX": 3000 }),
            )
            .await
            .unwrap();
        assert_eq!(right_h_end["scrolled"], true);
        assert_eq!(right_h_end["atRight"], true);

        let right_h_past_end = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": 900, "y": 100, "deltaX": 150 }),
            )
            .await
            .unwrap();
        assert_eq!(right_h_past_end["scrolled"], false);
        assert_eq!(right_h_past_end["atRight"], true);
        assert_eq!(right_h_past_end["deltaAppliedX"], 0);

        // 6. Out-of-bounds coordinates return explicit structured error without dispatching scroll
        let oob_neg = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": -10, "y": 50, "deltaY": 200 }),
            )
            .await
            .unwrap();
        assert_eq!(oob_neg["ok"], false);
        assert_eq!(oob_neg["isError"], true);
        assert_eq!(oob_neg["reason"], "coordinates_out_of_bounds");
        assert_eq!(oob_neg["dispatched"], false);
        assert_eq!(oob_neg["scrolled"], false);

        let oob_high = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": 5000, "y": 50, "deltaY": 200 }),
            )
            .await
            .unwrap();
        assert_eq!(oob_high["ok"], false);
        assert_eq!(oob_high["isError"], true);
        assert_eq!(oob_high["reason"], "coordinates_out_of_bounds");
        assert_eq!(oob_high["dispatched"], false);

        let invalid_coord = browser
            .evaluate_or_action(
                "yo_browser_scroll",
                &json!({ "sessionId": sid, "x": "not-a-number", "y": 50, "deltaY": 200 }),
            )
            .await
            .unwrap();
        assert_eq!(invalid_coord["ok"], false);
        assert_eq!(invalid_coord["isError"], true);
        assert_eq!(invalid_coord["reason"], "invalid_coordinates");

        // 7. Second isolated session is completely unaffected
        let other_dom = browser
            .evaluate_or_action(
                "yo_browser_evaluate",
                &json!({
                    "sessionId": sid_other,
                    "expression": "({ left: document.getElementById('left-sidebar').scrollTop, rightTop: document.getElementById('right-sidebar').scrollTop, rightLeft: document.getElementById('right-sidebar').scrollLeft })"
                }),
            )
            .await
            .unwrap();
        assert_eq!(other_dom["value"]["left"], 0);
        assert_eq!(other_dom["value"]["rightTop"], 0);
        assert_eq!(other_dom["value"]["rightLeft"], 0);

        browser.destroy_session(sid).await;
        browser.destroy_session(sid_other).await;
    }
}
