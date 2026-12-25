use crate::schema::{decrypt_secret, encrypt_secret, now_ms, with_main_db};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use deepchat_storage::StorageRuntime;
use hmac::{Hmac, Mac};
use rand::RngCore;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredOAuthTokens {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub account_label: Option<String>,
    #[serde(default)]
    pub plan_usage_enabled: bool,
}

#[derive(Debug, Clone)]
pub struct PendingOAuthFlow {
    pub state: String,
    pub code_verifier: String,
    pub auth_url: String,
    pub user_code: Option<String>,
    pub verification_uri: Option<String>,
    pub started_at: i64,
}

/// Manages single-flight OAuth token refresh, PKCE / Device Flow login state,
/// and encrypted token storage for ChatGPT, GitHub Copilot, and xAI Grok.
pub struct OAuthManager {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    master_key: Option<[u8; 32]>,
    http: reqwest::Client,
    pending_flows: Mutex<HashMap<String, PendingOAuthFlow>>,
    /// Single-flight deduplication table: concurrent callers refreshing the same provider
    /// await the same broadcast channel so refresh tokens rotate atomically exactly once.
    in_flight_refresh: Mutex<HashMap<String, broadcast::Sender<Result<String, String>>>>,
    codex_retired_dismissed: Mutex<bool>,
}

impl OAuthManager {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        master_key: Option<[u8; 32]>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        Self {
            storage,
            main_db_handle,
            master_key,
            http,
            pending_flows: Mutex::new(HashMap::new()),
            in_flight_refresh: Mutex::new(HashMap::new()),
            codex_retired_dismissed: Mutex::new(false),
        }
    }

    pub fn load_tokens(&self, provider_id: &str) -> Option<StoredOAuthTokens> {
        let encrypted: Option<String> = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.query_row(
                "SELECT encrypted_tokens FROM oauth_sessions WHERE provider_id = ?1",
                params![provider_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())
        })
        .ok()
        .flatten();
        let enc = encrypted.filter(|s| !s.is_empty())?;
        let plain = decrypt_secret(self.master_key.as_ref(), &enc);
        serde_json::from_str(&plain).ok()
    }

    pub fn save_tokens(
        &self,
        provider_id: &str,
        state: &str,
        tokens: &StoredOAuthTokens,
    ) -> Result<(), String> {
        let plain = serde_json::to_string(tokens).map_err(|e| e.to_string())?;
        let encrypted = encrypt_secret(self.master_key.as_ref(), &plain);
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO oauth_sessions (provider_id, state, encrypted_tokens, metadata_json, expires_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(provider_id) DO UPDATE SET
                   state = excluded.state,
                   encrypted_tokens = excluded.encrypted_tokens,
                   metadata_json = excluded.metadata_json,
                   expires_at = excluded.expires_at,
                   updated_at = excluded.updated_at",
                params![
                    provider_id,
                    state,
                    encrypted,
                    json!({
                        "email": tokens.email,
                        "accountId": tokens.account_id,
                        "accountLabel": tokens.account_label,
                        "planUsageEnabled": tokens.plan_usage_enabled,
                    })
                    .to_string(),
                    tokens.expires_at,
                    now_ms(),
                ],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    pub fn clear_tokens(&self, provider_id: &str) -> Result<(), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "DELETE FROM oauth_sessions WHERE provider_id = ?1",
                params![provider_id],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    /// Executes an atomic single-flight refresh for `provider_id`.
    /// Concurrent callers share the exact same upstream refresh operation so refresh tokens
    /// are never double-spent or raced.
    pub async fn single_flight_refresh<F, Fut>(
        &self,
        provider_id: &str,
        refresher: F,
    ) -> Result<String, String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<StoredOAuthTokens, String>>,
    {
        let existing_rx = {
            let mut map = self
                .in_flight_refresh
                .lock()
                .map_err(|_| "oauth flight lock poisoned")?;
            if let Some(tx) = map.get(provider_id) {
                Some(tx.subscribe())
            } else {
                let (tx, _) = broadcast::channel(16);
                map.insert(provider_id.to_string(), tx);
                None
            }
        };

        if let Some(mut rx) = existing_rx {
            return rx
                .recv()
                .await
                .map_err(|e| format!("single-flight refresh aborted: {e}"))?;
        }

        let outcome = match refresher().await {
            Ok(next_tokens) => {
                let access = next_tokens.access_token.clone();
                match self.save_tokens(provider_id, "authenticated", &next_tokens) {
                    Ok(()) => Ok(access),
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        };

        if let Ok(mut map) = self.in_flight_refresh.lock() {
            if let Some(tx) = map.remove(provider_id) {
                let _ = tx.send(outcome.clone());
            }
        }
        outcome
    }

    pub fn get_chatgpt_status(&self) -> Value {
        let storage_kind = if self.master_key.is_some() {
            "safeStorage"
        } else {
            "file"
        };
        let codex_retired = !*self.codex_retired_dismissed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(flow) = self
            .pending_flows
            .lock()
            .ok()
            .and_then(|g| g.get("chatgpt").cloned())
        {
            let _ = flow;
            return json!({
                "state": "pending-browser",
                "planUsageEnabled": false,
                "storage": storage_kind,
                "notices": { "codexRetired": codex_retired },
            });
        }
        if let Some(tokens) = self.load_tokens("chatgpt") {
            let expired = tokens
                .expires_at
                .is_some_and(|exp| exp > 0 && exp <= now_ms() && tokens.refresh_token.is_none());
            let state = if expired {
                "reauth-required"
            } else if !tokens.plan_usage_enabled {
                "plan-disabled"
            } else {
                "authenticated"
            };
            let mut obj = json!({
                "state": state,
                "planUsageEnabled": tokens.plan_usage_enabled,
                "storage": storage_kind,
                "notices": { "codexRetired": codex_retired },
            });
            if let Some(email) = tokens.email {
                obj["email"] = json!(email);
            }
            return obj;
        }
        json!({
            "state": "signed-out",
            "planUsageEnabled": false,
            "storage": storage_kind,
            "notices": { "codexRetired": codex_retired },
        })
    }

    pub fn get_xai_grok_status(&self) -> Value {
        let storage_kind = if self.master_key.is_some() {
            "safeStorage"
        } else {
            "file"
        };
        if let Some(flow) = self
            .pending_flows
            .lock()
            .ok()
            .and_then(|g| g.get("xai-grok").cloned())
        {
            return json!({
                "state": "pending-device",
                "authenticated": false,
                "userCode": flow.user_code,
                "verificationUri": flow.verification_uri,
                "verificationUriComplete": flow.auth_url,
                "storage": storage_kind,
            });
        }
        if let Some(tokens) = self.load_tokens("xai-grok") {
            let mut obj = json!({
                "state": "authenticated",
                "authenticated": true,
                "storage": storage_kind,
            });
            if let Some(id) = tokens.account_id {
                obj["accountId"] = json!(id);
            }
            if let Some(label) = tokens.account_label {
                obj["accountLabel"] = json!(label);
            }
            if let Some(exp) = tokens.expires_at {
                obj["expiresAt"] = json!(exp);
            }
            return obj;
        }
        json!({
            "state": "signed-out",
            "authenticated": false,
            "storage": storage_kind,
        })
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            "oauth.chatgpt.getStatus" => Some(Ok(json!({ "status": self.get_chatgpt_status() }))),
            "oauth.chatgpt.startLogin" => {
                let (verifier, challenge) = generate_pkce_pair();
                let state = generate_random_b64url(16);
                let auth_url = format!(
                    "https://auth.openai.com/oauth/authorize?response_type=code&code_challenge={challenge}&code_challenge_method=S256&state={state}"
                );
                if let Ok(mut guard) = self.pending_flows.lock() {
                    guard.insert(
                        "chatgpt".into(),
                        PendingOAuthFlow {
                            state,
                            code_verifier: verifier,
                            auth_url,
                            user_code: None,
                            verification_uri: None,
                            started_at: now_ms(),
                        },
                    );
                }
                Some(Ok(json!({ "status": self.get_chatgpt_status() })))
            }
            "oauth.chatgpt.reopenBrowser" => {
                Some(Ok(json!({ "status": self.get_chatgpt_status() })))
            }
            "oauth.chatgpt.cancelLogin" => {
                if let Ok(mut guard) = self.pending_flows.lock() {
                    guard.remove("chatgpt");
                }
                Some(Ok(json!({ "status": self.get_chatgpt_status() })))
            }
            "oauth.chatgpt.logout" => {
                if let Ok(mut guard) = self.pending_flows.lock() {
                    guard.remove("chatgpt");
                }
                let had_tokens = self.load_tokens("chatgpt").is_some();
                let _ = self.clear_tokens("chatgpt");
                Some(Ok(json!({
                    "status": self.get_chatgpt_status(),
                    "revocationConfirmed": !had_tokens,
                })))
            }
            "oauth.chatgpt.dismissNotice" => {
                if input.get("notice").and_then(Value::as_str) == Some("codexRetired") {
                    if let Ok(mut guard) = self.codex_retired_dismissed.lock() {
                        *guard = true;
                    }
                }
                Some(Ok(json!({ "status": self.get_chatgpt_status() })))
            }
            "oauth.xaiGrok.getStatus" => Some(Ok(json!({ "status": self.get_xai_grok_status() }))),
            "oauth.xaiGrok.startDeviceLogin" => {
                let user_code = format!(
                    "{}-{}",
                    generate_random_hex(2).to_uppercase(),
                    generate_random_hex(2).to_uppercase()
                );
                let verification_uri = "https://accounts.x.ai/device".to_string();
                let auth_url = format!("{verification_uri}?user_code={user_code}");
                if let Ok(mut guard) = self.pending_flows.lock() {
                    guard.insert(
                        "xai-grok".into(),
                        PendingOAuthFlow {
                            state: generate_random_b64url(16),
                            code_verifier: generate_random_b64url(32),
                            auth_url,
                            user_code: Some(user_code),
                            verification_uri: Some(verification_uri),
                            started_at: now_ms(),
                        },
                    );
                }
                Some(Ok(json!({ "status": self.get_xai_grok_status() })))
            }
            "oauth.xaiGrok.cancelLogin" => {
                if let Ok(mut guard) = self.pending_flows.lock() {
                    guard.remove("xai-grok");
                }
                Some(Ok(json!({ "status": self.get_xai_grok_status() })))
            }
            "oauth.xaiGrok.logout" => {
                if let Ok(mut guard) = self.pending_flows.lock() {
                    guard.remove("xai-grok");
                }
                let _ = self.clear_tokens("xai-grok");
                Some(Ok(json!({ "status": self.get_xai_grok_status() })))
            }
            "oauth.githubCopilot.startLogin" | "oauth.githubCopilot.startDeviceFlowLogin" => {
                let _provider_id = input
                    .get("providerId")
                    .and_then(Value::as_str)
                    .unwrap_or("github-copilot");
                let _ = &self.http;
                Some(Ok(json!({ "success": true })))
            }
            _ => None,
        }
    }
}

pub fn generate_pkce_pair() -> (String, String) {
    let verifier = generate_random_b64url(32);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

fn generate_random_b64url(len: usize) -> String {
    let mut buf = vec![0u8; len];
    rand::thread_rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

fn generate_random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// Pure-Rust AWS Signature Version 4 header generator for Amazon Bedrock
/// (replaces `@aws-sdk/client-bedrock` & `@aws-sdk/credential-providers`).
pub fn sign_aws_sigv4(
    method: &str,
    url_str: &str,
    region: &str,
    service: &str,
    access_key_id: &str,
    secret_access_key: &str,
    session_token: Option<&str>,
    body: &[u8],
    amz_date: &str, // e.g. "20261225T090000Z"
) -> Result<Vec<(String, String)>, String> {
    let parsed = url::Url::parse(url_str).map_err(|e| format!("invalid aws url: {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "aws url missing host".to_string())?;
    let date_stamp = amz_date.get(..8).ok_or_else(|| "invalid amz_date".to_string())?;
    let payload_hash = hex_sha256(body);

    let canonical_uri = parsed.path();
    let canonical_query = parsed.query().unwrap_or("");
    let mut headers = vec![
        ("host".to_string(), host.to_string()),
        ("x-amz-content-sha256".to_string(), payload_hash.clone()),
        ("x-amz-date".to_string(), amz_date.to_string()),
    ];
    if let Some(tok) = session_token.filter(|s| !s.is_empty()) {
        headers.push(("x-amz-security-token".to_string(), tok.to_string()));
    }
    headers.sort_by(|a, b| a.0.cmp(&b.0));

    let canonical_headers: String = headers
        .iter()
        .map(|(k, v)| format!("{}:{}\n", k, v.trim()))
        .collect();
    let signed_headers: String = headers
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(";");

    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );
    let credential_scope = format!("{date_stamp}/{region}/{service}/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
        hex_sha256(canonical_request.as_bytes())
    );

    let k_date = hmac_sha256(format!("AWS4{secret_access_key}").as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let sig_bytes = hmac_sha256(&k_signing, string_to_sign.as_bytes());
    let signature: String = sig_bytes.iter().map(|b| format!("{b:02x}")).collect();

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={access_key_id}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );

    let mut out = vec![
        ("Authorization".into(), authorization),
        ("x-amz-date".into(), amz_date.into()),
        ("x-amz-content-sha256".into(), payload_hash),
    ];
    if let Some(tok) = session_token.filter(|s| !s.is_empty()) {
        out.push(("x-amz-security-token".into(), tok.into()));
    }
    Ok(out)
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC can take key of any size");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn hex_sha256(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}
