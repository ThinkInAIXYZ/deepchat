use crate::args::{
    CliCommandOperation, CliOutputMode, format_cli_help, infer_cli_output_mode, parse_cli_arguments,
};
use crate::artifacts::{ArtifactDownloadInput, download_artifact};
use crate::contracts::{
    CliContract, PROVIDER_CREDENTIAL_MAX_BYTES, PUBLIC_MCP_CONFIG_MAX_BYTES,
    RUN_PROMPT_MAX_CHARACTERS, parse_artifact_metadata, validate_contract_input,
    validate_contract_output, validate_stream_event_data,
};
use crate::discovery::{
    CliDiscoveryOptions, load_local_control_descriptor, select_local_control_token,
};
use crate::errors::{
    CliClientError, CliExitCode, LocalControlErrorCode, exit_code_for_remote_error,
};
use crate::format::{format_human_result, sanitize_terminal_text, serialize_machine_response};
use crate::protocol::{LOCAL_CONTROL_AGENT_TOKEN_ENV, LocalControlRpcResponse};
use crate::stdin::{MAX_CLI_STDIN_BYTES, read_bounded_utf8_stdin};
use crate::transport::{
    CliRpcInvocation, CliUploadInvocation, invoke_local_control_rpc, invoke_local_control_stream,
    invoke_local_control_upload,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncRead;
use tokio_util::sync::CancellationToken;

const SIGNAL_GRACE_MS: u64 = 1_000;

pub struct CliIo<'a, R, W1, W2>
where
    R: AsyncRead + Unpin,
    W1: Write,
    W2: Write,
{
    pub env: BTreeMap<String, String>,
    pub discovery: CliDiscoveryOptions,
    pub stdin: R,
    pub stdout: &'a mut W1,
    pub stderr: &'a mut W2,
    pub request_id: Option<String>,
    pub install_signal_handlers: bool,
}

fn write_raw<W: Write>(output: &mut W, value: &str) -> io::Result<()> {
    output.write_all(value.as_bytes())?;
    output.flush()
}

fn write_text<W: Write>(output: &mut W, value: &str) -> io::Result<()> {
    if value.ends_with('\n') {
        write_raw(output, value)
    } else {
        output.write_all(value.as_bytes())?;
        output.write_all(b"\n")?;
        output.flush()
    }
}

fn write_human_text<W: Write>(output: &mut W, value: &str) -> io::Result<()> {
    write_text(output, &sanitize_terminal_text(value))
}

fn write_client_error<W1: Write, W2: Write>(
    error: &CliClientError,
    output_mode: CliOutputMode,
    request_id: &str,
    stdout: &mut W1,
    stderr: &mut W2,
) -> io::Result<()> {
    if output_mode == CliOutputMode::Text {
        write_human_text(stderr, &format!("{}: {}", error.code, error.message))
    } else {
        let resp = LocalControlRpcResponse::failure_simple(
            request_id,
            error.code,
            error.message.clone(),
            error.retriable,
        );
        write_text(stdout, &serialize_machine_response(&resp))
    }
}

fn handle_write_result(res: io::Result<()>) -> Option<CliExitCode> {
    match res {
        Ok(()) => None,
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Some(CliExitCode::Success),
        Err(_) => Some(CliExitCode::Internal),
    }
}

fn parse_stdin_json_object(input: &str, label: &str) -> Result<Value, CliClientError> {
    let candidate: Value = serde_json::from_str(input).map_err(|_| {
        CliClientError::new(
            LocalControlErrorCode::InvalidRequest,
            format!("{label} stdin must be valid JSON"),
            CliExitCode::Usage,
            false,
        )
    })?;
    if !candidate.is_object() {
        return Err(CliClientError::new(
            LocalControlErrorCode::InvalidRequest,
            format!("{label} stdin must be a JSON object"),
            CliExitCode::Usage,
            false,
        ));
    }
    Ok(candidate)
}

fn strip_one_trailing_newline(input: &str) -> &str {
    if let Some(stripped) = input.strip_suffix("\r\n") {
        stripped
    } else if let Some(stripped) = input.strip_suffix('\n') {
        stripped
    } else {
        input
    }
}

fn resolve_cancel_reason(
    reason_slot: &Arc<Mutex<Option<CliClientError>>>,
    fallback: CliClientError,
) -> CliClientError {
    reason_slot
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or(fallback)
}

pub async fn run_cli_with_io<R, W1, W2>(
    argv: &[String],
    mut io: CliIo<'_, R, W1, W2>,
) -> CliExitCode
where
    R: AsyncRead + Unpin,
    W1: Write,
    W2: Write,
{
    let request_id = io
        .request_id
        .take()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());

    let parsed = match parse_cli_arguments(argv, &io.env) {
        Ok(p) => p,
        Err(err) => {
            let output_mode = infer_cli_output_mode(argv, &io.env);
            if output_mode == CliOutputMode::Text {
                if let Some(code) = handle_write_result(write_human_text(io.stderr, &err.0)) {
                    return code;
                }
                if let Some(code) =
                    handle_write_result(write_human_text(io.stderr, "Run: deepchat help"))
                {
                    return code;
                }
            } else {
                let client_err = CliClientError::new(
                    LocalControlErrorCode::InvalidRequest,
                    err.0,
                    CliExitCode::Usage,
                    false,
                );
                if let Some(code) = handle_write_result(write_client_error(
                    &client_err,
                    output_mode,
                    &request_id,
                    io.stdout,
                    io.stderr,
                )) {
                    return code;
                }
            }
            return CliExitCode::Usage;
        }
    };

    if parsed.help_requested {
        let help = if parsed.domain == "help" {
            format_cli_help(None)
        } else {
            format_cli_help(Some((&parsed.domain, &parsed.verb)))
        };
        if let Some(code) = handle_write_result(write_text(io.stdout, &help)) {
            return code;
        }
        return CliExitCode::Success;
    }

    let Some(contract) = parsed.contract else {
        let _ = write_text(io.stderr, "CLI command is not implemented");
        return CliExitCode::Internal;
    };

    let cancel = CancellationToken::new();
    let cancel_reason: Arc<Mutex<Option<CliClientError>>> = Arc::new(Mutex::new(None));

    // Timeout task
    let timeout_task = {
        let cancel = cancel.clone();
        let reason_slot = Arc::clone(&cancel_reason);
        let timeout_ms = parsed.timeout_ms;
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(timeout_ms)).await;
            if let Ok(mut guard) = reason_slot.lock()
                && guard.is_none()
            {
                *guard = Some(CliClientError::new(
                    LocalControlErrorCode::Timeout,
                    "CLI request timed out",
                    CliExitCode::Cancelled,
                    true,
                ));
            }
            cancel.cancel();
        })
    };

    // Signal handling task (only enabled for CLI binary invocations)
    let signal_task = if io.install_signal_handlers {
        let cancel = cancel.clone();
        let reason_slot = Arc::clone(&cancel_reason);
        Some(tokio::spawn(async move {
            wait_for_interrupt_signal().await;
            if let Ok(mut guard) = reason_slot.lock()
                && guard.is_none()
            {
                *guard = Some(CliClientError::new(
                    LocalControlErrorCode::Cancelled,
                    "CLI request was interrupted",
                    CliExitCode::Cancelled,
                    false,
                ));
            }
            cancel.cancel();
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(SIGNAL_GRACE_MS)) => {
                    std::process::exit(CliExitCode::Cancelled.as_i32());
                }
                () = wait_for_interrupt_signal() => {
                    std::process::exit(CliExitCode::Cancelled.as_i32());
                }
            }
        }))
    } else {
        None
    };

    let outcome = execute_parsed_command(
        &parsed,
        contract,
        &request_id,
        &mut io,
        &cancel,
        &cancel_reason,
    )
    .await;

    timeout_task.abort();
    if let Some(task) = signal_task {
        task.abort();
    }

    match outcome {
        Ok(code) => code,
        Err(err) => {
            let final_err = if cancel.is_cancelled() {
                resolve_cancel_reason(&cancel_reason, err)
            } else {
                err
            };
            if let Some(code) = handle_write_result(write_client_error(
                &final_err,
                parsed.output_mode,
                &request_id,
                io.stdout,
                io.stderr,
            )) {
                return code;
            }
            final_err.exit_code
        }
    }
}

async fn execute_parsed_command<R, W1, W2>(
    parsed: &crate::args::ParsedCliArguments,
    contract: CliContract,
    request_id: &str,
    io: &mut CliIo<'_, R, W1, W2>,
    cancel: &CancellationToken,
    cancel_reason: &Arc<Mutex<Option<CliClientError>>>,
) -> Result<CliExitCode, CliClientError>
where
    R: AsyncRead + Unpin,
    W1: Write,
    W2: Write,
{
    let mut params = parsed.params.clone();
    if parsed.read_stdin {
        let max_bytes = match contract {
            CliContract::ProvidersSetCredential => PROVIDER_CREDENTIAL_MAX_BYTES,
            CliContract::SessionsRunDetached => RUN_PROMPT_MAX_CHARACTERS * 4,
            CliContract::McpAddPublic | CliContract::McpUpdatePublic => PUBLIC_MCP_CONFIG_MAX_BYTES,
            _ => MAX_CLI_STDIN_BYTES,
        };
        let input = read_bounded_utf8_stdin(&mut io.stdin, cancel.clone(), max_bytes)
            .await
            .map_err(|err| {
                if cancel.is_cancelled() {
                    resolve_cancel_reason(cancel_reason, err)
                } else {
                    err
                }
            })?;

        let Some(obj) = params.as_object_mut() else {
            return Err(CliClientError::new(
                LocalControlErrorCode::InternalError,
                "CLI command has invalid input parameters",
                CliExitCode::Internal,
                false,
            ));
        };
        match contract {
            CliContract::ModelsInvoke => {
                let mut messages = obj
                    .get("messages")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                messages.push(json!({ "role": "user", "content": input }));
                obj.insert("messages".to_string(), Value::Array(messages));
            }
            CliContract::ImagesGenerate
            | CliContract::VideosGenerate
            | CliContract::SessionsRunDetached => {
                obj.insert("prompt".to_string(), Value::String(input));
            }
            CliContract::SpeechGenerate => {
                obj.insert("text".to_string(), Value::String(input));
            }
            CliContract::ProvidersSetCredential => {
                let cleaned = strip_one_trailing_newline(&input);
                obj.insert("value".to_string(), Value::String(cleaned.to_string()));
            }
            CliContract::ModelsSetPublicConfig => {
                obj.insert(
                    "config".to_string(),
                    parse_stdin_json_object(&input, "Model configuration")?,
                );
            }
            CliContract::McpAddPublic => {
                obj.insert(
                    "config".to_string(),
                    parse_stdin_json_object(&input, "MCP configuration")?,
                );
            }
            CliContract::McpUpdatePublic => {
                obj.insert(
                    "updates".to_string(),
                    parse_stdin_json_object(&input, "MCP update")?,
                );
            }
            CliContract::ToolCall | CliContract::ToolBatch => {
                params = parse_stdin_json_object(&input, "Programmatic Tool request")?;
            }
            _ => {
                return Err(CliClientError::new(
                    LocalControlErrorCode::InternalError,
                    "CLI command does not accept standard input",
                    CliExitCode::Internal,
                    false,
                ));
            }
        }
    }

    let validated_params = validate_contract_input(contract, params).map_err(|_| {
        CliClientError::new(
            LocalControlErrorCode::InvalidRequest,
            "CLI input does not match the command contract",
            CliExitCode::Usage,
            false,
        )
    })?;

    let has_agent_token = io.env.contains_key(LOCAL_CONTROL_AGENT_TOKEN_ENV);
    if has_agent_token && parsed.user_data_dir.is_some() {
        return Err(CliClientError::new(
            LocalControlErrorCode::PermissionDenied,
            "Agent callers cannot override --user-data-dir",
            CliExitCode::Authorization,
            false,
        ));
    }

    let mut discovery_opts = io.discovery.clone();
    discovery_opts.env = io.env.clone();
    if let Some(ref dir) = parsed.user_data_dir {
        discovery_opts.explicit_user_data_dir = Some(dir.clone());
    }
    let descriptor = load_local_control_descriptor(&discovery_opts).await?;
    if cancel.is_cancelled() {
        return Err(resolve_cancel_reason(
            cancel_reason,
            CliClientError::new(
                LocalControlErrorCode::Cancelled,
                "CLI request was cancelled",
                CliExitCode::Cancelled,
                false,
            ),
        ));
    }
    let token = select_local_control_token(&descriptor, &io.env)?;

    if parsed.operation == CliCommandOperation::Download && has_agent_token {
        return Err(CliClientError::new(
            LocalControlErrorCode::PermissionDenied,
            "Agent callers cannot download artifact bytes or use --out",
            CliExitCode::Authorization,
            false,
        ));
    }
    if parsed.operation == CliCommandOperation::Upload && has_agent_token {
        return Err(CliClientError::new(
            LocalControlErrorCode::PermissionDenied,
            "Agent callers cannot upload local file bytes or use --file",
            CliExitCode::Authorization,
            false,
        ));
    }

    let invocation_method = if parsed.operation == CliCommandOperation::Download {
        CliContract::ArtifactsDescribe.name()
    } else {
        contract.name()
    };
    let invocation = CliRpcInvocation {
        descriptor: descriptor.clone(),
        token: token.clone(),
        id: request_id.to_string(),
        method: invocation_method.to_string(),
        params: validated_params.clone(),
        cancel: cancel.clone(),
    };

    let mut streamed_text = false;
    let mut streamed_text_ends_with_newline = false;
    let expected_run_id = if contract == CliContract::EventsSubscribe {
        validated_params
            .get("runId")
            .and_then(Value::as_str)
            .map(String::from)
    } else {
        None
    };

    let response = match parsed.operation {
        CliCommandOperation::Stream => {
            let stdout = &mut *io.stdout;
            let output_mode = parsed.output_mode;
            let contract_name = contract.name();
            invoke_local_control_stream(&invocation, |event| {
                let expected_run_id_ref = expected_run_id.as_deref();
                let validation =
                    validate_stream_event_data(contract_name, &event, expected_run_id_ref);
                let result = match validation {
                    Err(msg) => {
                        let out_msg = if msg == "DeepChat emitted an event for another run" {
                            msg
                        } else {
                            "DeepChat emitted an invalid stream event".to_string()
                        };
                        Err(CliClientError::new(
                            LocalControlErrorCode::InternalError,
                            out_msg,
                            CliExitCode::Internal,
                            false,
                        ))
                    }
                    Ok(()) => {
                        if output_mode == CliOutputMode::Jsonl {
                            let line = serde_json::to_string(&event).unwrap_or_default();
                            write_text(stdout, &line).map_err(|_| {
                                CliClientError::new(
                                    LocalControlErrorCode::InternalError,
                                    "Failed writing CLI stream output",
                                    CliExitCode::Internal,
                                    false,
                                )
                            })
                        } else if output_mode == CliOutputMode::Text
                            && contract == CliContract::ModelsInvoke
                        {
                            if event.data.get("type").and_then(Value::as_str) == Some("text_delta")
                                && let Some(text) = event.data.get("text").and_then(Value::as_str)
                            {
                                let safe = sanitize_terminal_text(text);
                                if !safe.is_empty() {
                                    match write_raw(stdout, &safe) {
                                        Ok(()) => {
                                            streamed_text = true;
                                            streamed_text_ends_with_newline = safe.ends_with('\n');
                                            Ok(())
                                        }
                                        Err(_) => Err(CliClientError::new(
                                            LocalControlErrorCode::InternalError,
                                            "Failed writing CLI stream output",
                                            CliExitCode::Internal,
                                            false,
                                        )),
                                    }
                                } else {
                                    Ok(())
                                }
                            } else {
                                Ok(())
                            }
                        } else {
                            Ok(())
                        }
                    }
                };
                std::future::ready(result)
            })
            .await?
        }
        CliCommandOperation::Upload => {
            let (Some(input_path), Some(max_bytes)) =
                (parsed.input_path.as_ref(), parsed.upload_max_bytes)
            else {
                return Err(CliClientError::new(
                    LocalControlErrorCode::InternalError,
                    "Upload command has no validated input source",
                    CliExitCode::Internal,
                    false,
                ));
            };
            invoke_local_control_upload(&CliUploadInvocation {
                rpc: invocation,
                file_path: PathBuf::from(input_path),
                max_bytes,
            })
            .await?
        }
        CliCommandOperation::Rpc | CliCommandOperation::Download => {
            invoke_local_control_rpc(&invocation).await?
        }
    };

    let result_value = match &response {
        LocalControlRpcResponse::Failure(fail) => {
            if streamed_text && !streamed_text_ends_with_newline {
                let _ = write_raw(io.stdout, "\n");
            }
            if parsed.output_mode == CliOutputMode::Text {
                if let Some(code) = handle_write_result(write_human_text(
                    io.stderr,
                    &format!("{}: {}", fail.error.code, fail.error.message),
                )) {
                    return Ok(code);
                }
            } else if let Some(code) = handle_write_result(write_text(
                io.stdout,
                &serialize_machine_response(&response),
            )) {
                return Ok(code);
            }
            return Ok(exit_code_for_remote_error(&fail.error));
        }
        LocalControlRpcResponse::Success(ok) => &ok.result,
    };

    validate_contract_output(contract, result_value).map_err(|_| {
        CliClientError::new(
            LocalControlErrorCode::InternalError,
            "DeepChat result did not match the command contract",
            CliExitCode::Internal,
            false,
        )
    })?;

    if parsed.operation == CliCommandOperation::Download {
        let Some(output_path) = parsed.output_path.as_deref() else {
            return Err(CliClientError::new(
                LocalControlErrorCode::InternalError,
                "Artifact download command has no validated output target",
                CliExitCode::Internal,
                false,
            ));
        };
        let artifact_val = result_value.get("artifact").ok_or_else(|| {
            CliClientError::new(
                LocalControlErrorCode::InternalError,
                "Artifact download command has no validated output target",
                CliExitCode::Internal,
                false,
            )
        })?;
        let metadata = parse_artifact_metadata(artifact_val).map_err(|_| {
            CliClientError::new(
                LocalControlErrorCode::InternalError,
                "DeepChat result did not match the command contract",
                CliExitCode::Internal,
                false,
            )
        })?;
        download_artifact(&ArtifactDownloadInput {
            descriptor,
            token,
            metadata,
            output_path: PathBuf::from(output_path),
            overwrite: parsed.overwrite,
            cancel: cancel.clone(),
        })
        .await?;
    }

    if parsed.operation == CliCommandOperation::Stream
        && contract == CliContract::ModelsInvoke
        && parsed.output_mode == CliOutputMode::Text
    {
        if (!streamed_text || !streamed_text_ends_with_newline)
            && let Some(code) = handle_write_result(write_raw(io.stdout, "\n"))
        {
            return Ok(code);
        }
    } else if parsed.output_mode == CliOutputMode::Text {
        let formatted = format_human_result(contract, result_value, parsed.output_path.as_deref());
        if let Some(code) = handle_write_result(write_human_text(io.stdout, &formatted)) {
            return Ok(code);
        }
    } else if let Some(code) = handle_write_result(write_text(
        io.stdout,
        &serialize_machine_response(&response),
    )) {
        return Ok(code);
    }

    Ok(CliExitCode::Success)
}

#[cfg(unix)]
async fn wait_for_interrupt_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let sigint = signal(SignalKind::interrupt());
    let sigterm = signal(SignalKind::terminate());
    match (sigint, sigterm) {
        (Ok(mut s_int), Ok(mut s_term)) => {
            tokio::select! {
                _ = s_int.recv() => {}
                _ = s_term.recv() => {}
            }
        }
        _ => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

#[cfg(not(unix))]
async fn wait_for_interrupt_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
