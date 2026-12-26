use crate::chat::ChatService;
use crate::files::extract_message_display_text;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{
    decrypt_secret, encrypt_secret, get_app_setting, now_ms, set_app_setting, with_main_db,
};
use crate::sessions::SessionService;
use deepchat_storage::StorageRuntime;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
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
                self.start_telegram_poller(bot_token);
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
                    st.last_error = None;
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
                        self.set_channel_runtime("feishu", |st| {
                            st.state = "running".into();
                            st.last_error = None;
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

    fn start_telegram_poller(&self, bot_token: String) {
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
            let api_base = format!("https://api.telegram.org/bot{bot_token}");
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
                        st.last_error = Some(format!("Telegram getMe failed: {e}"));
                    }
                    return;
                }
            }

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
                            let from_id = msg.pointer("/from/id").and_then(Value::as_i64).unwrap_or(chat_id);
                            let thread_id = msg.get("message_thread_id").and_then(Value::as_i64);
                            let trimmed = text.trim();
                            if trimmed.is_empty() {
                                continue;
                            }

                            // Handle `/pair <CODE>`
                            if let Some(code_arg) = trimmed.strip_prefix("/pair") {
                                let provided = code_arg.trim();
                                let matched = pair_codes
                                    .lock()
                                    .ok()
                                    .map(|mut g| {
                                        let ok = g.get("telegram").is_some_and(|p| {
                                            p.expires_at > now_ms()
                                                && p.code.eq_ignore_ascii_case(provided)
                                        });
                                        if ok {
                                            g.remove("telegram");
                                        }
                                        ok
                                    })
                                    .unwrap_or(false);
                                if matched {
                                    let _ = with_main_db(&storage, &main_db_handle, |conn| {
                                        let mut list: Vec<i64> =
                                            get_app_setting(conn, "remote.telegram.allowlist")
                                                .and_then(|v| serde_json::from_value(v).ok())
                                                .unwrap_or_default();
                                        if !list.contains(&from_id) {
                                            list.push(from_id);
                                        }
                                        set_app_setting(conn, "remote.telegram.allowlist", &json!(list), false)
                                    });
                                    let _ = telegram_send_message(&client, &api_base, chat_id, thread_id, "Paired with DeepChat.").await;
                                } else {
                                    let _ = telegram_send_message(&client, &api_base, chat_id, thread_id, "Invalid or expired pair code.").await;
                                }
                                continue;
                            }

                            // Enforce allowlist if configured
                            let allowlist: Vec<i64> = with_main_db(&storage, &main_db_handle, |conn| {
                                Ok(get_app_setting(conn, "remote.telegram.allowlist")
                                    .and_then(|v| serde_json::from_value(v).ok())
                                    .unwrap_or_default())
                            })
                            .unwrap_or_default();
                            if !allowlist.is_empty() && !allowlist.contains(&from_id) {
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
                            if let Some(ref chat) = chat_opt {
                                if let Ok(sent) = chat.send_message(&sid, &json!({ "text": trimmed }), Vec::new()) {
                                    let assistant_id = sent
                                        .get("messageId")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_string();
                                    if !assistant_id.is_empty() {
                                        let reply_deadline = std::time::Instant::now() + Duration::from_secs(120);
                                        while std::time::Instant::now() < reply_deadline && !cancel.is_cancelled() {
                                            tokio::time::sleep(Duration::from_millis(400)).await;
                                            if let Ok(msgs) = sessions.list_messages(&sid, 200) {
                                                if let Some(m) = msgs.iter().find(|m| m["id"].as_str() == Some(assistant_id.as_str())) {
                                                    let st = m["status"].as_str().unwrap_or("pending");
                                                    if st == "sent" || st == "error" {
                                                        let reply = extract_message_display_text(m);
                                                        if !reply.trim().is_empty() {
                                                            let safe: String = reply.chars().take(4000).collect();
                                                            let _ = telegram_send_message(&client, &api_base, chat_id, thread_id, &safe).await;
                                                        }
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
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
                                st.last_error = Some(format!("Telegram poll error: {e}"));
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
                        "supportsCronDelivery": true,
                    },
                    {
                        "id": "feishu",
                        "titleKey": "settings.remote.feishu.title",
                        "descriptionKey": "settings.remote.feishu.description",
                        "supportsCronDelivery": true,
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
                        "supportsCronDelivery": true,
                    },
                    {
                        "id": "weixin-ilink",
                        "titleKey": "settings.remote.weixinIlink.title",
                        "descriptionKey": "settings.remote.weixinIlink.description",
                        "supportsCronDelivery": true,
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

async fn telegram_send_message(
    client: &reqwest::Client,
    api_base: &str,
    chat_id: i64,
    thread_id: Option<i64>,
    text: &str,
) -> Result<(), String> {
    let mut body = json!({
        "chat_id": chat_id,
        "text": text,
    });
    if let Some(tid) = thread_id.filter(|&t| t > 0) {
        body["message_thread_id"] = json!(tid);
    }
    client
        .post(format!("{api_base}/sendMessage"))
        .json(&body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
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
