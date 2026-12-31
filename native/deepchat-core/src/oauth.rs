mod token_dance;
mod trace_engine;

use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{
    decrypt_secret, encrypt_secret, get_app_setting, now_ms, set_app_setting, with_main_db,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use deepchat_storage::StorageRuntime;
use hmac::{Hmac, Mac};
use rand::RngCore;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{OnceCell, oneshot};

type HmacSha256 = Hmac<Sha256>;

const CHATGPT_ISSUER: &str = "https://auth.openai.com";
const CHATGPT_AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
const CHATGPT_TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
const CHATGPT_DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
const CHATGPT_SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const CHATGPT_REDIRECT_URI: &str = "http://127.0.0.1:1455/auth/callback";

const XAI_GROK_OAUTH_CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const XAI_GROK_OAUTH_DISCOVERY_URL: &str = "https://auth.x.ai/.well-known/openid-configuration";
const XAI_GROK_OAUTH_SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
const XAI_GROK_DEVICE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";

const GITHUB_COPILOT_CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
const GITHUB_DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
const GITHUB_ACCESS_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
const GITHUB_COPILOT_TOKEN_URL: &str = "https://api.github.com/copilot_internal/v2/token";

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
    pub client_id: Option<String>,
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

async fn xai_discovery(client: &reqwest::Client) -> Result<Value, String> {
    client
        .get(XAI_GROK_OAUTH_DISCOVERY_URL)
        .header("User-Agent", "DeepChat/xai-grok-oauth")
        .send()
        .await
        .map_err(|_| "xAI OIDC discovery failed")?
        .error_for_status()
        .map_err(|_| "xAI OIDC discovery rejected")?
        .json()
        .await
        .map_err(|_| "Invalid xAI OIDC discovery JSON".into())
}

type RefreshFlight = OnceCell<Result<String, String>>;

struct CachedCopilotSession {
    source: [u8; 32],
    token: String,
    expires_at_ms: i64,
}

/// Manages single-flight OAuth token refresh, real PKCE loopback + Device Flow login,
/// encrypted token storage, and upstream revocation for ChatGPT, GitHub Copilot, and xAI Grok.
pub struct OAuthManager {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    ctx: Arc<CoreRuntimeContext>,
    pending_flows: Arc<Mutex<HashMap<String, PendingOAuthFlow>>>,
    cancel_senders: Arc<Mutex<HashMap<String, oneshot::Sender<()>>>>,
    trace_engine: Mutex<Option<trace_engine::Attempt>>,
    token_dance: Mutex<Option<(i32, tokio_util::sync::CancellationToken)>>,
    in_flight_refresh: Mutex<HashMap<String, Weak<RefreshFlight>>>,
    copilot_exchange: tokio::sync::Mutex<()>,
    copilot_session_cache: Mutex<Option<CachedCopilotSession>>,
}

impl OAuthManager {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        ctx: Arc<CoreRuntimeContext>,
    ) -> Self {
        Self {
            storage,
            main_db_handle,
            ctx,
            pending_flows: Arc::new(Mutex::new(HashMap::new())),
            cancel_senders: Arc::new(Mutex::new(HashMap::new())),
            trace_engine: Mutex::new(None),
            token_dance: Mutex::new(None),
            in_flight_refresh: Mutex::new(HashMap::new()),
            copilot_session_cache: Mutex::new(None),
            copilot_exchange: tokio::sync::Mutex::new(()),
        }
    }

    fn token_record(
        conn: &rusqlite::Connection,
        provider_id: &str,
    ) -> Result<Option<String>, String> {
        conn.query_row(
            "SELECT encrypted_tokens FROM oauth_sessions WHERE provider_id = ?1",
            params![provider_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())
    }

    fn encrypted_tokens(&self, provider_id: &str) -> Result<Option<String>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Self::token_record(conn, provider_id)
        })
    }

    pub fn load_tokens(&self, provider_id: &str) -> Option<StoredOAuthTokens> {
        let enc = self.encrypted_tokens(provider_id).ok()??;
        let plain = decrypt_secret(self.ctx.master_key.as_ref(), &enc);
        serde_json::from_str(&plain).ok()
    }

    pub fn save_tokens(
        &self,
        provider_id: &str,
        state: &str,
        tokens: &StoredOAuthTokens,
    ) -> Result<(), String> {
        self.store_tokens(provider_id, state, tokens, None)
    }

    fn store_tokens(
        &self,
        provider_id: &str,
        state: &str,
        tokens: &StoredOAuthTokens,
        expected: Option<&Option<String>>,
    ) -> Result<(), String> {
        let plain = serde_json::to_string(tokens).map_err(|e| e.to_string())?;
        let encrypted = encrypt_secret(self.ctx.master_key.as_ref(), &plain);
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            // Compare and publish under the same database writer as login and logout.
            if let Some(previous) = expected
                && &Self::token_record(conn, provider_id)? != previous
            {
                return Err("OAuth account changed during refresh".into());
            }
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
        if provider_id == "github-copilot"
            && let Ok(mut c) = self.copilot_session_cache.lock()
        {
            *c = None;
        }
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "DELETE FROM oauth_sessions WHERE provider_id = ?1",
                params![provider_id],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    /// Exchanges a GitHub OAuth token for a short-lived GitHub Copilot API session token.
    pub async fn exchange_copilot_session_token(
        &self,
        oauth_token: &str,
    ) -> Result<String, String> {
        let _exchange = self.copilot_exchange.lock().await;
        let source: [u8; 32] = Sha256::digest(oauth_token.as_bytes()).into();
        let now = now_ms();
        if let Ok(guard) = self.copilot_session_cache.lock()
            && let Some(cached) = guard.as_ref()
            && cached.source == source
            && cached.expires_at_ms > now + 60_000
        {
            return Ok(cached.token.clone());
        }
        let client = self.ctx.http_client(20)?;
        let resp = client
            .get(GITHUB_COPILOT_TOKEN_URL)
            .header("Authorization", format!("token {oauth_token}"))
            .header("Accept", "application/json")
            .header("User-Agent", "GithubCopilot/1.155.0")
            .header("X-GitHub-Api-Version", "2025-04-01")
            .send()
            .await
            .map_err(|e| format!("GitHub Copilot token exchange failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "GitHub Copilot token exchange HTTP {}",
                resp.status().as_u16()
            ));
        }
        let body: Value = resp.json().await.map_err(|e| e.to_string())?;
        let token = body
            .get("token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "GitHub Copilot response missing token".to_string())?
            .to_string();
        let expires_at_ms = body
            .get("expires_at")
            .and_then(Value::as_i64)
            .map(|secs| secs * 1000)
            .unwrap_or(now + 15 * 60 * 1000);
        if let Ok(mut guard) = self.copilot_session_cache.lock() {
            *guard = Some(CachedCopilotSession {
                source,
                token: token.clone(),
                expires_at_ms,
            });
        }
        Ok(token)
    }

    /// Atomic single-flight refresh deduplicating concurrent refresh callers.
    pub async fn single_flight_refresh<F, Fut>(
        &self,
        provider_id: &str,
        refresher: F,
    ) -> Result<String, String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<StoredOAuthTokens, String>>,
    {
        // A cancelled leader drops its initializer. An existing waiter takes
        // over, and the last caller releases the result (including its token).
        let flight = {
            let mut map = self
                .in_flight_refresh
                .lock()
                .map_err(|_| "OAuth lock poisoned")?;
            if let Some(flight) = map.get(provider_id).and_then(Weak::upgrade) {
                flight
            } else {
                let flight = Arc::new(OnceCell::new());
                map.insert(provider_id.into(), Arc::downgrade(&flight));
                flight
            }
        };
        flight
            .get_or_init(|| async {
                let before = self.encrypted_tokens(provider_id)?;
                let tokens = refresher().await?;
                self.store_tokens(provider_id, "authenticated", &tokens, Some(&before))?;
                Ok(tokens.access_token)
            })
            .await
            .clone()
    }

    pub(crate) fn reject_copilot_session(&self, token: &[u8; 32]) {
        if let Ok(mut cache) = self.copilot_session_cache.lock()
            && cache
                .as_ref()
                .is_some_and(|c| &<[u8; 32]>::from(Sha256::digest(&c.token)) == token)
        {
            *cache = None;
        }
    }

    /// Rotate only the credential rejected by the provider. A concurrent
    /// refresh may already have published a new credential for this account.
    pub(crate) async fn refresh_access(
        &self,
        provider_id: &str,
        rejected: &[u8; 32],
    ) -> Result<String, String> {
        self.single_flight_refresh(provider_id, || async {
            let mut tokens = self
                .load_tokens(provider_id)
                .ok_or("OAuth account unavailable")?;
            if &<[u8; 32]>::from(Sha256::digest(&tokens.access_token)) != rejected {
                return Err("OAuth credential already changed".into());
            }
            let refresh = tokens
                .refresh_token
                .as_deref()
                .filter(|v| !v.is_empty())
                .ok_or("OAuth sign-in required")?;
            let client = self
                .ctx
                .http_client_builder(30)?
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| "Cannot initialize OAuth client")?;
            let (endpoint, default_client) = match provider_id {
                "chatgpt" => (CHATGPT_TOKEN_URL.to_owned(), CHATGPT_DYNAMIC_CLIENT_ID),
                "xai-grok" => {
                    let doc = xai_discovery(&client).await?;
                    let endpoint = doc["token_endpoint"]
                        .as_str()
                        .ok_or("Missing token endpoint")?;
                    let url = url::Url::parse(endpoint).map_err(|_| "Invalid token endpoint")?;
                    if url.scheme() != "https" || url.host_str() != Some("auth.x.ai") {
                        return Err("Unexpected token endpoint".into());
                    }
                    (endpoint.to_owned(), XAI_GROK_OAUTH_CLIENT_ID)
                }
                _ => return Err("Provider does not support token refresh".into()),
            };
            let response = client
                .post(endpoint)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(encode_form(&[
                    ("grant_type", "refresh_token"),
                    (
                        "client_id",
                        tokens.client_id.as_deref().unwrap_or(default_client),
                    ),
                    ("refresh_token", refresh),
                ]))
                .send()
                .await
                .map_err(|_| "OAuth refresh unavailable")?
                .error_for_status()
                .map_err(|_| "OAuth sign-in required")?;
            let body: Value = response
                .json()
                .await
                .map_err(|_| "Invalid token response")?;
            tokens.access_token = body["access_token"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or("Missing access token")?
                .to_owned();
            if let Some(value) = body["refresh_token"].as_str().filter(|v| !v.is_empty()) {
                tokens.refresh_token = Some(value.to_owned());
            }
            tokens.expires_at = body["expires_in"]
                .as_i64()
                .and_then(|s| now_ms().checked_add(s.checked_mul(1000)?));
            Ok(tokens)
        })
        .await
    }

    fn codex_retired_notice_pending(&self) -> bool {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "oauth.chatgpt.codexRetiredPending")
                .and_then(|v| v.as_bool())
                .unwrap_or(false))
        })
        .unwrap_or(false)
    }

    pub fn get_chatgpt_status(&self) -> Value {
        let storage_kind = if self.ctx.master_key.is_some() {
            "safeStorage"
        } else {
            "file"
        };
        let codex_retired = self.codex_retired_notice_pending();
        if self
            .pending_flows
            .lock()
            .ok()
            .and_then(|g| g.get("chatgpt").cloned())
            .is_some()
        {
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
        let storage_kind = if self.ctx.master_key.is_some() {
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

    fn emit_chatgpt_status(&self) {
        self.ctx.emit(
            "oauth.chatgpt.statusChanged",
            json!({ "status": self.get_chatgpt_status() }),
        );
    }

    fn emit_xai_grok_status(&self) {
        self.ctx.emit(
            "oauth.xaiGrok.statusChanged",
            json!({ "status": self.get_xai_grok_status() }),
        );
    }

    fn cancel_flow(&self, provider_id: &str) {
        if let Ok(mut flows) = self.pending_flows.lock() {
            flows.remove(provider_id);
        }
        if let Ok(mut senders) = self.cancel_senders.lock()
            && let Some(tx) = senders.remove(provider_id)
        {
            let _ = tx.send(());
        }
    }

    async fn start_chatgpt_login(&self) -> Result<Value, String> {
        let client = self.ctx.http_client(30)?;
        self.cancel_flow("chatgpt");
        let (verifier, challenge) = generate_pkce_pair();
        let state = generate_random_b64url(24);
        let nonce = generate_random_b64url(24);
        let redirect_enc = percent_encode(CHATGPT_REDIRECT_URI);
        let scope_enc = percent_encode(CHATGPT_SCOPES);
        let auth_url = format!(
            "{CHATGPT_AUTHORIZE_URL}?response_type=code&client_id={CHATGPT_DYNAMIC_CLIENT_ID}&redirect_uri={redirect_enc}&scope={scope_enc}&code_challenge={challenge}&code_challenge_method=S256&state={state}&nonce={nonce}&agent_name=DeepChat"
        );

        let listener = TcpListener::bind("127.0.0.1:1455")
            .await
            .map_err(|e| format!("failed to bind ChatGPT OAuth callback port 1455: {e}"))?;

        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
        if let Ok(mut g) = self.pending_flows.lock() {
            g.insert(
                "chatgpt".into(),
                PendingOAuthFlow {
                    state: state.clone(),
                    code_verifier: verifier.clone(),
                    auth_url: auth_url.clone(),
                    user_code: None,
                    verification_uri: None,
                    started_at: now_ms(),
                },
            );
        }
        if let Ok(mut g) = self.cancel_senders.lock() {
            g.insert("chatgpt".into(), cancel_tx);
        }

        let _ = self.ctx.host.open_external(&auth_url);
        self.emit_chatgpt_status();

        let storage = Arc::clone(&self.storage);
        let main_db_handle = self.main_db_handle.clone();
        let ctx = Arc::clone(&self.ctx);
        let pending_flows = Arc::clone(&self.pending_flows);
        let cancel_senders = Arc::clone(&self.cancel_senders);

        tokio::spawn(async move {
            let callback_result = tokio::select! {
                _ = &mut cancel_rx => Err("cancelled".to_string()),
                _ = tokio::time::sleep(std::time::Duration::from_secs(600)) => Err("timed out".to_string()),
                res = accept_oauth_callback(listener, "/auth/callback", &state) => res,
            };

            if let Ok(code) = callback_result {
                let form = [
                    ("grant_type", "authorization_code"),
                    ("client_id", CHATGPT_DYNAMIC_CLIENT_ID),
                    ("code", code.as_str()),
                    ("redirect_uri", CHATGPT_REDIRECT_URI),
                    ("code_verifier", verifier.as_str()),
                ];
                if let Ok(resp) = client
                    .post(CHATGPT_TOKEN_URL)
                    .header("Content-Type", "application/x-www-form-urlencoded")
                    .body(encode_form(&form))
                    .send()
                    .await
                    && resp.status().is_success()
                    && let Ok(body) = resp.json::<Value>().await
                    && let Some(access) = body.get("access_token").and_then(Value::as_str)
                {
                    let refresh = body
                        .get("refresh_token")
                        .and_then(Value::as_str)
                        .map(String::from);
                    let expires_in = body
                        .get("expires_in")
                        .and_then(Value::as_i64)
                        .unwrap_or(3600);
                    let scope_str = body.get("scope").and_then(Value::as_str).unwrap_or("");
                    let plan_enabled =
                        scope_str.contains("chatgpt.tokens.use.direct") || !access.is_empty();
                    let jwt_claims = body
                        .get("id_token")
                        .and_then(Value::as_str)
                        .map(decode_jwt_payload)
                        .unwrap_or_else(|| json!({}));
                    let email = jwt_claims
                        .get("email")
                        .and_then(Value::as_str)
                        .map(String::from);
                    let tokens = StoredOAuthTokens {
                        access_token: access.to_string(),
                        refresh_token: refresh,
                        expires_at: Some(now_ms() + expires_in * 1000),
                        email,
                        account_id: jwt_claims
                            .get("sub")
                            .and_then(Value::as_str)
                            .map(String::from),
                        account_label: None,
                        client_id: body
                            .get("client_id")
                            .and_then(Value::as_str)
                            .map(String::from),
                        plan_usage_enabled: plan_enabled,
                    };
                    let plain = serde_json::to_string(&tokens).unwrap_or_default();
                    let encrypted = encrypt_secret(ctx.master_key.as_ref(), &plain);
                    let _ = with_main_db(&storage, &main_db_handle, |conn| {
                        conn.execute(
                                        "INSERT INTO oauth_sessions (provider_id, state, encrypted_tokens, metadata_json, expires_at, updated_at)
                                         VALUES ('chatgpt', 'authenticated', ?1, ?2, ?3, ?4)
                                         ON CONFLICT(provider_id) DO UPDATE SET state='authenticated', encrypted_tokens=excluded.encrypted_tokens, metadata_json=excluded.metadata_json, expires_at=excluded.expires_at, updated_at=excluded.updated_at",
                                        params![encrypted, json!({"email": tokens.email, "planUsageEnabled": tokens.plan_usage_enabled}).to_string(), tokens.expires_at, now_ms()],
                                    ).map_err(|e| e.to_string())?;
                        Ok(())
                    });
                }
            }

            if let Ok(mut g) = pending_flows.lock() {
                g.remove("chatgpt");
            }
            if let Ok(mut g) = cancel_senders.lock() {
                g.remove("chatgpt");
            }
            let storage_kind = if ctx.master_key.is_some() {
                "safeStorage"
            } else {
                "file"
            };
            let authenticated = with_main_db(&storage, &main_db_handle, |conn| {
                let exists: bool = conn
                    .query_row(
                        "SELECT 1 FROM oauth_sessions WHERE provider_id = 'chatgpt'",
                        [],
                        |_| Ok(true),
                    )
                    .optional()
                    .unwrap_or(None)
                    .unwrap_or(false);
                Ok(exists)
            })
            .unwrap_or(false);
            ctx.emit(
                "oauth.chatgpt.statusChanged",
                json!({
                    "status": {
                        "state": if authenticated { "authenticated" } else { "signed-out" },
                        "planUsageEnabled": authenticated,
                        "storage": storage_kind,
                        "notices": { "codexRetired": false },
                    }
                }),
            );
        });

        Ok(json!({ "status": self.get_chatgpt_status() }))
    }

    async fn start_xai_grok_device_login(&self) -> Result<Value, String> {
        self.cancel_flow("xai-grok");
        let client = self.ctx.http_client(30)?;
        let disc = xai_discovery(&client).await?;
        let device_endpoint = disc
            .get("device_authorization_endpoint")
            .and_then(Value::as_str)
            .ok_or_else(|| "xAI discovery missing device_authorization_endpoint".to_string())?
            .to_string();
        let token_endpoint = disc
            .get("token_endpoint")
            .and_then(Value::as_str)
            .ok_or_else(|| "xAI discovery missing token_endpoint".to_string())?
            .to_string();

        let dev_resp: Value = client
            .post(&device_endpoint)
            .header("User-Agent", "DeepChat/xai-grok-oauth")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(encode_form(&[
                ("client_id", XAI_GROK_OAUTH_CLIENT_ID),
                ("scope", XAI_GROK_OAUTH_SCOPE),
            ]))
            .send()
            .await
            .map_err(|e| format!("xAI device authorization failed: {e}"))?
            .json()
            .await
            .map_err(|e| format!("invalid xAI device auth JSON: {e}"))?;

        let device_code = dev_resp
            .get("device_code")
            .and_then(Value::as_str)
            .ok_or_else(|| "xAI device response missing device_code".to_string())?
            .to_string();
        let user_code = dev_resp
            .get("user_code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let verification_uri = dev_resp
            .get("verification_uri")
            .and_then(Value::as_str)
            .unwrap_or("https://accounts.x.ai/device")
            .to_string();
        let verification_complete = dev_resp
            .get("verification_uri_complete")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| format!("{verification_uri}?user_code={user_code}"));
        let interval_secs = dev_resp
            .get("interval")
            .and_then(Value::as_u64)
            .unwrap_or(5)
            .max(1);
        let expires_in = dev_resp
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(600);

        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
        if let Ok(mut g) = self.pending_flows.lock() {
            g.insert(
                "xai-grok".into(),
                PendingOAuthFlow {
                    state: generate_random_b64url(16),
                    code_verifier: String::new(),
                    auth_url: verification_complete.clone(),
                    user_code: Some(user_code),
                    verification_uri: Some(verification_uri),
                    started_at: now_ms(),
                },
            );
        }
        if let Ok(mut g) = self.cancel_senders.lock() {
            g.insert("xai-grok".into(), cancel_tx);
        }

        let _ = self.ctx.host.open_external(&verification_complete);
        self.emit_xai_grok_status();

        let storage = Arc::clone(&self.storage);
        let main_db_handle = self.main_db_handle.clone();
        let ctx = Arc::clone(&self.ctx);
        let pending_flows = Arc::clone(&self.pending_flows);
        let cancel_senders = Arc::clone(&self.cancel_senders);

        tokio::spawn(async move {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(expires_in);
            let mut interval = interval_secs;
            while std::time::Instant::now() < deadline {
                tokio::select! {
                    _ = &mut cancel_rx => break,
                    _ = tokio::time::sleep(std::time::Duration::from_secs(interval)) => {}
                }
                let Ok(resp) = client
                    .post(&token_endpoint)
                    .header("User-Agent", "DeepChat/xai-grok-oauth")
                    .header("Content-Type", "application/x-www-form-urlencoded")
                    .body(encode_form(&[
                        ("grant_type", XAI_GROK_DEVICE_GRANT_TYPE),
                        ("device_code", device_code.as_str()),
                        ("client_id", XAI_GROK_OAUTH_CLIENT_ID),
                    ]))
                    .send()
                    .await
                else {
                    continue;
                };
                if let Ok(body) = resp.json::<Value>().await {
                    if let Some(access) = body.get("access_token").and_then(Value::as_str) {
                        let refresh = body
                            .get("refresh_token")
                            .and_then(Value::as_str)
                            .map(String::from);
                        let exp = body
                            .get("expires_in")
                            .and_then(Value::as_i64)
                            .map(|s| now_ms() + s * 1000);
                        let claims = body
                            .get("id_token")
                            .and_then(Value::as_str)
                            .map(decode_jwt_payload)
                            .unwrap_or_else(|| json!({}));
                        let tokens = StoredOAuthTokens {
                            access_token: access.to_string(),
                            refresh_token: refresh,
                            expires_at: exp,
                            email: claims
                                .get("email")
                                .and_then(Value::as_str)
                                .map(String::from),
                            account_id: claims.get("sub").and_then(Value::as_str).map(String::from),
                            account_label: claims
                                .get("email")
                                .and_then(Value::as_str)
                                .map(String::from),
                            client_id: Some(XAI_GROK_OAUTH_CLIENT_ID.to_string()),
                            plan_usage_enabled: true,
                        };
                        let plain = serde_json::to_string(&tokens).unwrap_or_default();
                        let encrypted = encrypt_secret(ctx.master_key.as_ref(), &plain);
                        let _ = with_main_db(&storage, &main_db_handle, |conn| {
                            conn.execute(
                                "INSERT INTO oauth_sessions (provider_id, state, encrypted_tokens, metadata_json, expires_at, updated_at)
                                 VALUES ('xai-grok', 'authenticated', ?1, '{}', ?2, ?3)
                                 ON CONFLICT(provider_id) DO UPDATE SET state='authenticated', encrypted_tokens=excluded.encrypted_tokens, expires_at=excluded.expires_at, updated_at=excluded.updated_at",
                                params![encrypted, tokens.expires_at, now_ms()],
                            ).map_err(|e| e.to_string())?;
                            Ok(())
                        });
                        break;
                    }
                    match body.get("error").and_then(Value::as_str) {
                        Some("authorization_pending") => continue,
                        Some("slow_down") => {
                            interval = (interval + 5).min(30);
                            continue;
                        }
                        _ => break,
                    }
                }
            }
            if let Ok(mut g) = pending_flows.lock() {
                g.remove("xai-grok");
            }
            if let Ok(mut g) = cancel_senders.lock() {
                g.remove("xai-grok");
            }
            let storage_kind = if ctx.master_key.is_some() {
                "safeStorage"
            } else {
                "file"
            };
            let authenticated = with_main_db(&storage, &main_db_handle, |conn| {
                let exists: bool = conn
                    .query_row(
                        "SELECT 1 FROM oauth_sessions WHERE provider_id = 'xai-grok'",
                        [],
                        |_| Ok(true),
                    )
                    .optional()
                    .unwrap_or(None)
                    .unwrap_or(false);
                Ok(exists)
            })
            .unwrap_or(false);
            ctx.emit(
                "oauth.xaiGrok.statusChanged",
                json!({
                    "status": {
                        "state": if authenticated { "authenticated" } else { "signed-out" },
                        "authenticated": authenticated,
                        "storage": storage_kind,
                    }
                }),
            );
        });

        Ok(json!({ "status": self.get_xai_grok_status() }))
    }

    async fn start_github_copilot_device_login(&self, provider_id: &str) -> Result<Value, String> {
        let client = self.ctx.http_client(30)?;
        let resp = client
            .post(GITHUB_DEVICE_CODE_URL)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(encode_form(&[
                ("client_id", GITHUB_COPILOT_CLIENT_ID),
                ("scope", "read:user"),
            ]))
            .send()
            .await
            .map_err(|e| format!("GitHub device flow request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "GitHub device flow HTTP {}",
                resp.status().as_u16()
            ));
        }
        let body: Value = resp.json().await.map_err(|e| e.to_string())?;
        let device_code = body
            .get("device_code")
            .and_then(Value::as_str)
            .ok_or_else(|| "GitHub device code response missing device_code".to_string())?
            .to_string();
        let verification_uri = body
            .get("verification_uri")
            .and_then(Value::as_str)
            .unwrap_or("https://github.com/login/device");
        let interval = body
            .get("interval")
            .and_then(Value::as_u64)
            .unwrap_or(5)
            .max(5);
        let expires_in = body
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(900);

        let _ = self.ctx.host.open_external(verification_uri);

        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(expires_in.min(300));
        let mut poll_secs = interval;
        while std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_secs(poll_secs)).await;
            let token_resp = client
                .post(GITHUB_ACCESS_TOKEN_URL)
                .header("Accept", "application/json")
                .header("Content-Type", "application/x-www-form-urlencoded")
                .body(encode_form(&[
                    ("client_id", GITHUB_COPILOT_CLIENT_ID),
                    ("device_code", device_code.as_str()),
                    ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ]))
                .send()
                .await
                .map_err(|e| format!("GitHub token poll failed: {e}"))?;
            let token_body: Value = token_resp.json().await.map_err(|e| e.to_string())?;
            if let Some(access) = token_body.get("access_token").and_then(Value::as_str) {
                let enc = encrypt_secret(self.ctx.master_key.as_ref(), access);
                let _ = self.save_tokens(
                    "github-copilot",
                    "authenticated",
                    &StoredOAuthTokens {
                        access_token: access.to_string(),
                        refresh_token: None,
                        expires_at: None,
                        email: None,
                        account_id: None,
                        account_label: None,
                        client_id: Some(GITHUB_COPILOT_CLIENT_ID.into()),
                        plan_usage_enabled: true,
                    },
                );
                let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let _ = conn.execute(
                        "UPDATE providers SET api_key = ?1, enabled = 1, updated_at = ?2 WHERE id = ?3",
                        params![enc, now_ms(), provider_id],
                    );
                    Ok(())
                });
                return Ok(json!({ "success": true }));
            }
            match token_body.get("error").and_then(Value::as_str) {
                Some("authorization_pending") => continue,
                Some("slow_down") => {
                    poll_secs += 5;
                    continue;
                }
                Some(err) => return Err(format!("GitHub Copilot login failed: {err}")),
                None => return Err("GitHub Copilot login failed".into()),
            }
        }
        Err("GitHub Copilot login timed out".into())
    }

    pub async fn handle_route(
        &self,
        route: &str,
        input: &Value,
        window_id: i32,
    ) -> Option<Result<Value, String>> {
        match route {
            "oauth.tokenDance.connect" => Some(self.connect_token_dance(window_id).await),
            "oauth.tokenDance.cancelConnect" => {
                self.cancel_token_dance(Some(window_id));
                Some(Ok(json!({})))
            }
            "oauth.traceEngine.beginConnect" => Some(self.begin_trace_engine(window_id).await),
            "oauth.traceEngine.finishConnect" => {
                Some(self.finish_trace_engine(window_id, input).await)
            }
            "oauth.traceEngine.cancelConnect" => {
                self.cancel_trace_engine(Some(window_id));
                Some(Ok(json!({})))
            }
            "oauth.chatgpt.getStatus" => Some(Ok(json!({ "status": self.get_chatgpt_status() }))),
            "oauth.chatgpt.startLogin" => Some(self.start_chatgpt_login().await),
            "oauth.chatgpt.reopenBrowser" => {
                if let Some(flow) = self
                    .pending_flows
                    .lock()
                    .ok()
                    .and_then(|g| g.get("chatgpt").cloned())
                {
                    let _ = self.ctx.host.open_external(&flow.auth_url);
                }
                Some(Ok(json!({ "status": self.get_chatgpt_status() })))
            }
            "oauth.chatgpt.cancelLogin" => {
                self.cancel_flow("chatgpt");
                self.emit_chatgpt_status();
                Some(Ok(json!({ "status": self.get_chatgpt_status() })))
            }
            "oauth.chatgpt.logout" => {
                self.cancel_flow("chatgpt");
                let existing = self.load_tokens("chatgpt");
                let mut revocation_confirmed = existing.is_none();
                if let Some(tok) = existing
                    && let Some(rt) = tok.refresh_token.as_deref()
                    && let Ok(client) = self.ctx.http_client(15)
                    && let Ok(resp) = client
                        .post(format!("{CHATGPT_ISSUER}/oauth/revoke"))
                        .header("Content-Type", "application/x-www-form-urlencoded")
                        .body(encode_form(&[
                            ("token", rt),
                            (
                                "client_id",
                                tok.client_id
                                    .as_deref()
                                    .unwrap_or(CHATGPT_DYNAMIC_CLIENT_ID),
                            ),
                        ]))
                        .send()
                        .await
                {
                    revocation_confirmed = resp.status().is_success();
                }
                let _ = self.clear_tokens("chatgpt");
                self.emit_chatgpt_status();
                Some(Ok(json!({
                    "status": self.get_chatgpt_status(),
                    "revocationConfirmed": revocation_confirmed,
                })))
            }
            "oauth.chatgpt.dismissNotice" => {
                if input.get("notice").and_then(Value::as_str) == Some("codexRetired") {
                    let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        set_app_setting(
                            conn,
                            "oauth.chatgpt.codexRetiredPending",
                            &json!(false),
                            false,
                        )
                    });
                    self.emit_chatgpt_status();
                }
                Some(Ok(json!({ "status": self.get_chatgpt_status() })))
            }
            "oauth.xaiGrok.getStatus" => Some(Ok(json!({ "status": self.get_xai_grok_status() }))),
            "oauth.xaiGrok.startDeviceLogin" => Some(self.start_xai_grok_device_login().await),
            "oauth.xaiGrok.cancelLogin" => {
                self.cancel_flow("xai-grok");
                self.emit_xai_grok_status();
                Some(Ok(json!({ "status": self.get_xai_grok_status() })))
            }
            "oauth.xaiGrok.logout" => {
                self.cancel_flow("xai-grok");
                let _ = self.clear_tokens("xai-grok");
                self.emit_xai_grok_status();
                Some(Ok(json!({ "status": self.get_xai_grok_status() })))
            }
            "oauth.githubCopilot.startLogin" | "oauth.githubCopilot.startDeviceFlowLogin" => {
                let provider_id = input
                    .get("providerId")
                    .and_then(Value::as_str)
                    .unwrap_or("github-copilot");
                Some(self.start_github_copilot_device_login(provider_id).await)
            }
            _ => None,
        }
    }
}

fn callback_code(request_line: &str, expected_path: &str, expected_state: &str) -> Option<String> {
    let mut request = request_line.split_ascii_whitespace();
    if request.next()? != "GET" {
        return None;
    }
    let (path, query) = request.next()?.split_once('?')?;
    if path != expected_path {
        return None;
    }
    let mut code = None;
    let mut state = None;
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match name.as_ref() {
            "code" if code.is_none() && !value.trim().is_empty() => code = Some(value.into_owned()),
            "state" if state.is_none() => state = Some(value),
            "error" | "state" | "code" => return None,
            _ => {}
        }
    }
    code.filter(|_| state.as_deref() == Some(expected_state))
}

async fn accept_oauth_callback(
    listener: TcpListener,
    expected_path: &str,
    expected_state: &str,
) -> Result<String, String> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let (mut stream, _) = listener.accept().await.map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new((&mut stream).take(8192))
        .read_line(&mut line)
        .await
        .map_err(|e| e.to_string())?;
    let code = line
        .ends_with('\n')
        .then(|| callback_code(&line, expected_path, expected_state))
        .flatten();
    let ok = code.is_some();
    let html = if ok {
        "<html><body><h3>DeepChat authentication completed. You may close this window.</h3></body></html>"
    } else {
        "<html><body><h3>DeepChat authentication failed or was cancelled.</h3></body></html>"
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        html.len(),
        html
    );
    let _ = stream.write_all(response.as_bytes()).await;
    code.ok_or_else(|| "OAuth state mismatch or missing authorization code".into())
}

fn decode_jwt_payload(jwt: &str) -> Value {
    let Some(part) = jwt.split('.').nth(1) else {
        return json!({});
    };
    URL_SAFE_NO_PAD
        .decode(part)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_else(|| json!({}))
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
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

fn encode_form(pairs: &[(&str, &str)]) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

/// Pure-Rust AWS Signature Version 4 header generator for Amazon Bedrock.
#[allow(clippy::too_many_arguments)]
pub fn sign_aws_sigv4(
    method: &str,
    url_str: &str,
    region: &str,
    service: &str,
    access_key_id: &str,
    secret_access_key: &str,
    session_token: Option<&str>,
    body: &[u8],
) -> Result<Vec<(String, String)>, String> {
    let parsed = url::Url::parse(url_str).map_err(|e| format!("invalid bedrock url: {e}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "bedrock url missing host".to_string())?;
    let canonical_uri = parsed.path();
    let canonical_query = parsed.query().unwrap_or("");

    let now = chrono::Utc::now();
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.format("%Y%m%d").to_string();

    let payload_hash = hex_lower(&Sha256::digest(body));
    let mut canonical_headers =
        format!("host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n");
    let mut signed_headers = "host;x-amz-content-sha256;x-amz-date".to_string();
    if let Some(tok) = session_token {
        canonical_headers.push_str(&format!("x-amz-security-token:{tok}\n"));
        signed_headers.push_str(";x-amz-security-token");
    }

    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );
    let credential_scope = format!("{date_stamp}/{region}/{service}/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
        hex_lower(&Sha256::digest(canonical_request.as_bytes()))
    );

    let k_date = hmac_sha256(
        format!("AWS4{secret_access_key}").as_bytes(),
        date_stamp.as_bytes(),
    )?;
    let k_region = hmac_sha256(&k_date, region.as_bytes())?;
    let k_service = hmac_sha256(&k_region, service.as_bytes())?;
    let k_signing = hmac_sha256(&k_service, b"aws4_request")?;
    let signature = hex_lower(&hmac_sha256(&k_signing, string_to_sign.as_bytes())?);

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={access_key_id}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );

    let mut headers = vec![
        ("x-amz-date".to_string(), amz_date),
        ("x-amz-content-sha256".to_string(), payload_hash),
        ("Authorization".to_string(), authorization),
    ];
    if let Some(tok) = session_token {
        headers.push(("x-amz-security-token".to_string(), tok.to_string()));
    }
    Ok(headers)
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let mut mac = HmacSha256::new_from_slice(key).map_err(|e| e.to_string())?;
    mac.update(data);
    Ok(mac.finalize().into_bytes().to_vec())
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}
