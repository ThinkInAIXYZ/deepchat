#[cfg(unix)]
mod unix_transport_tests {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as BASE64URL};
    use deepchat_cli::{
        ArtifactDownloadInput, ArtifactMetadata, CliDiscoveryOptions, CliExitCode, CliIo,
        CliRpcInvocation, CliUploadInvocation, LOCAL_CONTROL_AGENT_TOKEN_ENV,
        LOCAL_CONTROL_DESCRIPTOR_FILENAME, LOCAL_CONTROL_PROTOCOL_VERSION,
        LOCAL_CONTROL_SURFACE_VERSION, LOCAL_CONTROL_UPLOAD_REQUEST_HEADER, LocalControlDescriptor,
        LocalControlEndpoint, LocalControlErrorCode, LocalControlRpcResponse,
        LocalControlUploadRequest, Platform, download_artifact, invoke_local_control_rpc,
        invoke_local_control_stream, invoke_local_control_upload, run_cli_with_io,
    };
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;
    use std::io::Cursor;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;
    use tokio_util::sync::CancellationToken;

    struct SocketGuard(PathBuf);
    impl Drop for SocketGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn new_socket_path() -> (PathBuf, SocketGuard) {
        let p = PathBuf::from(format!(
            "/tmp/dc-test-{}.sock",
            uuid::Uuid::new_v4().simple()
        ));
        (p.clone(), SocketGuard(p))
    }

    fn descriptor_for(sock_path: &std::path::Path) -> LocalControlDescriptor {
        LocalControlDescriptor {
            protocol_version: LOCAL_CONTROL_PROTOCOL_VERSION,
            surface_version: LOCAL_CONTROL_SURFACE_VERSION,
            app_version: "1.2.3".to_string(),
            endpoint: LocalControlEndpoint::Unix {
                path: sock_path.to_string_lossy().into_owned(),
            },
            pid: std::process::id(),
            token: "t".repeat(43),
            started_at: 1_700_000_000_000,
        }
    }

    async fn read_http_request_headers(
        reader: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    ) -> (String, BTreeMap<String, String>) {
        let mut req_line = String::new();
        reader.read_line(&mut req_line).await.unwrap();
        let mut headers = BTreeMap::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        (req_line.trim().to_string(), headers)
    }

    #[tokio::test]
    async fn rejects_oversized_declared_response_before_buffering() {
        let (sock_path, _guard) = new_socket_path();
        let listener = UnixListener::bind(&sock_path).unwrap();
        let descriptor = descriptor_for(&sock_path);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (r, mut w) = stream.into_split();
            let mut reader = BufReader::new(r);
            let (_line, headers) = read_http_request_headers(&mut reader).await;
            let len: usize = headers
                .get("content-length")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let mut body = vec![0u8; len];
            let _ = reader.read_exact(&mut body).await;

            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                16 * 1024 * 1024 + 1
            );
            let _ = w.write_all(resp.as_bytes()).await;
            let _ = w.flush().await;
        });

        let err = invoke_local_control_rpc(&CliRpcInvocation {
            descriptor: descriptor.clone(),
            token: descriptor.token.clone(),
            id: "request-1".to_string(),
            method: "cli.version".to_string(),
            params: json!({}),
            cancel: CancellationToken::new(),
        })
        .await
        .unwrap_err();

        assert_eq!(err.code, LocalControlErrorCode::InternalError);
        assert_eq!(err.exit_code, CliExitCode::Internal);
        let _ = server.await;
    }

    #[tokio::test]
    async fn uploads_stable_regular_file_snapshot_with_typed_envelope_and_100_continue() {
        let (sock_path, _guard) = new_socket_path();
        let listener = UnixListener::bind(&sock_path).unwrap();
        let descriptor = descriptor_for(&sock_path);

        let received_body = Arc::new(Mutex::new(Vec::<u8>::new()));
        let received_envelope = Arc::new(Mutex::new(None::<LocalControlUploadRequest>));
        let received_expect = Arc::new(Mutex::new(None::<String>));
        let bytes_before_continue = Arc::new(Mutex::new(0usize));

        let rb = Arc::clone(&received_body);
        let re = Arc::clone(&received_envelope);
        let rx = Arc::clone(&received_expect);
        let bbc = Arc::clone(&bytes_before_continue);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (r, mut w) = stream.into_split();
            let mut reader = BufReader::new(r);
            let (_line, headers) = read_http_request_headers(&mut reader).await;
            *rx.lock().unwrap() = headers.get("expect").cloned();

            // Wait briefly and ensure client did NOT transmit body bytes before 100 Continue
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            assert!(
                reader.buffer().is_empty(),
                "client sent bytes before 100 Continue"
            );
            *bbc.lock().unwrap() = reader.buffer().len();

            w.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await.unwrap();
            w.flush().await.unwrap();

            let raw_env = headers.get(LOCAL_CONTROL_UPLOAD_REQUEST_HEADER).unwrap();
            let decoded = BASE64URL.decode(raw_env).unwrap();
            let env_req: LocalControlUploadRequest = serde_json::from_slice(&decoded).unwrap();
            *re.lock().unwrap() = Some(env_req);

            let content_len: usize = headers.get("content-length").unwrap().parse().unwrap();
            let mut body = vec![0u8; content_len];
            reader.read_exact(&mut body).await.unwrap();
            *rb.lock().unwrap() = body;

            let payload = serde_json::to_string(&LocalControlRpcResponse::success(
                "request-1",
                json!({ "accepted": true }),
            ))
            .unwrap();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            w.write_all(resp.as_bytes()).await.unwrap();
            w.flush().await.unwrap();
        });

        let tmp = tempfile::tempdir().unwrap();
        let file_path = tmp.path().join("sample.wav");
        std::fs::write(&file_path, b"audio-bytes").unwrap();

        let result = invoke_local_control_upload(&CliUploadInvocation {
            rpc: CliRpcInvocation {
                descriptor: descriptor.clone(),
                token: descriptor.token.clone(),
                id: "request-1".to_string(),
                method: "audio.transcribeUpload".to_string(),
                params: json!({ "mimeType": "audio/wav", "filename": "sample.wav" }),
                cancel: CancellationToken::new(),
            },
            file_path,
            max_bytes: 64,
        })
        .await
        .expect("upload should succeed");

        server.await.unwrap();

        match result {
            LocalControlRpcResponse::Success(ok) => {
                assert_eq!(ok.result, json!({ "accepted": true }));
            }
            LocalControlRpcResponse::Failure(fail) => panic!("unexpected failure: {fail:?}"),
        }
        assert_eq!(
            received_expect.lock().unwrap().as_deref(),
            Some("100-continue")
        );
        assert_eq!(*bytes_before_continue.lock().unwrap(), 0);
        let env_req = received_envelope.lock().unwrap().clone().unwrap();
        assert_eq!(env_req.id, "request-1");
        assert_eq!(env_req.method, "audio.transcribeUpload");
        assert_eq!(env_req.params["filename"], "sample.wav");
        assert_eq!(env_req.upload.size, 11);
        let expected_sha: String = Sha256::digest(b"audio-bytes")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(env_req.upload.sha256, expected_sha);
        assert_eq!(*received_body.lock().unwrap(), b"audio-bytes");
    }

    #[tokio::test]
    async fn rejects_symlink_upload_sources_before_connecting() {
        let tmp = tempfile::tempdir().unwrap();
        let target_path = tmp.path().join("target.wav");
        let link_path = tmp.path().join("link.wav");
        std::fs::write(&target_path, b"audio-bytes").unwrap();
        std::os::unix::fs::symlink(&target_path, &link_path).unwrap();

        let descriptor = descriptor_for(std::path::Path::new("/tmp/unused-deepchat.sock"));
        let err = invoke_local_control_upload(&CliUploadInvocation {
            rpc: CliRpcInvocation {
                descriptor: descriptor.clone(),
                token: descriptor.token.clone(),
                id: "request-1".to_string(),
                method: "audio.transcribeUpload".to_string(),
                params: json!({}),
                cancel: CancellationToken::new(),
            },
            file_path: link_path,
            max_bytes: 64,
        })
        .await
        .unwrap_err();

        assert_eq!(err.code, LocalControlErrorCode::InvalidRequest);
        assert_eq!(err.exit_code, CliExitCode::Usage);
    }

    #[tokio::test]
    async fn round_trips_chunked_ndjson_stream_and_verifies_artifact_download() {
        let (sock_path, _guard) = new_socket_path();
        let listener = UnixListener::bind(&sock_path).unwrap();
        std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let descriptor = descriptor_for(&sock_path);

        let artifact_bytes = b"PNG-BINARY-ARTIFACT-PAYLOAD".to_vec();
        let artifact_sha: String = Sha256::digest(&artifact_bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let artifact_id = "artifact_identifier_123";
        let artifact_bytes_srv = artifact_bytes.clone();
        let artifact_sha_srv = artifact_sha.clone();
        let expected_token = descriptor.token.clone();

        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (stream, _) = listener.accept().await.unwrap();
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let (req_line, headers) = read_http_request_headers(&mut reader).await;
                assert_eq!(
                    headers.get("authorization").map(String::as_str),
                    Some(format!("Bearer {expected_token}").as_str())
                );
                let len: usize = headers
                    .get("content-length")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let mut body = vec![0u8; len];
                if len > 0 {
                    reader.read_exact(&mut body).await.unwrap();
                }

                if req_line.starts_with("POST /v1/stream ") {
                    let ev0 = json!({
                        "protocolVersion": 1,
                        "surfaceVersion": 2,
                        "sequence": 0,
                        "timestamp": 1_700_000_000_001u64,
                        "requestId": "stream-req-1",
                        "event": "models.invoke",
                        "data": { "type": "text_delta", "text": "Hello " }
                    });
                    let ev1 = json!({
                        "protocolVersion": 1,
                        "surfaceVersion": 2,
                        "sequence": 1,
                        "timestamp": 1_700_000_000_002u64,
                        "requestId": "stream-req-1",
                        "event": "models.invoke",
                        "data": { "type": "text_delta", "text": "world!" }
                    });
                    let term = LocalControlRpcResponse::success(
                        "stream-req-1",
                        json!({
                            "providerId": "openai",
                            "modelId": "gpt-4o",
                            "text": "Hello world!",
                            "finishReason": "complete",
                            "latency": {
                                "queueMs": 1,
                                "firstEventMs": 5,
                                "firstTextMs": 5,
                                "totalMs": 20
                            }
                        }),
                    );
                    let chunk1 = format!("{ev0}\n{ev1}\n");
                    let chunk2 = format!("{}\n", serde_json::to_string(&term).unwrap());
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson; charset=utf-8\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{chunk1}\r\n{:x}\r\n{chunk2}\r\n0\r\n\r\n",
                        chunk1.len(),
                        chunk2.len()
                    );
                    w.write_all(resp.as_bytes()).await.unwrap();
                    w.flush().await.unwrap();
                } else if req_line.starts_with(&format!("GET /v1/artifacts/{artifact_id} ")) {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nX-DeepChat-Artifact-Id: {artifact_id}\r\nX-Content-Sha256: {artifact_sha_srv}\r\nConnection: close\r\n\r\n",
                        artifact_bytes_srv.len()
                    );
                    w.write_all(hdr.as_bytes()).await.unwrap();
                    w.write_all(&artifact_bytes_srv).await.unwrap();
                    w.flush().await.unwrap();
                }
            }
        });

        // 1. Stream round-trip
        let mut received_chunks = Vec::new();
        let resp = invoke_local_control_stream(
            &CliRpcInvocation {
                descriptor: descriptor.clone(),
                token: descriptor.token.clone(),
                id: "stream-req-1".to_string(),
                method: "models.invoke".to_string(),
                params: json!({
                    "providerId": "openai",
                    "modelId": "gpt-4o",
                    "messages": [{ "role": "user", "content": "hi" }]
                }),
                cancel: CancellationToken::new(),
            },
            |event| {
                if let Some(t) = event.data.get("text").and_then(Value::as_str) {
                    received_chunks.push(t.to_string());
                }
                std::future::ready(Ok(()))
            },
        )
        .await
        .expect("stream succeeded");
        assert!(resp.is_ok());
        assert_eq!(received_chunks, vec!["Hello ", "world!"]);

        // 2. Artifact download + SHA-256 verify + exclusive publish
        let tmp = tempfile::tempdir().unwrap();
        let out_file = tmp.path().join("downloaded.png");
        let saved = download_artifact(&ArtifactDownloadInput {
            descriptor: descriptor.clone(),
            token: descriptor.token.clone(),
            metadata: ArtifactMetadata {
                id: artifact_id.to_string(),
                request_id: "stream-req-1".to_string(),
                owner: "human".to_string(),
                mime_type: "image/png".to_string(),
                size: artifact_bytes.len() as u64,
                sha256: artifact_sha.clone(),
                filename: "downloaded.png".to_string(),
                created_at: 1_700_000_000_000,
                expires_at: 1_700_000_100_000,
            },
            output_path: out_file.clone(),
            overwrite: false,
            cancel: CancellationToken::new(),
        })
        .await
        .expect("artifact download succeeded");
        assert_eq!(saved, out_file);
        assert_eq!(std::fs::read(&out_file).unwrap(), artifact_bytes);

        server.await.unwrap();
    }

    #[tokio::test]
    async fn run_cli_end_to_end_over_live_unix_socket_and_enforces_agent_guards() {
        let tmp = tempfile::tempdir().unwrap();
        let control_dir = tmp.path().join("local-control");
        std::fs::create_dir_all(&control_dir).unwrap();
        std::fs::set_permissions(&control_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

        let (sock_path, _guard) = new_socket_path();
        let listener = UnixListener::bind(&sock_path).unwrap();
        std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600)).unwrap();

        let token = "t".repeat(43);
        let desc_path = control_dir.join(LOCAL_CONTROL_DESCRIPTOR_FILENAME);
        std::fs::write(
            &desc_path,
            json!({
                "protocolVersion": 1,
                "surfaceVersion": 2,
                "appVersion": "1.3.0-beta.0",
                "endpoint": { "kind": "unix", "path": sock_path.to_string_lossy() },
                "pid": std::process::id(),
                "token": token,
                "startedAt": 1_700_000_000_000u64
            })
            .to_string(),
        )
        .unwrap();
        std::fs::set_permissions(&desc_path, std::fs::Permissions::from_mode(0o600)).unwrap();

        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (stream, _) = listener.accept().await.unwrap();
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let (_req_line, headers) = read_http_request_headers(&mut reader).await;
                let len: usize = headers
                    .get("content-length")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let mut body = vec![0u8; len];
                reader.read_exact(&mut body).await.unwrap();
                let req: Value = serde_json::from_slice(&body).unwrap();
                let req_id = req["id"].as_str().unwrap().to_string();
                let resp = LocalControlRpcResponse::success(
                    req_id,
                    json!({
                        "appVersion": "1.3.0-beta.0",
                        "protocolVersion": 1,
                        "surfaceVersion": 2
                    }),
                );
                let payload = serde_json::to_string(&resp).unwrap();
                let raw = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                    payload.len()
                );
                w.write_all(raw.as_bytes()).await.unwrap();
                w.flush().await.unwrap();
            }
        });

        let mut env = BTreeMap::new();
        env.insert(
            "DEEPCHAT_USER_DATA_DIR".to_string(),
            tmp.path().to_string_lossy().into_owned(),
        );

        // Human text mode
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_cli_with_io(
            &["system".into(), "version".into()],
            CliIo {
                env: env.clone(),
                discovery: CliDiscoveryOptions {
                    env: env.clone(),
                    platform: Platform::current(),
                    home_directory: None,
                    explicit_user_data_dir: None,
                    process_alive: None,
                },
                stdin: Cursor::new(Vec::new()),
                stdout: &mut stdout,
                stderr: &mut stderr,
                request_id: Some("e2e-1".to_string()),
                install_signal_handlers: false,
            },
        )
        .await;
        assert_eq!(code, CliExitCode::Success);
        let out_str = String::from_utf8(stdout).unwrap();
        assert!(out_str.contains("DeepChat 1.3.0-beta.0"));
        assert!(out_str.contains("Protocol 1, surface 2"));
        assert!(stderr.is_empty());

        // Machine JSON mode
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_cli_with_io(
            &["system".into(), "version".into(), "--json".into()],
            CliIo {
                env: env.clone(),
                discovery: CliDiscoveryOptions {
                    env: env.clone(),
                    platform: Platform::current(),
                    home_directory: None,
                    explicit_user_data_dir: None,
                    process_alive: None,
                },
                stdin: Cursor::new(Vec::new()),
                stdout: &mut stdout,
                stderr: &mut stderr,
                request_id: Some("e2e-2".to_string()),
                install_signal_handlers: false,
            },
        )
        .await;
        assert_eq!(code, CliExitCode::Success);
        let parsed: Value = serde_json::from_slice(&stdout).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["id"], "e2e-2");
        assert_eq!(parsed["result"]["appVersion"], "1.3.0-beta.0");

        // Agent guard rejects --out download
        let mut agent_env = env.clone();
        agent_env.insert(LOCAL_CONTROL_AGENT_TOKEN_ENV.to_string(), "a".repeat(43));
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_cli_with_io(
            &[
                "artifact".into(),
                "get".into(),
                "--id".into(),
                "artifact_identifier_123".into(),
                "--out".into(),
                tmp.path().join("nope.bin").to_string_lossy().into_owned(),
                "--json".into(),
            ],
            CliIo {
                env: agent_env.clone(),
                discovery: CliDiscoveryOptions {
                    env: agent_env,
                    platform: Platform::current(),
                    home_directory: None,
                    explicit_user_data_dir: None,
                    process_alive: None,
                },
                stdin: Cursor::new(Vec::new()),
                stdout: &mut stdout,
                stderr: &mut stderr,
                request_id: Some("e2e-agent-1".to_string()),
                install_signal_handlers: false,
            },
        )
        .await;
        assert_eq!(code, CliExitCode::Authorization);
        let parsed: Value = serde_json::from_slice(&stdout).unwrap();
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["error"]["code"], "permission_denied");

        server.await.unwrap();
    }

    #[tokio::test]
    async fn streams_model_invoke_text_and_jsonl_and_enforces_request_timeout() {
        let tmp = tempfile::tempdir().unwrap();
        let control_dir = tmp.path().join("local-control");
        std::fs::create_dir_all(&control_dir).unwrap();
        std::fs::set_permissions(&control_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

        let (sock_path, _guard) = new_socket_path();
        let listener = UnixListener::bind(&sock_path).unwrap();
        std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600)).unwrap();

        let token = "t".repeat(43);
        let desc_path = control_dir.join(LOCAL_CONTROL_DESCRIPTOR_FILENAME);
        std::fs::write(
            &desc_path,
            json!({
                "protocolVersion": 1,
                "surfaceVersion": 2,
                "appVersion": "1.3.0-beta.0",
                "endpoint": { "kind": "unix", "path": sock_path.to_string_lossy() },
                "pid": std::process::id(),
                "token": token,
                "startedAt": 1_700_000_000_000u64
            })
            .to_string(),
        )
        .unwrap();
        std::fs::set_permissions(&desc_path, std::fs::Permissions::from_mode(0o600)).unwrap();

        let server = tokio::spawn(async move {
            for idx in 0..3 {
                let (stream, _) = listener.accept().await.unwrap();
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let (_req_line, headers) = read_http_request_headers(&mut reader).await;
                let len: usize = headers
                    .get("content-length")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let mut body = vec![0u8; len];
                if len > 0 {
                    reader.read_exact(&mut body).await.unwrap();
                }
                let req: Value = serde_json::from_slice(&body).unwrap();
                let req_id = req["id"].as_str().unwrap().to_string();

                if idx == 2 {
                    // Stall longer than client --timeout 80
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    continue;
                }

                // Verify stdin prompt arrived properly
                assert_eq!(req["params"]["messages"][0]["content"], "stdin prompt");
                let ev = json!({
                    "protocolVersion": 1,
                    "surfaceVersion": 2,
                    "sequence": 0,
                    "timestamp": 1_700_000_000_001u64,
                    "requestId": req_id,
                    "event": "models.invoke",
                    "data": { "type": "text_delta", "text": "Hi\u{001b}there\u{202e}!" }
                });
                let term = LocalControlRpcResponse::success(
                    req_id,
                    json!({
                        "providerId": "p1",
                        "modelId": "m1",
                        "text": "Hi\u{001b}there\u{202e}!",
                        "finishReason": "complete",
                        "latency": {
                            "queueMs": 0,
                            "firstEventMs": 1,
                            "firstTextMs": 1,
                            "totalMs": 2
                        }
                    }),
                );
                let body_str = format!("{ev}\n{}\n", serde_json::to_string(&term).unwrap());
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson; charset=utf-8\r\nConnection: close\r\n\r\n{body_str}"
                );
                w.write_all(resp.as_bytes()).await.unwrap();
                w.flush().await.unwrap();
            }
        });

        let mut env = BTreeMap::new();
        env.insert(
            "DEEPCHAT_USER_DATA_DIR".to_string(),
            tmp.path().to_string_lossy().into_owned(),
        );

        // 1. Streaming text mode sanitizes terminal control and bidi chars
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_cli_with_io(
            &[
                "model".into(),
                "invoke".into(),
                "--provider".into(),
                "p1".into(),
                "--model".into(),
                "m1".into(),
                "--stdin".into(),
            ],
            CliIo {
                env: env.clone(),
                discovery: CliDiscoveryOptions {
                    env: env.clone(),
                    platform: Platform::current(),
                    home_directory: None,
                    explicit_user_data_dir: None,
                    process_alive: None,
                },
                stdin: Cursor::new(b"stdin prompt".to_vec()),
                stdout: &mut stdout,
                stderr: &mut stderr,
                request_id: Some("stream-text-1".to_string()),
                install_signal_handlers: false,
            },
        )
        .await;
        assert_eq!(code, CliExitCode::Success);
        assert_eq!(String::from_utf8(stdout).unwrap(), "Hithere!\n");
        assert!(stderr.is_empty());

        // 2. Streaming jsonl mode emits event envelope + terminal response
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_cli_with_io(
            &[
                "model".into(),
                "invoke".into(),
                "--provider".into(),
                "p1".into(),
                "--model".into(),
                "m1".into(),
                "--stdin".into(),
                "--jsonl".into(),
            ],
            CliIo {
                env: env.clone(),
                discovery: CliDiscoveryOptions {
                    env: env.clone(),
                    platform: Platform::current(),
                    home_directory: None,
                    explicit_user_data_dir: None,
                    process_alive: None,
                },
                stdin: Cursor::new(b"stdin prompt".to_vec()),
                stdout: &mut stdout,
                stderr: &mut stderr,
                request_id: Some("stream-jsonl-1".to_string()),
                install_signal_handlers: false,
            },
        )
        .await;
        assert_eq!(code, CliExitCode::Success);
        let lines: Vec<String> = String::from_utf8(stdout)
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(lines.len(), 2);
        let ev: Value = serde_json::from_str(&lines[0]).unwrap();
        let term: Value = serde_json::from_str(&lines[1]).unwrap();
        assert_eq!(ev["sequence"], 0);
        assert_eq!(ev["data"]["type"], "text_delta");
        assert_eq!(term["ok"], true);
        assert_eq!(term["id"], "stream-jsonl-1");

        // 3. Timeout triggers cancelled exit code (7) and timeout error code
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_cli_with_io(
            &[
                "system".into(),
                "status".into(),
                "--timeout".into(),
                "80".into(),
                "--json".into(),
            ],
            CliIo {
                env: env.clone(),
                discovery: CliDiscoveryOptions {
                    env,
                    platform: Platform::current(),
                    home_directory: None,
                    explicit_user_data_dir: None,
                    process_alive: None,
                },
                stdin: Cursor::new(Vec::new()),
                stdout: &mut stdout,
                stderr: &mut stderr,
                request_id: Some("timeout-1".to_string()),
                install_signal_handlers: false,
            },
        )
        .await;
        assert_eq!(code, CliExitCode::Cancelled);
        let parsed: Value = serde_json::from_slice(&stdout).unwrap();
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["error"]["code"], "timeout");
        assert_eq!(parsed["error"]["retriable"], true);

        server.await.unwrap();
    }
}
