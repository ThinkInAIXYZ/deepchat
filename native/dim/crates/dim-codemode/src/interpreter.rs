use crate::{
    RUN_JS_TOOL,
    branch::CodeModeError,
    config::CodeModeConfig,
    discovery::{DiscoveryOptions, list_tools, schema_entries, search_tools, should_remind_schema},
    memory::{BoundedAllocator, SharedMemoryBudget},
};
use dim_agent_capabilities::{
    host::ToolExecutionContext,
    workspace_tools::tool_executor::{NestedGate, ToolExecutor},
};
use dim_agent_types::{
    JsonObject, ToolCall, ToolContent, ToolContentBlock, ToolDefinition, ToolEffect, ToolResult,
};
use rquickjs::{
    AsyncContext, AsyncRuntime, CaughtError, Coerced, Exception, Function, Object, Promise,
    Value as JsValue, context::EvalOptions, prelude::*,
};
use serde_json::{Value, json, value::RawValue};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::{self, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::Semaphore,
    time::{Instant, timeout_at},
};
use tokio_util::sync::CancellationToken;

const EFFECTS_WARNING: &str =
    "Some child calls may have completed; check their effects before retrying.";
const HOST_FILENAME: &str = "<codemode-host>";
const PROGRAM_FILENAME: &str = "program.js";
const PROGRAM_PREFIX: &str = "(function(tools) { return (async () => {";
const PROGRAM_SUFFIX: &str = "\n\n})(); })";
const MAX_EXCERPT_CHARS: usize = 160;

const RUN_PROGRAM: &str = r#"
(async function (__host, program) {
  const results = new WeakMap();
  const stringify = JSON.stringify;
  const resultText = (content) => {
    if (typeof content === "string") return content;
    if (Array.isArray(content)) {
      return content
        .map((block) => (block && (block.type === "text" || block.type === "attachment") ? block.text : ""))
        .join("\n");
    }
    return "";
  };
  const tools = {
    list: (options) => JSON.parse(__host.list(stringify(options ?? {}))),
    search: (query, options) =>
      JSON.parse(__host.search(query === undefined || query === null ? "" : String(query), stringify(options ?? {}))),
    schema: (names) => {
      const requested = Array.isArray(names)
        ? names.map((item) => String(item))
        : names === undefined || names === null
          ? []
          : [String(names)];
      return JSON.parse(__host.schema(stringify(requested)));
    },
    call: async (name, args) => {
      const callSite = new Error();
      const json = await __host.call(String(name), JSON.stringify(args ?? {}));
      const invalidate = (operation) => (...args) => {
        const changed = operation(...args);
        if (changed) handler.modified = true;
        return changed;
      };
      const handler = {
        __proto__: null,
        modified: false,
        defineProperty: invalidate(Reflect.defineProperty),
        deleteProperty: invalidate(Reflect.deleteProperty),
        setPrototypeOf: invalidate(Reflect.setPrototypeOf),
        preventExtensions: invalidate(Reflect.preventExtensions),
      };
      const value = JSON.parse(json, (_, item) =>
        item !== null && typeof item === "object" ? new Proxy(item, handler) : item
      );
      if (value.isError) {
        const error = new Error(value.message || resultText(value.content) || "tool failed");
        error.name = "ToolCallError";
        error.code = value.error || "tool_error";
        if (value.structuredContent !== undefined) error.data = value.structuredContent;
        if (callSite.stack) error.stack = callSite.stack;
        throw error;
      }
      results.set(value, handler);
      return value;
    },
  };
  const output = await program(tools);
  return stringify(output === undefined ? null : output, (_, item) =>
    results.get(item)?.modified === false ? {content: item.content} : item
  );
})
"#;

pub(crate) async fn run_program(
    executor: Arc<ToolExecutor>,
    config: Arc<CodeModeConfig>,
    memory: Arc<SharedMemoryBudget>,
    outer_call_id: String,
    code: String,
    context: ToolExecutionContext,
    cancel: CancellationToken,
) -> Result<ToolResult, CodeModeError> {
    debug_assert!(config.validate().is_ok());
    let timeout = Duration::from_millis(config.max_runtime_ms);
    let max_calls = config.max_calls;
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| CodeModeError::Runtime {
            message: "Code Mode deadline overflowed system clock".into(),
        })?;

    let definitions = match executor.definitions(&context.request_id) {
        Ok(definitions) => definitions
            .into_iter()
            .filter(|tool| tool.name != RUN_JS_TOOL)
            .collect::<Vec<_>>(),
        Err(message) => return Ok(ToolResult::error(message)),
    };
    let definitions_by_name = Arc::new(
        definitions
            .iter()
            .map(|tool| (tool.name.clone(), tool.clone()))
            .collect::<HashMap<_, _>>(),
    );
    let definitions = Arc::new(definitions);
    let calls = Arc::new(AtomicU64::new(0));
    let parallel = Arc::new(Semaphore::new(config.max_parallel_calls));
    let child_cancel = cancel.child_token();
    let gate = match ToolExecutor::open(
        &executor,
        outer_call_id,
        context.clone(),
        child_cancel.clone(),
    ) {
        Ok(gate) => gate,
        Err(error) => return Ok(ToolResult::error(error.to_string())),
    };

    let runtime = AsyncRuntime::new_with_alloc(BoundedAllocator::new(memory)).map_err(|error| {
        CodeModeError::Runtime {
            message: format!("runtime: {error}"),
        }
    })?;
    runtime.set_memory_limit(config.max_memory_bytes).await;
    let interrupted = child_cancel.clone();
    runtime
        .set_interrupt_handler(Some(Box::new(move || {
            instant_passed(deadline) || interrupted.is_cancelled()
        })))
        .await;

    let context_handle =
        AsyncContext::full(&runtime)
            .await
            .map_err(|error| CodeModeError::Runtime {
                message: format!("context: {error}"),
            })?;
    let output_limit = config.max_output_bytes;
    let images = Arc::new(Mutex::new(HashSet::new()));
    let child_images = images.clone();
    let cancel_after = cancel.clone();
    let calls_after = calls.clone();
    let gate_after = gate.clone();
    let child_cancel_after = child_cancel.clone();
    let source = Arc::new(code);
    let run_source = source.clone();
    let run = context_handle.async_with(async move |ctx| {
        let host_tools = Object::new(ctx.clone()).map_err(js_error)?;

        let list_definitions = definitions.clone();
        let list_config = config.clone();
        let list = Function::new(
            ctx.clone(),
            move |js_ctx: rquickjs::Ctx<'_>, options_json: String| -> rquickjs::Result<String> {
                let options = parse_options(&js_ctx, "list", &options_json)?;
                let page = list_tools(&list_definitions, options, &list_config)
                    .map_err(|message| Exception::throw_message(&js_ctx, &message))?;
                Ok(serde_json::to_string(&page).expect("discovery page serializes"))
            },
        )
        .map_err(js_error)?;
        host_tools.set("list", list).map_err(js_error)?;

        let search_definitions = definitions.clone();
        let search_config = config.clone();
        let search = Function::new(
            ctx.clone(),
            move |js_ctx: rquickjs::Ctx<'_>,
                  query: String,
                  options_json: String|
                  -> rquickjs::Result<String> {
                let options = parse_options(&js_ctx, "search", &options_json)?;
                let page = search_tools(&search_definitions, &query, options, &search_config)
                    .map_err(|message| Exception::throw_message(&js_ctx, &message))?;
                Ok(serde_json::to_string(&page).expect("discovery page serializes"))
            },
        )
        .map_err(js_error)?;
        host_tools.set("search", search).map_err(js_error)?;

        let schema_definitions = definitions.clone();
        let schema = Function::new(
            ctx.clone(),
            move |js_ctx: rquickjs::Ctx<'_>, names_json: String| -> rquickjs::Result<String> {
                let names = serde_json::from_str::<Vec<String>>(&names_json).map_err(|error| {
                    Exception::throw_message(&js_ctx, &format!("invalid schema names: {error}"))
                })?;
                let entries = schema_entries(&schema_definitions, &names)
                    .map_err(|message| Exception::throw_message(&js_ctx, &message))?;
                Ok(serde_json::to_string(&entries).expect("schema entries serialize"))
            },
        )
        .map_err(js_error)?;
        host_tools.set("schema", schema).map_err(js_error)?;

        let call_scope = CallScope {
            gate: gate.clone(),
            cancel: child_cancel.clone(),
            count: calls.clone(),
            parallel: parallel.clone(),
            definitions: definitions_by_name.clone(),
            deadline,
            max_calls,
            single_limit: config.max_single_result_bytes,
            images: child_images,
        };
        let call = Function::new(
            ctx.clone(),
            Async(move |name: String, arguments: String| {
                call_nested_tool(call_scope.clone(), name, arguments)
            }),
        )
        .map_err(js_error)?;
        host_tools.set("call", call).map_err(js_error)?;

        let runner: Function = ctx
            .eval_with_options(RUN_PROGRAM, eval_options(HOST_FILENAME))
            .map_err(js_error)?;
        let program: Function = ctx
            .eval_with_options(
                format!("{PROGRAM_PREFIX}{run_source}{PROGRAM_SUFFIX}"),
                eval_options(PROGRAM_FILENAME),
            )
            .map_err(|error| format_js_error(&ctx, error, &run_source))?;
        let promise: Promise = runner
            .call((host_tools, program))
            .map_err(|error| format_js_error(&ctx, error, &run_source))?;
        match promise.into_future::<String>().await {
            Ok(output) => Ok(output),
            Err(error) => Err(format_js_error(&ctx, error, &run_source)),
        }
    });
    let result = tokio::select! {
        biased;
        _ = cancel_after.cancelled() => None,
        result = timeout_at(deadline, run) => result.ok(),
    };
    child_cancel_after.cancel();
    gate_after.close().await;
    let effects = gate_after.effects();

    let result = match result {
        Some(Ok(outcome)) => Some(outcome),
        Some(Err(_)) if cancel_after.is_cancelled() || instant_passed(deadline) => None,
        Some(Err(error)) => Some(Err(job_error(&context_handle, &error, &source).await)),
        None => None,
    };

    match result {
        Some(Ok(output)) => Ok(if output.len() > output_limit {
            let warn = calls_after.load(Ordering::SeqCst) > 0 || !effects.is_empty();
            failure(
                format!("Code Mode output exceeds the {output_limit} byte limit"),
                effects,
                warn,
            )
        } else {
            with_effects(outer_result(output, &images.lock().unwrap()), effects)
        }),
        Some(Err(message)) => {
            let warn = calls_after.load(Ordering::SeqCst) > 0 || !effects.is_empty();
            if cancel_after.is_cancelled() {
                Ok(failure("Code Mode program cancelled", effects, warn))
            } else if instant_passed(deadline) {
                Ok(failure("Code Mode program timed out", effects, warn))
            } else {
                Ok(failure(
                    format!("Code Mode program failed: {message}"),
                    effects,
                    warn,
                ))
            }
        }
        None => {
            let warn = calls_after.load(Ordering::SeqCst) > 0 || !effects.is_empty();
            if cancel_after.is_cancelled() {
                Ok(failure("Code Mode program cancelled", effects, warn))
            } else {
                Ok(failure("Code Mode program timed out", effects, warn))
            }
        }
    }
}

#[derive(Clone)]
struct CallScope {
    gate: Arc<dyn NestedGate>,
    cancel: CancellationToken,
    count: Arc<AtomicU64>,
    parallel: Arc<Semaphore>,
    definitions: Arc<HashMap<String, ToolDefinition>>,
    deadline: Instant,
    max_calls: u64,
    single_limit: usize,
    images: Arc<Mutex<HashSet<[u8; 32]>>>,
}

async fn call_nested_tool(
    scope: CallScope,
    name: String,
    arguments: String,
) -> rquickjs::Result<String> {
    let index = scope.count.fetch_add(1, Ordering::SeqCst);
    if index >= scope.max_calls {
        return Ok(error_json(
            "call_limit",
            "the program exceeded its nested-call budget",
        ));
    }
    let Some(definition) = scope.definitions.get(&name) else {
        return Ok(error_json(
            "not_allowed",
            &format!(
                "Tool \"{name}\" is not in this request's Code Mode tool list. Call tools.list() or tools.search() to fetch available tools before calling."
            ),
        ));
    };
    let permit = tokio::select! {
        biased;
        _ = scope.cancel.cancelled() => {
            return Ok(error_json("cancelled", "the program stopped before the call started"));
        }
        _ = tokio::time::sleep_until(scope.deadline) => {
            return Ok(error_json("timeout", "the call budget expired before the call started"));
        }
        permit = scope.parallel.acquire() => match permit {
            Ok(permit) => permit,
            Err(_) => {
                return Ok(error_json("cancelled", "the program stopped before the call started"));
            }
        },
    };
    let input: JsonObject = match serde_json::from_str(&arguments) {
        Ok(input) => input,
        Err(error) => {
            drop(permit);
            return Ok(error_json(
                "invalid_arguments",
                &format!(
                    "{error}. Call tools.schema(\"{name}\") to inspect its inputSchema before retrying."
                ),
            ));
        }
    };
    let tool_name = name.clone();
    let call = ToolCall {
        id: uuid::Uuid::new_v4().to_string(),
        name,
        input,
    };
    let result = scope.gate.invoke(call).await;
    drop(permit);
    let mut result = match result {
        Ok(result) => result,
        Err(error) => return Ok(error_json("tool_error", &error.to_string())),
    };
    if should_remind_schema(definition, &arguments, &result) {
        append_schema_reminder(&mut result, &tool_name);
    }
    let mut writer = LimitedWriter {
        limit: scope.single_limit,
        bytes: Vec::new(),
    };
    if let Err(error) = serde_json::to_writer(&mut writer, &result) {
        return Ok(error_json(
            "result_too_large",
            &format!("the tool result exceeded the Code Mode per-call limit: {error}"),
        ));
    }
    let text = match String::from_utf8(writer.bytes) {
        Ok(text) => text,
        Err(error) => return Ok(error_json("invalid_result", &error.to_string())),
    };
    if result.is_error != Some(true)
        && let ToolContent::Blocks(blocks) = result.content
    {
        for block in blocks {
            if matches!(block, ToolContentBlock::Image { .. }) {
                let digest =
                    image_digest(serde_json::to_value(block).expect("image blocks serialize"));
                scope.images.lock().unwrap().insert(digest);
            }
        }
    }
    Ok(text)
}

fn image_digest(mut block: Value) -> [u8; 32] {
    block.sort_all_objects();
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &block).expect("hashing JSON cannot fail");
    digest.finalize().into()
}

const MAX_JSON_DEPTH: usize = 128;

fn outer_result(output: String, images: &HashSet<[u8; 32]>) -> ToolResult {
    if images.is_empty() || !output.contains("\"image\"") {
        return ToolResult::text(output);
    }
    let Some(matches) = find_matched_images(&output, images) else {
        return ToolResult::text(output);
    };
    if matches.is_empty() {
        return ToolResult::text(output);
    }
    let blocks = top_level_blocks(&output, &matches).unwrap_or_else(|| {
        let mut blocks = Vec::with_capacity(matches.len() * 2 + 1);
        let mut cursor = 0;
        for (start, end, block) in matches {
            if start > cursor {
                blocks.push(ToolContentBlock::Text {
                    text: output[cursor..start].to_owned(),
                });
            }
            blocks.push(block);
            cursor = end;
        }
        if cursor < output.len() {
            blocks.push(ToolContentBlock::Text {
                text: output[cursor..].to_owned(),
            });
        }
        blocks
    });
    ToolResult {
        content: ToolContent::Blocks(blocks),
        ..ToolResult::text("")
    }
}

fn top_level_blocks(
    output: &str,
    matches: &[(usize, usize, ToolContentBlock)],
) -> Option<Vec<ToolContentBlock>> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Projected<'a> {
        #[serde(borrow)]
        content: Vec<&'a RawValue>,
    }

    let trimmed = output.trim_start();
    let items = if trimmed.starts_with('[') {
        serde_json::from_str::<Vec<&RawValue>>(output).ok()?
    } else if trimmed.starts_with('{') {
        serde_json::from_str::<Projected>(output).ok()?.content
    } else {
        return None;
    };

    let base = output.as_ptr() as usize;
    let mut blocks = Vec::with_capacity(items.len());
    let mut match_index = 0;
    for item in items {
        let raw = item.get();
        let start = raw.as_ptr() as usize - base;
        let end = start + raw.len();
        if let Some((match_start, match_end, block)) = matches.get(match_index)
            && *match_start < end
        {
            if *match_start == start && *match_end == end {
                blocks.push(block.clone());
                match_index += 1;
                continue;
            }
            return None;
        }
        let block = match serde_json::from_str::<ToolContentBlock>(raw) {
            Ok(block @ ToolContentBlock::Text { .. }) => block,
            _ => ToolContentBlock::Text { text: raw.into() },
        };
        blocks.push(block);
    }
    (match_index == matches.len()).then_some(blocks)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArrayState {
    ValueOrEnd,
    CommaOrEnd,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ObjectState {
    KeyOrEnd,
    Key,
    Colon,
    CommaOrEnd,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ObjectKey {
    None,
    Type,
    Source,
    Other,
}

enum JsonFrame {
    Array {
        state: ArrayState,
    },
    Object {
        start: usize,
        state: ObjectState,
        field_count: usize,
        has_type_image: bool,
        source_is_flat_object: bool,
        has_nested_container: bool,
        current_key: ObjectKey,
    },
}

fn find_matched_images(
    output: &str,
    images: &HashSet<[u8; 32]>,
) -> Option<Vec<(usize, usize, ToolContentBlock)>> {
    let bytes = output.as_bytes();
    let mut stack: Vec<JsonFrame> = Vec::new();
    let mut matches = Vec::new();
    let mut pos = 0;
    let mut expecting_value = true;

    loop {
        while bytes
            .get(pos)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        {
            pos += 1;
        }

        if expecting_value {
            let byte = *bytes.get(pos)?;
            match byte {
                b'{' => {
                    if stack.len() >= MAX_JSON_DEPTH {
                        return None;
                    }
                    if let Some(JsonFrame::Object {
                        has_nested_container,
                        ..
                    }) = stack.last_mut()
                    {
                        *has_nested_container = true;
                    }
                    stack.push(JsonFrame::Object {
                        start: pos,
                        state: ObjectState::KeyOrEnd,
                        field_count: 0,
                        has_type_image: false,
                        source_is_flat_object: false,
                        has_nested_container: false,
                        current_key: ObjectKey::None,
                    });
                    pos += 1;
                    expecting_value = false;
                }
                b'[' => {
                    if stack.len() >= MAX_JSON_DEPTH {
                        return None;
                    }
                    if let Some(JsonFrame::Object {
                        has_nested_container,
                        ..
                    }) = stack.last_mut()
                    {
                        *has_nested_container = true;
                    }
                    stack.push(JsonFrame::Array {
                        state: ArrayState::ValueOrEnd,
                    });
                    pos += 1;
                    expecting_value = false;
                }
                b'"' => {
                    let end = scan_string(bytes, pos)?;
                    if let Some(JsonFrame::Object {
                        current_key,
                        has_type_image,
                        ..
                    }) = stack.last_mut()
                    {
                        if *current_key == ObjectKey::Type
                            && json_string_eq(&output[pos..end], "image")
                        {
                            *has_type_image = true;
                        }
                        *current_key = ObjectKey::None;
                    }
                    pos = end;
                    expecting_value = false;
                }
                b't' if bytes[pos..].starts_with(b"true") => {
                    clear_parent_key(&mut stack);
                    pos += 4;
                    expecting_value = false;
                }
                b'f' if bytes[pos..].starts_with(b"false") => {
                    clear_parent_key(&mut stack);
                    pos += 5;
                    expecting_value = false;
                }
                b'n' if bytes[pos..].starts_with(b"null") => {
                    clear_parent_key(&mut stack);
                    pos += 4;
                    expecting_value = false;
                }
                b'-' | b'0'..=b'9' => {
                    pos = scan_number(bytes, pos)?;
                    clear_parent_key(&mut stack);
                    expecting_value = false;
                }
                _ => return None,
            }
            continue;
        }

        match stack.last_mut() {
            None => return (pos == bytes.len()).then_some(matches),
            Some(JsonFrame::Array { state }) => match *state {
                ArrayState::ValueOrEnd => {
                    if bytes.get(pos) == Some(&b']') {
                        pos += 1;
                        stack.pop();
                        clear_parent_key(&mut stack);
                    } else {
                        *state = ArrayState::CommaOrEnd;
                        expecting_value = true;
                    }
                }
                ArrayState::CommaOrEnd => match bytes.get(pos) {
                    Some(&b',') => {
                        pos += 1;
                        expecting_value = true;
                    }
                    Some(&b']') => {
                        pos += 1;
                        stack.pop();
                        clear_parent_key(&mut stack);
                    }
                    _ => return None,
                },
            },
            Some(JsonFrame::Object {
                state,
                field_count,
                current_key,
                ..
            }) => match *state {
                ObjectState::KeyOrEnd => match bytes.get(pos) {
                    Some(&b'}') => {
                        pos += 1;
                        finish_object(output, pos, images, &mut stack, &mut matches);
                    }
                    Some(&b'"') => {
                        let end = scan_string(bytes, pos)?;
                        *field_count += 1;
                        *current_key = classify_object_key(&output[pos..end]);
                        pos = end;
                        *state = ObjectState::Colon;
                    }
                    _ => return None,
                },
                ObjectState::Key => {
                    if bytes.get(pos) != Some(&b'"') {
                        return None;
                    }
                    let end = scan_string(bytes, pos)?;
                    *field_count += 1;
                    *current_key = classify_object_key(&output[pos..end]);
                    pos = end;
                    *state = ObjectState::Colon;
                }
                ObjectState::Colon => {
                    if bytes.get(pos) != Some(&b':') {
                        return None;
                    }
                    pos += 1;
                    *state = ObjectState::CommaOrEnd;
                    expecting_value = true;
                }
                ObjectState::CommaOrEnd => match bytes.get(pos) {
                    Some(&b',') => {
                        pos += 1;
                        *state = ObjectState::Key;
                    }
                    Some(&b'}') => {
                        pos += 1;
                        finish_object(output, pos, images, &mut stack, &mut matches);
                    }
                    _ => return None,
                },
            },
        }
    }
}

fn clear_parent_key(stack: &mut [JsonFrame]) {
    if let Some(JsonFrame::Object { current_key, .. }) = stack.last_mut() {
        *current_key = ObjectKey::None;
    }
}

fn finish_object(
    output: &str,
    end: usize,
    images: &HashSet<[u8; 32]>,
    stack: &mut Vec<JsonFrame>,
    matches: &mut Vec<(usize, usize, ToolContentBlock)>,
) {
    let Some(JsonFrame::Object {
        start,
        field_count,
        has_type_image,
        source_is_flat_object,
        has_nested_container,
        ..
    }) = stack.pop()
    else {
        return;
    };
    if field_count == 2
        && has_type_image
        && source_is_flat_object
        && let Some(block) = match_image_block(&output[start..end], images)
    {
        matches.push((start, end, block));
    }
    if let Some(JsonFrame::Object {
        current_key,
        source_is_flat_object: parent_source_is_flat_object,
        ..
    }) = stack.last_mut()
    {
        if *current_key == ObjectKey::Source && !has_nested_container {
            *parent_source_is_flat_object = true;
        }
        *current_key = ObjectKey::None;
    }
}

fn match_image_block(slice: &str, images: &HashSet<[u8; 32]>) -> Option<ToolContentBlock> {
    let block = match serde_json::from_str::<ToolContentBlock>(slice) {
        Ok(block @ ToolContentBlock::Image { .. }) => block,
        _ => return None,
    };
    let value = serde_json::from_str::<Value>(slice).ok()?;
    images.contains(&image_digest(value)).then_some(block)
}

fn classify_object_key(raw: &str) -> ObjectKey {
    if json_string_eq(raw, "type") {
        ObjectKey::Type
    } else if json_string_eq(raw, "source") {
        ObjectKey::Source
    } else {
        ObjectKey::Other
    }
}

fn json_string_eq(raw: &str, target: &str) -> bool {
    let inner = &raw[1..raw.len() - 1];
    if !inner.as_bytes().contains(&b'\\') {
        inner == target
    } else {
        serde_json::from_str::<String>(raw).is_ok_and(|decoded| decoded == target)
    }
}

fn scan_string(bytes: &[u8], start: usize) -> Option<usize> {
    debug_assert_eq!(bytes.get(start), Some(&b'"'));
    let mut index = start + 1;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'"' => return Some(index + 1),
            b'\\' => {
                index += 1;
                match *bytes.get(index)? {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => index += 1,
                    b'u' => {
                        let hex = bytes.get(index + 1..index + 5)?;
                        if !hex.iter().all(u8::is_ascii_hexdigit) {
                            return None;
                        }
                        index += 5;
                    }
                    _ => return None,
                }
            }
            0x00..=0x1f => return None,
            _ => index += 1,
        }
    }
    None
}

fn scan_number(bytes: &[u8], start: usize) -> Option<usize> {
    let mut index = start;
    if bytes.get(index) == Some(&b'-') {
        index += 1;
    }
    match *bytes.get(index)? {
        b'0' => index += 1,
        b'1'..=b'9' => {
            index += 1;
            while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                index += 1;
            }
        }
        _ => return None,
    }
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        if !bytes.get(index).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
    }
    if matches!(bytes.get(index), Some(b'e' | b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+' | b'-')) {
            index += 1;
        }
        if !bytes.get(index).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
    }
    Some(index)
}

struct LimitedWriter {
    limit: usize,
    bytes: Vec<u8>,
}

impl Write for LimitedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.bytes.len().saturating_add(bytes.len()) > self.limit {
            return Err(io::Error::other("per-child result limit"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn with_effects(mut result: ToolResult, effects: Vec<ToolEffect>) -> ToolResult {
    if !effects.is_empty() {
        result.effects = Some(effects);
    }
    result
}

fn failure(message: impl Into<String>, effects: Vec<ToolEffect>, warn: bool) -> ToolResult {
    let message = message.into();
    let text = if warn {
        format!("{message}\n{EFFECTS_WARNING}")
    } else {
        message
    };
    with_effects(ToolResult::error(text), effects)
}

fn instant_passed(deadline: Instant) -> bool {
    Instant::now() >= deadline
}

fn parse_options(
    ctx: &rquickjs::Ctx<'_>,
    operation: &str,
    raw: &str,
) -> rquickjs::Result<DiscoveryOptions> {
    serde_json::from_str::<DiscoveryOptions>(raw).map_err(|error| {
        Exception::throw_message(ctx, &format!("invalid {operation} options: {error}"))
    })
}

fn eval_options(filename: &str) -> EvalOptions {
    let mut options = EvalOptions::default();
    options.filename = Some(filename.to_owned());
    options
}

fn js_error(error: rquickjs::Error) -> String {
    error.to_string()
}

async fn job_error(context: &AsyncContext, error: &rquickjs::JobError, code: &str) -> String {
    context
        .with(|ctx| match error.into_value(&ctx) {
            Ok(value) => {
                let caught = value
                    .as_object()
                    .and_then(|object| Exception::from_object(object.clone()))
                    .map(CaughtError::Exception)
                    .unwrap_or(CaughtError::Value(value));
                format_caught_error(caught, code)
            }
            Err(_) => error.to_string(),
        })
        .await
}

fn format_js_error(ctx: &rquickjs::Ctx<'_>, error: rquickjs::Error, code: &str) -> String {
    format_caught_error(CaughtError::from_error(ctx, error), code)
}

fn format_caught_error(caught: CaughtError<'_>, code: &str) -> String {
    match caught {
        CaughtError::Exception(exception) => format_exception(&exception, code),
        CaughtError::Value(value) => format_thrown_value(&value),
        CaughtError::Error(error) => error.to_string(),
    }
}

fn format_thrown_value(value: &JsValue<'_>) -> String {
    if let Some(text) = value.as_string().and_then(|text| text.to_string().ok()) {
        text
    } else if let Some(number) = value.as_int() {
        number.to_string()
    } else if let Some(number) = value.as_float() {
        number.to_string()
    } else if let Some(flag) = value.as_bool() {
        flag.to_string()
    } else if value.is_null() {
        "null".into()
    } else if value.is_undefined() {
        "undefined".into()
    } else {
        format!("{value:?}")
    }
}

#[derive(Clone, Copy)]
struct UserLocation {
    line: usize,
    col: Option<usize>,
}

enum FrameLocation {
    File {
        filename: String,
        line: Option<usize>,
        col: Option<usize>,
    },
    Native,
}

impl FrameLocation {
    fn is_host(&self) -> bool {
        matches!(self, Self::File { filename, .. } if filename == HOST_FILENAME)
    }

    fn is_native(&self) -> bool {
        matches!(self, Self::Native)
    }

    fn user_location(&self) -> Option<UserLocation> {
        match self {
            Self::File {
                filename,
                line: Some(line),
                col,
            } if filename == PROGRAM_FILENAME => Some(UserLocation {
                line: *line,
                col: *col,
            }),
            _ => None,
        }
    }

    fn render(&self) -> String {
        match self {
            Self::File {
                filename,
                line: Some(line),
                col: Some(col),
            } => format!("{filename}:{line}:{col}"),
            Self::File {
                filename,
                line: Some(line),
                col: None,
            } => format!("{filename}:{line}"),
            Self::File {
                filename,
                line: None,
                ..
            } => filename.clone(),
            Self::Native => "native".into(),
        }
    }
}

enum StackFrame {
    Bare {
        location: FrameLocation,
    },
    Call {
        func: String,
        location: FrameLocation,
    },
    Raw(String),
}

impl StackFrame {
    fn location(&self) -> Option<&FrameLocation> {
        match self {
            Self::Bare { location } | Self::Call { location, .. } => Some(location),
            Self::Raw(_) => None,
        }
    }

    fn user_location(&self) -> Option<UserLocation> {
        self.location().and_then(FrameLocation::user_location)
    }

    fn render(&self) -> String {
        match self {
            Self::Bare { location } => format!("    at {}", location.render()),
            Self::Call { func, location } => format!("    at {func} ({})", location.render()),
            Self::Raw(raw) => raw.clone(),
        }
    }
}

fn format_exception(exception: &Exception<'_>, code: &str) -> String {
    let name = exception
        .as_object()
        .get::<_, Option<Coerced<String>>>("name")
        .ok()
        .flatten()
        .map(|value| value.0)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Error".into());
    let mut message = exception.message().unwrap_or_default();
    let lines = split_source_lines(code);
    let raw_stack = exception.stack().unwrap_or_default();
    let frames = normalize_stack(&raw_stack, &lines);
    let primary = frames.iter().find_map(StackFrame::user_location);

    if name == "TypeError"
        && message == "not a function"
        && let Some(location) = primary
        && let Some(source_line) = lines.get(location.line.saturating_sub(1))
        && let Some(tool_name) = direct_tools_call_name(source_line, location.col)
    {
        let quoted = serde_json::to_string(&tool_name).expect("string serializes");
        message = format!(
            "{message} (if calling a Code Mode tool, use tools.call({quoted}, args) instead)"
        );
    }

    let mut out = if message.is_empty() {
        name
    } else {
        format!("{name}: {message}")
    };

    if let Some(location) = primary {
        out.push_str(&format!(" ({PROGRAM_FILENAME}:{}", location.line));
        if let Some(col) = location.col {
            out.push_str(&format!(":{col}"));
        }
        out.push(')');
        if let Some(source_line) = lines.get(location.line.saturating_sub(1)) {
            let excerpt = excerpt_line(source_line, location.col, MAX_EXCERPT_CHARS);
            out.push_str(&format!("\n  {} | {excerpt}", location.line));
        }
    }

    let show_stack = match frames.as_slice() {
        [] => false,
        [StackFrame::Bare { location }] if location.user_location().is_some() => false,
        _ => true,
    };
    if show_stack {
        for frame in &frames {
            out.push('\n');
            out.push_str(&frame.render());
        }
    }

    out
}

fn split_source_lines(code: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = code.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        match ch {
            '\n' | '\u{2028}' | '\u{2029}' => {
                lines.push(&code[start..index]);
                start = index + ch.len_utf8();
            }
            '\r' => {
                lines.push(&code[start..index]);
                if let Some(&(_, '\n')) = chars.peek() {
                    chars.next();
                    start = index + 2;
                } else {
                    start = index + 1;
                }
            }
            _ => {}
        }
    }
    lines.push(&code[start..]);
    lines
}

fn last_non_empty_line_number(lines: &[&str]) -> usize {
    lines
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .map(|index| index + 1)
        .unwrap_or_else(|| lines.len().max(1))
}

fn normalize_stack(raw_stack: &str, lines: &[&str]) -> Vec<StackFrame> {
    let parsed: Vec<StackFrame> = raw_stack
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(parse_stack_line)
        .collect();
    let host_flags: Vec<bool> = parsed
        .iter()
        .map(|frame| frame.location().is_some_and(FrameLocation::is_host))
        .collect();
    let mut filtered = Vec::with_capacity(parsed.len());
    for (index, mut frame) in parsed.into_iter().enumerate() {
        if host_flags[index] {
            continue;
        }
        let followed_by_host = host_flags.get(index + 1).copied().unwrap_or(false);
        if frame.location().is_some_and(FrameLocation::is_native) && followed_by_host {
            continue;
        }
        if let StackFrame::Raw(ref raw) = frame
            && raw.contains(HOST_FILENAME)
        {
            continue;
        }
        if is_outer_wrapper_call(&frame, lines.len(), followed_by_host) {
            continue;
        }
        normalize_frame_location(&mut frame, lines);
        filtered.push(frame);
    }
    filtered
}

fn is_outer_wrapper_call(frame: &StackFrame, line_count: usize, followed_by_host: bool) -> bool {
    followed_by_host
        && matches!(
            frame,
            StackFrame::Call {
                func,
                location: FrameLocation::File {
                    filename,
                    line: Some(line),
                    col: Some(1),
                },
            } if func == "<anonymous>" && filename == PROGRAM_FILENAME && *line > line_count
        )
}

fn normalize_frame_location(frame: &mut StackFrame, lines: &[&str]) {
    let location = match frame {
        StackFrame::Bare { location } | StackFrame::Call { location, .. } => location,
        StackFrame::Raw(_) => return,
    };
    let FrameLocation::File {
        filename,
        line: Some(line),
        col,
    } = location
    else {
        return;
    };
    if filename != PROGRAM_FILENAME {
        return;
    }
    if *line == 1 {
        if let Some(column) = col.as_mut() {
            *column = column.saturating_sub(PROGRAM_PREFIX.len()).max(1);
        }
    } else if *line > lines.len() {
        *line = last_non_empty_line_number(lines);
        *col = None;
    }
}

fn parse_stack_line(raw: &str) -> StackFrame {
    let Some(rest) = raw.strip_prefix("    at ") else {
        return StackFrame::Raw(raw.to_owned());
    };
    if let Some(without_close) = rest.strip_suffix(')')
        && let Some((func, location)) = without_close.rsplit_once(" (")
    {
        return StackFrame::Call {
            func: func.to_owned(),
            location: parse_frame_location(location),
        };
    }
    StackFrame::Bare {
        location: parse_frame_location(rest),
    }
}

fn parse_frame_location(raw: &str) -> FrameLocation {
    if raw == "native" {
        return FrameLocation::Native;
    }
    if let Some((prefix, col_str)) = raw.rsplit_once(':')
        && let Ok(col) = col_str.parse::<usize>()
        && let Some((filename, line_str)) = prefix.rsplit_once(':')
        && let Ok(line) = line_str.parse::<usize>()
    {
        return FrameLocation::File {
            filename: filename.to_owned(),
            line: Some(line),
            col: Some(col),
        };
    }
    if let Some((filename, line_str)) = raw.rsplit_once(':')
        && let Ok(line) = line_str.parse::<usize>()
    {
        return FrameLocation::File {
            filename: filename.to_owned(),
            line: Some(line),
            col: None,
        };
    }
    FrameLocation::File {
        filename: raw.to_owned(),
        line: None,
        col: None,
    }
}

fn excerpt_line(line: &str, col: Option<usize>, max_chars: usize) -> String {
    let char_offsets: Vec<usize> = line.char_indices().map(|(index, _)| index).collect();
    let total = char_offsets.len();
    if total <= max_chars {
        return line.to_owned();
    }
    let focus = match col {
        Some(column) => {
            let target_byte = column.saturating_sub(1);
            char_offsets
                .iter()
                .position(|byte_index| *byte_index >= target_byte)
                .unwrap_or(total)
        }
        None => 0,
    };
    let half = max_chars / 2;
    let mut start = focus.saturating_sub(half);
    if start + max_chars > total {
        start = total.saturating_sub(max_chars);
    }
    let mut end = (start + max_chars).min(total);
    let prefix = if start > 0 {
        start = (start + 3).min(end);
        "..."
    } else {
        ""
    };
    let suffix = if end < total {
        end = end.saturating_sub(3).max(start);
        "..."
    } else {
        ""
    };
    let slice_start = char_offsets.get(start).copied().unwrap_or(line.len());
    let slice_end = char_offsets.get(end).copied().unwrap_or(line.len());
    format!("{prefix}{}{suffix}", &line[slice_start..slice_end])
}

fn direct_tools_call_name(line: &str, col: Option<usize>) -> Option<String> {
    let bytes = line.as_bytes();
    let mut search_from = 0;
    while let Some(offset) = line[search_from..].find("tools") {
        let start = search_from + offset;
        search_from = start + 5;
        if start > 0 {
            let prev = bytes[start - 1];
            if is_js_ident_continue(prev) || prev == b'.' {
                continue;
            }
        }
        let mut cursor = start + 5;
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        let (name, after_prop) = match bytes.get(cursor) {
            Some(&b'.') => {
                cursor += 1;
                while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                    cursor += 1;
                }
                let name_start = cursor;
                if !bytes.get(cursor).is_some_and(|b| is_js_ident_start(*b)) {
                    continue;
                }
                cursor += 1;
                while bytes.get(cursor).is_some_and(|b| is_js_ident_continue(*b)) {
                    cursor += 1;
                }
                (&line[name_start..cursor], cursor)
            }
            Some(&b'[') => {
                cursor += 1;
                while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                    cursor += 1;
                }
                let Some(&quote @ (b'"' | b'\'')) = bytes.get(cursor) else {
                    continue;
                };
                cursor += 1;
                let name_start = cursor;
                while let Some(&byte) = bytes.get(cursor) {
                    if byte == quote || byte == b'\\' {
                        break;
                    }
                    cursor += 1;
                }
                if bytes.get(cursor) != Some(&quote) {
                    continue;
                }
                let name = &line[name_start..cursor];
                cursor += 1;
                while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                    cursor += 1;
                }
                if bytes.get(cursor) != Some(&b']') {
                    continue;
                }
                (name, cursor + 1)
            }
            _ => continue,
        };
        if name.is_empty()
            || matches!(
                name,
                "list" | "search" | "schema" | "call" | "then" | "toJSON"
            )
        {
            continue;
        }
        let mut paren = after_prop;
        while bytes.get(paren).is_some_and(u8::is_ascii_whitespace) {
            paren += 1;
        }
        if bytes.get(paren) != Some(&b'(') {
            continue;
        }
        if let Some(column) = col {
            let leading = line[..start]
                .trim_end_matches(|ch: char| ch.is_ascii_whitespace())
                .len();
            let start_col = leading + 1;
            let end_col = paren + 1;
            if column < start_col || column > end_col {
                continue;
            }
        }
        return Some(name.to_owned());
    }
    None
}

fn is_js_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn is_js_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

fn append_schema_reminder(result: &mut ToolResult, tool_name: &str) {
    let reminder =
        format!("Call tools.schema(\"{tool_name}\") to inspect its inputSchema before retrying.");
    match &mut result.content {
        ToolContent::Text(text) => {
            if !text.contains("tools.schema(") {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&reminder);
            }
        }
        ToolContent::Blocks(blocks) => {
            let already = blocks.iter().any(|block| match block {
                ToolContentBlock::Text { text } => text.contains("tools.schema("),
                _ => false,
            });
            if !already {
                blocks.push(ToolContentBlock::Text { text: reminder });
            }
        }
    }
}

fn error_json(code: &str, message: &str) -> String {
    json!({"isError": true, "error": code, "message": message}).to_string()
}
