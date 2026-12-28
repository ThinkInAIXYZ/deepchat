use crate::chat::ChatService;
use crate::files::extract_message_display_text;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{
    decrypt_secret, encrypt_secret, get_app_setting, now_ms, set_app_setting, with_main_db,
};
use crate::sessions::SessionService;
use deepchat_storage::StorageRuntime;
use rand::RngCore;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const MAX_REMOTE_MSGS_PER_MINUTE: usize = 30;
const PAIR_CODE_TTL_MS: i64 = 10 * 60 * 1000;
const FEISHU_AUTH_TTL_MS: i64 = 5 * 60 * 1000;
const FEISHU_AUTH_DEFAULT_PORT: u16 = 32178;
const FEISHU_AUTH_CALLBACK_PATH: &str = "/remote/feishu/auth/callback";
const FEISHU_ACCOUNTS_BASE_URL: &str = "https://accounts.feishu.cn";
const FEISHU_OPEN_BASE_URL: &str = "https://open.feishu.cn";
const LARK_ACCOUNTS_BASE_URL: &str = "https://accounts.larksuite.com";
const LARK_OPEN_BASE_URL: &str = "https://open.larksuite.com";
const WEIXIN_ILINK_BASE_URL: &str = "https://ilinkai.weixin.qq.com";
const WEIXIN_ILINK_LOGIN_TTL_MS: i64 = 5 * 60 * 1000;
const FEISHU_OUTBOUND_TEXT_LIMIT: usize = 8_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBinding {
    pub channel: String,
    pub endpoint_key: String,
    #[serde(default)]
    pub principal_id: String,
    pub session_id: String,
    #[serde(default)]
    pub chat_id: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default = "default_binding_kind")]
    pub kind: String,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

fn default_binding_kind() -> String {
    "dm".to_string()
}

impl RemoteBinding {
    fn to_summary_json(&self) -> Value {
        let chat_id = if !self.chat_id.is_empty() {
            self.chat_id.clone()
        } else {
            self.endpoint_key
                .split(':')
                .nth(1)
                .unwrap_or(&self.endpoint_key)
                .to_string()
        };
        let kind = match self.kind.as_str() {
            "group" | "topic" => self.kind.as_str(),
            _ => "dm",
        };
        let updated = if self.updated_at > 0 {
            self.updated_at
        } else {
            self.created_at
        };
        json!({
            "channel": self.channel,
            "endpointKey": self.endpoint_key,
            "sessionId": self.session_id,
            "chatId": chat_id,
            "threadId": self.thread_id,
            "kind": kind,
            "updatedAt": updated,
        })
    }
}

#[derive(Debug, Clone)]
struct PairCode {
    code: String,
    failures: u8,
    expires_at: i64,
}

#[derive(Debug, Clone)]
struct ChannelRuntimeStatus {
    state: String, // "disabled" | "stopped" | "starting" | "running" | "backoff" | "error"
    last_error: Option<String>,
    poll_offset: i64,
    bot_user: Option<Value>,
}

impl Default for ChannelRuntimeStatus {
    fn default() -> Self {
        Self {
            state: "stopped".into(),
            last_error: None,
            poll_offset: 0,
            bot_user: None,
        }
    }
}

struct FeishuAuthSessionEntry {
    brand: String,
    app_id: String,
    app_secret: String,
    redirect_uri: String,
    expires_at: i64,
    cancel: CancellationToken,
    code_rx: Mutex<Option<oneshot::Receiver<Result<String, String>>>>,
}

struct FeishuInstallSessionEntry {
    brand: String,
    device_code: String,
    expires_at: i64,
    interval_ms: u64,
    cancel: CancellationToken,
}

#[derive(Debug, Clone)]
struct WeixinLoginSessionEntry {
    qrcode: String,
    login_url: String,
    base_url: String,
    started_at: i64,
}

/// Rust Remote Control Channel Runtime (Telegram, Feishu/Lark, QQBot, Discord, Weixin iLink).
/// Implements all 22 `remoteControl.*` routes matching `remote-control.routes.ts`, enforces
/// per-endpoint rate limiting & session isolation, runs a real Telegram `getUpdates` background
/// poller + ChatService reply bridge when configured, and supports Feishu OAuth / PersonalAgent
/// registration and Weixin iLink QR login.
pub struct RemoteControlService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    sessions: Arc<SessionService>,
    ctx: OnceLock<Arc<CoreRuntimeContext>>,
    chat: OnceLock<Arc<ChatService>>,
    pair_codes: Arc<Mutex<HashMap<String, PairCode>>>,
    rate_windows: Mutex<HashMap<String, VecDeque<i64>>>,
    runtime_status: Arc<Mutex<HashMap<String, ChannelRuntimeStatus>>>,
    poller_cancels: Mutex<HashMap<String, CancellationToken>>,
    feishu_auth_sessions: Mutex<HashMap<String, Arc<FeishuAuthSessionEntry>>>,
    feishu_install_sessions: Mutex<HashMap<String, Arc<FeishuInstallSessionEntry>>>,
    weixin_login_sessions: Mutex<HashMap<String, WeixinLoginSessionEntry>>,
}

impl RemoteControlService {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        sessions: Arc<SessionService>,
    ) -> Self {
        Self {
            storage,
            main_db_handle,
            sessions,
            ctx: OnceLock::new(),
            chat: OnceLock::new(),
            pair_codes: Arc::new(Mutex::new(HashMap::new())),
            rate_windows: Mutex::new(HashMap::new()),
            runtime_status: Arc::new(Mutex::new(HashMap::new())),
            poller_cancels: Mutex::new(HashMap::new()),
            feishu_auth_sessions: Mutex::new(HashMap::new()),
            feishu_install_sessions: Mutex::new(HashMap::new()),
            weixin_login_sessions: Mutex::new(HashMap::new()),
        }
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        let _ = self.ctx.set(ctx);
    }

    pub fn set_chat(&self, chat: Arc<ChatService>) {
        let _ = self.chat.set(chat);
    }

    pub fn shutdown(&self) {
        if let Ok(mut g) = self.poller_cancels.lock() {
            for (_, tok) in g.drain() {
                tok.cancel();
            }
        }
        if let Ok(mut g) = self.feishu_auth_sessions.lock() {
            for (_, entry) in g.drain() {
                entry.cancel.cancel();
            }
        }
        if let Ok(mut g) = self.feishu_install_sessions.lock() {
            for (_, entry) in g.drain() {
                entry.cancel.cancel();
            }
        }
    }

    fn http_client(&self, timeout_secs: u64) -> reqwest::Client {
        if let Some(ctx) = self.ctx.get() {
            ctx.http_client(timeout_secs)
        } else {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(timeout_secs))
                .build()
                .unwrap_or_default()
        }
    }

    fn master_key(&self) -> Option<&[u8; 32]> {
        self.ctx.get().and_then(|c| c.master_key.as_ref())
    }

    fn set_channel_runtime(&self, channel: &str, update: impl FnOnce(&mut ChannelRuntimeStatus)) {
        if let Ok(mut map) = self.runtime_status.lock() {
            let entry = map.entry(channel.to_string()).or_default();
            update(entry);
        }
    }

    fn get_channel_runtime(&self, channel: &str) -> ChannelRuntimeStatus {
        self.runtime_status
            .lock()
            .ok()
            .and_then(|m| m.get(channel).cloned())
            .unwrap_or_default()
    }

    pub fn create_pair_code(&self, channel: &str) -> (String, i64) {
        let mut raw = [0u8; 3];
        rand::thread_rng().fill_bytes(&mut raw);
        let code = format!("{:02X}{:02X}{:02X}", raw[0], raw[1], raw[2]);
        let expires_at = now_ms() + PAIR_CODE_TTL_MS;
        if let Ok(mut g) = self.pair_codes.lock() {
            g.insert(
                channel.to_string(),
                PairCode {
                    code: code.clone(),
                    failures: 0,
                    expires_at,
                },
            );
        }
        (code, expires_at)
    }

    pub fn check_rate_limit(&self, endpoint_key: &str) -> bool {
        let now = now_ms();
        let cutoff = now - 60_000;
        let Ok(mut g) = self.rate_windows.lock() else {
            return false;
        };
        let q = g.entry(endpoint_key.to_string()).or_default();
        while q.front().is_some_and(|&ts| ts < cutoff) {
            q.pop_front();
        }
        if q.len() >= MAX_REMOTE_MSGS_PER_MINUTE {
            return false;
        }
        q.push_back(now);
        true
    }

    /// Handles an inbound remote message from Feishu / Telegram / etc., binding the remote endpoint
    /// to an isolated DeepChat session and enforcing rate limiting.
    pub fn dispatch_inbound_message(
        &self,
        channel: &str,
        endpoint_key: &str,
        principal_id: &str,
        text: &str,
    ) -> Result<String, String> {
        if !self.check_rate_limit(endpoint_key) {
            return Err("Remote channel rate limit exceeded".into());
        }
        let now = now_ms();
        let mut bindings = self.load_bindings(channel);
        let session_id = if let Some(b) = bindings.iter_mut().find(|b| b.endpoint_key == endpoint_key) {
            b.updated_at = now;
            let sid = b.session_id.clone();
            let _ = self.save_bindings(channel, &bindings);
            sid
        } else {
            let settings = self.load_channel_settings(channel);
            let agent_id = settings
                .get("defaultAgentId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("deepchat");
            let workdir = settings
                .get("defaultWorkdir")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let (provider_id, model_id) = self.resolve_default_model();
            let sess = self.sessions.create_session(
                agent_id,
                &format!("Remote {channel} ({principal_id})"),
                workdir,
                &provider_id,
                &model_id,
                false,
            )?;
            let sid = sess["id"].as_str().unwrap_or("").to_string();
            let chat_id = endpoint_key
                .split(':')
                .nth(1)
                .unwrap_or(endpoint_key)
                .to_string();
            bindings.push(RemoteBinding {
                channel: channel.into(),
                endpoint_key: endpoint_key.into(),
                principal_id: principal_id.into(),
                session_id: sid.clone(),
                chat_id,
                thread_id: None,
                kind: "dm".into(),
                created_at: now,
                updated_at: now,
            });
            self.save_bindings(channel, &bindings)?;
            sid
        };
        self.sessions.append_message(
            &session_id,
            "user",
            &json!({ "text": text }).to_string(),
            "sent",
            &json!({
                "remoteChannel": channel,
                "endpointKey": endpoint_key,
                "principalId": principal_id,
            }),
        )?;
        Ok(session_id)
    }

    fn resolve_default_model(&self) -> (String, String) {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let row: Option<(String, String)> = conn
                .query_row(
                    "SELECT p.id, ms.model_id
                     FROM providers p
                     JOIN model_status ms ON ms.provider_id = p.id AND ms.enabled = 1
                     WHERE p.enabled = 1 AND (p.api_key != '' OR p.api_type = 'ollama')
                     ORDER BY p.sort_order ASC LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .ok();
            Ok(row.unwrap_or_default())
        })
        .unwrap_or_default()
    }

    fn load_bindings(&self, channel: &str) -> Vec<RemoteBinding> {
        let key = format!("remote.bindings.{channel}");
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, &key)
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default())
        })
        .unwrap_or_default()
    }

    fn save_bindings(&self, channel: &str, bindings: &[RemoteBinding]) -> Result<(), String> {
        let key = format!("remote.bindings.{channel}");
        let val = serde_json::to_value(bindings).map_err(|e| e.to_string())?;
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, &key, &val, false)
        })
    }

    fn load_telegram_allowlist(&self) -> Vec<i64> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "remote.telegram.allowlist")
                .and_then(|v| serde_json::from_value::<Vec<i64>>(v).ok())
                .unwrap_or_default())
        })
        .unwrap_or_default()
    }

    fn save_telegram_allowlist(&self, list: &[i64]) -> Result<(), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, "remote.telegram.allowlist", &json!(list), false)
        })
    }

    fn load_channel_settings(&self, channel: &str) -> Value {
        let key = format!("remote.settings.{channel}");
        let raw = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, &key))
        })
        .ok()
        .flatten()
        .unwrap_or_else(|| json!({}));
        normalize_channel_settings(channel, &raw, self.master_key(), false)
    }

    fn persist_channel_settings(&self, channel: &str, input_settings: &Value) -> Result<Value, String> {
        let normalized_plain = normalize_channel_settings(channel, input_settings, self.master_key(), false);
        let to_store = normalize_channel_settings(channel, &normalized_plain, self.master_key(), true);
        let key = format!("remote.settings.{channel}");
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, &key, &to_store, true)
        })?;
        Ok(normalized_plain)
    }

    fn stop_channel_poller(&self, channel: &str) {
        if let Ok(mut g) = self.poller_cancels.lock() {
            if let Some(tok) = g.remove(channel) {
                tok.cancel();
            }
        }
    }

    async fn reconcile_channel_runtime(&self, channel: &str, settings: &Value) {
        let enabled = settings
            .get("remoteEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        self.stop_channel_poller(channel);

        if !enabled {
            self.set_channel_runtime(channel, |st| {
                st.state = "disabled".into();
                st.last_error = None;
            });
            return;
        }

        match channel {
            "telegram" => {
                let bot_token = settings
                    .get("botToken")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if bot_token.is_empty() {
                    self.set_channel_runtime("telegram", |st| {
                        st.state = "stopped".into();
                        st.last_error = None;
                        st.bot_user = None;
                    });
                    return;
                }
                self.start_telegram_poller(format!("https://api.telegram.org/bot{bot_token}"));
            }
            "feishu" => {
                let app_id = settings
                    .get("appId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let app_secret = settings
                    .get("appSecret")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let brand = settings
                    .get("brand")
                    .and_then(Value::as_str)
                    .unwrap_or("feishu")
                    .to_string();
                if app_id.is_empty() || app_secret.is_empty() {
                    self.set_channel_runtime("feishu", |st| {
                        st.state = "stopped".into();
                        st.last_error = None;
                    });
                    return;
                }
                self.validate_feishu_credentials(&brand, &app_id, &app_secret).await;
            }
            _ => {
                self.set_channel_runtime(channel, |st| {
                    st.state = "stopped".into();
                    st.last_error = Some(format!(
                        "{channel} message delivery is unavailable in this build"
                    ));
                });
            }
        }
    }

    async fn validate_feishu_credentials(&self, brand: &str, app_id: &str, app_secret: &str) {
        self.set_channel_runtime("feishu", |st| {
            st.state = "starting".into();
            st.last_error = None;
        });
        let open_base = if brand == "lark" {
            LARK_OPEN_BASE_URL
        } else {
            FEISHU_OPEN_BASE_URL
        };
        let client = self.http_client(10);
        let resp = client
            .post(format!("{open_base}/open-apis/auth/v3/tenant_access_token/internal"))
            .json(&json!({ "app_id": app_id, "app_secret": app_secret }))
            .send()
            .await;
        match resp {
            Ok(r) if r.status().is_success() => {
                if let Ok(v) = r.json::<Value>().await {
                    let code = v.get("code").and_then(Value::as_i64).unwrap_or(-1);
                    if code == 0 {
                        // Credential validation does not establish an event subscription.
                        self.set_channel_runtime("feishu", |st| {
                            st.state = "stopped".into();
                            st.last_error =
                                Some("Feishu message delivery is unavailable in this build".into());
                        });
                    } else {
                        let msg = v
                            .get("msg")
                            .and_then(Value::as_str)
                            .unwrap_or("Feishu credential verification failed")
                            .to_string();
                        self.set_channel_runtime("feishu", |st| {
                            st.state = "error".into();
                            st.last_error = Some(msg);
                        });
                    }
                }
            }
            Ok(r) => {
                let status = r.status().as_u16();
                self.set_channel_runtime("feishu", |st| {
                    st.state = "error".into();
                    st.last_error = Some(format!("Feishu API returned HTTP {status}"));
                });
            }
            Err(e) => {
                self.set_channel_runtime("feishu", |st| {
                    st.state = "error".into();
                    st.last_error = Some(format!("Feishu connection error: {e}"));
                });
            }
        }
    }

    fn start_telegram_poller(&self, api_base: String) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let cancel = CancellationToken::new();
        if let Ok(mut g) = self.poller_cancels.lock() {
            if let Some(prev) = g.insert("telegram".into(), cancel.clone()) {
                prev.cancel();
            }
        }

        self.set_channel_runtime("telegram", |st| {
            st.state = "starting".into();
            st.last_error = None;
        });

        let client = self.http_client(35);
        let runtime_status = Arc::clone(&self.runtime_status);
        let storage = Arc::clone(&self.storage);
        let main_db_handle = self.main_db_handle.clone();
        let sessions = Arc::clone(&self.sessions);
        let chat_opt = self.chat.get().cloned();
        let pair_codes = Arc::clone(&self.pair_codes);

        // Keep an internal handle for pairing/allowlist updates
        handle.spawn(async move {
            // 1. Validate bot via getMe
            let me_res = tokio::select! {
                _ = cancel.cancelled() => return,
                r = client.get(format!("{api_base}/getMe")).send() => r,
            };
            match me_res {
                Ok(resp) if resp.status().is_success() => {
                    if let Ok(v) = resp.json::<Value>().await {
                        if v.get("ok").and_then(Value::as_bool) == Some(true) {
                            let bot_id = v.pointer("/result/id").and_then(Value::as_i64).unwrap_or(0);
                            let username = v
                                .pointer("/result/username")
                                .and_then(Value::as_str)
                                .map(String::from);
                            let mut bot_obj = json!({ "id": bot_id });
                            if let Some(u) = username {
                                bot_obj["username"] = json!(u);
                            }
                            if let Ok(mut m) = runtime_status.lock() {
                                let st = m.entry("telegram".into()).or_default();
                                st.state = "running".into();
                                st.last_error = None;
                                st.bot_user = Some(bot_obj);
                            }
                        } else {
                            let desc = v
                                .get("description")
                                .and_then(Value::as_str)
                                .unwrap_or("Telegram getMe failed")
                                .to_string();
                            if let Ok(mut m) = runtime_status.lock() {
                                let st = m.entry("telegram".into()).or_default();
                                st.state = "error".into();
                                st.last_error = Some(desc);
                            }
                            return;
                        }
                    }
                }
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if let Ok(mut m) = runtime_status.lock() {
                        let st = m.entry("telegram".into()).or_default();
                        st.state = "error".into();
                        st.last_error = Some(format!("Telegram getMe HTTP {status}"));
                    }
                    return;
                }
                Err(e) => {
                    if let Ok(mut m) = runtime_status.lock() {
                        let st = m.entry("telegram".into()).or_default();
                        st.state = "error".into();
                        st.last_error = Some(format!("Telegram getMe failed: {}", e.without_url()));
                    }
                    return;
                }
            }

            let mut queues = HashMap::<String, tokio::sync::mpsc::Sender<String>>::new();
            let mut offset: i64 = runtime_status
                .lock()
                .ok()
                .and_then(|m| m.get("telegram").map(|s| s.poll_offset))
                .unwrap_or(0);

            loop {
                if cancel.is_cancelled() {
                    break;
                }
                let url = format!("{api_base}/getUpdates?offset={offset}&timeout=25&limit=20");
                let poll = tokio::select! {
                    _ = cancel.cancelled() => break,
                    r = client.get(&url).send() => r,
                };
                match poll {
                    Ok(resp) if resp.status().is_success() => {
                        let Ok(payload) = resp.json::<Value>().await else {
                            tokio::time::sleep(Duration::from_secs(2)).await;
                            continue;
                        };
                        let Some(updates) = payload.get("result").and_then(Value::as_array) else {
                            continue;
                        };
                        for upd in updates {
                            if let Some(uid) = upd.get("update_id").and_then(Value::as_i64) {
                                offset = uid + 1;
                                if let Ok(mut m) = runtime_status.lock() {
                                    if let Some(st) = m.get_mut("telegram") {
                                        st.poll_offset = offset;
                                    }
                                }
                            }
                            let Some(msg) = upd.get("message") else { continue };
                            let Some(text) = msg.get("text").and_then(Value::as_str) else { continue };
                            let Some(chat_id) = msg.pointer("/chat/id").and_then(Value::as_i64) else { continue };
                            if !telegram_private_sender(msg, chat_id) {
                                continue;
                            }
                            let from_id = chat_id;
                            let thread_id = msg.get("message_thread_id").and_then(Value::as_i64);
                            let trimmed = text.trim();
                            if trimmed.is_empty() {
                                continue;
                            }

                            // Handle `/pair <CODE>`
                            if let Some(code_arg) = trimmed.strip_prefix("/pair ") {
                                let provided = code_arg.trim();
                                let matched = pair_codes.lock().ok()
                                    .is_some_and(|mut codes| consume_telegram_pair_code(&mut codes, provided));
                                if matched {
                                    let saved = with_main_db(&storage, &main_db_handle, |conn| {
                                        let mut list: Vec<i64> =
                                            get_app_setting(conn, "remote.telegram.allowlist")
                                                .and_then(|v| serde_json::from_value(v).ok())
                                                .unwrap_or_default();
                                        if !list.contains(&from_id) {
                                            list.push(from_id);
                                        }
                                        set_app_setting(conn, "remote.telegram.allowlist", &json!(list), false)
                                    });
                                    let reply = if saved.is_ok() { "Paired with DeepChat." } else { "Unable to save Telegram pairing." };
                                    let _ = telegram_send_message(&client, &api_base, chat_id, thread_id, reply).await;
                                } else {
                                    let _ = telegram_send_message(&client, &api_base, chat_id, thread_id, "Invalid or expired pair code.").await;
                                }
                                continue;
                            }

                            if !telegram_paired(&storage, &main_db_handle, from_id) {
                                let _ = telegram_send_message(&client, &api_base, chat_id, thread_id, "Unauthorized Telegram user. Pair using /pair <code>.").await;
                                continue;
                            }

                            let endpoint_key = format!("telegram:{chat_id}:{}", thread_id.unwrap_or(0));
                            // Find or create session binding
                            let session_id = {
                                let mut bindings: Vec<RemoteBinding> =
                                    with_main_db(&storage, &main_db_handle, |conn| {
                                        Ok(get_app_setting(conn, "remote.bindings.telegram")
                                            .and_then(|v| serde_json::from_value(v).ok())
                                            .unwrap_or_default())
                                    })
                                    .unwrap_or_default();
                                if let Some(b) = bindings.iter_mut().find(|b| b.endpoint_key == endpoint_key) {
                                    b.updated_at = now_ms();
                                    let sid = b.session_id.clone();
                                    let _ = with_main_db(&storage, &main_db_handle, |conn| {
                                        set_app_setting(conn, "remote.bindings.telegram", &json!(bindings), false)
                                    });
                                    Some(sid)
                                } else {
                                    let (pid, mid): (String, String) = with_main_db(&storage, &main_db_handle, |conn| {
                                        let row: Option<(String, String)> = conn
                                            .query_row(
                                                "SELECT p.id, ms.model_id FROM providers p JOIN model_status ms ON ms.provider_id = p.id AND ms.enabled = 1 WHERE p.enabled = 1 ORDER BY p.sort_order ASC LIMIT 1",
                                                [],
                                                |r| Ok((r.get(0)?, r.get(1)?)),
                                            )
                                            .ok();
                                        Ok(row.unwrap_or_default())
                                    })
                                    .unwrap_or_default();
                                    sessions
                                        .create_session(
                                            "deepchat",
                                            &format!("Telegram ({from_id})"),
                                            None,
                                            &pid,
                                            &mid,
                                            false,
                                        )
                                        .ok()
                                        .and_then(|s| s["id"].as_str().map(String::from))
                                        .map(|sid| {
                                            let now = now_ms();
                                            bindings.push(RemoteBinding {
                                                channel: "telegram".into(),
                                                endpoint_key: endpoint_key.clone(),
                                                principal_id: from_id.to_string(),
                                                session_id: sid.clone(),
                                                chat_id: chat_id.to_string(),
                                                thread_id: thread_id.map(|t| t.to_string()),
                                                kind: if thread_id.is_some() { "topic".into() } else { "dm".into() },
                                                created_at: now,
                                                updated_at: now,
                                            });
                                            let _ = with_main_db(&storage, &main_db_handle, |conn| {
                                                set_app_setting(conn, "remote.bindings.telegram", &json!(bindings), false)
                                            });
                                            sid
                                        })
                                }
                            };

                            let Some(sid) = session_id else { continue };
                            let Some(chat) = chat_opt.clone() else { continue };
                            // Serialize each conversation without blocking polling for other users.
                            queues.retain(|_, sender| !sender.is_closed());
                            let queue = queues.entry(sid.clone()).or_insert_with(|| {
                                let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(MAX_REMOTE_MSGS_PER_MINUTE);
                                let sessions = Arc::clone(&sessions);
                                let storage = Arc::clone(&storage);
                                let db = main_db_handle.clone();
                                let client = client.clone();
                                let api_base = api_base.clone();
                                let cancel = cancel.clone();
                                tokio::spawn(async move {
                                    tokio::select! {
                                        biased;
                                        _ = cancel.cancelled() => {}
                                        _ = async {
                                            while let Some(text) = rx.recv().await {
                                                if !telegram_paired(&storage, &db, from_id) {
                                                    continue;
                                                }
                                                let Ok(Some(sent)) = chat.send_if_idle(&sid, &text) else {
                                                    let _ = telegram_send_message(&client, &api_base, chat_id, thread_id, "Unable to start this turn. Please try again.").await;
                                                    continue;
                                                };
                                                if let Some(id) = sent["messageId"].as_str() {
                                                    telegram_deliver_reply(&sessions, &sid, id, &client, &api_base, chat_id, thread_id).await;
                                                }
                                            }
                                        } => {}
                                    }
                                });
                                tx
                            });
                            if queue.try_send(trimmed.to_owned()).is_err() {
                                let _ = telegram_send_message(&client, &api_base, chat_id, thread_id, "Too many pending messages. Please try again.").await;
                            }
                        }
                    }
                    Ok(resp) => {
                        let status = resp.status().as_u16();
                        if let Ok(mut m) = runtime_status.lock() {
                            if let Some(st) = m.get_mut("telegram") {
                                st.state = "backoff".into();
                                st.last_error = Some(format!("Telegram getUpdates HTTP {status}"));
                            }
                        }
                        tokio::select! {
                            _ = cancel.cancelled() => break,
                            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                        }
                    }
                    Err(e) => {
                        if let Ok(mut m) = runtime_status.lock() {
                            if let Some(st) = m.get_mut("telegram") {
                                st.state = "backoff".into();
                                st.last_error = Some(format!("Telegram poll error: {}", e.without_url()));
                            }
                        }
                        tokio::select! {
                            _ = cancel.cancelled() => break,
                            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                        }
                    }
                }
            }
            if let Ok(mut m) = runtime_status.lock() {
                if let Some(st) = m.get_mut("telegram") {
                    if st.state == "running" || st.state == "starting" || st.state == "backoff" {
                        st.state = "stopped".into();
                    }
                }
            }
        });
    }

    fn build_channel_status(&self, channel: &str) -> Value {
        let settings = self.load_channel_settings(channel);
        let enabled = settings
            .get("remoteEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let rt = self.get_channel_runtime(channel);
        let state = if !enabled {
            "disabled".to_string()
        } else {
            normalize_runtime_state(&rt.state)
        };
        let bindings = self.load_bindings(channel);
        let binding_count = bindings.len();

        match channel {
            "telegram" => {
                let allowlist = self.load_telegram_allowlist();
                json!({
                    "channel": "telegram",
                    "enabled": enabled,
                    "state": state,
                    "pollOffset": rt.poll_offset,
                    "bindingCount": binding_count,
                    "allowedUserCount": allowlist.len(),
                    "lastError": rt.last_error,
                    "botUser": rt.bot_user,
                })
            }
            "feishu" => {
                let paired = settings
                    .get("pairedUserOpenIds")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                json!({
                    "channel": "feishu",
                    "enabled": enabled,
                    "state": state,
                    "bindingCount": binding_count,
                    "pairedUserCount": paired,
                    "lastError": rt.last_error,
                    "botUser": rt.bot_user,
                })
            }
            "qqbot" => {
                let paired = settings
                    .get("pairedUserIds")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                json!({
                    "channel": "qqbot",
                    "enabled": enabled,
                    "state": state,
                    "bindingCount": binding_count,
                    "pairedUserCount": paired,
                    "lastError": rt.last_error,
                    "botUser": rt.bot_user,
                })
            }
            "discord" => {
                let paired = settings
                    .get("pairedChannelIds")
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                json!({
                    "channel": "discord",
                    "enabled": enabled,
                    "state": state,
                    "bindingCount": binding_count,
                    "pairedChannelCount": paired,
                    "lastError": rt.last_error,
                    "botUser": rt.bot_user,
                })
            }
            "weixin-ilink" => {
                let raw_accounts = settings
                    .get("accounts")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mut connected_count = 0usize;
                let accounts: Vec<Value> = raw_accounts
                    .into_iter()
                    .map(|acc| {
                        let aid = acc.get("accountId").and_then(Value::as_str).unwrap_or("").to_string();
                        let acc_enabled = acc.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                        let acc_state = if enabled && acc_enabled { "stopped" } else { "disabled" };
                        let acc_connected = false;
                        if acc_connected {
                            connected_count += 1;
                        }
                        let acc_bindings = bindings
                            .iter()
                            .filter(|b| b.endpoint_key.contains(&aid))
                            .count();
                        json!({
                            "accountId": aid,
                            "ownerUserId": acc.get("ownerUserId").and_then(Value::as_str).unwrap_or(""),
                            "baseUrl": acc.get("baseUrl").and_then(Value::as_str).unwrap_or(WEIXIN_ILINK_BASE_URL),
                            "enabled": acc_enabled,
                            "state": acc_state,
                            "connected": acc_connected,
                            "bindingCount": acc_bindings,
                            "lastError": Value::Null,
                        })
                    })
                    .collect();
                json!({
                    "channel": "weixin-ilink",
                    "enabled": enabled,
                    "state": state,
                    "bindingCount": binding_count,
                    "accountCount": accounts.len(),
                    "connectedAccountCount": connected_count,
                    "lastError": rt.last_error,
                    "accounts": accounts,
                })
            }
            _ => json!({
                "channel": channel,
                "enabled": enabled,
                "state": state,
                "bindingCount": binding_count,
                "lastError": rt.last_error,
            }),
        }
    }

    fn build_pairing_snapshot(&self, channel: &str) -> Value {
        let active = self.pair_codes.lock().ok().and_then(|g| {
            g.get(channel)
                .filter(|p| p.expires_at > now_ms())
                .cloned()
        });
        let pair_code: Value = active
            .as_ref()
            .map(|p| json!(p.code))
            .unwrap_or(Value::Null);
        let pair_code_expires_at: Value = active
            .as_ref()
            .map(|p| json!(p.expires_at))
            .unwrap_or(Value::Null);

        match channel {
            "telegram" => json!({
                "pairCode": pair_code,
                "pairCodeExpiresAt": pair_code_expires_at,
                "allowedUserIds": self.load_telegram_allowlist(),
            }),
            "feishu" => {
                let settings = self.load_channel_settings("feishu");
                let paired = settings
                    .get("pairedUserOpenIds")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                json!({
                    "pairCode": pair_code,
                    "pairCodeExpiresAt": pair_code_expires_at,
                    "pairedUserOpenIds": paired,
                })
            }
            "qqbot" => {
                let settings = self.load_channel_settings("qqbot");
                let paired_users = settings
                    .get("pairedUserIds")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                json!({
                    "pairCode": pair_code,
                    "pairCodeExpiresAt": pair_code_expires_at,
                    "pairedUserIds": paired_users,
                    "pairedGroupIds": [],
                })
            }
            "discord" => {
                let settings = self.load_channel_settings("discord");
                let paired_channels = settings
                    .get("pairedChannelIds")
                    .cloned()
                    .unwrap_or_else(|| json!([]));
                json!({
                    "pairCode": pair_code,
                    "pairCodeExpiresAt": pair_code_expires_at,
                    "pairedChannelIds": paired_channels,
                })
            }
            _ => json!({
                "pairCode": pair_code,
                "pairCodeExpiresAt": pair_code_expires_at,
            }),
        }
    }

    // === Feishu OAuth & PersonalAgent Registration ===

    async fn start_feishu_auth(&self, input: &Value) -> Result<Value, String> {
        let current = self.load_channel_settings("feishu");
        let brand = input
            .get("brand")
            .and_then(Value::as_str)
            .or_else(|| current.get("brand").and_then(Value::as_str))
            .map(|b| if b == "lark" { "lark" } else { "feishu" })
            .unwrap_or("feishu")
            .to_string();
        let app_id = input
            .get("appId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| current.get("appId").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()))
            .unwrap_or("")
            .to_string();
        let app_secret = input
            .get("appSecret")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| current.get("appSecret").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()))
            .unwrap_or("")
            .to_string();

        if app_id.is_empty() || app_secret.is_empty() {
            return Err("Feishu App ID and App Secret are required before scan authorization.".into());
        }

        // Bind loopback OAuth callback server (prefer default port 32178, fall back to ephemeral)
        let desired_redirect = input
            .get("redirectUri")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        let (listener, redirect_uri) = if let Some(uri) = desired_redirect {
            let parsed = url::Url::parse(&uri).map_err(|e| format!("invalid redirectUri: {e}"))?;
            let host = parsed.host_str().unwrap_or("127.0.0.1");
            if host != "127.0.0.1" && host != "localhost" {
                return Err("Feishu redirectUri must use loopback host 127.0.0.1 or localhost".into());
            }
            let port = parsed.port().unwrap_or(FEISHU_AUTH_DEFAULT_PORT);
            let l = tokio::net::TcpListener::bind(("127.0.0.1", port))
                .await
                .map_err(|e| format!("failed binding Feishu OAuth callback port {port}: {e}"))?;
            (l, uri)
        } else {
            let l = match tokio::net::TcpListener::bind(("127.0.0.1", FEISHU_AUTH_DEFAULT_PORT)).await {
                Ok(l) => l,
                Err(_) => tokio::net::TcpListener::bind(("127.0.0.1", 0))
                    .await
                    .map_err(|e| format!("failed binding Feishu OAuth callback listener: {e}"))?,
            };
            let port = l.local_addr().map(|a| a.port()).unwrap_or(FEISHU_AUTH_DEFAULT_PORT);
            (l, format!("http://127.0.0.1:{port}{FEISHU_AUTH_CALLBACK_PATH}"))
        };

        let session_key = uuid::Uuid::new_v4().simple().to_string();
        let state = uuid::Uuid::new_v4().simple().to_string();
        let expires_at = now_ms() + FEISHU_AUTH_TTL_MS;

        let accounts_base = if brand == "lark" {
            LARK_ACCOUNTS_BASE_URL
        } else {
            FEISHU_ACCOUNTS_BASE_URL
        };
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", &app_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("state", &state)
            .finish();
        let auth_url = format!("{accounts_base}/open-apis/authen/v1/authorize?{query}");

        let cancel = CancellationToken::new();
        let (code_tx, code_rx) = oneshot::channel::<Result<String, String>>();

        // Spawn loopback HTTP listener waiting for the OAuth callback
        let cancel_bg = cancel.clone();
        let expected_state = state.clone();
        tokio::spawn(async move {
            let deadline = tokio::time::sleep(Duration::from_millis(FEISHU_AUTH_TTL_MS as u64));
            tokio::pin!(deadline);
            let mut tx_opt = Some(code_tx);
            loop {
                tokio::select! {
                    _ = cancel_bg.cancelled() => {
                        if let Some(tx) = tx_opt.take() {
                            let _ = tx.send(Err("cancelled".into()));
                        }
                        break;
                    }
                    _ = &mut deadline => {
                        if let Some(tx) = tx_opt.take() {
                            let _ = tx.send(Err("timeout".into()));
                        }
                        break;
                    }
                    accept = listener.accept() => {
                        let Ok((mut stream, _)) = accept else { continue };
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).await.unwrap_or(0);
                        let req_str = String::from_utf8_lossy(&buf[..n]);
                        let first_line = req_str.lines().next().unwrap_or("");
                        let path_and_query = first_line.split_whitespace().nth(1).unwrap_or("/");
                        if let Ok(parsed) = url::Url::parse(&format!("http://127.0.0.1{path_and_query}")) {
                            let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
                            if params.get("state").map(String::as_str) == Some(expected_state.as_str()) {
                                if let Some(code) = params.get("code").filter(|c| !c.is_empty()) {
                                    let body = "<html><body><h3>Authorization complete. You may close this window.</h3></body></html>";
                                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                                    let _ = stream.write_all(resp.as_bytes()).await;
                                    if let Some(tx) = tx_opt.take() {
                                        let _ = tx.send(Ok(code.clone()));
                                    }
                                    break;
                                }
                            }
                        }
                        let body = "<html><body><h3>Invalid authorization callback.</h3></body></html>";
                        let resp = format!("HTTP/1.1 400 Bad Request\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        let _ = stream.write_all(resp.as_bytes()).await;
                    }
                }
            }
        });

        let entry = Arc::new(FeishuAuthSessionEntry {
            brand,
            app_id,
            app_secret,
            redirect_uri: redirect_uri.clone(),
            expires_at,
            cancel,
            code_rx: Mutex::new(Some(code_rx)),
        });

        if let Ok(mut g) = self.feishu_auth_sessions.lock() {
            for (_, old) in g.drain() {
                old.cancel.cancel();
            }
            g.insert(session_key.clone(), entry);
        }

        if let Some(ctx) = self.ctx.get() {
            let _ = ctx.host.open_external(&auth_url);
        }

        Ok(json!({
            "session": {
                "sessionKey": session_key,
                "authUrl": auth_url,
                "redirectUri": redirect_uri,
                "expiresAt": expires_at,
                "messageKey": "settings.remote.feishu.authStarted",
            }
        }))
    }

    async fn wait_for_feishu_auth(&self, input: &Value) -> Result<Value, String> {
        let session_key = input
            .get("sessionKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let entry = self
            .feishu_auth_sessions
            .lock()
            .ok()
            .and_then(|g| g.get(session_key).cloned());
        let Some(entry) = entry else {
            return Ok(json!({
                "result": {
                    "authorized": false,
                    "openId": Value::Null,
                    "messageKey": "settings.remote.feishu.authSessionMissing",
                }
            }));
        };
        if now_ms() >= entry.expires_at {
            entry.cancel.cancel();
            if let Ok(mut g) = self.feishu_auth_sessions.lock() {
                g.remove(session_key);
            }
            return Ok(json!({
                "result": {
                    "authorized": false,
                    "openId": Value::Null,
                    "messageKey": "settings.remote.feishu.authTimeout",
                }
            }));
        }
        let rx_opt = entry.code_rx.lock().ok().and_then(|mut g| g.take());
        let Some(rx) = rx_opt else {
            return Ok(json!({
                "result": {
                    "authorized": false,
                    "openId": Value::Null,
                    "messageKey": "settings.remote.feishu.authFailed",
                }
            }));
        };

        let timeout_ms = input
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(FEISHU_AUTH_TTL_MS as u64)
            .min(FEISHU_AUTH_TTL_MS as u64);

        let outcome = tokio::time::timeout(Duration::from_millis(timeout_ms), rx).await;
        if let Ok(mut g) = self.feishu_auth_sessions.lock() {
            g.remove(session_key);
        }

        let code = match outcome {
            Ok(Ok(Ok(code))) => code,
            Ok(Ok(Err(reason))) if reason == "cancelled" => {
                return Ok(json!({
                    "result": {
                        "authorized": false,
                        "openId": Value::Null,
                        "messageKey": "settings.remote.feishu.authCancelled",
                    }
                }));
            }
            _ => {
                entry.cancel.cancel();
                return Ok(json!({
                    "result": {
                        "authorized": false,
                        "openId": Value::Null,
                        "messageKey": "settings.remote.feishu.authTimeout",
                    }
                }));
            }
        };

        // Exchange authorization code for user access token & fetch open_id
        let open_base = if entry.brand == "lark" {
            LARK_OPEN_BASE_URL
        } else {
            FEISHU_OPEN_BASE_URL
        };
        let client = self.http_client(15);
        let tok_res = client
            .post(format!("{open_base}/open-apis/authen/v2/oauth/token"))
            .json(&json!({
                "grant_type": "authorization_code",
                "client_id": entry.app_id,
                "client_secret": entry.app_secret,
                "code": code,
                "redirect_uri": entry.redirect_uri,
            }))
            .send()
            .await
            .map_err(|e| format!("Feishu OAuth token exchange failed: {e}"))?;
        let tok_json: Value = tok_res
            .json()
            .await
            .map_err(|e| format!("Invalid Feishu OAuth token response: {e}"))?;
        let access_token = tok_json
            .pointer("/data/access_token")
            .or_else(|| tok_json.get("access_token"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if access_token.is_empty() {
            return Ok(json!({
                "result": {
                    "authorized": false,
                    "openId": Value::Null,
                    "message": tok_json.get("msg").and_then(Value::as_str).unwrap_or("Failed to obtain Feishu access token"),
                    "messageKey": "settings.remote.feishu.authFailed",
                }
            }));
        }

        let user_res = client
            .get(format!("{open_base}/open-apis/authen/v1/user_info"))
            .bearer_auth(access_token)
            .send()
            .await
            .map_err(|e| format!("Feishu user_info failed: {e}"))?;
        let user_json: Value = user_res
            .json()
            .await
            .map_err(|e| format!("Invalid Feishu user_info response: {e}"))?;
        let data = user_json.get("data").unwrap_or(&user_json);
        let open_id = data.get("open_id").and_then(Value::as_str).unwrap_or("").trim();
        if open_id.is_empty() {
            return Ok(json!({
                "result": {
                    "authorized": false,
                    "openId": Value::Null,
                    "messageKey": "settings.remote.feishu.authFailed",
                }
            }));
        }

        // Persist open_id into pairedUserOpenIds
        let mut settings = self.load_channel_settings("feishu");
        if let Some(arr) = settings.get_mut("pairedUserOpenIds").and_then(Value::as_array_mut) {
            if !arr.iter().any(|v| v.as_str() == Some(open_id)) {
                arr.push(json!(open_id));
            }
        }
        let _ = self.persist_channel_settings("feishu", &settings);

        let mut res_obj = json!({
            "authorized": true,
            "openId": open_id,
            "messageKey": "settings.remote.feishu.authSuccess",
        });
        if let Some(u) = data.get("union_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            res_obj["unionId"] = json!(u);
        }
        if let Some(n) = data.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            res_obj["name"] = json!(n);
        }
        Ok(json!({ "result": res_obj }))
    }

    async fn start_feishu_install(&self, input: &Value) -> Result<Value, String> {
        let brand = input
            .get("brand")
            .and_then(Value::as_str)
            .map(|b| if b == "lark" { "lark" } else { "feishu" })
            .unwrap_or("feishu")
            .to_string();
        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("action", "begin")
            .append_pair("archetype", "PersonalAgent")
            .append_pair("auth_method", "client_secret")
            .append_pair("request_user_info", "open_id tenant_brand")
            .finish();

        let client = self.http_client(15);
        let resp = client
            .post(format!("{FEISHU_ACCOUNTS_BASE_URL}/oauth/v1/app/registration"))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form_body)
            .send()
            .await
            .map_err(|e| format!("Failed starting Feishu PersonalAgent registration: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Feishu PersonalAgent registration failed with HTTP {}",
                resp.status().as_u16()
            ));
        }
        let data: Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid Feishu registration response: {e}"))?;
        let install_url = data
            .get("verification_uri_complete")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let device_code = data
            .get("device_code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let user_code = data
            .get("user_code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if install_url.is_empty() || device_code.is_empty() {
            return Err("Feishu PersonalAgent registration response was incomplete".into());
        }
        let interval_sec = data.get("interval").and_then(Value::as_u64).unwrap_or(5).max(1);
        let expire_sec = data
            .get("expire_in")
            .or_else(|| data.get("expires_in"))
            .and_then(Value::as_u64)
            .unwrap_or(300)
            .max(30);
        let session_key = uuid::Uuid::new_v4().simple().to_string();
        let expires_at = now_ms() + (expire_sec as i64) * 1000;
        let interval_ms = interval_sec * 1000;

        let entry = Arc::new(FeishuInstallSessionEntry {
            brand,
            device_code,
            expires_at,
            interval_ms,
            cancel: CancellationToken::new(),
        });
        if let Ok(mut g) = self.feishu_install_sessions.lock() {
            g.insert(session_key.clone(), entry);
        }

        if let Some(ctx) = self.ctx.get() {
            let _ = ctx.host.open_external(&install_url);
        }

        Ok(json!({
            "session": {
                "sessionKey": session_key,
                "installUrl": install_url,
                "userCode": user_code,
                "expiresAt": expires_at,
                "intervalMs": interval_ms,
                "messageKey": "settings.remote.feishu.installStarted",
            }
        }))
    }

    async fn wait_for_feishu_install(&self, input: &Value) -> Result<Value, String> {
        let session_key = input
            .get("sessionKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let entry = self
            .feishu_install_sessions
            .lock()
            .ok()
            .and_then(|g| g.get(session_key).cloned());
        let Some(entry) = entry else {
            return Ok(json!({
                "result": {
                    "installed": false,
                    "brand": Value::Null,
                    "appId": Value::Null,
                    "messageKey": "settings.remote.feishu.installSessionMissing",
                }
            }));
        };

        let timeout_ms = input
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(5 * 60 * 1000)
            .min(5 * 60 * 1000);
        let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
        let client = self.http_client(15);
        let mut poll_brand = entry.brand.clone();

        while std::time::Instant::now() < deadline && now_ms() < entry.expires_at {
            if entry.cancel.is_cancelled() {
                if let Ok(mut g) = self.feishu_install_sessions.lock() {
                    g.remove(session_key);
                }
                return Ok(json!({
                    "result": {
                        "installed": false,
                        "brand": Value::Null,
                        "appId": Value::Null,
                        "messageKey": "settings.remote.feishu.installCancelled",
                    }
                }));
            }

            let base = if poll_brand == "lark" {
                LARK_ACCOUNTS_BASE_URL
            } else {
                FEISHU_ACCOUNTS_BASE_URL
            };
            let form_body = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("action", "poll")
                .append_pair("device_code", &entry.device_code)
                .finish();

            let resp = client
                .post(format!("{base}/oauth/v1/app/registration"))
                .header("content-type", "application/x-www-form-urlencoded")
                .body(form_body)
                .send()
                .await;

            if let Ok(r) = resp {
                if let Ok(data) = r.json::<Value>().await {
                    if let Some(cid) = data.get("client_id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        let csec = data.get("client_secret").and_then(Value::as_str).unwrap_or("");
                        let open_id = data
                            .pointer("/user_info/open_id")
                            .or_else(|| data.get("open_id"))
                            .and_then(Value::as_str)
                            .map(String::from);
                        let resolved_brand = match data
                            .pointer("/user_info/tenant_brand")
                            .and_then(Value::as_str)
                        {
                            Some("lark") => "lark",
                            Some("feishu") => "feishu",
                            _ => poll_brand.as_str(),
                        };

                        let mut settings = self.load_channel_settings("feishu");
                        settings["brand"] = json!(resolved_brand);
                        settings["appId"] = json!(cid);
                        if !csec.is_empty() {
                            settings["appSecret"] = json!(csec);
                        }
                        if let Some(ref oid) = open_id {
                            if let Some(arr) = settings.get_mut("pairedUserOpenIds").and_then(Value::as_array_mut) {
                                if !arr.iter().any(|v| v.as_str() == Some(oid.as_str())) {
                                    arr.push(json!(oid));
                                }
                            }
                        }
                        let _ = self.persist_channel_settings("feishu", &settings);
                        if let Ok(mut g) = self.feishu_install_sessions.lock() {
                            g.remove(session_key);
                        }

                        let mut res_obj = json!({
                            "installed": true,
                            "brand": resolved_brand,
                            "appId": cid,
                            "messageKey": "settings.remote.feishu.installSuccess",
                        });
                        if let Some(oid) = open_id {
                            res_obj["openId"] = json!(oid);
                        }
                        return Ok(json!({ "result": res_obj }));
                    }

                    let err_code = data.get("error").and_then(Value::as_str).unwrap_or("");
                    if err_code == "access_denied" || err_code == "expired_token" {
                        break;
                    }
                    if let Some(tb) = data.get("tenant_brand").and_then(Value::as_str) {
                        if tb == "lark" || tb == "feishu" {
                            poll_brand = tb.to_string();
                        }
                    }
                }
            }

            tokio::select! {
                _ = entry.cancel.cancelled() => continue,
                _ = tokio::time::sleep(Duration::from_millis(entry.interval_ms)) => {}
            }
        }

        if let Ok(mut g) = self.feishu_install_sessions.lock() {
            g.remove(session_key);
        }
        Ok(json!({
            "result": {
                "installed": false,
                "brand": Value::Null,
                "appId": Value::Null,
                "messageKey": "settings.remote.feishu.installTimeout",
            }
        }))
    }

    // === Weixin iLink QR Login ===

    async fn start_weixin_ilink_login(&self, input: &Value) -> Result<Value, String> {
        let force = input.get("force").and_then(Value::as_bool).unwrap_or(false);
        let now = now_ms();
        if !force {
            if let Ok(g) = self.weixin_login_sessions.lock() {
                if let Some((key, sess)) = g.iter().find(|(_, s)| now - s.started_at < WEIXIN_ILINK_LOGIN_TTL_MS) {
                    return Ok(json!({
                        "session": {
                            "sessionKey": key,
                            "loginUrl": sess.login_url,
                            "messageKey": "settings.remote.weixinIlink.loginWindowOpened",
                        }
                    }));
                }
            }
        }

        let client = self.http_client(15);
        let resp = client
            .get(format!("{WEIXIN_ILINK_BASE_URL}/ilink/bot/get_bot_qrcode?bot_type=3"))
            .send()
            .await
            .map_err(|e| format!("Weixin iLink QR request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "Weixin iLink QR endpoint returned HTTP {}",
                resp.status().as_u16()
            ));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid Weixin iLink QR response: {e}"))?;
        check_weixin_ilink_response(&body, "Weixin iLink QR request failed.")?;
        let qrcode = body.get("qrcode").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let login_url = body
            .get("qrcode_img_content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if qrcode.is_empty() || login_url.is_empty() {
            return Err("Weixin iLink QR login did not return a QR code.".into());
        }

        let session_key = uuid::Uuid::new_v4().to_string();
        if let Ok(mut g) = self.weixin_login_sessions.lock() {
            g.insert(
                session_key.clone(),
                WeixinLoginSessionEntry {
                    qrcode,
                    login_url: login_url.clone(),
                    base_url: WEIXIN_ILINK_BASE_URL.into(),
                    started_at: now,
                },
            );
        }

        if let Some(ctx) = self.ctx.get() {
            let _ = ctx.host.open_external(&login_url);
        }

        Ok(json!({
            "session": {
                "sessionKey": session_key,
                "loginUrl": login_url,
                "messageKey": "settings.remote.weixinIlink.loginWindowOpened",
            }
        }))
    }

    async fn wait_for_weixin_ilink_login(&self, input: &Value) -> Result<Value, String> {
        let session_key = input
            .get("sessionKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let mut login = match self
            .weixin_login_sessions
            .lock()
            .ok()
            .and_then(|g| g.get(session_key).cloned())
        {
            Some(s) if now_ms() - s.started_at < WEIXIN_ILINK_LOGIN_TTL_MS => s,
            _ => {
                if let Ok(mut g) = self.weixin_login_sessions.lock() {
                    g.remove(session_key);
                }
                return Ok(json!({
                    "result": {
                        "connected": false,
                        "account": Value::Null,
                        "messageKey": "settings.remote.weixinIlink.loginSessionExpired",
                    }
                }));
            }
        };

        let timeout_ms = input
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(5 * 60 * 1000)
            .min(8 * 60 * 1000);
        let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
        let client = self.http_client(35);

        while std::time::Instant::now() < deadline {
            let qs = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("qrcode", &login.qrcode)
                .finish();
            let url = format!("{}/ilink/bot/get_qrcode_status?{qs}", login.base_url.trim_end_matches('/'));
            if let Ok(resp) = client.get(&url).send().await {
                if let Ok(v) = resp.json::<Value>().await {
                    if let Err(err) =
                        check_weixin_ilink_response(&v, "Weixin iLink QR status check failed.")
                    {
                        self.set_channel_runtime("weixin-ilink", |st| {
                            st.last_error = Some(err.clone());
                        });
                        if let Ok(mut g) = self.weixin_login_sessions.lock() {
                            g.remove(session_key);
                        }
                        return Err(err);
                    }
                    match v.get("status").and_then(Value::as_str).unwrap_or("wait") {
                        "confirmed" => {
                            let account_id = v
                                .get("ilink_bot_id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            let owner_user_id = v
                                .get("ilink_user_id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            let base_url = v
                                .get("baseurl")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or(&login.base_url)
                                .to_string();
                            let account_summary = json!({
                                "accountId": if account_id.is_empty() { format!("wx-{}", uuid::Uuid::new_v4()) } else { account_id.clone() },
                                "ownerUserId": owner_user_id,
                                "baseUrl": base_url,
                                "enabled": true,
                            });
                            let mut settings = self.load_channel_settings("weixin-ilink");
                            if let Some(arr) = settings.get_mut("accounts").and_then(Value::as_array_mut) {
                                arr.retain(|a| a.get("accountId") != account_summary.get("accountId"));
                                arr.push(account_summary.clone());
                            }
                            let _ = self.persist_channel_settings("weixin-ilink", &settings);
                            if let Ok(mut g) = self.weixin_login_sessions.lock() {
                                g.remove(session_key);
                            }
                            return Ok(json!({
                                "result": {
                                    "connected": true,
                                    "account": account_summary,
                                    "messageKey": "settings.remote.weixinIlink.loginConnected",
                                }
                            }));
                        }
                        "expired" => break,
                        "scaned_but_redirect" => {
                            if let Some(host) = v.get("redirect_host").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                login.base_url = format!("https://{host}");
                            }
                        }
                        _ => {}
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }

        if let Ok(mut g) = self.weixin_login_sessions.lock() {
            g.remove(session_key);
        }
        Ok(json!({
            "result": {
                "connected": false,
                "account": Value::Null,
                "messageKey": "settings.remote.weixinIlink.loginSessionExpired",
            }
        }))
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        if !route.starts_with("remoteControl.") {
            return None;
        }
        let channel = input
            .get("channel")
            .and_then(Value::as_str)
            .unwrap_or("feishu");

        match route {
            "remoteControl.listChannels" => Some(Ok(json!({
                "channels": [
                    {
                        "id": "telegram",
                        "titleKey": "settings.remote.telegram.title",
                        "descriptionKey": "settings.remote.telegram.description",
                        "supportsCronDelivery": false,
                    },
                    {
                        "id": "feishu",
                        "titleKey": "settings.remote.feishu.title",
                        "descriptionKey": "settings.remote.feishu.description",
                        "supportsCronDelivery": false,
                    },
                    {
                        "id": "qqbot",
                        "titleKey": "settings.remote.qqbot.title",
                        "descriptionKey": "settings.remote.qqbot.description",
                        "supportsCronDelivery": false,
                    },
                    {
                        "id": "discord",
                        "titleKey": "settings.remote.discord.title",
                        "descriptionKey": "settings.remote.discord.description",
                        "supportsCronDelivery": false,
                    },
                    {
                        "id": "weixin-ilink",
                        "titleKey": "settings.remote.weixinIlink.title",
                        "descriptionKey": "settings.remote.weixinIlink.description",
                        "supportsCronDelivery": false,
                    },
                ]
            }))),
            "remoteControl.getChannelSettings" => {
                let settings = self.load_channel_settings(channel);
                Some(Ok(json!({ "settings": settings })))
            }
            "remoteControl.saveChannelSettings" => {
                let raw = input.get("settings").cloned().unwrap_or_else(|| json!({}));
                let res = self.persist_channel_settings(channel, &raw);
                match res {
                    Ok(saved) => {
                        self.reconcile_channel_runtime(channel, &saved).await;
                        Some(Ok(json!({ "settings": saved })))
                    }
                    Err(e) => Some(Err(e)),
                }
            }
            "remoteControl.getChannelStatus" => {
                Some(Ok(json!({ "status": self.build_channel_status(channel) })))
            }
            "remoteControl.getTelegramStatus" => {
                Some(Ok(json!({ "status": self.build_channel_status("telegram") })))
            }
            "remoteControl.getWeixinIlinkStatus" => {
                Some(Ok(json!({ "status": self.build_channel_status("weixin-ilink") })))
            }
            "remoteControl.getChannelBindings" => {
                let mut list = self.load_bindings(channel);
                list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                let summaries: Vec<Value> = list.iter().map(RemoteBinding::to_summary_json).collect();
                Some(Ok(json!({ "bindings": summaries })))
            }
            "remoteControl.removeChannelBinding" => {
                let ek = input.get("endpointKey").and_then(Value::as_str).unwrap_or("");
                let mut list = self.load_bindings(channel);
                list.retain(|b| b.endpoint_key != ek);
                Some(self.save_bindings(channel, &list).map(|_| json!({ "removed": true })))
            }
            "remoteControl.removeChannelPrincipal" => {
                let pid = input
                    .get("principalId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let res = (|| -> Result<Value, String> {
                    if !pid.is_empty() {
                        match channel {
                            "telegram" => {
                                if let Ok(uid) = pid.parse::<i64>() {
                                    let mut allow = self.load_telegram_allowlist();
                                    allow.retain(|&id| id != uid);
                                    self.save_telegram_allowlist(&allow)?;
                                }
                            }
                            "feishu" => {
                                let mut s = self.load_channel_settings("feishu");
                                if let Some(arr) = s.get_mut("pairedUserOpenIds").and_then(Value::as_array_mut) {
                                    arr.retain(|v| v.as_str() != Some(pid));
                                }
                                let _ = self.persist_channel_settings("feishu", &s)?;
                            }
                            "qqbot" => {
                                let mut s = self.load_channel_settings("qqbot");
                                if let Some(arr) = s.get_mut("pairedUserIds").and_then(Value::as_array_mut) {
                                    arr.retain(|v| v.as_str() != Some(pid));
                                }
                                let _ = self.persist_channel_settings("qqbot", &s)?;
                            }
                            "discord" => {
                                let mut s = self.load_channel_settings("discord");
                                if let Some(arr) = s.get_mut("pairedChannelIds").and_then(Value::as_array_mut) {
                                    arr.retain(|v| v.as_str() != Some(pid));
                                }
                                let _ = self.persist_channel_settings("discord", &s)?;
                            }
                            _ => {}
                        }
                        let mut bindings = self.load_bindings(channel);
                        bindings.retain(|b| b.principal_id != pid);
                        self.save_bindings(channel, &bindings)?;
                    }
                    Ok(json!({ "removed": true }))
                })();
                Some(res)
            }
            "remoteControl.getChannelPairingSnapshot" => {
                Some(Ok(json!({ "snapshot": self.build_pairing_snapshot(channel) })))
            }
            "remoteControl.createChannelPairCode" => {
                let (code, expires_at) = self.create_pair_code(channel);
                Some(Ok(json!({ "code": code, "expiresAt": expires_at })))
            }
            "remoteControl.clearChannelPairCode" => {
                if let Ok(mut g) = self.pair_codes.lock() {
                    g.remove(channel);
                }
                Some(Ok(json!({ "cleared": true })))
            }
            "remoteControl.startFeishuAuth" => Some(self.start_feishu_auth(input).await),
            "remoteControl.waitForFeishuAuth" => Some(self.wait_for_feishu_auth(input).await),
            "remoteControl.cancelFeishuAuth" => {
                let key = input.get("sessionKey").and_then(Value::as_str).unwrap_or("");
                if let Ok(mut g) = self.feishu_auth_sessions.lock() {
                    if let Some(entry) = g.remove(key) {
                        entry.cancel.cancel();
                    }
                }
                Some(Ok(json!({ "cancelled": true })))
            }
            "remoteControl.startFeishuInstall" => Some(self.start_feishu_install(input).await),
            "remoteControl.waitForFeishuInstall" => Some(self.wait_for_feishu_install(input).await),
            "remoteControl.cancelFeishuInstall" => {
                let key = input.get("sessionKey").and_then(Value::as_str).unwrap_or("");
                if let Ok(mut g) = self.feishu_install_sessions.lock() {
                    if let Some(entry) = g.remove(key) {
                        entry.cancel.cancel();
                    }
                }
                Some(Ok(json!({ "cancelled": true })))
            }
            "remoteControl.startWeixinIlinkLogin" => {
                Some(self.start_weixin_ilink_login(input).await)
            }
            "remoteControl.waitForWeixinIlinkLogin" => {
                Some(self.wait_for_weixin_ilink_login(input).await)
            }
            "remoteControl.removeWeixinIlinkAccount" => {
                let aid = input.get("accountId").and_then(Value::as_str).unwrap_or("");
                let mut settings = self.load_channel_settings("weixin-ilink");
                if let Some(arr) = settings.get_mut("accounts").and_then(Value::as_array_mut) {
                    arr.retain(|a| a.get("accountId").and_then(Value::as_str) != Some(aid));
                }
                Some(
                    self.persist_channel_settings("weixin-ilink", &settings)
                        .map(|_| json!({ "removed": true })),
                )
            }
            "remoteControl.restartWeixinIlinkAccount" => {
                let _aid = input.get("accountId").and_then(Value::as_str).unwrap_or("");
                self.set_channel_runtime("weixin-ilink", |st| {
                    st.last_error = None;
                });
                Some(Ok(json!({ "restarted": true })))
            }
            _ => None,
        }
    }
}

fn telegram_private_sender(msg: &Value, chat_id: i64) -> bool {
    chat_id > 0 && msg["chat"]["type"] == "private" && msg["from"]["id"].as_i64() == Some(chat_id)
}

fn telegram_paired(storage: &Arc<StorageRuntime>, db: &str, user: i64) -> bool {
    with_main_db(storage, db, |conn| {
        let users: Vec<i64> = get_app_setting(conn, "remote.telegram.allowlist")
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        Ok(users.contains(&user))
    })
    .unwrap_or(false)
}

fn consume_telegram_pair_code(codes: &mut HashMap<String, PairCode>, input: &str) -> bool {
    let Some(pair) = codes.get_mut("telegram") else {
        return false;
    };
    let expired = pair.expires_at <= now_ms();
    let matched = !expired && pair.code.eq_ignore_ascii_case(input);
    if !matched {
        pair.failures += 1;
    }
    if expired || matched || pair.failures >= 5 {
        codes.remove("telegram");
    }
    matched
}

async fn telegram_deliver_reply(
    sessions: &SessionService,
    sid: &str,
    assistant_id: &str,
    client: &reqwest::Client,
    api_base: &str,
    chat_id: i64,
    thread_id: Option<i64>,
) {
    loop {
        let active = sessions.has_active_run(sid);
        let Ok(Some(message)) = sessions.get_message(assistant_id) else {
            return;
        };
        if !active && matches!(message["status"].as_str(), Some("sent" | "error")) {
            let reply = extract_message_display_text(&message);
            let mut remaining = reply.as_str();
            while !remaining.trim().is_empty() {
                let end = remaining
                    .char_indices()
                    .nth(4000)
                    .map_or(remaining.len(), |(i, _)| i);
                let (chunk, rest) = remaining.split_at(end);
                if !chunk.trim().is_empty()
                    && telegram_send_message(client, api_base, chat_id, thread_id, chunk)
                        .await
                        .is_err()
                {
                    return;
                }
                remaining = rest;
            }
            return;
        }
        if !active {
            return;
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

async fn telegram_send_message(
    client: &reqwest::Client,
    api_base: &str,
    chat_id: i64,
    thread_id: Option<i64>,
    text: &str,
) -> Result<(), String> {
    let html_text = render_telegram_html(text);
    let mut body = json!({
        "chat_id": chat_id,
        "text": html_text,
        "parse_mode": "HTML",
    });
    if let Some(tid) = thread_id.filter(|&t| t > 0) {
        body["message_thread_id"] = json!(tid);
    }
    let resp = client
        .post(format!("{api_base}/sendMessage"))
        .json(&body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if resp.status() == reqwest::StatusCode::BAD_REQUEST {
        // Fallback to plain text if Telegram rejects HTML entities/formatting.
        let mut plain_body = json!({
            "chat_id": chat_id,
            "text": text,
        });
        if let Some(tid) = thread_id.filter(|&t| t > 0) {
            plain_body["message_thread_id"] = json!(tid);
        }
        client
            .post(format!("{api_base}/sendMessage"))
            .json(&plain_body)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|e| e.without_url().to_string())?;
    } else {
        resp.error_for_status()
            .map_err(|e| e.without_url().to_string())?;
    }
    Ok(())
}

/// Validates Weixin iLink API JSON responses and fails on non-zero `ret` / `errcode` (#2760).
pub fn check_weixin_ilink_response(body: &Value, fallback: &str) -> Result<(), String> {
    let ret = body.get("ret").and_then(Value::as_i64);
    let errcode = body.get("errcode").and_then(Value::as_i64);
    let failed = ret.is_some_and(|r| r != 0) || errcode.is_some_and(|e| e != 0);
    if !failed {
        return Ok(());
    }
    let msg = body
        .get("errmsg")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            body.get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(fallback);
    let code = errcode.or(ret).unwrap_or(-1);
    Err(format!("{msg} (code {code})"))
}

/// Computes the 10-char uppercase hex SHA-256 reply code binding a remote permission reply
/// to the exact displayed action (#2760).
pub fn permission_reply_code(
    message_id: &str,
    tool_call_id: &str,
    tool_name: &str,
    tool_args: &str,
    permission: &Value,
) -> String {
    let payload = json!([message_id, tool_call_id, tool_name, tool_args, permission]).to_string();
    let digest = Sha256::digest(payload.as_bytes());
    let mut code = String::with_capacity(10);
    for b in &digest[..5] {
        code.push_str(&format!("{b:02X}"));
    }
    code
}

/// Parses a remote text permission reply requiring `ALLOW <CODE>` or `DENY <CODE>` (#2760).
/// Returns `Some(true)` for ALLOW, `Some(false)` for DENY, or `None` if invalid/mismatched.
pub fn parse_permission_reply(text: &str, expected_code: &str) -> Option<bool> {
    if expected_code.len() != 10 || !expected_code.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let trimmed = text.trim();
    let mut parts = trimmed.split_whitespace();
    let verb = parts.next()?;
    let code = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if code.len() != 10 || !code.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    if !code.eq_ignore_ascii_case(expected_code) {
        return None;
    }
    if verb.eq_ignore_ascii_case("allow") {
        Some(true)
    } else if verb.eq_ignore_ascii_case("deny") {
        Some(false)
    } else {
        None
    }
}

// === Telegram Markdown -> HTML renderer (#2771, #2775) ===

const TG_CB_PREFIX: &str = "\u{2063}CB\u{2063}";
const TG_CI_PREFIX: &str = "\u{2063}CI\u{2063}";
const TG_LU_PREFIX: &str = "\u{2063}LU\u{2063}";
const TG_PH_SUFFIX: &str = "\u{2063}";

#[derive(Debug, Clone)]
struct CodeFence {
    indent: String,
    marker: String,
    info: String,
}

fn escape_telegram_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

fn sanitize_telegram_language(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-' | '.'))
        .collect()
}

fn render_telegram_code_block(lang: &str, body: &str) -> String {
    let escaped = escape_telegram_html(body.trim_end_matches('\n'));
    let language = sanitize_telegram_language(lang);
    if !language.is_empty() {
        format!("<pre><code class=\"language-{language}\">{escaped}</code></pre>")
    } else {
        format!("<pre>{escaped}</pre>")
    }
}

fn render_telegram_inline_code(body: &str) -> String {
    format!("<code>{}</code>", escape_telegram_html(body))
}

fn parse_code_fence(line: &str) -> Option<CodeFence> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    let indent = &line[..i];
    if i >= bytes.len() {
        return None;
    }
    let fence_ch = bytes[i];
    if fence_ch != b'`' && fence_ch != b'~' {
        return None;
    }
    let marker_start = i;
    while i < bytes.len() && bytes[i] == fence_ch {
        i += 1;
    }
    let marker_len = i - marker_start;
    if marker_len < 3 {
        return None;
    }
    let marker = &line[marker_start..i];
    let info = &line[i..];
    if fence_ch == b'`' && info.contains('`') {
        return None;
    }
    Some(CodeFence {
        indent: indent.to_string(),
        marker: marker.to_string(),
        info: info.to_string(),
    })
}

/// Width of leading whitespace in columns, with a tab stop every four columns (#2775).
fn get_indent_width(indent: &str) -> usize {
    let mut width = 0usize;
    for ch in indent.chars() {
        if ch == '\t' {
            width += 4 - (width % 4);
        } else {
            width += 1;
        }
    }
    width
}

/// Indented four or more columns past the opening fence, a fence is code, not the end of the block.
fn is_closing_fence(line: &str, open: &CodeFence) -> bool {
    let Some(fence) = parse_code_fence(line) else {
        return false;
    };
    fence.marker.starts_with(&open.marker)
        && fence.info.trim().is_empty()
        && (get_indent_width(&fence.indent) as isize - get_indent_width(&open.indent) as isize) < 4
}

fn remove_fence_indent(line: &str, fence_width: usize) -> String {
    let indent_len = line
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    let indent = &line[..indent_len];
    if fence_width % 4 != 0 && indent.contains('\t') {
        let remaining = get_indent_width(indent).saturating_sub(fence_width);
        let mut out = String::with_capacity(remaining + line.len() - indent_len);
        for _ in 0..remaining {
            out.push(' ');
        }
        out.push_str(&line[indent_len..]);
        return out;
    }
    let mut end = 0usize;
    let mut width = 0usize;
    for b in indent.bytes() {
        if width >= fence_width {
            break;
        }
        width += if b == b'\t' { 4 - (width % 4) } else { 1 };
        end += 1;
    }
    line[end..].to_string()
}

fn parse_markdown_table_row(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let inner = if trimmed.starts_with('|') && trimmed.ends_with('|') && trimmed.len() >= 2 {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    let cells: Vec<String> = inner.split('|').map(|c| c.trim().to_string()).collect();
    if cells.len() >= 2 { Some(cells) } else { None }
}

fn is_markdown_table_separator(cells: &[String]) -> bool {
    cells.len() >= 2
        && cells.iter().all(|cell| {
            let norm: String = cell.chars().filter(|c| !c.is_whitespace()).collect();
            let stripped = norm
                .strip_prefix(':')
                .unwrap_or(&norm);
            let stripped = stripped.strip_suffix(':').unwrap_or(stripped);
            stripped.len() >= 3 && stripped.bytes().all(|b| b == b'-')
        })
}

fn format_markdown_table_as_text(rows: &[Vec<String>]) -> String {
    let col_count = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut widths = vec![2usize; col_count];
    for row in rows {
        for (idx, cell) in row.iter().enumerate() {
            widths[idx] = widths[idx].max(cell.chars().count());
        }
    }
    let format_row = |row: &[String]| -> String {
        let mut parts = Vec::with_capacity(col_count);
        for (idx, &w) in widths.iter().enumerate() {
            let cell = row.get(idx).map(String::as_str).unwrap_or("");
            let pad = w.saturating_sub(cell.chars().count());
            let mut s = String::with_capacity(cell.len() + pad);
            s.push_str(cell);
            for _ in 0..pad {
                s.push(' ');
            }
            parts.push(s);
        }
        parts.join(" | ").trim_end().to_string()
    };
    let sep = widths
        .iter()
        .map(|&w| "-".repeat(w))
        .collect::<Vec<_>>()
        .join("-|-");
    let mut out = Vec::new();
    if let Some(first) = rows.first() {
        out.push(format_row(first));
    }
    out.push(sep);
    for row in rows.iter().skip(1) {
        out.push(format_row(row));
    }
    out.into_iter()
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn convert_markdown_tables_to_code_blocks(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut output: Vec<String> = Vec::with_capacity(lines.len());
    let mut index = 0usize;
    let mut open_fence: Option<CodeFence> = None;

    while index < lines.len() {
        let line = lines[index];
        if let Some(ref open) = open_fence {
            if is_closing_fence(line, open) {
                open_fence = None;
            }
            output.push(line.to_string());
            index += 1;
            continue;
        }
        if let Some(fence) = parse_code_fence(line) {
            open_fence = Some(fence);
            output.push(line.to_string());
            index += 1;
            continue;
        }
        let header = parse_markdown_table_row(line);
        let separator = lines.get(index + 1).and_then(|l| parse_markdown_table_row(l));
        if let (Some(h), Some(s)) = (header, separator) {
            if is_markdown_table_separator(&s) {
                let mut rows = vec![h];
                index += 2;
                while index < lines.len() {
                    if let Some(row) = parse_markdown_table_row(lines[index]) {
                        if is_markdown_table_separator(&row) {
                            break;
                        }
                        rows.push(row);
                        index += 1;
                    } else {
                        break;
                    }
                }
                output.push("```".to_string());
                output.push(format_markdown_table_as_text(&rows));
                output.push("```".to_string());
                continue;
            }
        }
        output.push(line.to_string());
        index += 1;
    }
    output.join("\n")
}

fn extract_fenced_code_blocks(text: &str, store: &mut Vec<(String, String)>) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut output: Vec<String> = Vec::with_capacity(lines.len());
    let mut index = 0usize;

    while index < lines.len() {
        let line = lines[index];
        index += 1;
        let Some(open) = parse_code_fence(line) else {
            output.push(line.to_string());
            continue;
        };
        let fence_width = get_indent_width(&open.indent);
        let mut body: Vec<String> = Vec::new();
        while index < lines.len() && !is_closing_fence(lines[index], &open) {
            body.push(remove_fence_indent(lines[index], fence_width));
            index += 1;
        }
        if index < lines.len() {
            index += 1; // consume closing fence
        }
        let block_index = store.len();
        store.push((open.info.trim().to_string(), body.join("\n")));
        output.push(format!("{TG_CB_PREFIX}{block_index}{TG_PH_SUFFIX}"));
    }

    // Empty blocks and nothing else would be an empty message, which Telegram rejects.
    let has_text = output
        .iter()
        .any(|line| !line.trim().is_empty() && !line.starts_with(TG_CB_PREFIX));
    if !has_text && store.iter().all(|(_, body)| body.trim().is_empty()) {
        store.clear();
        return text.to_string();
    }
    output.join("\n")
}

fn extract_inline_code(text: &str, store: &mut Vec<String>) -> String {
    let re = Regex::new("`([^`\\n]+)`").expect("valid inline code regex");
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    for cap in re.captures_iter(text) {
        let m = cap.get(0).unwrap();
        out.push_str(&text[last..m.start()]);
        let idx = store.len();
        store.push(cap[1].to_string());
        out.push_str(&format!("{TG_CI_PREFIX}{idx}{TG_PH_SUFFIX}"));
        last = m.end();
    }
    out.push_str(&text[last..]);
    out
}

/// Replaces `[label](url)` with `<a href="LU_PLACEHOLDER">label</a>`, supporting one level of
/// balanced parentheses inside `url` so emphasis rules never mangle URL underscores/asterisks (#2771).
fn extract_markdown_links(escaped: &str, link_urls: &mut Vec<String>) -> String {
    let bytes = escaped.as_bytes();
    let mut out = String::with_capacity(escaped.len());
    let mut i = 0usize;
    let mut last = 0usize;

    while i < bytes.len() {
        if bytes[i] != b'[' {
            i += 1;
            continue;
        }
        // Find closing `]` without newline or nested `]`
        let label_start = i + 1;
        let mut j = label_start;
        while j < bytes.len() && bytes[j] != b']' && bytes[j] != b'\n' {
            j += 1;
        }
        if j <= label_start || j + 1 >= bytes.len() || bytes[j] != b']' || bytes[j + 1] != b'(' {
            i += 1;
            continue;
        }
        let url_start = j + 2;
        let mut k = url_start;
        let mut paren_depth = 0usize;
        let mut valid_url = false;
        while k < bytes.len() {
            let b = bytes[k];
            if b.is_ascii_whitespace() {
                break;
            }
            if b == b'(' {
                if paren_depth >= 1 {
                    break;
                }
                paren_depth += 1;
                k += 1;
            } else if b == b')' {
                if paren_depth == 0 {
                    valid_url = k > url_start;
                    break;
                }
                paren_depth -= 1;
                k += 1;
            } else {
                k += 1;
            }
        }
        if !valid_url {
            i += 1;
            continue;
        }
        let label = &escaped[label_start..j];
        let url = &escaped[url_start..k];
        let idx = link_urls.len();
        link_urls.push(url.replace('"', "&quot;"));
        out.push_str(&escaped[last..i]);
        out.push_str(&format!(
            "<a href=\"{TG_LU_PREFIX}{idx}{TG_PH_SUFFIX}\">{label}</a>"
        ));
        i = k + 1;
        last = i;
    }
    out.push_str(&escaped[last..]);
    out
}

fn replace_delimited_italic(text: &str, marker: char) -> String {
    let is_before_boundary = |c: Option<char>| -> bool {
        match c {
            None => true,
            Some(ch) => {
                ch.is_whitespace() || matches!(ch, '(' | '[' | '{' | '"' | '\'' | '>')
            }
        }
    };
    let is_after_boundary = |c: Option<char>| -> bool {
        match c {
            None => true,
            Some(ch) => {
                ch.is_whitespace()
                    || matches!(
                        ch,
                        ')' | '.' | ',' | ';' | ':' | '!' | '?' | ']' | '}' | '"' | '\'' | '<'
                    )
            }
        }
    };

    let mut out = String::with_capacity(text.len());
    let mut pos = 0usize;
    let m_len = marker.len_utf8();

    while pos < text.len() {
        let Some(rel) = text[pos..].find(marker) else {
            out.push_str(&text[pos..]);
            break;
        };
        let open_pos = pos + rel;
        let prev_ch = text[..open_pos].chars().next_back();
        let after_open = &text[open_pos + m_len..];
        let first_inner = after_open.chars().next();

        if !is_before_boundary(prev_ch)
            || first_inner.is_none_or(|c| c.is_whitespace() || c == marker || c == '\n')
        {
            out.push_str(&text[pos..open_pos + m_len]);
            pos = open_pos + m_len;
            continue;
        }

        // Scan forward for the earliest valid closing marker on the same line
        let mut search = open_pos + m_len;
        let mut matched_close: Option<usize> = None;
        while search < text.len() {
            let Some(ch) = text[search..].chars().next() else {
                break;
            };
            if ch == '\n' {
                break;
            }
            if ch == marker {
                let inner = &text[open_pos + m_len..search];
                let last_inner = inner.chars().next_back();
                let next_ch = text[search + m_len..].chars().next();
                if !inner.is_empty()
                    && !last_inner.is_some_and(|c| c.is_whitespace() || c == marker)
                    && is_after_boundary(next_ch)
                {
                    matched_close = Some(search);
                    break;
                }
                break;
            }
            search += ch.len_utf8();
        }

        if let Some(close_pos) = matched_close {
            out.push_str(&text[pos..open_pos]);
            out.push_str("<i>");
            out.push_str(&text[open_pos + m_len..close_pos]);
            out.push_str("</i>");
            pos = close_pos + m_len;
        } else {
            out.push_str(&text[pos..open_pos + m_len]);
            pos = open_pos + m_len;
        }
    }
    out
}

fn render_telegram_line(line: &str) -> (String, bool) {
    let mut working = line.to_string();
    let mut is_blockquote = false;

    let bq_re = Regex::new(r"^(\s*)>\s?(.*)$").unwrap();
    if let Some(cap) = bq_re.captures(&working) {
        is_blockquote = true;
        working = cap[2].to_string();
    }

    let hr_re = Regex::new(r"^\s*(?:---+|\*\*\*+|___+)\s*$").unwrap();
    if hr_re.is_match(&working) {
        return (escape_telegram_html("———"), is_blockquote);
    }

    let heading_re = Regex::new(r"^(\s*)#{1,6}\s+(.+?)\s*#*\s*$").unwrap();
    if let Some(cap) = heading_re.captures(&working) {
        working = format!("{}**{}**", &cap[1], &cap[2]);
    }

    let list_re = Regex::new(r"^(\s*)[-*+]\s+").unwrap();
    working = list_re.replace(&working, "$1• ").into_owned();

    let escaped = escape_telegram_html(&working);

    // Keep URLs out of the line while the emphasis rules below run over it (#2771).
    let mut link_urls: Vec<String> = Vec::new();
    let mut formatted = extract_markdown_links(&escaped, &mut link_urls);

    let bold_star = Regex::new(r"\*\*([^\s*][^*\n]*?[^\s*]|[^\s*])\*\*").unwrap();
    formatted = bold_star.replace_all(&formatted, "<b>$1</b>").into_owned();
    let bold_under = Regex::new(r"__([^\s_][^_\n]*?[^\s_]|[^\s_])__").unwrap();
    formatted = bold_under.replace_all(&formatted, "<b>$1</b>").into_owned();

    formatted = replace_delimited_italic(&formatted, '*');
    formatted = replace_delimited_italic(&formatted, '_');

    let strike_re = Regex::new(r"~~([^~\n]+)~~").unwrap();
    formatted = strike_re.replace_all(&formatted, "<s>$1</s>").into_owned();

    // Restore protected link hrefs.
    for (idx, url) in link_urls.iter().enumerate() {
        let placeholder = format!("<a href=\"{TG_LU_PREFIX}{idx}{TG_PH_SUFFIX}\">");
        let replacement = format!("<a href=\"{url}\">");
        formatted = formatted.replace(&placeholder, &replacement);
    }

    (formatted, is_blockquote)
}

/// Renders Markdown to Telegram-safe HTML with protected link URLs (#2771) and a linear
/// line-by-line fenced code block parser supporting indented/long/streaming fences (#2775).
pub fn render_telegram_html(md: &str) -> String {
    let normalized = md.replace("\r\n", "\n").replace('\r', "\n");
    let with_tables = convert_markdown_tables_to_code_blocks(&normalized);

    let mut code_blocks: Vec<(String, String)> = Vec::new();
    let mut code_inlines: Vec<String> = Vec::new();

    let without_fenced = extract_fenced_code_blocks(&with_tables, &mut code_blocks);
    let without_inline = extract_inline_code(&without_fenced, &mut code_inlines);

    let mut out: Vec<String> = Vec::new();
    let mut open_blockquote = false;

    for raw_line in without_inline.split('\n') {
        let (content, is_bq) = render_telegram_line(raw_line);
        if is_bq && !open_blockquote {
            out.push("<blockquote>".to_string());
            open_blockquote = true;
        } else if !is_bq && open_blockquote {
            out.push("</blockquote>".to_string());
            open_blockquote = false;
        }
        out.push(content);
    }
    if open_blockquote {
        out.push("</blockquote>".to_string());
    }

    let joined = Regex::new(r"\n{3,}")
        .unwrap()
        .replace_all(&out.join("\n"), "\n\n")
        .into_owned();

    let mut restored = joined;
    for (idx, (lang, body)) in code_blocks.iter().enumerate() {
        let ph = format!("{TG_CB_PREFIX}{idx}{TG_PH_SUFFIX}");
        restored = restored.replace(&ph, &render_telegram_code_block(lang, body));
    }
    for (idx, body) in code_inlines.iter().enumerate() {
        let ph = format!("{TG_CI_PREFIX}{idx}{TG_PH_SUFFIX}");
        restored = restored.replace(&ph, &render_telegram_inline_code(body));
    }
    restored
}

// === Feishu invalid image key stripping preserving code blocks & inline code (#2776) ===

fn is_feishu_closing_fence(line: &str, open_len: usize) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && i < 3 && bytes[i] == b' ' {
        i += 1;
    }
    let tick_start = i;
    while i < bytes.len() && bytes[i] == b'`' {
        i += 1;
    }
    if i - tick_start < open_len {
        return false;
    }
    bytes[i..].iter().all(|b| matches!(b, b' ' | b'\t'))
}

fn match_feishu_opening_fence(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i] == b'`' {
        i += 1;
    }
    if i < 3 {
        return None;
    }
    if line[i..].contains('`') {
        return None;
    }
    Some(i)
}

fn split_by_backtick_runs(line: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut seg_start = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            parts.push(&line[seg_start..i]);
            let run_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            parts.push(&line[run_start..i]);
            seg_start = i;
        } else {
            i += 1;
        }
    }
    parts.push(&line[seg_start..]);
    parts
}

fn mask_feishu_code(text: &str) -> String {
    if text.contains('\r') {
        return text.to_string();
    }
    let unclear_inline_re = Regex::new(r"[<\\]|\]\(|\]\:|://|www\.").unwrap();
    let simple_link_re = Regex::new(r"\]\([^()\s<\\]*\)").unwrap();
    let html_block_re = Regex::new(r"^[\s>*+\-\d.)]*<").unwrap();

    let mut closing_fence_len: Option<usize> = None;
    let mut is_block_clear = true;
    let mut is_inline_clear = true;

    let mut masked_lines: Vec<String> = Vec::new();
    for line in text.split('\n') {
        if !is_block_clear {
            masked_lines.push(line.to_string());
            continue;
        }
        if let Some(open_len) = closing_fence_len {
            if is_feishu_closing_fence(line, open_len) {
                closing_fence_len = None;
            }
            // Byte-length matched ASCII `]` guarantees 1:1 byte-offset alignment with `text`.
            masked_lines.push("]".repeat(line.len()));
            continue;
        }
        if let Some(open_len) = match_feishu_opening_fence(line) {
            closing_fence_len = Some(open_len);
            is_inline_clear = true;
            masked_lines.push("]".repeat(line.len()));
            continue;
        }

        is_block_clear =
            !(line.contains("```") || line.contains("~~~") || html_block_re.is_match(line));
        if !is_block_clear {
            masked_lines.push(line.to_string());
            continue;
        }
        if line.bytes().all(|b| matches!(b, b' ' | b'\t')) {
            is_inline_clear = true;
            masked_lines.push(line.to_string());
            continue;
        }

        let raw_parts = split_by_backtick_runs(line);
        let mut parts: Vec<String> = raw_parts.into_iter().map(String::from).collect();
        let mut idx = 0usize;
        while is_inline_clear {
            let cleaned = simple_link_re.replace_all(&parts[idx], "");
            is_inline_clear = !unclear_inline_re.is_match(&cleaned);
            if !is_inline_clear || idx == parts.len() - 1 {
                break;
            }
            let opener = parts[idx + 1].clone();
            let mut end_idx = None;
            let mut scan = idx + 2;
            while scan < parts.len() {
                if parts[scan] == opener {
                    end_idx = Some(scan);
                    break;
                }
                scan += 1;
            }
            let Some(end) = end_idx else {
                is_inline_clear = false;
                break;
            };
            if parts[idx + 2..end].iter().any(|p| p.contains('|')) {
                is_inline_clear = false;
                break;
            }
            for item in &mut parts[idx + 2..end] {
                *item = "x".repeat(item.len());
            }
            idx = end + 1;
        }
        masked_lines.push(parts.concat());
    }
    masked_lines.join("\n")
}

fn remove_invalid_feishu_images(text: &str, masked: &str) -> Option<String> {
    let mut result = String::with_capacity(text.len());
    let mut kept = 0usize;
    let mut end = 0usize;
    let mut target_end: Option<usize> = None;

    loop {
        let Some(rel_start) = masked[end..].find("![") else {
            result.push_str(&text[kept..]);
            return Some(result);
        };
        let start = end + rel_start;
        let Some(rel_close) = masked[start + 2..].find(']') else {
            result.push_str(&text[kept..]);
            return Some(result);
        };
        let close = start + 2 + rel_close;
        end = close + 1;
        if !masked[end..].starts_with('(') {
            continue;
        }
        if text[start..close] != masked[start..close] {
            return None;
        }

        let target = end + 1;
        let resolved_target_end = match target_end {
            Some(te) if te >= target => te,
            _ => {
                let te = masked[target..]
                    .char_indices()
                    .find(|&(_, ch)| ch == ')' || ch.is_whitespace())
                    .map(|(off, _)| target + off)
                    .unwrap_or(masked.len());
                target_end = Some(te);
                te
            }
        };
        if resolved_target_end == target || !masked[resolved_target_end..].starts_with(')') {
            continue;
        }

        end = resolved_target_end + 1;
        if masked[target..].starts_with("img_") {
            continue;
        }
        result.push_str(&text[kept..start]);
        kept = end;
    }
}

/// Strips non-`img_` Markdown image links outside code while preserving image syntax inside
/// fenced code blocks and inline code spans (#2776).
pub fn strip_invalid_feishu_image_keys(text: &str) -> String {
    if !text.contains("![") {
        return text.to_string();
    }
    let result = remove_invalid_feishu_images(text, &mask_feishu_code(text));
    let keeps_code = match result {
        Some(ref r) => {
            r.trim().chars().count() <= FEISHU_OUTBOUND_TEXT_LIMIT
                && (r == text
                    || remove_invalid_feishu_images(r, &mask_feishu_code(r)).as_deref()
                        == Some(r.as_str()))
        }
        None => false,
    };
    if keeps_code {
        result.unwrap()
    } else {
        remove_invalid_feishu_images(text, text).unwrap_or_else(|| text.to_string())
    }
}

fn normalize_runtime_state(raw: &str) -> String {
    match raw {
        "disabled" | "stopped" | "starting" | "running" | "backoff" | "error" => raw.to_string(),
        _ => "stopped".to_string(),
    }
}

fn read_str(v: &Value, key: &str, default: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or(default)
        .to_string()
}

fn read_bool(v: &Value, keys: &[&str], default: bool) -> bool {
    for k in keys {
        if let Some(b) = v.get(*k).and_then(Value::as_bool) {
            return b;
        }
    }
    default
}

fn read_string_vec(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn transform_secret(master_key: Option<&[u8; 32]>, raw: &str, encrypt: bool) -> String {
    if raw.is_empty() {
        return String::new();
    }
    if encrypt {
        encrypt_secret(master_key, &decrypt_secret(master_key, raw))
    } else {
        decrypt_secret(master_key, raw)
    }
}

fn normalize_channel_settings(
    channel: &str,
    raw: &Value,
    master_key: Option<&[u8; 32]>,
    encrypt_for_storage: bool,
) -> Value {
    let remote_enabled = read_bool(raw, &["remoteEnabled", "enabled"], false);
    let default_agent_id = {
        let a = read_str(raw, "defaultAgentId", "deepchat");
        if a.trim().is_empty() { "deepchat".into() } else { a }
    };
    let default_workdir = read_str(raw, "defaultWorkdir", "");

    match channel {
        "telegram" => {
            let bot_token = transform_secret(master_key, &read_str(raw, "botToken", ""), encrypt_for_storage);
            json!({
                "botToken": bot_token,
                "remoteEnabled": remote_enabled,
                "defaultAgentId": default_agent_id,
                "defaultWorkdir": default_workdir,
            })
        }
        "feishu" => {
            let brand = match read_str(raw, "brand", "feishu").as_str() {
                "lark" => "lark",
                _ => "feishu",
            };
            let app_secret = transform_secret(master_key, &read_str(raw, "appSecret", ""), encrypt_for_storage);
            let encrypt_key = transform_secret(master_key, &read_str(raw, "encryptKey", ""), encrypt_for_storage);
            json!({
                "brand": brand,
                "appId": read_str(raw, "appId", ""),
                "appSecret": app_secret,
                "verificationToken": read_str(raw, "verificationToken", ""),
                "encryptKey": encrypt_key,
                "remoteEnabled": remote_enabled,
                "enableStreamingCards": read_bool(raw, &["enableStreamingCards"], true),
                "defaultAgentId": default_agent_id,
                "defaultWorkdir": default_workdir,
                "pairedUserOpenIds": read_string_vec(raw, "pairedUserOpenIds"),
            })
        }
        "qqbot" => {
            let client_secret = transform_secret(master_key, &read_str(raw, "clientSecret", ""), encrypt_for_storage);
            json!({
                "appId": read_str(raw, "appId", ""),
                "clientSecret": client_secret,
                "remoteEnabled": remote_enabled,
                "defaultAgentId": default_agent_id,
                "defaultWorkdir": default_workdir,
                "pairedUserIds": read_string_vec(raw, "pairedUserIds"),
            })
        }
        "discord" => {
            let bot_token = transform_secret(master_key, &read_str(raw, "botToken", ""), encrypt_for_storage);
            json!({
                "botToken": bot_token,
                "remoteEnabled": remote_enabled,
                "defaultAgentId": default_agent_id,
                "defaultWorkdir": default_workdir,
                "pairedChannelIds": read_string_vec(raw, "pairedChannelIds"),
            })
        }
        "weixin-ilink" => {
            let accounts = raw
                .get("accounts")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let aid = item.get("accountId").and_then(Value::as_str)?.trim();
                            if aid.is_empty() {
                                return None;
                            }
                            Some(json!({
                                "accountId": aid,
                                "ownerUserId": item.get("ownerUserId").and_then(Value::as_str).unwrap_or(""),
                                "baseUrl": item.get("baseUrl").and_then(Value::as_str).unwrap_or(WEIXIN_ILINK_BASE_URL),
                                "enabled": item.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                            }))
                        })
                        .collect::<Vec<Value>>()
                })
                .unwrap_or_default();
            json!({
                "remoteEnabled": remote_enabled,
                "defaultAgentId": default_agent_id,
                "defaultWorkdir": default_workdir,
                "accounts": accounts,
            })
        }
        _ => json!({
            "remoteEnabled": remote_enabled,
            "defaultAgentId": default_agent_id,
            "defaultWorkdir": default_workdir,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn telegram_serializes_turns_per_endpoint_without_blocking_other_chats() {
        use axum::{
            Json, Router,
            routing::{get, post},
        };
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(dir.path());
        let remote = &core.remote;
        assert!(!telegram_paired(&remote.storage, &remote.main_db_handle, 7));
        remote.save_telegram_allowlist(&[7, 8]).unwrap();

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let gate = Arc::new(tokio::sync::Notify::new());
        let wait = gate.clone();
        let app = Router::new()
            .route("/getMe", get(|| async { Json(json!({"ok":true,"result":{"id":1}})) }))
            .route("/getUpdates", get(|uri: axum::http::Uri| async move {
                if !uri.query().unwrap_or_default().starts_with("offset=0&") {
                    std::future::pending::<()>().await;
                }
                let update = |id, user, text| json!({"update_id":id,"message":{
                    "chat":{"type":"private","id":user},"from":{"id":user},"text":text
                }});
                Json(json!({"ok":true,"result":[update(1,7,"first"),update(2,7,"second"),update(3,8,"other")]}))
            }))
            .route("/v1/chat/completions", post(move |Json(body): Json<Value>| {
                let wait = wait.clone();
                async move {
                    let last = body["messages"].as_array().unwrap().last().unwrap()["content"].clone();
                    if last == "first" { wait.notified().await; }
                    let frame = json!({"choices":[{"delta":{"content":last},"finish_reason":"stop"}]});
                    format!("data: {frame}\n\ndata: [DONE]\n\n")
                }
            }))
            .route("/sendMessage", post(move |Json(body): Json<Value>| {
                let _ = tx.send((body["chat_id"].clone(),body["text"].clone()));
                async { Json(json!({"ok":true})) }
            }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        core.providers
            .upsert_provider(
                &json!({
                    "id":"tg", "name":"TG", "apiType":"openai-compatible", "apiKey":"mock",
                    "baseUrl":format!("{base}/v1"), "enable":true, "custom":true
                }),
                None,
            )
            .unwrap();
        with_main_db(&remote.storage, &remote.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO model_status VALUES('tg-test','tg','test',1,0)",
                [],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
        remote.start_telegram_poller(base);
        tokio::time::timeout(Duration::from_secs(12), async {
            assert_eq!(rx.recv().await, Some((json!(8), json!("other"))));
            gate.notify_one();
            assert_eq!(rx.recv().await, Some((json!(7), json!("first"))));
            assert_eq!(rx.recv().await, Some((json!(7), json!("second"))));
        })
        .await
        .unwrap();
        remote.shutdown();
        server.abort();
    }

    #[test]
    fn telegram_pairing_requires_a_private_sender_and_expires_after_five_failures() {
        let mut msg = json!({"chat":{"type":"private"},"from":{"id":42}});
        assert!(telegram_private_sender(&msg, 42));
        assert!(!telegram_private_sender(&msg, 43));
        msg["chat"]["type"] = json!("group");
        assert!(!telegram_private_sender(&msg, 42));
        let pair = PairCode {
            code: "AB3456".into(),
            expires_at: now_ms() + 60_000,
            failures: 0,
        };
        let mut codes = HashMap::from([("telegram".to_owned(), pair.clone())]);
        for _ in 0..5 {
            assert!(!consume_telegram_pair_code(&mut codes, "000000"));
        }
        assert!(!consume_telegram_pair_code(&mut codes, "AB3456"));
        codes.insert("telegram".into(), pair);
        assert!(consume_telegram_pair_code(&mut codes, "ab3456"));
        assert!(!consume_telegram_pair_code(&mut codes, "AB3456"));
    }

    #[test]
    fn telegram_html_preserves_link_urls_with_underscores_and_balanced_parens() {
        let md = "See [API_docs](https://en.wikipedia.org/wiki/Foo_(bar)_baz) and *italic*.";
        let html = render_telegram_html(md);
        assert!(
            html.contains(
                r#"<a href="https://en.wikipedia.org/wiki/Foo_(bar)_baz">API_docs</a>"#
            ),
            "link URL must remain intact without emphasis mangling: {html}"
        );
        assert!(html.contains("<i>italic</i>"));

        // Ampersands in URLs are escaped once, not twice
        let amp = render_telegram_html("[q](https://example.com/?a=1&b=2)");
        assert!(amp.contains(r#"<a href="https://example.com/?a=1&amp;b=2">q</a>"#));
    }

    #[test]
    fn telegram_html_handles_indented_long_tilde_and_streaming_fences() {
        // Long 4-backtick fence containing a 3-backtick fence inside
        let nested = "````md\n```js\nconsole.log(1)\n```\n````";
        let html = render_telegram_html(nested);
        assert_eq!(
            html,
            "<pre><code class=\"language-md\">```js\nconsole.log(1)\n```</code></pre>"
        );

        // Indented fence with tab-stop de-indentation & inner fence indented >= 4 cols
        let indented = "  ```ts\n  const a = 1\n      ```\n  const b = 2\n  ```";
        let html_ind = render_telegram_html(indented);
        assert!(html_ind.contains("const a = 1\n    ```\nconst b = 2"), "got: {html_ind}");

        // Tilde fence
        let tilde = "~~~rust\nfn main() {}\n~~~";
        assert_eq!(
            render_telegram_html(tilde),
            "<pre><code class=\"language-rust\">fn main() {}</code></pre>"
        );

        // Unclosed streaming fence still renders code block to end
        let streaming = "```py\nprint(1)";
        assert_eq!(
            render_telegram_html(streaming),
            "<pre><code class=\"language-py\">print(1)</code></pre>"
        );

        // Empty-only fenced block restores original text so Telegram never rejects empty msg
        let empty_only = "```\n\n```";
        assert_eq!(render_telegram_html(empty_only), empty_only);
    }

    #[test]
    fn feishu_strip_invalid_image_keys_preserves_code_and_valid_img_keys() {
        let img = "![alt](https://example.org/x.png)";
        // Valid Feishu img_ key is kept
        assert_eq!(
            strip_invalid_feishu_image_keys("![ok](img_v2_abc)"),
            "![ok](img_v2_abc)"
        );
        // External image outside code is stripped
        assert_eq!(
            strip_invalid_feishu_image_keys(&format!("before {img} after")),
            "before  after"
        );
        // Image inside fenced code block is preserved
        let fenced = format!("```md\n{img}\n```");
        assert_eq!(strip_invalid_feishu_image_keys(&fenced), fenced);
        // Image inside inline code span is preserved
        let inline = format!("Use `{img}` in markdown");
        assert_eq!(strip_invalid_feishu_image_keys(&inline), inline);
        // Text exceeding FEISHU_OUTBOUND_TEXT_LIMIT strips even inside code
        let huge = format!("```md\n{}\n{img}\n```", "a".repeat(FEISHU_OUTBOUND_TEXT_LIMIT));
        assert!(!strip_invalid_feishu_image_keys(&huge).contains("!["));
    }

    #[test]
    fn permission_reply_code_and_parser_bind_exact_10_hex_code() {
        let code = permission_reply_code(
            "msg-1",
            "tc-1",
            "exec",
            r#"{"command":"ls"}"#,
            &json!({ "permissionType": "command" }),
        );
        assert_eq!(code.len(), 10);
        assert!(code.chars().all(|c| matches!(c, '0'..='9' | 'A'..='F')));

        assert_eq!(parse_permission_reply(&format!("ALLOW {code}"), &code), Some(true));
        assert_eq!(parse_permission_reply(&format!("deny {}", code.to_lowercase()), &code), Some(false));
        assert_eq!(parse_permission_reply("ALLOW", &code), None);
        assert_eq!(parse_permission_reply("DENY", &code), None);
        assert_eq!(parse_permission_reply("ALLOW 0000000000", &code), None);
        assert_eq!(parse_permission_reply(&format!("ALLOW {code} extra"), &code), None);

        // Changing args changes the code
        let other_code = permission_reply_code(
            "msg-1",
            "tc-1",
            "exec",
            r#"{"command":"rm -rf /"}"#,
            &json!({ "permissionType": "command" }),
        );
        assert_ne!(code, other_code);
    }

    #[test]
    fn weixin_ilink_response_checker_rejects_nonzero_ret_or_errcode() {
        assert!(check_weixin_ilink_response(&json!({ "ret": 0, "errcode": 0 }), "fail").is_ok());
        assert!(check_weixin_ilink_response(&json!({ "status": "wait" }), "fail").is_ok());

        let err1 = check_weixin_ilink_response(
            &json!({ "errcode": -14, "errmsg": "session expired" }),
            "fallback",
        )
        .unwrap_err();
        assert!(err1.contains("session expired"));
        assert!(err1.contains("-14"));

        let err2 = check_weixin_ilink_response(&json!({ "ret": 500 }), "fallback").unwrap_err();
        assert!(err2.contains("fallback"));
        assert!(err2.contains("500"));
    }
}
