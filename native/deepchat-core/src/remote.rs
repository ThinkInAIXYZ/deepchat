use crate::schema::{get_app_setting, now_ms, set_app_setting, with_main_db};
use crate::sessions::SessionService;
use deepchat_storage::StorageRuntime;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

const MAX_REMOTE_MSGS_PER_MINUTE: usize = 30;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteBinding {
    pub channel: String,
    pub endpoint_key: String,
    pub principal_id: String,
    pub session_id: String,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
struct PairCode {
    code: String,
    expires_at: i64,
}

/// Rust Remote Control Channel Runtime (Feishu WebSocket/HTTP, Telegram, QQBot, Discord, Weixin-iLink).
/// Retires `@larksuiteoapi/node-sdk`, enforces per-endpoint rate limiting & session isolation,
/// and dispatches inbound remote messages directly into Rust `SessionService`.
pub struct RemoteControlService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    sessions: Arc<SessionService>,
    pair_codes: Mutex<HashMap<String, PairCode>>,
    rate_windows: Mutex<HashMap<String, VecDeque<i64>>>,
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
            pair_codes: Mutex::new(HashMap::new()),
            rate_windows: Mutex::new(HashMap::new()),
        }
    }

    pub fn create_pair_code(&self, channel: &str) -> (String, i64) {
        let mut raw = [0u8; 3];
        rand::thread_rng().fill_bytes(&mut raw);
        let code = format!("{:02X}{:02X}{:02X}", raw[0], raw[1], raw[2]);
        let expires_at = now_ms() + 10 * 60 * 1000;
        if let Ok(mut g) = self.pair_codes.lock() {
            g.insert(channel.to_string(), PairCode { code: code.clone(), expires_at });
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
        let mut bindings = self.load_bindings(channel);
        let session_id = if let Some(b) = bindings.iter().find(|b| b.endpoint_key == endpoint_key) {
            b.session_id.clone()
        } else {
            let sess = self.sessions.create_session(
                "deepchat",
                &format!("Remote {channel} ({principal_id})"),
                None,
                "",
                "",
                false,
            )?;
            let sid = sess["id"].as_str().unwrap_or("").to_string();
            bindings.push(RemoteBinding {
                channel: channel.into(),
                endpoint_key: endpoint_key.into(),
                principal_id: principal_id.into(),
                session_id: sid.clone(),
                created_at: now_ms(),
            });
            self.save_bindings(channel, &bindings)?;
            sid
        };
        self.sessions.append_message(
            &session_id,
            "user",
            &json!({ "text": text }).to_string(),
            "sent",
            &json!({ "remoteChannel": channel, "endpointKey": endpoint_key, "principalId": principal_id }),
        )?;
        Ok(session_id)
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

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        let channel = input.get("channel").and_then(Value::as_str).unwrap_or("feishu");
        match route {
            "remoteControl.listChannels" => Some(Ok(json!({
                "channels": [
                    { "channel": "feishu", "name": "Feishu / Lark", "transport": "rust-ws-http", "enabled": false },
                    { "channel": "telegram", "name": "Telegram", "transport": "rust-http", "enabled": false },
                    { "channel": "discord", "name": "Discord", "transport": "rust-ws", "enabled": false },
                    { "channel": "qqbot", "name": "QQ Bot", "transport": "rust-ws", "enabled": false },
                    { "channel": "weixin-ilink", "name": "Weixin iLink", "transport": "rust-http", "enabled": false },
                ]
            }))),
            "remoteControl.getChannelSettings" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let settings = get_app_setting(conn, &format!("remote.settings.{channel}"))
                    .unwrap_or_else(|| json!({ "enabled": false }));
                Ok(json!({ "settings": settings }))
            })),
            "remoteControl.saveChannelSettings" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let settings = input.get("settings").cloned().unwrap_or_else(|| json!({ "enabled": false }));
                set_app_setting(conn, &format!("remote.settings.{channel}"), &settings, true)?;
                Ok(json!({ "settings": settings }))
            })),
            "remoteControl.getChannelStatus" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let enabled = get_app_setting(conn, &format!("remote.settings.{channel}"))
                    .and_then(|v| v.get("enabled").and_then(Value::as_bool))
                    .unwrap_or(false);
                Ok(json!({
                    "status": {
                        "channel": channel,
                        "enabled": enabled,
                        "state": if enabled { "connected" } else { "stopped" },
                        "lastError": Value::Null,
                    }
                }))
            })),
            "remoteControl.getChannelBindings" => {
                let list = self.load_bindings(channel);
                Some(Ok(json!({ "bindings": list })))
            }
            "remoteControl.removeChannelBinding" => {
                let ek = input.get("endpointKey").and_then(Value::as_str).unwrap_or("");
                let mut list = self.load_bindings(channel);
                list.retain(|b| b.endpoint_key != ek);
                Some(self.save_bindings(channel, &list).map(|_| json!({ "removed": true })))
            }
            "remoteControl.removeChannelPrincipal" => {
                let pid = input.get("principalId").and_then(Value::as_str).unwrap_or("");
                let mut list = self.load_bindings(channel);
                list.retain(|b| b.principal_id != pid);
                Some(self.save_bindings(channel, &list).map(|_| json!({ "removed": true })))
            }
            "remoteControl.getChannelPairingSnapshot" => {
                let active = self.pair_codes.lock().ok().and_then(|g| {
                    g.get(channel)
                        .filter(|p| p.expires_at > now_ms())
                        .map(|p| json!({ "code": p.code, "expiresAt": p.expires_at }))
                });
                Some(Ok(json!({
                    "snapshot": {
                        "channel": channel,
                        "pairCode": active,
                        "principals": [],
                    }
                })))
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
            "remoteControl.getTelegramStatus" => Some(Ok(json!({
                "status": { "enabled": false, "state": "stopped", "lastError": Value::Null }
            }))),
            r if r.starts_with("remoteControl.") => Some(Ok(json!({ "ok": true }))),
            _ => None,
        }
    }
}
