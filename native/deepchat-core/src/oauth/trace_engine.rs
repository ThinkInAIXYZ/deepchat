//! Trace Engine device approval, adapted from the Apache-2.0 Trace Engine kit.
//! https://github.com/YourTraceApps/trace-engine/tree/main/kit
use super::{OAuthManager, decrypt_secret, encrypt_secret, now_ms, with_main_db};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout, timeout_at};
use tokio_util::sync::CancellationToken;

const PROVIDER: &str = "trace-engine";
const UNREACHABLE: &str = "Could not reach Trace Engine. Check that it is running.";
const EXPIRED: &str = "Trace Engine approval expired. Please try again.";

pub(super) struct Attempt {
    owner: i32,
    cancel: CancellationToken,
    grant: Option<Grant>,
}

struct Grant {
    port: u16,
    device_code: String,
    deadline: Instant,
    interval: Duration,
}

#[derive(Deserialize, Serialize)]
struct Connection {
    access_token: String,
    base_url: String,
}

fn gateway_port() -> Option<u16> {
    let home = std::env::home_dir()?;
    #[cfg(target_os = "macos")]
    let root = home.join("Library/Application Support");
    #[cfg(windows)]
    let root = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or(home);
    #[cfg(not(any(windows, target_os = "macos")))]
    let root = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let bytes = std::fs::read(root.join("TraceEngine/gateway.json")).ok()?;
    let gateway: Value = serde_json::from_slice(&bytes).ok()?;
    let port = &gateway["port"];
    port.as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .or_else(|| port.as_str()?.parse().ok())
        .filter(|n| *n > 0)
}

async fn post(port: u16, route: &str, data: Value) -> Result<(u16, Value), String> {
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| UNREACHABLE)?
        .post(format!("http://127.0.0.1:{port}/oauth/{route}"))
        .json(&data)
        .send()
        .await
        .map_err(|_| UNREACHABLE)?;
    let status = response.status().as_u16();
    let body = response
        .json()
        .await
        .map_err(|_| "Invalid Trace Engine response")?;
    Ok((status, body))
}

async fn request_code(port: u16) -> Result<(String, Grant), String> {
    #[derive(Deserialize)]
    struct Device {
        device_code: String,
        user_code: String,
        expires_in: u64,
        interval: Option<u64>,
    }
    let (status, body) = post(
        port,
        "device_authorization",
        json!({"client_name":"DeepChat"}),
    )
    .await?;
    let invalid = "Trace Engine refused the device request.";
    let device: Device = serde_json::from_value(body).map_err(|_| invalid)?;
    if status != 200
        || device.device_code.trim().is_empty()
        || device.user_code.trim().is_empty()
        || device.expires_in == 0
    {
        return Err(invalid.into());
    }
    Ok((
        device.user_code,
        Grant {
            port,
            device_code: device.device_code,
            deadline: Instant::now()
                .checked_add(Duration::from_secs(device.expires_in))
                .ok_or(invalid)?,
            interval: Duration::from_secs(
                device.interval.unwrap_or(1).max(1).min(device.expires_in),
            ),
        },
    ))
}

async fn approve(mut grant: Grant) -> Result<Connection, String> {
    let data = json!({"grant_type":"urn:ietf:params:oauth:grant-type:device_code","device_code":grant.device_code});
    loop {
        let started = Instant::now();
        let (status, body) = post(grant.port, "token", data.clone()).await?;
        if status == 200 {
            let invalid = "Invalid Trace Engine approval.";
            let connection: Connection = serde_json::from_value(body).map_err(|_| invalid)?;
            let url = url::Url::parse(&connection.base_url).map_err(|_| invalid)?;
            if !matches!(url.scheme(), "http" | "https")
                || url.host_str() != Some("127.0.0.1")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
                || connection.access_token.trim().is_empty()
            {
                return Err(invalid.into());
            }
            return Ok(connection);
        }
        match body["error"].as_str() {
            Some("authorization_pending") => {
                sleep(grant.interval.saturating_sub(started.elapsed())).await
            }
            Some("slow_down") => {
                grant.interval += Duration::from_secs(1);
                sleep(grant.interval).await;
            }
            Some("access_denied") => return Err("The request was denied in Trace Engine.".into()),
            Some("expired_token") => return Err(EXPIRED.into()),
            _ => return Err("Unable to connect to Trace Engine.".into()),
        }
    }
}

impl OAuthManager {
    pub(crate) fn cancel_trace_engine(&self, owner: Option<i32>) {
        let mut pending = self.trace_engine.lock().unwrap();
        if pending
            .as_ref()
            .is_some_and(|attempt| owner.is_none_or(|id| id == attempt.owner))
            && let Some(attempt) = pending.take()
        {
            attempt.cancel.cancel();
        }
    }

    pub(super) async fn begin_trace_engine(&self, owner: i32) -> Result<Value, String> {
        let cancel = CancellationToken::new();
        if let Some(previous) = self.trace_engine.lock().unwrap().replace(Attempt {
            owner,
            cancel: cancel.clone(),
            grant: None,
        }) {
            previous.cancel.cancel();
        }
        let request = async {
            let port = if let Some(port) = gateway_port() {
                port
            } else {
                let unavailable = "Open Trace Engine and try again. Download it from https://www.yourtraceapp.com/engine/";
                self.ctx
                    .host
                    .open_external("traceengine://connect")
                    .map_err(|_| unavailable)?;
                timeout(Duration::from_secs(20), async {
                    loop {
                        sleep(Duration::from_millis(500)).await;
                        if let Some(port) = gateway_port() {
                            return port;
                        }
                    }
                })
                .await
                .map_err(|_| unavailable)?
            };
            request_code(port).await
        };
        let result = tokio::select! {
            _ = cancel.cancelled() => return Err("Trace Engine connection cancelled".into()),
            result = request => result,
        };
        let mut pending = self.trace_engine.lock().unwrap();
        if cancel.is_cancelled() {
            return Err("Trace Engine connection cancelled".into());
        }
        match result {
            Ok((code, grant)) => {
                pending
                    .as_mut()
                    .ok_or("Trace Engine connection cancelled")?
                    .grant = Some(grant);
                Ok(json!({"userCode":code}))
            }
            Err(error) => {
                pending.take();
                Err(error)
            }
        }
    }

    pub(super) async fn finish_trace_engine(
        &self,
        owner: i32,
        input: &Value,
    ) -> Result<Value, String> {
        if input["providerId"] != PROVIDER {
            return Err("Expected the Trace Engine provider".into());
        }
        let Some((cancel, grant)) = self
            .trace_engine
            .lock()
            .unwrap()
            .as_mut()
            .filter(|flow| flow.owner == owner)
            .and_then(|flow| Some((flow.cancel.clone(), flow.grant.take()?)))
        else {
            return Ok(json!({"success":false}));
        };
        let result = tokio::select! {
            _ = cancel.cancelled() => return Ok(json!({"success":false})),
            result = timeout_at(grant.deadline, approve(grant)) => result,
        };
        // Manual writes invalidate the attempt under the same DB lock, after commit.
        let connected = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut pending = self.trace_engine.lock().unwrap();
            if cancel.is_cancelled() {
                return Ok(false);
            }
            pending.take();
            self.save_trace_connection(conn, result.map_err(|_| EXPIRED)??)?;
            Ok(true)
        })?;
        if connected {
            self.ctx
                .emit("providers.changed", json!({"providerIds":[PROVIDER]}));
        }
        Ok(json!({"success":connected}))
    }

    fn save_trace_connection(
        &self,
        conn: &rusqlite::Connection,
        connection: Connection,
    ) -> Result<(), String> {
        let key = self
            .ctx
            .master_key
            .as_ref()
            .ok_or("Secret storage unavailable")?;
        let plain = serde_json::to_string(&connection).map_err(|e| e.to_string())?;
        let encrypted = encrypt_secret(Some(key), &plain);
        if encrypted == plain {
            return Err("Secret storage unavailable".into());
        }
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        let now = now_ms();
        let changed = tx
            .execute(
                "UPDATE providers SET base_url=?1, api_key='', updated_at=?2 WHERE id=?3 AND custom=0",
                params![connection.base_url, now, PROVIDER],
            )
            .map_err(|e| e.to_string())?;
        if changed != 1 {
            return Err("Trace Engine provider not found".into());
        }
        tx.execute(
            "INSERT OR REPLACE INTO oauth_sessions
                (provider_id, state, encrypted_tokens, metadata_json, updated_at)
                VALUES (?1, 'authenticated', ?2, '{}', ?3)",
            params![PROVIDER, encrypted, now],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    }

    pub(crate) fn trace_engine_key(&self, base: &str) -> Option<String> {
        let enc = self.encrypted_tokens(PROVIDER).ok()??;
        let plain = decrypt_secret(self.ctx.master_key.as_ref(), &enc);
        let connection: Connection = serde_json::from_str(&plain).ok()?;
        (base == connection.base_url).then_some(connection.access_token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{ChatMessageInput, LlmStreamChunk};
    use axum::{
        Json, Router,
        http::HeaderMap,
        routing::{get, post},
    };

    #[tokio::test]
    async fn approved_trace_connection_is_local_cancellable_and_usable_by_dim() {
        let temp = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(temp.path());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}/v1");
        let endpoint = base.clone();
        let requested = std::sync::Arc::new(tokio::sync::Notify::new());
        let release = std::sync::Arc::new(tokio::sync::Notify::new());
        let gate = (requested.clone(), release.clone());
        let app = Router::new()
            .route("/oauth/device_authorization", post(|Json(input):Json<Value>| async move {
                assert_eq!(input["client_name"],"DeepChat");
                Json(json!({"device_code":"grant","user_code":"TEST-42","expires_in":60}))
            }))
            .route("/oauth/token", post(move |Json(input):Json<Value>| async move {
                let base = match input["device_code"].as_str() {
                    Some("delayed") => {
                        gate.0.notify_one();
                        gate.1.notified().await;
                        endpoint
                    }
                    Some("grant") => endpoint,
                    _ => "https://example.org/v1".into(),
                };
                Json(json!({"access_token":"local-approval","base_url":base}))
            }))
            .route("/v1/models", get(|headers:HeaderMap| async move {
                assert_eq!(headers["authorization"],"Bearer local-approval");
                Json(json!({"data":[{"id":"local-chat"}]}))
            }))
            .route("/v1/chat/completions",post(|headers:HeaderMap,Json(body):Json<Value>| async move {
                assert_eq!(headers["authorization"],"Bearer local-approval");
                assert_eq!(body["model"],"local-chat");
                let frame = json!({"id":"chatcmpl-test","model":"local-chat","object":"chat.completion.chunk","created":1,
                    "choices":[{"index":0,"delta":{"content":"connected"},"finish_reason":"stop"}]});
                ([("content-type","text/event-stream")],format!("data: {frame}\n\ndata: [DONE]\n\n"))
            }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let args = json!({"providerId":PROVIDER});
        let finish = "oauth.traceEngine.finishConnect";
        let (code, mut grant) = request_code(port).await.unwrap();
        assert_eq!(code, "TEST-42");
        grant.device_code = "invalid".into();
        assert!(approve(grant).await.is_err());

        let (_, mut grant) = request_code(port).await.unwrap();
        grant.device_code = "delayed".into();
        *core.oauth.trace_engine.lock().unwrap() = Some(Attempt {
            owner: 7,
            cancel: CancellationToken::new(),
            grant: Some(grant),
        });
        let manual = "http://127.0.0.1:1234/v1";
        let save = async {
            timeout(Duration::from_secs(5), requested.notified())
                .await
                .unwrap();
            let updates = json!({
                "providerId": PROVIDER,
                "updates": {"baseUrl": manual, "apiKey": "manual-key"}
            });
            core.handle_route("providers.update", &updates, 7)
                .await
                .unwrap();
            release.notify_one();
        };
        let (late, ()) = tokio::join!(core.handle_route(finish, &args, 7), save);
        assert_eq!(late.unwrap()["success"], false);
        let saved = core.providers.get_provider(PROVIDER).unwrap().unwrap();
        assert_eq!(saved.base_url, manual);
        assert_eq!(saved.api_key, "manual-key");
        assert!(core.oauth.trace_engine_key(&base).is_none());

        for cancelled in [true, false] {
            let (_, grant) = request_code(port).await.unwrap();
            *core.oauth.trace_engine.lock().unwrap() = Some(Attempt {
                owner: 7,
                cancel: CancellationToken::new(),
                grant: Some(grant),
            });
            assert_eq!(
                core.handle_route(finish, &args, 8).await.unwrap()["success"],
                false
            );
            core.handle_route(
                "oauth.traceEngine.cancelConnect",
                &json!({}),
                if cancelled { 7 } else { 8 },
            )
            .await
            .unwrap();
            let result = core.handle_route(finish, &args, 7).await.unwrap();
            assert_eq!(result, json!({"success":!cancelled}));
            if cancelled {
                assert!(core.oauth.trace_engine_key(&base).is_none());
            }
        }
        let view = core
            .providers
            .format_provider_view(PROVIDER)
            .unwrap()
            .unwrap();
        assert_eq!(view["baseUrl"], base);
        assert_eq!(view["storedCredentialConfigured"], true);
        assert!(!view.to_string().contains("local-approval"));
        assert!(
            !core
                .oauth
                .encrypted_tokens(PROVIDER)
                .unwrap()
                .unwrap()
                .contains("local-approval")
        );
        assert!(
            core.oauth
                .trace_engine_key("http://127.0.0.1:1/v1")
                .is_none()
        );
        assert_eq!(
            core.providers.test_connection(PROVIDER).await.unwrap()["isOk"],
            true
        );
        let models = core
            .providers
            .refresh_remote_models(PROVIDER)
            .await
            .unwrap();
        assert!(models.iter().any(|m| m["id"] == "local-chat"));
        core.handle_route(
            "providers.update",
            &json!({"providerId":PROVIDER,"updates":{"enable":true}}),
            7,
        )
        .await
        .unwrap();
        let params =
            core.providers
                .resolve_effective_generation_params(PROVIDER, "local-chat", &json!({}));
        let mut text = String::new();
        core.llm
            .stream_chat(
                PROVIDER,
                "local-chat",
                &[ChatMessageInput::text("user", "hello")],
                &[],
                &params,
                CancellationToken::new(),
                |chunk| {
                    if let LlmStreamChunk::TextDelta(delta) = chunk {
                        text.push_str(&delta);
                    }
                },
            )
            .await
            .unwrap();
        assert_eq!(text, "connected");
        core.handle_route(
            "providers.update",
            &json!({"providerId":PROVIDER,"updates":{"apiKey":""}}),
            7,
        )
        .await
        .unwrap();
        assert!(core.oauth.trace_engine_key(&base).is_none());
        server.abort();
    }
}
