use deepchat_cli::{
    CLI_OUTPUT_ENV, CLI_TIMEOUT_ENV, CliCommandOperation, CliContract, CliOutputMode,
    DEFAULT_COMPUTE_TIMEOUT_MS, DEFAULT_MUTATION_TIMEOUT_MS, format_cli_help, parse_cli_arguments,
};
use serde_json::json;
use std::collections::BTreeMap;

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn env_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn uses_validated_environment_defaults_and_explicit_output_override() {
    let parsed = parse_cli_arguments(
        &args(&["system", "version", "--json"]),
        &env_map(&[(CLI_OUTPUT_ENV, "text"), (CLI_TIMEOUT_ENV, "9000")]),
    )
    .expect("should parse");
    assert_eq!(parsed.output_mode, CliOutputMode::Json);
    assert_eq!(parsed.timeout_ms, 9_000);

    let err = parse_cli_arguments(
        &args(&["system", "version"]),
        &env_map(&[(CLI_OUTPUT_ENV, "xml")]),
    )
    .unwrap_err();
    assert!(err.0.contains(&format!("{CLI_OUTPUT_ENV} must be")));
}

#[test]
fn rejects_ambiguous_and_unbounded_options() {
    let err = parse_cli_arguments(
        &args(&["system", "status", "--json", "--jsonl"]),
        &env_map(&[]),
    )
    .unwrap_err();
    assert!(err.0.contains("mutually exclusive"));

    let err = parse_cli_arguments(
        &args(&["system", "status", "--timeout", "1800001"]),
        &env_map(&[]),
    )
    .unwrap_err();
    assert!(err.0.contains("must not exceed"));

    let err = parse_cli_arguments(
        &args(&["system", "status", "--timeout", "--json"]),
        &env_map(&[]),
    )
    .unwrap_err();
    assert!(err.0.contains("Missing value for --timeout"));

    let err =
        parse_cli_arguments(&args(&["system", "status", "extra"]), &env_map(&[])).unwrap_err();
    assert!(err.0.contains("Unknown option"));
}

#[test]
fn keeps_top_level_help_local_while_command_help_follows_two_token_grammar() {
    let parsed = parse_cli_arguments(&args(&["help"]), &env_map(&[])).expect("help");
    assert_eq!(parsed.domain, "help");
    assert_eq!(parsed.verb, "");
    assert_eq!(parsed.contract, None);
    assert!(parsed.help_requested);

    let err = parse_cli_arguments(&args(&["help", "commands"]), &env_map(&[])).unwrap_err();
    assert!(err.0.contains("deepchat help"));

    let err = parse_cli_arguments(&args(&["--help"]), &env_map(&[])).unwrap_err();
    assert!(err.0.contains("deepchat <domain> <verb>"));

    assert!(format_cli_help(Some(("agent", "run"))).contains("--max-turns <n>"));
    assert!(format_cli_help(Some(("run", "watch"))).contains("--cursor <event-cursor>"));
    assert!(
        format_cli_help(Some(("model", "list"))).contains("deepchat model list --provider <id>")
    );
}

#[test]
fn parses_programmatic_tool_commands_without_widening_agent_invocation() {
    let parsed = parse_cli_arguments(
        &args(&["tool", "search", "--query", "calendar", "--limit", "4"]),
        &env_map(&[]),
    )
    .expect("tool search");
    assert_eq!(parsed.contract, Some(CliContract::ToolSearch));
    assert_eq!(parsed.operation, CliCommandOperation::Rpc);
    assert!(!parsed.read_stdin);
    assert_eq!(parsed.params, json!({ "query": "calendar", "limit": 4 }));

    let parsed = parse_cli_arguments(
        &args(&["tool", "describe", "--target", "calendar_search"]),
        &env_map(&[]),
    )
    .expect("tool describe");
    assert_eq!(parsed.contract, Some(CliContract::ToolDescribe));
    assert!(!parsed.read_stdin);
    assert_eq!(parsed.params, json!({ "target": "calendar_search" }));

    let parsed = parse_cli_arguments(&args(&["tool", "call"]), &env_map(&[])).expect("tool call");
    assert_eq!(parsed.contract, Some(CliContract::ToolCall));
    assert!(parsed.read_stdin);
    assert_eq!(parsed.params, json!({}));

    let parsed = parse_cli_arguments(&args(&["tool", "batch"]), &env_map(&[])).expect("tool batch");
    assert_eq!(parsed.contract, Some(CliContract::ToolBatch));
    assert!(parsed.read_stdin);
    assert_eq!(parsed.params, json!({}));

    assert!(
        parse_cli_arguments(&args(&["tool", "search"]), &env_map(&[]))
            .unwrap_err()
            .0
            .contains("requires --query")
    );
    assert!(
        parse_cli_arguments(&args(&["tool", "describe"]), &env_map(&[]))
            .unwrap_err()
            .0
            .contains("requires --target")
    );
    assert!(
        parse_cli_arguments(&args(&["tool", "call", "--stdin"]), &env_map(&[]))
            .unwrap_err()
            .0
            .contains("--stdin is not valid")
    );
    assert!(format_cli_help(Some(("tool", "call"))).contains("request JSON on stdin"));
}

#[test]
fn parses_artifact_ownership_commands_without_accepting_output_flags_on_metadata() {
    let id = "artifact_identifier_123";

    let parsed = parse_cli_arguments(
        &args(&[
            "artifact",
            "get",
            "--id",
            id,
            "--out",
            "./image.png",
            "--overwrite",
        ]),
        &env_map(&[]),
    )
    .expect("artifact get");
    assert_eq!(parsed.operation, CliCommandOperation::Download);
    assert_eq!(parsed.params, json!({ "id": id }));
    assert_eq!(parsed.output_path.as_deref(), Some("./image.png"));
    assert!(parsed.overwrite);

    let id_flag = format!("--id={id}");
    let parsed = parse_cli_arguments(&args(&["artifact", "describe", &id_flag]), &env_map(&[]))
        .expect("artifact describe");
    assert_eq!(parsed.operation, CliCommandOperation::Rpc);
    assert_eq!(parsed.params, json!({ "id": id }));

    assert!(
        parse_cli_arguments(
            &args(&["artifact", "delete", "--id", id, "--out", "./invalid"]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("only valid for deepchat artifact get")
    );
    assert!(
        parse_cli_arguments(&args(&["artifact", "get", "--id", id]), &env_map(&[]))
            .unwrap_err()
            .0
            .contains("requires --out")
    );
    assert!(
        parse_cli_arguments(
            &args(&["artifact", "get", "--id", id, "--out", "--overwrite"]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("Missing value for --out")
    );
}

#[test]
fn parses_raw_model_input_without_ambiguous_prompt_source() {
    let parsed = parse_cli_arguments(
        &args(&[
            "model",
            "invoke",
            "--provider",
            "provider-1",
            "--model",
            "model-1",
            "--system",
            "Be concise",
            "--stdin",
            "--temperature=0.2",
            "--max-tokens",
            "256",
        ]),
        &env_map(&[]),
    )
    .expect("model invoke");
    assert_eq!(parsed.operation, CliCommandOperation::Stream);
    assert!(parsed.read_stdin);
    assert_eq!(parsed.timeout_ms, DEFAULT_COMPUTE_TIMEOUT_MS);
    assert_eq!(
        parsed.params,
        json!({
            "providerId": "provider-1",
            "modelId": "model-1",
            "messages": [{ "role": "system", "content": "Be concise" }],
            "temperature": 0.2,
            "maxTokens": 256
        })
    );

    let err = parse_cli_arguments(
        &args(&[
            "model",
            "invoke",
            "--provider",
            "provider-1",
            "--model",
            "model-1",
            "--prompt",
            "hello",
            "--stdin",
        ]),
        &env_map(&[]),
    )
    .unwrap_err();
    assert!(err.0.contains("exactly one of --prompt or --stdin"));
}

#[test]
fn parses_bounded_durable_agent_creation_options() {
    let parsed = parse_cli_arguments(
        &args(&[
            "agent",
            "run",
            "--prompt",
            "Run the benchmark",
            "--agent",
            "deepchat",
            "--provider",
            "provider-1",
            "--model",
            "model-1",
            "--system",
            "Be concise",
            "--title",
            "Benchmark run",
            "--project-dir",
            "/tmp/project",
            "--skills",
            "bench,reporting",
            "--disable-tools",
            "dangerous-tool",
            "--max-turns",
            "8",
        ]),
        &env_map(&[]),
    )
    .expect("agent run");
    assert_eq!(parsed.contract, Some(CliContract::SessionsRunDetached));
    assert_eq!(parsed.operation, CliCommandOperation::Rpc);
    assert_eq!(parsed.timeout_ms, DEFAULT_COMPUTE_TIMEOUT_MS);
    assert_eq!(
        parsed.params,
        json!({
            "prompt": "Run the benchmark",
            "agentId": "deepchat",
            "providerId": "provider-1",
            "modelId": "model-1",
            "systemPrompt": "Be concise",
            "title": "Benchmark run",
            "projectDir": "/tmp/project",
            "activeSkills": ["bench", "reporting"],
            "disabledAgentTools": ["dangerous-tool"],
            "maxTurns": 8
        })
    );

    let parsed =
        parse_cli_arguments(&args(&["agent", "run", "--stdin"]), &env_map(&[])).expect("stdin");
    assert!(parsed.read_stdin);
    assert_eq!(parsed.params, json!({}));

    assert!(
        parse_cli_arguments(
            &args(&["agent", "run", "--prompt", "hello", "--stdin"]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("exactly one of --prompt or --stdin")
    );
    assert!(
        parse_cli_arguments(
            &args(&[
                "agent",
                "run",
                "--prompt",
                "hello",
                "--skills",
                "bench,bench"
            ]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("duplicate identifiers")
    );
}

#[test]
fn keeps_run_identity_and_cursors_in_separate_typed_options() {
    let parsed = parse_cli_arguments(
        &args(&[
            "run",
            "get",
            "--run",
            "run-1",
            "--cursor",
            r#"{"orderSeq":42,"id":"message-42"}"#,
            "--limit",
            "25",
        ]),
        &env_map(&[]),
    )
    .expect("run get");
    assert_eq!(parsed.contract, Some(CliContract::RunsGet));
    assert_eq!(parsed.operation, CliCommandOperation::Rpc);
    assert_eq!(
        parsed.params,
        json!({
            "runId": "run-1",
            "cursor": { "orderSeq": 42, "id": "message-42" },
            "limit": 25
        })
    );

    let parsed = parse_cli_arguments(
        &args(&[
            "run",
            "watch",
            "--run",
            "run-1",
            "--cursor",
            "epoch-1:42",
            "--limit",
            "10",
        ]),
        &env_map(&[]),
    )
    .expect("run watch");
    assert_eq!(parsed.contract, Some(CliContract::EventsSubscribe));
    assert_eq!(parsed.operation, CliCommandOperation::Stream);
    assert_eq!(parsed.timeout_ms, DEFAULT_COMPUTE_TIMEOUT_MS);
    assert_eq!(
        parsed.params,
        json!({ "runId": "run-1", "cursor": "epoch-1:42", "messageLimit": 10 })
    );

    let parsed = parse_cli_arguments(&args(&["run", "cancel", "--run", "run-1"]), &env_map(&[]))
        .expect("run cancel");
    assert_eq!(parsed.contract, Some(CliContract::RunsCancel));
    assert_eq!(parsed.params, json!({ "runId": "run-1" }));

    assert!(
        parse_cli_arguments(&args(&["run", "get"]), &env_map(&[]))
            .unwrap_err()
            .0
            .contains("requires --run")
    );
    assert!(
        parse_cli_arguments(
            &args(&["run", "get", "--run", "run-1", "--cursor", "epoch-1:42"]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("JSON message cursor")
    );
    assert!(
        parse_cli_arguments(
            &args(&[
                "run",
                "watch",
                "--run",
                "run-1",
                "--cursor",
                r#"{"orderSeq":1}"#
            ]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("valid event cursor")
    );
}

#[test]
fn keeps_model_flags_after_two_token_capability_signature() {
    assert!(
        parse_cli_arguments(
            &args(&[
                "--json",
                "model",
                "invoke",
                "--provider",
                "provider-1",
                "--model",
                "model-1"
            ]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("deepchat <domain> <verb>")
    );
    assert!(
        parse_cli_arguments(
            &args(&["provider", "list", "--provider", "provider-1"]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("not valid for deepchat provider list")
    );
    let parsed = parse_cli_arguments(
        &args(&["provider", "list", "--enabled-only"]),
        &env_map(&[]),
    )
    .expect("provider list");
    assert_eq!(parsed.params, json!({ "enabledOnly": true }));
}

#[test]
fn parses_allowlisted_settings_reads_and_scalar_update() {
    let parsed = parse_cli_arguments(
        &args(&[
            "settings",
            "get",
            "--keys",
            "fontSizeLevel, privacyModeEnabled",
        ]),
        &env_map(&[]),
    )
    .expect("settings get");
    assert_eq!(parsed.contract, Some(CliContract::SettingsGetPublic));
    assert_eq!(
        parsed.params,
        json!({ "keys": ["fontSizeLevel", "privacyModeEnabled"] })
    );

    let parsed = parse_cli_arguments(
        &args(&["settings", "set", "--key", "fontSizeLevel", "--value", "3"]),
        &env_map(&[]),
    )
    .expect("settings set int");
    assert_eq!(parsed.contract, Some(CliContract::SettingsUpdatePublic));
    assert_eq!(
        parsed.params,
        json!({ "changes": [{ "key": "fontSizeLevel", "value": 3 }] })
    );

    let parsed = parse_cli_arguments(
        &args(&[
            "settings",
            "set",
            "--key",
            "fontFamily",
            "--value",
            "Berkeley Mono",
        ]),
        &env_map(&[]),
    )
    .expect("settings set string");
    assert_eq!(
        parsed.params,
        json!({ "changes": [{ "key": "fontFamily", "value": "Berkeley Mono" }] })
    );

    let parsed = parse_cli_arguments(
        &args(&[
            "settings",
            "set",
            "--key",
            "fontSizeLevel",
            "--value",
            "3e0",
        ]),
        &env_map(&[]),
    )
    .expect("settings set exp");
    assert_eq!(
        parsed.params,
        json!({ "changes": [{ "key": "fontSizeLevel", "value": 3 }] })
    );

    assert!(
        parse_cli_arguments(&args(&["settings", "get", "--keys", ","]), &env_map(&[]))
            .unwrap_err()
            .0
            .contains("at least one setting key")
    );
    assert!(
        parse_cli_arguments(
            &args(&["settings", "set", "--key", "loggingEnabled"]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("requires --key and --value")
    );
}

#[test]
fn parses_provider_administration_without_credentials_in_argv() {
    let parsed = parse_cli_arguments(
        &args(&[
            "provider",
            "add",
            "--name",
            "Local API",
            "--api-type",
            "openai-completions",
            "--base-url",
            "http://localhost:8080/v1",
            "--enabled",
            "false",
        ]),
        &env_map(&[]),
    )
    .expect("provider add");
    assert_eq!(parsed.contract, Some(CliContract::ProvidersAddPublic));
    assert_eq!(
        parsed.params,
        json!({
            "name": "Local API",
            "apiType": "openai-completions",
            "baseUrl": "http://localhost:8080/v1",
            "enabled": false
        })
    );

    let parsed = parse_cli_arguments(
        &args(&[
            "provider",
            "set-credential",
            "--provider",
            "provider-1",
            "--stdin",
        ]),
        &env_map(&[]),
    )
    .expect("set-credential");
    assert_eq!(parsed.contract, Some(CliContract::ProvidersSetCredential));
    assert_eq!(
        parsed.params,
        json!({ "providerId": "provider-1", "action": "set", "kind": "api-key" })
    );
    assert!(parsed.read_stdin);

    let parsed = parse_cli_arguments(
        &args(&["provider", "test", "--provider", "provider-1"]),
        &env_map(&[]),
    )
    .expect("provider test");
    assert_eq!(
        parsed.contract,
        Some(CliContract::ProvidersTestPublicConnection)
    );
    assert_eq!(parsed.timeout_ms, DEFAULT_COMPUTE_TIMEOUT_MS);

    assert!(
        parse_cli_arguments(
            &args(&[
                "provider",
                "set-credential",
                "--provider",
                "provider-1",
                "--value",
                "secret",
            ]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("--value is not valid")
    );
    assert!(
        parse_cli_arguments(
            &args(&["provider", "update", "--provider", "provider-1"]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("at least one update")
    );
}

#[test]
fn parses_model_administration_with_config_only_through_stdin() {
    let parsed = parse_cli_arguments(
        &args(&[
            "model",
            "enable",
            "--provider",
            "provider-1",
            "--model",
            "model-1",
        ]),
        &env_map(&[]),
    )
    .expect("model enable");
    assert_eq!(parsed.contract, Some(CliContract::ModelsSetStatus));
    assert_eq!(
        parsed.params,
        json!({ "providerId": "provider-1", "modelId": "model-1", "enabled": true })
    );

    let parsed = parse_cli_arguments(
        &args(&[
            "model",
            "config-set",
            "--provider",
            "provider-1",
            "--model",
            "model-1",
            "--stdin",
        ]),
        &env_map(&[]),
    )
    .expect("config-set");
    assert_eq!(parsed.contract, Some(CliContract::ModelsSetPublicConfig));
    assert_eq!(
        parsed.params,
        json!({ "providerId": "provider-1", "modelId": "model-1" })
    );
    assert!(parsed.read_stdin);

    assert!(
        parse_cli_arguments(
            &args(&[
                "model",
                "config-set",
                "--provider",
                "provider-1",
                "--model",
                "model-1"
            ]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("requires --stdin")
    );
}

#[test]
fn maps_image_and_video_options_without_exposing_file_output_paths() {
    let parsed = parse_cli_arguments(
        &args(&[
            "image",
            "generate",
            "--provider",
            "provider-1",
            "--model",
            "image-1",
            "--prompt",
            "a lighthouse",
            "--size",
            "1024x1024",
            "--quality",
            "high",
            "--format",
            "webp",
            "--compression",
            "80",
            "--background",
            "opaque",
            "--moderation",
            "auto",
        ]),
        &env_map(&[]),
    )
    .expect("image generate");
    assert_eq!(parsed.operation, CliCommandOperation::Stream);
    assert_eq!(parsed.timeout_ms, DEFAULT_COMPUTE_TIMEOUT_MS);
    assert_eq!(
        parsed.params,
        json!({
            "providerId": "provider-1",
            "modelId": "image-1",
            "prompt": "a lighthouse",
            "options": {
                "size": "1024x1024",
                "quality": "high",
                "outputFormat": "webp",
                "outputCompression": 80,
                "background": "opaque",
                "moderation": "auto"
            }
        })
    );

    let parsed = parse_cli_arguments(
        &args(&[
            "video",
            "generate",
            "--provider=provider-1",
            "--model=video-1",
            "--stdin",
            "--seconds=8",
            "--ratio=16:9",
            "--duration",
            "-1",
            "--resolution=1080p",
            "--watermark=false",
            "--audio=true",
        ]),
        &env_map(&[]),
    )
    .expect("video generate");
    assert_eq!(parsed.operation, CliCommandOperation::Stream);
    assert!(parsed.read_stdin);
    assert_eq!(
        parsed.params,
        json!({
            "providerId": "provider-1",
            "modelId": "video-1",
            "options": {
                "seconds": "8",
                "ratio": "16:9",
                "duration": -1,
                "resolution": "1080p",
                "watermark": false,
                "generateAudio": true
            }
        })
    );

    assert!(
        parse_cli_arguments(
            &args(&[
                "image",
                "generate",
                "--provider",
                "provider-1",
                "--model",
                "image-1",
                "--prompt",
                "hello",
                "--out",
                "./image.png",
            ]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("Artifact options are not valid")
    );
}

#[test]
fn maps_speech_input_and_rejects_ambiguous_or_cross_domain_media_flags() {
    let parsed = parse_cli_arguments(
        &args(&[
            "audio",
            "speak",
            "--provider",
            "provider-1",
            "--model",
            "tts-1",
            "--text",
            "hello",
            "--voice",
            "alloy",
            "--format",
            "wav",
            "--speed",
            "1.25",
            "--instructions",
            "Speak softly",
        ]),
        &env_map(&[]),
    )
    .expect("audio speak");
    assert_eq!(parsed.operation, CliCommandOperation::Stream);
    assert_eq!(
        parsed.params,
        json!({
            "providerId": "provider-1",
            "modelId": "tts-1",
            "text": "hello",
            "options": {
                "voice": "alloy",
                "responseFormat": "wav",
                "speed": 1.25,
                "instructions": "Speak softly"
            }
        })
    );

    assert!(
        parse_cli_arguments(
            &args(&[
                "audio",
                "speak",
                "--provider",
                "provider-1",
                "--model",
                "tts-1",
                "--text",
                "hello",
                "--stdin",
            ]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("exactly one of --text or --stdin")
    );
    assert!(
        parse_cli_arguments(
            &args(&[
                "video",
                "generate",
                "--provider",
                "provider-1",
                "--model",
                "video-1",
                "--prompt",
                "hello",
                "--voice",
                "alloy",
            ]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("--voice is not valid for deepchat video generate")
    );
}

#[test]
fn keeps_media_options_discoverable_from_help() {
    assert!(format_cli_help(Some(("image", "generate"))).contains("--compression <n>"));
    assert!(format_cli_help(Some(("video", "generate"))).contains("--watermark <bool>"));
    assert!(format_cli_help(Some(("audio", "speak"))).contains("--voice <value>"));
}

#[test]
fn maps_ocr_input_modes_and_bounded_pdf_options() {
    let parsed = parse_cli_arguments(
        &args(&[
            "ocr",
            "extract",
            "--file",
            "./scan.pdf",
            "--backend",
            "cpu",
            "--page-count",
            "12",
            "--max-tokens",
            "4096",
        ]),
        &env_map(&[]),
    )
    .expect("ocr extract upload");
    assert_eq!(parsed.operation, CliCommandOperation::Upload);
    assert_eq!(parsed.input_path.as_deref(), Some("./scan.pdf"));
    assert_eq!(parsed.upload_max_bytes, Some(50 * 1024 * 1024));
    assert_eq!(parsed.contract, Some(CliContract::OcrExtractUpload));
    assert_eq!(
        parsed.params,
        json!({
            "mimeType": "application/pdf",
            "backend": "cpu",
            "sourcePageCountHint": 12,
            "generationTokenLimit": 4096
        })
    );

    let parsed = parse_cli_arguments(
        &args(&["ocr", "extract", "--artifact", "artifact_identifier_123"]),
        &env_map(&[]),
    )
    .expect("ocr extract artifact");
    assert_eq!(parsed.operation, CliCommandOperation::Rpc);
    assert_eq!(parsed.contract, Some(CliContract::OcrExtractArtifact));
    assert_eq!(
        parsed.params,
        json!({ "artifactId": "artifact_identifier_123" })
    );

    assert_eq!(
        parse_cli_arguments(&args(&["ocr", "status"]), &env_map(&[]))
            .unwrap()
            .contract,
        Some(CliContract::OcrGetRuntimeStatus)
    );
    let parsed = parse_cli_arguments(&args(&["ocr", "clear-cache"]), &env_map(&[])).unwrap();
    assert_eq!(parsed.contract, Some(CliContract::OcrClearCache));
    assert_eq!(parsed.timeout_ms, DEFAULT_COMPUTE_TIMEOUT_MS);
}

#[test]
fn rejects_ambiguous_or_unverifiable_file_input_options() {
    assert!(
        parse_cli_arguments(
            &args(&[
                "ocr",
                "extract",
                "--file",
                "./scan.png",
                "--artifact",
                "artifact_identifier_123",
            ]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("exactly one of --file or --artifact")
    );
    assert!(
        parse_cli_arguments(
            &args(&["ocr", "extract", "--file", "./scan.unknown"]),
            &env_map(&[])
        )
        .unwrap_err()
        .0
        .contains("provide --mime")
    );
    assert!(
        parse_cli_arguments(
            &args(&["ocr", "extract", "--file", "./scan.png", "--mime", "   "]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("--mime must not be empty")
    );
    assert!(
        parse_cli_arguments(
            &args(&[
                "ocr",
                "extract",
                "--artifact",
                "artifact_identifier_123",
                "--mime",
                "image/png",
            ]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("--mime is only valid together with --file")
    );
    assert!(
        parse_cli_arguments(
            &args(&[
                "ocr",
                "extract",
                "--file",
                "./scan.pdf",
                "--max-tokens",
                "16001"
            ]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("--max-tokens must not exceed 16000")
    );
    assert!(
        parse_cli_arguments(
            &args(&[
                "ocr",
                "extract",
                "--file",
                "./scan.png",
                "--page-count",
                "1"
            ]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("only valid for PDF input")
    );
}

#[test]
fn keeps_transcription_and_ocr_options_discoverable() {
    assert!(format_cli_help(Some(("audio", "transcribe"))).contains("--mime <type>"));
    assert!(format_cli_help(Some(("ocr", "extract"))).contains("--page-count <n>"));
    assert!(format_cli_help(None).contains("ocr clear-cache"));
}

#[test]
fn parses_public_skill_management_without_exposing_arbitrary_paths() {
    let parsed = parse_cli_arguments(&args(&["skill", "list"]), &env_map(&[])).unwrap();
    assert_eq!(parsed.operation, CliCommandOperation::Rpc);
    assert_eq!(parsed.contract, Some(CliContract::SkillsListPublic));
    assert_eq!(parsed.params, json!({}));

    let parsed = parse_cli_arguments(
        &args(&[
            "skill",
            "install",
            "--file",
            "./safe-skill.zip",
            "--agent",
            "agent-1",
            "--overwrite",
        ]),
        &env_map(&[]),
    )
    .unwrap();
    assert_eq!(parsed.operation, CliCommandOperation::Upload);
    assert_eq!(parsed.contract, Some(CliContract::SkillsInstallUpload));
    assert_eq!(parsed.input_path.as_deref(), Some("./safe-skill.zip"));
    assert_eq!(parsed.upload_max_bytes, Some(200 * 1024 * 1024));
    assert_eq!(
        parsed.params,
        json!({ "agentId": "agent-1", "filename": "safe-skill.zip", "overwrite": true })
    );

    let parsed = parse_cli_arguments(
        &args(&[
            "skill",
            "install",
            "--url",
            "https://skills.example/archive.zip?signature=private",
        ]),
        &env_map(&[]),
    )
    .unwrap();
    assert_eq!(parsed.operation, CliCommandOperation::Rpc);
    assert_eq!(parsed.contract, Some(CliContract::SkillsInstallPublicUrl));
    assert_eq!(
        parsed.params,
        json!({ "url": "https://skills.example/archive.zip?signature=private", "overwrite": false })
    );

    let parsed = parse_cli_arguments(
        &args(&["skill", "disable", "--name", "safe-skill"]),
        &env_map(&[]),
    )
    .unwrap();
    assert_eq!(parsed.contract, Some(CliContract::SkillsSetPublicStatus));
    assert_eq!(
        parsed.params,
        json!({ "name": "safe-skill", "enabled": false })
    );

    let parsed = parse_cli_arguments(
        &args(&["skill", "remove", "--name", "safe-skill"]),
        &env_map(&[]),
    )
    .unwrap();
    assert_eq!(parsed.contract, Some(CliContract::SkillsUninstallPublic));
    assert_eq!(parsed.params, json!({ "name": "safe-skill" }));

    assert!(
        parse_cli_arguments(
            &args(&["skill", "install", "--file", "a.zip", "--url", "https://x"]),
            &env_map(&[]),
        )
        .unwrap_err()
        .0
        .contains("exactly one of --file or --url")
    );
    assert!(
        parse_cli_arguments(&args(&["skill", "enable"]), &env_map(&[]))
            .unwrap_err()
            .0
            .contains("requires --name")
    );
    assert!(
        parse_cli_arguments(&args(&["skill", "list", "--overwrite"]), &env_map(&[]))
            .unwrap_err()
            .0
            .contains("--overwrite is not valid")
    );
}

#[test]
fn parses_public_mcp_administration_without_inline_config() {
    let parsed = parse_cli_arguments(&args(&["mcp", "list"]), &env_map(&[])).unwrap();
    assert_eq!(parsed.operation, CliCommandOperation::Rpc);
    assert_eq!(parsed.contract, Some(CliContract::McpListPublic));
    assert_eq!(parsed.params, json!({}));

    let parsed = parse_cli_arguments(
        &args(&["mcp", "add", "--name", "local-server", "--stdin"]),
        &env_map(&[]),
    )
    .unwrap();
    assert_eq!(parsed.contract, Some(CliContract::McpAddPublic));
    assert_eq!(parsed.params, json!({ "serverName": "local-server" }));
    assert!(parsed.read_stdin);
    assert_eq!(parsed.timeout_ms, DEFAULT_MUTATION_TIMEOUT_MS);

    let parsed = parse_cli_arguments(
        &args(&["mcp", "update", "--name=local-server", "--stdin"]),
        &env_map(&[]),
    )
    .unwrap();
    assert_eq!(parsed.contract, Some(CliContract::McpUpdatePublic));
    assert_eq!(parsed.params, json!({ "serverName": "local-server" }));
    assert!(parsed.read_stdin);

    let parsed = parse_cli_arguments(
        &args(&["mcp", "disable", "--name", "local-server"]),
        &env_map(&[]),
    )
    .unwrap();
    assert_eq!(parsed.contract, Some(CliContract::McpSetPublicStatus));
    assert_eq!(
        parsed.params,
        json!({ "serverName": "local-server", "enabled": false })
    );

    let parsed = parse_cli_arguments(
        &args(&["mcp", "start", "--name", "local-server"]),
        &env_map(&[]),
    )
    .unwrap();
    assert_eq!(parsed.contract, Some(CliContract::McpStartPublic));
    assert_eq!(parsed.params, json!({ "serverName": "local-server" }));

    let parsed = parse_cli_arguments(
        &args(&["mcp", "stop", "--name", "local-server"]),
        &env_map(&[]),
    )
    .unwrap();
    assert_eq!(parsed.contract, Some(CliContract::McpStopPublic));
    assert_eq!(parsed.params, json!({ "serverName": "local-server" }));

    let parsed = parse_cli_arguments(
        &args(&["mcp", "remove", "--name", "local-server"]),
        &env_map(&[]),
    )
    .unwrap();
    assert_eq!(parsed.contract, Some(CliContract::McpRemovePublic));
    assert_eq!(parsed.params, json!({ "serverName": "local-server" }));

    assert!(
        parse_cli_arguments(
            &args(&["mcp", "add", "--name", "local-server"]),
            &env_map(&[])
        )
        .unwrap_err()
        .0
        .contains("requires --stdin")
    );
    assert!(
        parse_cli_arguments(&args(&["mcp", "update", "--stdin"]), &env_map(&[]))
            .unwrap_err()
            .0
            .contains("requires --name")
    );
    assert!(
        parse_cli_arguments(
            &args(&["mcp", "list", "--name", "unexpected"]),
            &env_map(&[])
        )
        .unwrap_err()
        .0
        .contains("--name is not valid")
    );
}

#[test]
fn leaves_enough_time_for_approvals_and_large_artifact_delivery() {
    assert_eq!(
        parse_cli_arguments(
            &args(&["provider", "remove", "--provider", "provider-1"]),
            &env_map(&[])
        )
        .unwrap()
        .timeout_ms,
        DEFAULT_MUTATION_TIMEOUT_MS
    );
    assert_eq!(
        parse_cli_arguments(
            &args(&["skill", "enable", "--name", "skill-1"]),
            &env_map(&[])
        )
        .unwrap()
        .timeout_ms,
        DEFAULT_MUTATION_TIMEOUT_MS
    );
    assert_eq!(
        parse_cli_arguments(
            &args(&[
                "artifact",
                "get",
                "--id",
                "artifact_identifier_123",
                "--out",
                "./output.bin"
            ]),
            &env_map(&[]),
        )
        .unwrap()
        .timeout_ms,
        DEFAULT_COMPUTE_TIMEOUT_MS
    );
}

#[test]
fn accepts_user_data_dir_override_after_domain_and_verb() {
    let parsed = parse_cli_arguments(
        &args(&[
            "system",
            "status",
            "--user-data-dir",
            "/tmp/custom-profile",
            "--json",
        ]),
        &env_map(&[]),
    )
    .expect("user-data-dir");
    assert_eq!(parsed.user_data_dir.as_deref(), Some("/tmp/custom-profile"));
    assert_eq!(parsed.output_mode, CliOutputMode::Json);

    let parsed = parse_cli_arguments(
        &args(&["system", "status", "--user-data-dir=/tmp/eq-profile"]),
        &env_map(&[]),
    )
    .expect("user-data-dir=");
    assert_eq!(parsed.user_data_dir.as_deref(), Some("/tmp/eq-profile"));

    assert!(
        parse_cli_arguments(
            &args(&["--user-data-dir", "/tmp/bad", "system", "status"]),
            &env_map(&[]),
        )
        .is_err()
    );
}
