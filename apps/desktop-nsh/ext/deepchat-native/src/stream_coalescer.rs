use serde_json::{Value, json};
use std::collections::HashMap;
use tokio::time::{Duration, Instant};

pub const COALESCE_WINDOW: Duration = Duration::from_millis(16);
pub const TERMINAL_FLUSH_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
struct PendingTerminal {
    seq: u64,
    channel: String,
    name: String,
    target_window_id: Option<i64>,
    terminal_id: String,
    offset: Option<u64>,
    data: String,
}

#[derive(Debug)]
pub struct StreamCoalescer {
    pending_streams: HashMap<String, Value>,
    pending_terminals: HashMap<String, PendingTerminal>,
    last_flush: Instant,
}

impl Default for StreamCoalescer {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamCoalescer {
    pub fn new() -> Self {
        Self {
            pending_streams: HashMap::new(),
            pending_terminals: HashMap::new(),
            last_flush: Instant::now(),
        }
    }

    pub fn has_pending(&self) -> bool {
        !self.pending_streams.is_empty() || !self.pending_terminals.is_empty()
    }

    pub fn push(&mut self, event: Value) -> Vec<Value> {
        let name = event.get("name").and_then(Value::as_str).unwrap_or("");
        match name {
            "chat.stream.updated" => self.push_stream_update(event),
            "chat.stream.completed" | "chat.stream.failed" => {
                // Always flush pending stream updates before emitting terminal stream events.
                let mut out = self.flush_all();
                out.push(event);
                out
            }
            "terminal.data" | "terminal.output" => self.push_terminal_data(event),
            "terminal.exit" | "terminal.closed" => {
                let mut out = self.flush_all();
                out.push(event);
                out
            }
            _ => vec![event],
        }
    }

    fn push_stream_update(&mut self, event: Value) -> Vec<Value> {
        let payload = event.get("payload");
        let session_id = payload
            .and_then(|p| p.get("sessionId").or_else(|| p.get("conversationId")))
            .and_then(Value::as_str)
            .unwrap_or("default");
        let request_id = payload
            .and_then(|p| p.get("requestId").or_else(|| p.get("messageId")))
            .and_then(Value::as_str)
            .unwrap_or("default");
        let is_terminal = payload
            .and_then(|p| {
                p.get("done")
                    .or_else(|| p.get("finished"))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false)
            || payload
                .and_then(|p| p.get("status").and_then(Value::as_str))
                .map(|s| matches!(s, "completed" | "error" | "stopped" | "aborted"))
                .unwrap_or(false);

        let key = format!("{session_id}:{request_id}");
        self.pending_streams.insert(key, event);

        if is_terminal || self.last_flush.elapsed() >= COALESCE_WINDOW {
            self.flush_all()
        } else {
            Vec::new()
        }
    }

    fn push_terminal_data(&mut self, event: Value) -> Vec<Value> {
        let payload = match event.get("payload") {
            Some(p) => p,
            None => return vec![event],
        };
        let terminal_id = match payload
            .get("terminalId")
            .or_else(|| payload.get("id"))
            .and_then(Value::as_str)
        {
            Some(id) => id.to_string(),
            None => return vec![event],
        };
        let chunk = match payload
            .get("data")
            .or_else(|| payload.get("chunk"))
            .and_then(Value::as_str)
        {
            Some(s) => s,
            None => return vec![event],
        };
        let seq = event.get("seq").and_then(Value::as_u64).unwrap_or(0);
        let channel = event
            .get("channel")
            .and_then(Value::as_str)
            .unwrap_or("deepchat:event")
            .to_string();
        let name = event
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("terminal.output")
            .to_string();
        let offset = payload.get("offset").and_then(Value::as_u64);
        let target_window_id = event.get("targetWindowId").and_then(Value::as_i64);

        // Enforce Zod `TERMINAL_OUTPUT_CHUNK_MAX` (65,536 UTF-16 code units):
        // Flush any buffered output BEFORE appending if combining would exceed the contract limit.
        let mut flushed = Vec::new();
        let chunk_utf16 = chunk.encode_utf16().count();
        if let Some(existing) = self.pending_terminals.get(&terminal_id) {
            let cur_utf16 = existing.data.encode_utf16().count();
            if cur_utf16 > 0 && cur_utf16 + chunk_utf16 > TERMINAL_FLUSH_BYTES {
                flushed.extend(self.flush_all());
            }
        }

        if chunk_utf16 > TERMINAL_FLUSH_BYTES {
            // Split oversized single chunk on UTF-8 char boundaries into <=65,536 UTF-16 slices.
            let mut slice_offset = offset;
            let mut cur = String::new();
            let mut cur_u16 = 0usize;
            for ch in chunk.chars() {
                let ch_u16 = ch.len_utf16();
                if cur_u16 + ch_u16 > TERMINAL_FLUSH_BYTES && !cur.is_empty() {
                    let mut p = json!({ "terminalId": terminal_id, "data": cur });
                    if let Some(off) = slice_offset {
                        p["offset"] = json!(off);
                        slice_offset = Some(off + cur_u16 as u64);
                    }
                    flushed.push(json!({
                        "type": "event",
                        "seq": seq,
                        "channel": channel,
                        "name": name,
                        "payload": p,
                        "targetWindowId": target_window_id,
                    }));
                    cur = String::new();
                    cur_u16 = 0;
                }
                cur.push(ch);
                cur_u16 += ch_u16;
            }
            if !cur.is_empty() {
                let mut p = json!({ "terminalId": terminal_id, "data": cur });
                if let Some(off) = slice_offset {
                    p["offset"] = json!(off);
                }
                flushed.push(json!({
                    "type": "event",
                    "seq": seq,
                    "channel": channel,
                    "name": name,
                    "payload": p,
                    "targetWindowId": target_window_id,
                }));
            }
            return flushed;
        }

        let entry = self
            .pending_terminals
            .entry(terminal_id.clone())
            .or_insert_with(|| PendingTerminal {
                seq,
                channel,
                name,
                target_window_id,
                terminal_id,
                offset,
                data: String::new(),
            });
        entry.seq = seq;
        if entry.offset.is_none() {
            entry.offset = offset;
        }
        entry.data.push_str(chunk);

        if entry.data.encode_utf16().count() >= TERMINAL_FLUSH_BYTES
            || self.last_flush.elapsed() >= COALESCE_WINDOW
        {
            flushed.extend(self.flush_all());
        }
        flushed
    }

    pub fn flush_if_due(&mut self) -> Vec<Value> {
        if self.has_pending() && self.last_flush.elapsed() >= COALESCE_WINDOW {
            self.flush_all()
        } else {
            Vec::new()
        }
    }

    pub fn flush_all(&mut self) -> Vec<Value> {
        self.last_flush = Instant::now();
        let mut out = Vec::with_capacity(self.pending_streams.len() + self.pending_terminals.len());
        for (_, ev) in self.pending_streams.drain() {
            out.push(ev);
        }
        for (_, term) in self.pending_terminals.drain() {
            let mut payload = json!({
                "terminalId": term.terminal_id,
                "data": term.data,
            });
            if let Some(offset) = term.offset {
                payload["offset"] = json!(offset);
            }
            out.push(json!({
                "type": "event",
                "seq": term.seq,
                "channel": term.channel,
                "name": term.name,
                "payload": payload,
                "targetWindowId": term.target_window_id,
            }));
        }
        out.sort_by_key(|v| v.get("seq").and_then(Value::as_u64).unwrap_or(0));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn coalesces_high_frequency_stream_updates_and_flushes_immediately_on_terminal() {
        let mut coalescer = StreamCoalescer::new();
        for i in 1..=25u64 {
            let emitted = coalescer.push(json!({
                "type": "event",
                "seq": i,
                "channel": "deepchat:event",
                "name": "chat.stream.updated",
                "payload": { "sessionId": "s1", "requestId": "r1", "text": format!("chunk-{i}") }
            }));
            assert!(emitted.is_empty());
        }

        let terminal = coalescer.push(json!({
            "type": "event",
            "seq": 26,
            "channel": "deepchat:event",
            "name": "chat.stream.completed",
            "payload": { "sessionId": "s1", "requestId": "r1" }
        }));
        assert_eq!(terminal.len(), 2);
        assert_eq!(terminal[0]["payload"]["text"], "chunk-25");
        assert_eq!(terminal[1]["name"], "chat.stream.completed");
    }

    #[tokio::test(start_paused = true)]
    async fn concatenates_terminal_chunks_and_flushes_on_64kib_watermark() {
        let mut coalescer = StreamCoalescer::new();
        let chunk = "A".repeat(40 * 1024);
        assert!(
            coalescer
                .push(json!({
                    "type": "event",
                    "seq": 1,
                    "name": "terminal.output",
                    "payload": { "terminalId": "t1", "offset": 128, "data": chunk }
                }))
                .is_empty()
        );

        let flushed = coalescer.push(json!({
            "type": "event",
            "seq": 2,
            "name": "terminal.output",
            "payload": { "terminalId": "t1", "offset": 41088, "data": "B".repeat(30 * 1024) }
        }));
        // Must flush the first 40KiB BEFORE appending 30KiB so no frame exceeds 65,536 chars!
        assert_eq!(flushed.len(), 1);
        assert_eq!(flushed[0]["name"], "terminal.output");
        assert_eq!(flushed[0]["payload"]["offset"], 128);
        assert_eq!(
            flushed[0]["payload"]["data"].as_str().unwrap().len(),
            40 * 1024
        );
        assert!(coalescer.flush_if_due().is_empty());
        tokio::time::advance(COALESCE_WINDOW).await;
        let rest = coalescer.flush_if_due();
        assert_eq!(rest.len(), 1);
        assert_eq!(
            rest[0]["payload"]["data"].as_str().unwrap().len(),
            30 * 1024
        );
    }

    #[test]
    fn passes_low_frequency_events_through_without_delay() {
        let mut coalescer = StreamCoalescer::new();
        let ev = json!({ "type": "event", "seq": 9, "name": "sessions.updated", "payload": {} });
        let out = coalescer.push(ev.clone());
        assert_eq!(out, vec![ev]);
    }
}
