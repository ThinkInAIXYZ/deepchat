use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use std::sync::Weak;
use std::sync::atomic::{AtomicU8, Ordering};
#[cfg(test)]
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout};
use tokio_tungstenite::tungstenite::Message;

mod feishu;
mod gateway;
mod questions;

const ILINK: &str = "weixin-ilink";
const CHANNELS: [&str; 5] = ["telegram", "feishu", "discord", "qqbot", ILINK];

pub(super) struct Transport {
    pub(super) channel: &'static str,
    key: String,
    base: String,
    config: Value,
    client: reqwest::Client,
    pub(super) cancel: CancellationToken,
    access: tokio::sync::Mutex<Option<(Instant, String)>>,
    queues: Mutex<HashMap<String, VecDeque<QueuedTurn>>>,
    outbound: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
}

struct QueuedTurn {
    msg: Inbound,
    stopped: bool,
    assistant: Option<String>,
    prompt: Option<(questions::Prompt, tokio_util::sync::DropGuard)>,
}

#[derive(Default, Clone)]
struct Inbound {
    id: String,
    chat: String,
    principal: String,
    actor: String,
    group: bool,
    thread: Option<String>,
    timestamp: i64,
    text: String,
    context: String,
    resume: Option<String>,
    // Clones used for status, prompts and the final answer share the passive reply limit.
    qq_replies: Arc<AtomicU8>,
}

impl Inbound {
    fn qq_limit(&self) -> u8 {
        if self.group { 5 } else { 4 }
    }

    fn qq_full(&self) -> bool {
        self.qq_replies.load(Ordering::Relaxed) >= self.qq_limit()
    }

    fn use_reply_window(&mut self, next: &Self) {
        self.id.clone_from(&next.id);
        self.timestamp = next.timestamp;
        self.qq_replies.clone_from(&next.qq_replies);
    }

    fn same_sender(&self, other: &Self) -> bool {
        !self.actor.is_empty() && self.actor == other.actor && self.principal == other.principal
    }
}

fn telegram_callback(update: &Value, uid: i64) -> Option<(Inbound, &str)> {
    let query = &update["callback_query"];
    let msg = &query["message"];
    let user = msg["chat"]["id"].as_i64()?;
    let text = query["data"].as_str()?.strip_prefix("dc:")?;
    // The bot sent the message. Only the person who tapped the button can answer.
    if user <= 0
        || msg["chat"]["type"] != "private"
        || query["from"]["id"].as_i64() != Some(user)
        || !is_permission_reply(text)
    {
        return None;
    }
    Some((
        Inbound {
            id: uid.to_string(),
            chat: user.to_string(),
            principal: user.to_string(),
            actor: user.to_string(),
            text: text.into(),
            thread: msg["message_thread_id"].as_i64().map(|id| id.to_string()),
            ..Default::default()
        },
        query["id"].as_str()?,
    ))
}

fn is_permission_reply(text: &str) -> bool {
    text.split_whitespace()
        .nth(1)
        .is_some_and(|code| parse_permission_reply(text, code).is_some())
}

fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("").trim()
}
fn identifier(v: &Value) -> String {
    if v.is_number() {
        v.to_string()
    } else {
        v.as_str().unwrap_or_default().trim().into()
    }
}
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-@.".contains(&c))
        && id != "."
        && id != ".."
}

pub(super) fn valid_ilink_origin(base: &str) -> bool {
    url::Url::parse(base).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str()
                .is_some_and(|host| host.ends_with(".weixin.qq.com"))
            && u.path() == "/"
            && u.query().is_none()
            && u.fragment().is_none()
            && u.username().is_empty()
            && u.password().is_none()
            && u.port().is_none()
    })
}

pub(super) async fn response_json(response: reqwest::Response) -> Result<Value, String> {
    if !response.status().is_success() {
        return Err(format!("Remote HTTP {}", response.status().as_u16()));
    }
    response
        .json::<Value>()
        .await
        .map_err(|_| "Invalid remote response".into())
}
fn request_error(e: reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "Remote request timed out"
    } else {
        "Remote request failed"
    }
}

async fn request(req: reqwest::RequestBuilder) -> Result<Value, String> {
    let res = req.send().await.map_err(request_error)?;
    let value = response_json(res).await?;
    if !value.is_object()
        || ["code", "errcode", "ret"]
            .iter()
            .any(|k| value.get(*k).is_some_and(|n| n != 0 && n != "0"))
    {
        return Err("Remote API rejected request".into());
    }
    Ok(value)
}

impl RemoteControlService {
    pub fn start_enabled(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let _guard = self.changes.lock().unwrap();
        for channel in CHANNELS {
            if self.load_channel_settings(channel)["remoteEnabled"] == true
                && !self
                    .transports
                    .lock()
                    .unwrap()
                    .values()
                    .any(|t| t.channel == channel)
            {
                self.reconcile(channel);
            }
        }
    }

    pub(super) fn reconcile(self: &Arc<Self>, channel: &str) {
        let Some(channel) = CHANNELS.into_iter().find(|c| *c == channel) else {
            return;
        };
        self.transports.lock().unwrap().retain(|_, t| {
            if t.channel != channel {
                return true;
            }
            t.cancel.cancel();
            self.set_channel_runtime(&t.key, |s| *s = Default::default());
            false
        });
        let cfg = self.load_channel_settings(channel);
        let enabled = cfg["remoteEnabled"] == true;
        self.set_channel_runtime(channel, |s| {
            *s = Default::default();
            if !enabled {
                s.state = "disabled".into()
            }
        });
        if !enabled {
            return;
        }
        let base = match channel {
            "telegram" if !field(&cfg, "botToken").is_empty() => {
                format!("https://api.telegram.org/bot{}", field(&cfg, "botToken"))
            }
            "discord" if !field(&cfg, "botToken").is_empty() => {
                "https://discord.com/api/v10".into()
            }
            "qqbot"
                if !field(&cfg, "clientSecret").is_empty() && !field(&cfg, "appId").is_empty() =>
            {
                "https://api.sgroup.qq.com".into()
            }
            "feishu"
                if !field(&cfg, "appSecret").is_empty() && !field(&cfg, "appId").is_empty() =>
            {
                if cfg["brand"] == "lark" {
                    LARK_OPEN_BASE_URL
                } else {
                    FEISHU_OPEN_BASE_URL
                }
                .into()
            }
            ILINK => {
                for acc in cfg["accounts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|a| a["enabled"] == true)
                {
                    let id = field(acc, "accountId");
                    if let Err(error) = self.restart_ilink(id) {
                        self.set_channel_runtime(&format!("{ILINK}:{id}"), |s| {
                            s.state = "error".into();
                            s.last_error = Some(error.clone())
                        });
                        self.set_channel_runtime(ILINK, |s| {
                            s.state = "error".into();
                            s.last_error = Some(error)
                        });
                    }
                }
                return;
            }
            _ => return,
        };
        match self.http_client(40) {
            Ok(client) => self.launch(Transport::new(channel, base, cfg, client)),
            Err(error) => self.set_channel_runtime(channel, |s| {
                s.state = "error".into();
                s.last_error = Some(error);
            }),
        }
    }

    fn setting(&self, key: &str) -> Value {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, key).unwrap_or_default())
        })
        .unwrap_or_default()
    }

    fn save_setting(&self, key: &str, value: Value) -> Result<(), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            set_app_setting(conn, key, &value, true)
        })
    }

    pub(super) fn store_ilink_login(&self, account: &Value, token: &str) -> Result<(), String> {
        let aid = field(account, "accountId");
        if !valid_id(aid) || !valid_id(field(account, "ownerUserId")) {
            return Err("Invalid iLink account".into());
        }
        self.clear_ilink_login(aid)?;
        self.save_setting(&format!("remote.ilink.{aid}"),json!({"owner":account["ownerUserId"],"base":account["baseUrl"],"token":encrypt_secret(self.master_key(),token)}))
    }

    pub(super) fn clear_ilink_login(&self, aid: &str) -> Result<(), String> {
        for k in ["ilink", "cursor", "context"] {
            self.save_setting(&format!("remote.{k}.{aid}"), Value::Null)?
        }
        Ok(())
    }

    pub(super) fn restart_ilink(self: &Arc<Self>, aid: &str) -> Result<(), String> {
        let settings = self.load_channel_settings(ILINK);
        let Some(account) = settings["accounts"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|a| {
                settings["remoteEnabled"] == true && a["enabled"] == true && a["accountId"] == aid
            })
        else {
            return Err("iLink account is disabled".into());
        };
        let login = self.setting(&format!("remote.ilink.{aid}"));
        let base = field(&login, "base");
        let token = decrypt_secret(self.master_key(), field(&login, "token"));
        if !valid_ilink_origin(base)
            || login["owner"] != account["ownerUserId"]
            || token.is_empty()
            || account["baseUrl"] != base
        {
            return Err("Sign in to iLink again".into());
        }
        let mut cfg = account.clone();
        cfg["botToken"] = json!(token);
        self.launch(Transport::new(
            ILINK,
            base.trim_end_matches('/').into(),
            cfg,
            self.http_client(45)?,
        ));
        Ok(())
    }

    pub(super) fn launch(self: &Arc<Self>, transport: Transport) {
        let t = Arc::new(transport);
        if let Some(prev) = self
            .transports
            .lock()
            .unwrap()
            .insert(t.key.clone(), t.clone())
        {
            prev.cancel.cancel()
        }
        t.status(self, "starting", None);
        let svc = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = t.cancel.cancelled() => {},
                _ = t.listen(&svc) => {}
            }
        });
    }

    pub(crate) async fn deliver_cron(
        &self,
        channel: &str,
        endpoint: &str,
        text: &str,
    ) -> Result<Option<String>, String> {
        if !matches!(channel, "telegram" | "discord" | "feishu" | ILINK) {
            return Err("Unsupported scheduled delivery channel".into());
        }
        let b = self
            .load_bindings(channel)
            .into_iter()
            .find(|b| b.channel == channel && b.endpoint_key == endpoint)
            .ok_or("Remote binding unavailable")?;
        let key = if channel == ILINK {
            endpoint
                .rsplit_once(':')
                .ok_or("Invalid account endpoint")?
                .0
        } else {
            channel
        };
        let t = self
            .transports
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .ok_or("Channel disabled or not configured")?;
        let deadline = Instant::now() + Duration::from_secs(35);
        while self.get_channel_runtime(key).state == "starting"
            && !t.cancel.is_cancelled()
            && Instant::now() < deadline
        {
            sleep(Duration::from_millis(250)).await;
        }
        if self.get_channel_runtime(key).state != "running" {
            return Err("Channel is not connected".into());
        }
        let msg = Inbound {
            id: if channel == "feishu" && b.thread_id.is_some() {
                b.reply_to.clone()
            } else {
                String::new()
            },
            chat: b.chat_id.clone(),
            group: b.kind == "group",
            thread: b.thread_id.clone(),
            principal: b.principal_id.clone(),
            ..Default::default()
        };
        if t.channel != channel || t.endpoint(&msg) != endpoint || !valid_id(&msg.chat) {
            return Err("Invalid delivery endpoint".into());
        }
        tokio::select! {
            biased;
            _ = t.cancel.cancelled() => Err("Channel stopped".into()),
            result = t.send(self, &msg, Some(&b.session_id), text) => result,
        }
    }
}

impl Transport {
    pub(super) fn new(
        channel: &'static str,
        base: String,
        config: Value,
        client: reqwest::Client,
    ) -> Self {
        let key = if channel == ILINK {
            format!("{ILINK}:{}", field(&config, "accountId"))
        } else {
            channel.into()
        };
        Self {
            channel,
            key,
            base,
            client,
            config,
            cancel: CancellationToken::new(),
            access: Default::default(),
            queues: Default::default(),
            outbound: Default::default(),
        }
    }

    fn status(&self, svc: &RemoteControlService, state: &str, error: Option<String>) {
        svc.set_channel_runtime(&self.key, |s| {
            if self.cancel.is_cancelled() {
                return;
            }
            if s.state != state || error.is_some() {
                s.last_error = error;
            }
            s.state = state.into();
        });
    }

    fn error(&self, svc: &RemoteControlService, error: String) {
        svc.set_channel_runtime(&self.key, |s| {
            if !self.cancel.is_cancelled() {
                s.last_error = Some(error)
            }
        });
    }

    fn endpoint(&self, m: &Inbound) -> String {
        match self.channel {
            "telegram" => format!("telegram:{}:{}", m.chat, m.thread.as_deref().unwrap_or("0")),
            "feishu" => format!(
                "feishu:{}:{}",
                m.chat,
                m.thread.as_deref().unwrap_or("root")
            ),
            "discord" => format!(
                "discord:{}:{}",
                if m.group { "channel" } else { "dm" },
                m.chat
            ),
            "qqbot" => format!("qqbot:{}:{}", if m.group { "group" } else { "c2c" }, m.chat),
            _ => format!("{}:{}", self.key, m.chat),
        }
    }

    fn list_key(&self, group: bool) -> &'static str {
        match self.channel {
            "discord" => "pairedChannelIds",
            "qqbot" if group => "pairedGroupIds",
            "qqbot" => "pairedUserIds",
            _ => "pairedUserOpenIds",
        }
    }

    fn authorized(&self, svc: &RemoteControlService, m: &Inbound) -> bool {
        if self.cancel.is_cancelled() {
            return false;
        }
        match self.channel {
            "telegram" => {
                m.chat == m.principal
                    && m.chat
                        .parse()
                        .is_ok_and(|id| telegram_paired(&svc.storage, &svc.main_db_handle, id))
            }
            ILINK => m.chat == m.principal && self.config["ownerUserId"] == m.chat,
            "discord" | "qqbot" if m.principal != m.chat => false,
            _ => svc.load_channel_settings(self.channel)[self.list_key(m.group)]
                .as_array()
                .is_some_and(|list| list.iter().any(|id| id == &m.principal)),
        }
    }

    fn bound(&self, svc: &RemoteControlService, m: &Inbound, sid: &str) -> bool {
        self.authorized(svc, m)
            && svc
                .load_bindings(self.channel)
                .iter()
                .any(|b| b.endpoint_key == self.endpoint(m) && b.session_id == sid)
    }

    fn pair(&self, svc: &RemoteControlService, m: &Inbound, code: &str) -> Result<(), String> {
        if self.channel == ILINK || self.channel == "feishu" && m.group {
            return Err("Pair in a private chat.".into());
        }
        if !consume_pair_code(self.channel, &mut svc.pair_codes.lock().unwrap(), code) {
            return Err("Invalid or expired pair code.".into());
        }
        if self.channel == "telegram" {
            let id = m.chat.parse().map_err(|_| "Invalid Telegram user")?;
            let mut ids = svc.load_telegram_allowlist();
            if !ids.contains(&id) {
                ids.push(id)
            }
            svc.save_telegram_allowlist(&ids)?;
        } else {
            let mut cfg = svc.load_channel_settings(self.channel);
            let list = cfg[self.list_key(m.group)]
                .as_array_mut()
                .ok_or("Missing pairing list")?;
            if !list.iter().any(|id| id == &m.principal) {
                list.push(json!(m.principal))
            }
            svc.persist_channel_settings(self.channel, &cfg)?;
        }
        Ok(())
    }

    fn restore(self: &Arc<Self>, svc: &Arc<RemoteControlService>) {
        let _guard = svc.changes.lock().unwrap();
        for b in svc.load_bindings(self.channel) {
            let Some(p) = b.pending else { continue };
            let m = Inbound {
                id: p.inbound,
                principal: p.principal,
                actor: p.actor,
                chat: b.chat_id,
                group: b.kind == "group",
                thread: b.thread_id,
                timestamp: p.timestamp,
                resume: Some(p.assistant),
                ..Default::default()
            };
            if self.endpoint(&m) == b.endpoint_key && self.authorized(svc, &m) {
                self.queue(svc, b.session_id, m);
            }
        }
    }

    async fn listen(self: &Arc<Self>, svc: &Arc<RemoteControlService>) {
        self.restore(svc);
        let mut resume = gateway::Resume::default();
        let mut backoff = 1;
        loop {
            let result = match self.channel {
                "telegram" => self.telegram(svc).await,
                ILINK => self.ilink(svc).await,
                "feishu" => self.feishu(svc).await,
                _ => self.gateway(svc, &mut resume).await,
            };
            if svc.get_channel_runtime(&self.key).state == "running" {
                backoff = 1
            }
            self.status(
                svc,
                "backoff",
                Some(
                    result
                        .err()
                        .unwrap_or_else(|| "Gateway disconnected".into()),
                ),
            );
            *self.access.lock().await = None;
            sleep(Duration::from_secs(backoff)).await;
            backoff = (backoff * 2).min(60);
        }
    }

    async fn telegram(self: &Arc<Self>, svc: &Arc<RemoteControlService>) -> Result<(), String> {
        let bot = request(self.client.get(format!("{}/getMe", self.base))).await?;
        if bot["ok"] != true {
            return Err("Telegram authorization failed".into());
        }
        svc.set_channel_runtime(&self.key, |s| s.bot_user = Some(bot["result"].clone()));
        self.status(svc, "running", None);
        loop {
            let offset = svc.get_channel_runtime(&self.key).poll_offset;
            let v = request(self.client.get(format!(
                "{}/getUpdates?offset={offset}&timeout=25&limit=20",
                self.base
            )))
            .await?;
            for update in v["result"].as_array().ok_or("Telegram poll rejected")? {
                let Some(uid) = update["update_id"].as_i64() else {
                    continue;
                };
                if let Some((m, callback)) = telegram_callback(update, uid)
                    && self.authorized(svc, &m)
                {
                    self.accept(svc, m)?;
                    let request = self
                        .client
                        .post(format!("{}/answerCallbackQuery", self.base))
                        .json(&json!({"callback_query_id": callback}));
                    let cancel = self.cancel.clone();
                    tokio::spawn(async move {
                        tokio::select! {
                            _ = cancel.cancelled() => {}
                            _ = request.send() => {}
                        }
                    });
                }
                let m = &update["message"];
                if let Some(user) = m["chat"]["id"]
                    .as_i64()
                    .filter(|id| telegram_private_sender(m, *id))
                {
                    self.accept(
                        svc,
                        Inbound {
                            id: uid.to_string(),
                            chat: user.to_string(),
                            principal: user.to_string(),
                            text: field(m, "text").into(),
                            thread: m["message_thread_id"].as_i64().map(|id| id.to_string()),
                            ..Default::default()
                        },
                    )?;
                }
                svc.set_channel_runtime(&self.key, |s| {
                    if !self.cancel.is_cancelled() {
                        s.poll_offset = uid.saturating_add(1)
                    }
                });
            }
        }
    }

    fn ilink_request(&self, path: &str, mut body: Value) -> reqwest::RequestBuilder {
        body["base_info"] = json!({"channel_version":"1.0.0"});
        self.client
            .post(format!("{}/ilink/bot/{path}", self.base))
            .bearer_auth(field(&self.config, "botToken"))
            .header("AuthorizationType", "ilink_bot_token")
            .header(
                "X-WECHAT-UIN",
                STANDARD.encode(rand::random::<u32>().to_string()),
            )
            .json(&body)
    }

    async fn ilink(self: &Arc<Self>, svc: &Arc<RemoteControlService>) -> Result<(), String> {
        let key = format!("remote.cursor.{}", field(&self.config, "accountId"));
        let mut cursor = decrypt_secret(svc.master_key(), svc.setting(&key).as_str().unwrap_or(""));
        loop {
            let v = request(self.ilink_request("getupdates", json!({"get_updates_buf":cursor})))
                .await?;
            if v["ret"] != 0 && !v["msgs"].is_array() {
                return Err("Invalid iLink poll response".into());
            }
            self.status(svc, "running", None);
            for raw in v["msgs"].as_array().into_iter().flatten() {
                if raw["message_type"] != 1 || raw["from_user_id"] != self.config["ownerUserId"] {
                    continue;
                }
                let user = field(raw, "from_user_id");
                let text = raw["item_list"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|item| {
                        item["text_item"]["text"]
                            .as_str()
                            .or_else(|| item["voice_item"]["text"].as_str())
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let id = ["message_id", "seq", "create_time_ms"]
                    .iter()
                    .map(|k| identifier(&raw[k]))
                    .find(|x| !x.is_empty())
                    .unwrap_or_default();
                self.accept(
                    svc,
                    Inbound {
                        id,
                        chat: user.into(),
                        principal: user.into(),
                        text,
                        context: field(raw, "context_token").into(),
                        ..Default::default()
                    },
                )?;
            }
            let next = field(&v, "get_updates_buf");
            if !next.is_empty() && next != cursor {
                let _guard = svc.changes.lock().unwrap();
                if self.cancel.is_cancelled() {
                    return Ok(());
                }
                cursor = next.into();
                svc.save_setting(&key, json!(encrypt_secret(svc.master_key(), next)))?;
            }
            sleep(Duration::from_millis(100)).await;
        }
    }
}

impl Transport {
    // Admission is synchronous. Gateway acknowledgements never wait for model generation.
    fn accept(
        self: &Arc<Self>,
        svc: &Arc<RemoteControlService>,
        mut m: Inbound,
    ) -> Result<(), String> {
        let _guard = svc.changes.lock().unwrap();
        if self.cancel.is_cancelled()
            || !valid_id(&m.chat)
            || !valid_id(&m.principal)
            || m.id.is_empty()
            || m.text.trim().is_empty()
        {
            return Ok(());
        }
        m.text = m.text.trim().into();
        if m.actor.is_empty() && (!m.group || self.channel == "feishu") {
            m.actor.clone_from(&m.principal);
        }
        let endpoint = self.endpoint(&m);
        let pair = (self.channel != ILINK)
            .then(|| m.text.strip_prefix("/pair "))
            .flatten();
        if pair.is_none() && !self.authorized(svc, &m) {
            return Ok(());
        }
        let key = format!("remote.seen.{}", self.key);
        let mut seen: VecDeque<String> =
            serde_json::from_value(svc.setting(&key)).unwrap_or_default();
        let event = format!("{endpoint}:{}", m.id);
        if seen.contains(&event) || !svc.check_rate_limit(&endpoint) {
            return Ok(());
        }
        seen.push_back(event);
        if seen.len() > 512 {
            seen.pop_front();
        }
        svc.save_setting(&key, json!(seen))?;
        if let Some(code) = pair {
            let reply = match self.pair(svc, &m, code.trim()) {
                Ok(()) => "Paired with DeepChat.",
                Err(_) => "Invalid or expired pair code or unsupported chat.",
            };
            let t = self.clone();
            let service = svc.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = t.cancel.cancelled() => {},
                    result = t.send(&service, &m, None, reply) => {
                        if let Err(error) = result { t.error(&service, error); }
                    }
                }
            });
            return Ok(());
        }
        if self.channel == ILINK && !m.context.is_empty() {
            svc.save_setting(
                &format!("remote.context.{}", field(&self.config, "accountId")),
                json!(encrypt_secret(svc.master_key(), &m.context)),
            )?;
        }
        let mut dropped = false;
        // A queued ACP message may be waiting behind a private turn started in the app.
        // Switching endpoints drops that input without interrupting the app's work.
        if m.text == "/new"
            && let Some(binding) = svc
                .load_bindings(self.channel)
                .into_iter()
                .find(|b| b.endpoint_key == endpoint)
        {
            let sid = binding.session_id;
            let waiting = self.queues.lock().unwrap().get(&sid).is_some_and(|queue| {
                queue.len() > 1 || queue.front().is_some_and(|head| head.assistant.is_none())
            });
            dropped = !m.group
                && waiting
                && svc
                    .chat
                    .get()
                    .and_then(|chat| chat.active_acp_message(&sid))
                    .is_some()
                && self
                    .queues
                    .lock()
                    .unwrap()
                    .get(&sid)
                    .and_then(VecDeque::front)
                    .is_some_and(|head| head.assistant.is_none() && head.msg.same_sender(&m));
            if !dropped && (waiting || svc.sessions.has_active_run(&sid)) {
                self.reply(
                    svc,
                    m,
                    sid,
                    "Finish the current turn or use /stop before starting a new session. Use /pending to review a question.".into(),
                    self.cancel.clone(),
                );
                return Ok(());
            }
        }
        let sid = svc.bind(
            self.channel,
            &endpoint,
            &m.principal,
            &m.chat,
            m.thread.clone(),
            m.group,
            m.text == "/new",
        )?;
        if self.channel == "feishu" && m.thread.is_some() {
            let mut bindings = svc.load_bindings(self.channel);
            if let Some(binding) = bindings.iter_mut().find(|b| b.endpoint_key == endpoint) {
                binding.reply_to = m.id.clone();
                svc.save_bindings(self.channel, &bindings)?;
            }
        }
        if self.channel == "qqbot"
            && let Some(head) = self
                .queues
                .lock()
                .unwrap()
                .get_mut(&sid)
                .and_then(VecDeque::front_mut)
            && m.same_sender(&head.msg)
            && head.msg.qq_full()
        {
            head.msg.use_reply_window(&m);
        }
        // A private bound chat can explicitly follow an ACP turn started in the app.
        // Do not forward its output or move queued input into it without /pending.
        if m.text == "/pending"
            && !m.group
            && let Some(id) = svc
                .chat
                .get()
                .and_then(|chat| chat.active_acp_message(&sid))
        {
            let mut queues = self.queues.lock().unwrap();
            match queues.get_mut(&sid).and_then(VecDeque::front_mut) {
                None => {
                    m.resume = Some(id);
                    drop(queues);
                    self.queue(svc, sid, m);
                    return Ok(());
                }
                Some(head)
                    if head.assistant.is_none() && m.same_sender(&head.msg) && !head.stopped =>
                {
                    head.assistant = Some(id);
                    return Ok(());
                }
                _ => {}
            }
        }
        let reply = match m.text.as_str() {
            "/start" | "/help" => {
                Some("DeepChat · /new /stop /pending /status /model /agent /help".into())
            }
            "/new" if dropped => Some(format!("New session: {sid}\nQueued message cancelled.")),
            "/new" => Some(format!("New session: {sid}")),
            "/status" | "/model" | "/agent" => {
                let session = svc
                    .sessions
                    .get_session(&sid)?
                    .ok_or("Session unavailable")?;
                Some(format!(
                    "{} · {} · {} · {}",
                    sid,
                    field(&session, "agentId"),
                    field(&session, "modelId"),
                    svc.sessions.get_session_status(&sid)
                ))
            }
            _ => None,
        }
        .map(|text| (text, self.cancel.clone()))
        .or_else(|| self.control(svc, &sid, &m));
        if let Some((reply, until)) = reply {
            if !reply.is_empty() {
                self.reply(svc, m, sid, reply, until);
            }
        } else {
            self.queue(svc, sid, m);
        }
        Ok(())
    }

    fn reply(
        self: &Arc<Self>,
        svc: &Arc<RemoteControlService>,
        m: Inbound,
        sid: String,
        reply: String,
        until: CancellationToken,
    ) {
        let t = self.clone();
        let service = svc.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                _ = until.cancelled() => {},
                result = t.send(&service, &m, Some(&sid), &reply) => {
                    if let Err(error) = result { t.error(&service, error); }
                }
            }
        });
    }

    // A stop or answer must bypass the work that is waiting for it, but never target a later turn.
    fn control(
        &self,
        svc: &RemoteControlService,
        sid: &str,
        m: &Inbound,
    ) -> Option<(String, CancellationToken)> {
        let reply = |text: &str| Some((text.to_string(), self.cancel.clone()));
        let mut queues = self.queues.lock().unwrap();
        let permission_reply = is_permission_reply(&m.text);
        let stale = || {
            permission_reply.then(|| {
                (
                    "No matching permission request. Use /pending.".into(),
                    self.cancel.clone(),
                )
            })
        };
        let Some(head) = queues.get_mut(sid).and_then(VecDeque::front_mut) else {
            return match m.text.as_str() {
                "/stop" => reply("Nothing is running."),
                "/pending" => reply("No pending interaction is waiting."),
                _ => stale(),
            };
        };
        let owns = m.same_sender(&head.msg);
        if m.text == "/stop" {
            if !owns {
                return reply("Only the sender can stop this turn.");
            }
            head.stopped = true;
            head.prompt = None;
            if let (Some(chat), Some(id)) = (svc.chat.get(), &head.assistant) {
                chat.stop_remote_turn(sid, id);
            }
            return reply("Stop requested.");
        }
        let prompt = head
            .prompt
            .as_ref()
            .filter(|(_, guard)| !guard.token().is_cancelled());
        if m.text == "/pending" {
            return match prompt {
                Some((pending, guard)) if owns && !head.stopped => {
                    Some((pending.text(), guard.token().clone()))
                }
                _ => reply("No pending interaction is waiting."),
            };
        }
        let Some((pending, guard)) = prompt else {
            return stale();
        };
        if head.stopped
            || (permission_reply && matches!(pending, questions::Prompt::Question { .. }))
        {
            return stale();
        }
        if !owns {
            return reply("This request is not awaiting your answer.");
        }
        let resumed = match pending.answer(svc.chat.get()?, sid, &m.text) {
            Ok(resumed) => resumed,
            Err(hint) => return Some((hint, guard.token().clone())),
        };
        head.prompt = None;
        if !resumed {
            return reply("This request is no longer pending.");
        }
        if self.channel == "qqbot" {
            head.msg.use_reply_window(m);
        }
        reply("")
    }

    fn queue(self: &Arc<Self>, svc: &Arc<RemoteControlService>, sid: String, m: Inbound) {
        let mut queues = self.queues.lock().unwrap();
        let queue = queues.entry(sid.clone()).or_default();
        if queue.len() >= MAX_REMOTE_MSGS_PER_MINUTE {
            self.error(svc, "Remote session queue is full".into());
            return;
        }
        queue.push_back(QueuedTurn {
            assistant: m.resume.clone(),
            msg: m,
            stopped: false,
            prompt: None,
        });
        if queue.len() > 1 {
            return;
        }
        let t = self.clone();
        let service = svc.clone();
        tokio::spawn(async move {
            loop {
                let msg = {
                    let queues = t.queues.lock().unwrap();
                    let head = &queues[&sid][0];
                    (!head.stopped).then(|| head.msg.clone())
                };
                if let Some(msg) = msg
                    && t.bound(&service, &msg, &sid)
                {
                    tokio::select! {
                        biased;
                        _ = t.cancel.cancelled() => return,
                        result = t.turn(&service, &msg, &sid) => {
                            if let Err(error) = result { t.error(&service, error); }
                        }
                    }
                }
                let mut queues = t.queues.lock().unwrap();
                let queue = queues.get_mut(&sid).unwrap();
                queue.pop_front();
                if queue.is_empty() {
                    queues.remove(&sid);
                    return;
                }
            }
        });
    }

    async fn turn(&self, svc: &RemoteControlService, m: &Inbound, sid: &str) -> Result<(), String> {
        if self.channel == "qqbot"
            && now_ms().saturating_sub(m.timestamp) >= 55 * 60_000
            && m.resume.is_none()
        {
            self.send(
                svc,
                m,
                Some(sid),
                "The QQ reply deadline was reached. Please try again.",
            )
            .await?;
            return Err("QQ reply deadline reached".into());
        }
        let id = if let Some(id) = &m.resume {
            id.clone()
        } else {
            let chat = svc.chat.get().ok_or("Chat is unavailable")?;
            // The session may be busy with a turn started in the desktop. Keep the
            // incoming message in place while the sender can still use /pending.
            let mut retried = false;
            let sent = loop {
                let (watch, sent) = {
                    let _guard = svc.changes.lock().unwrap();
                    if !self.bound(svc, m, sid) {
                        return Ok(());
                    }
                    let watch = {
                        let queues = self.queues.lock().unwrap();
                        let head = &queues[sid][0];
                        if head.stopped {
                            return Ok(());
                        }
                        head.assistant.clone()
                    };
                    let sent = if watch.is_none() {
                        chat.send_if_idle(sid, &m.text)
                    } else {
                        Ok(None)
                    };
                    (watch, sent)
                };
                if let Some(id) = watch {
                    if let Err(error) = self.follow(svc, m, sid, &id).await {
                        self.error(svc, error);
                    }
                    let mut queues = self.queues.lock().unwrap();
                    let head = &mut queues.get_mut(sid).unwrap()[0];
                    head.assistant = None;
                    head.prompt = None;
                } else if matches!(sent, Ok(None))
                    && (!retried || chat.active_acp_message(sid).is_some())
                {
                    // The previous turn can finish between admission and the busy check.
                    retried = true;
                    sleep(Duration::from_millis(100)).await;
                } else {
                    break sent;
                }
            };
            let Ok(Some(sent)) = sent else {
                return self
                    .send(
                        svc,
                        m,
                        Some(sid),
                        "Unable to start this turn. Please try again.",
                    )
                    .await
                    .map(|_| ());
            };
            let id = sent["messageId"]
                .as_str()
                .ok_or("Missing assistant message")?;
            // A saved assistant ID lets a replacement transport follow the original turn
            // without submitting the prompt again or reusing an expired card.
            {
                let _guard = svc.changes.lock().unwrap();
                if !self.bound(svc, m, sid) {
                    return Ok(());
                }
                let mut bindings = svc.load_bindings(self.channel);
                if let Some(b) = bindings
                    .iter_mut()
                    .find(|b| b.session_id == sid && b.endpoint_key == self.endpoint(m))
                {
                    b.reply_to = m.id.clone();
                    b.pending = Some(PendingReply {
                        assistant: id.into(),
                        actor: m.actor.clone(),
                        inbound: m.id.clone(),
                        timestamp: m.timestamp,
                        principal: m.principal.clone(),
                    });
                    svc.save_bindings(self.channel, &bindings)?;
                }
            }
            id.to_string()
        };
        {
            let mut queues = self.queues.lock().unwrap();
            let head = queues.get_mut(sid).unwrap().front_mut().unwrap();
            head.assistant = Some(id.clone());
            if head.stopped
                && let Some(chat) = svc.chat.get()
            {
                chat.stop_remote_turn(sid, &id);
            }
        }
        let result = self.follow(svc, m, sid, &id).await;
        let _guard = svc.changes.lock().unwrap();
        if !self.cancel.is_cancelled() {
            let mut bindings = svc.load_bindings(self.channel);
            if let Some(b) = bindings.iter_mut().find(|b| {
                b.session_id == sid && b.pending.as_ref().is_some_and(|p| p.assistant == id)
            }) {
                b.pending = None;
                svc.save_bindings(self.channel, &bindings)?;
            }
        }
        result
    }

    async fn follow(
        &self,
        svc: &RemoteControlService,
        m: &Inbound,
        sid: &str,
        id: &str,
    ) -> Result<(), String> {
        let mut prompted: Option<CancellationToken> = None;
        let mut card = None;
        let mut last_update = Instant::now();
        let mut last = String::new();
        let mut stream = m.resume.is_none()
            && self.channel == "feishu"
            && svc.load_channel_settings(self.channel)["enableStreamingCards"] == true;
        loop {
            if !self.bound(svc, m, sid) {
                return Ok(());
            }
            let (latest, answer) = svc.sessions.delivery_answer(sid, id)?;
            let (msg, stopped) = {
                let mut queues = self.queues.lock().unwrap();
                let mut turns = queues.get_mut(sid).unwrap().iter_mut();
                let head = turns.next().unwrap();
                if self.channel == "qqbot"
                    && head.msg.qq_full()
                    && let Some(next) =
                        turns.find(|turn| head.msg.same_sender(&turn.msg) && !turn.msg.qq_full())
                {
                    head.msg.use_reply_window(&next.msg);
                }
                (head.msg.clone(), head.stopped)
            };
            let m = &msg;
            let active = matches!(answer, DeliveryAnswer::Pending { .. });
            if self.channel == "qqbot" && now_ms().saturating_sub(m.timestamp) >= 55 * 60_000 {
                if active && let Some(chat) = svc.chat.get() {
                    chat.stop_remote_turn(sid, id);
                }
                self.send(
                    svc,
                    m,
                    Some(sid),
                    "The QQ reply deadline was reached. Please try again.",
                )
                .await?;
                return Err("QQ reply deadline reached".into());
            }
            if self.channel == "qqbot"
                && m.qq_full()
                && !stopped
                && !matches!(answer, DeliveryAnswer::Cancelled)
            {
                // Local answers and timeouts have no inbound message of their own.
                // Wait for a new reply window without delaying admission of /pending or /stop.
                sleep(Duration::from_millis(300)).await;
                continue;
            }
            let text = match answer {
                DeliveryAnswer::Pending { text, actions } => {
                    if !svc.sessions.has_active_run(sid) {
                        // Finalization may have raced our read. Recheck the saved terminal row.
                        if matches!(
                            svc.sessions.delivery_answer(sid, id)?.1,
                            DeliveryAnswer::Pending { .. }
                        ) {
                            return Err("Interrupted assistant reply".into());
                        }
                        continue;
                    }
                    if !stopped
                        && prompted
                            .as_ref()
                            .is_none_or(CancellationToken::is_cancelled)
                        && let Some(chat) = svc.chat.get()
                    {
                        if let Some((pending, closed)) =
                            questions::Prompt::pending(self.channel, chat, sid, &latest, &actions)
                        {
                            let prompt = pending.text();
                            let delivery = closed.child_token();
                            prompted = Some(closed);
                            {
                                let mut queues = self.queues.lock().unwrap();
                                let head = &mut queues.get_mut(sid).unwrap()[0];
                                if head.stopped {
                                    continue;
                                }
                                head.prompt = Some((pending, delivery.clone().drop_guard()));
                            }
                            tokio::select! {
                                biased;
                                _ = delivery.cancelled() => {},
                                result = self.send(svc, m, Some(sid), &prompt) => {
                                    if let Err(error) = result {
                                        self.error(svc, error);
                                    }
                                }
                            }
                        } else if prompted.take().is_some() {
                            self.queues.lock().unwrap().get_mut(sid).unwrap()[0].prompt = None;
                        }
                    }
                    text
                }
                DeliveryAnswer::Cancelled => {
                    self.update_card(card.as_ref(), "Generation stopped.").await;
                    return Ok(());
                }
                _ if stopped => return Ok(()),
                terminal => {
                    let text = match terminal {
                        DeliveryAnswer::Completed(text) if !text.trim().is_empty() => text,
                        DeliveryAnswer::Failed(Some(summary)) => summary,
                        _ => "No answer available. Check DeepChat for details.".into(),
                    };
                    if self.bound(svc, m, sid) && self.update_card(card.as_ref(), &text).await {
                        return Ok(());
                    }
                    return self.send(svc, m, Some(sid), &text).await.map(|_| ());
                }
            };
            if stream && last_update.elapsed() >= Duration::from_secs(2) {
                last_update = Instant::now();
                if text != last
                    && !text.trim().is_empty()
                    && text.len() < FEISHU_OUTBOUND_TEXT_LIMIT
                {
                    if card.is_none() {
                        card = self
                            .feishu_message(m, &text, true)
                            .await
                            .ok()
                            .map(|id| (id, Instant::now()));
                        stream = card.is_some();
                    } else if !self.update_card(card.as_ref(), &text).await {
                        stream = false;
                        card = None
                    }
                    last = text;
                }
            }
            sleep(Duration::from_millis(300)).await;
        }
    }

    async fn token(&self) -> Result<String, String> {
        let mut cache = self.access.lock().await;
        if let Some((until, token)) = &*cache
            && *until > Instant::now()
        {
            return Ok(token.clone());
        }
        let cfg = &self.config;
        let (body, name, expiry) = if self.channel == "qqbot" {
            let url = if cfg!(test) && self.base.starts_with("http://127.0.0.1:") {
                format!("{}/token", self.base)
            } else {
                "https://bots.qq.com/app/getAppAccessToken".into()
            };
            (
                request(
                    self.client
                        .post(url)
                        .json(&json!({"appId":cfg["appId"],"clientSecret":cfg["clientSecret"]})),
                )
                .await?,
                "access_token",
                "expires_in",
            )
        } else {
            (
                request(
                    self.client
                        .post(format!(
                            "{}/open-apis/auth/v3/tenant_access_token/internal",
                            self.base
                        ))
                        .json(&json!({"app_id":cfg["appId"],"app_secret":cfg["appSecret"]})),
                )
                .await?,
                "tenant_access_token",
                "expire",
            )
        };
        let token = field(&body, name);
        if token.is_empty() {
            return Err("Remote authorization failed".into());
        }
        let ttl = identifier(&body[expiry])
            .parse::<u64>()
            .unwrap_or(300)
            .clamp(1, 7200);
        *cache = Some((
            Instant::now() + Duration::from_secs(ttl.saturating_sub(60)),
            token.into(),
        ));
        Ok(token.into())
    }

    // Commands, scheduled notifications and ordinary replies can share the
    // same chat. Keep its chunks ordered without blocking other destinations.
    fn send_lock(&self, endpoint: String) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.outbound.lock().unwrap();
        locks.retain(|_, lock| lock.strong_count() != 0);
        let slot = locks.entry(endpoint).or_default();
        if let Some(existing) = slot.upgrade() {
            return existing;
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        *slot = Arc::downgrade(&lock);
        lock
    }

    async fn send_chat_chunk(
        &self,
        svc: &RemoteControlService,
        m: &Inbound,
        sid: Option<&str>,
        text: &str,
    ) -> Result<Option<String>, String> {
        let telegram = self.channel == "telegram";
        let (url, mut body) = if telegram {
            let chat = m.chat.parse::<i64>().map_err(|_| "Invalid Telegram ID")?;
            let mut body = json!({"chat_id":chat, "text":text});
            if let Some(thread) = m
                .thread
                .as_deref()
                .and_then(|v| v.parse::<i64>().ok())
                .filter(|n| *n > 0)
            {
                body["message_thread_id"] = json!(thread);
            }
            if let Some(sid) = sid
                && let Some(head) = self
                    .queues
                    .lock()
                    .unwrap()
                    .get(sid)
                    .and_then(VecDeque::front)
                && head.msg.same_sender(m)
                && let Some((
                    questions::Prompt::Permission {
                        code: Some(code),
                        choices,
                        text: shown,
                        ..
                    },
                    guard,
                )) = &head.prompt
                && !guard.token().is_cancelled()
                && shown == text
            {
                let buttons = choices
                    .iter()
                    .map(|verb| {
                        json!({
                            "text": if *verb == "ALLOW" { "Allow once" } else { "Deny" },
                            "callback_data":format!("dc:{verb} {code}")
                        })
                    })
                    .collect::<Vec<_>>();
                body["reply_markup"] = json!({"inline_keyboard":[buttons]});
            } else {
                // Keep commands and edits in actionable permission prompts literal.
                body["text"] = json!(render_telegram_html(text));
                body["parse_mode"] = json!("HTML");
            }
            (format!("{}/sendMessage", self.base), body)
        } else {
            (
                format!("{}/channels/{}/messages", self.base, m.chat),
                json!({"content":text,"allowed_mentions":{"parse":[]}}),
            )
        };
        let mut retries = 0;
        loop {
            if self.cancel.is_cancelled() || sid.is_some_and(|id| !self.bound(svc, m, id)) {
                return Err("Remote binding revoked".into());
            }
            let mut req = self.client.post(&url).json(&body);
            if !telegram {
                req = req.header(
                    "Authorization",
                    format!("Bot {}", field(&self.config, "botToken")),
                );
            }
            // Only an explicit refusal can be retried. Timeouts, lost
            // responses and server errors may already have delivered the chunk.
            let response = req.send().await.map_err(request_error)?;
            let status = response.status();
            let header = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<f64>().ok());
            let data = response.json::<Value>().await.unwrap_or(Value::Null);
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS
                || (telegram && data["ok"] == false && data["error_code"] == 429)
            {
                let delay = if telegram {
                    data.pointer("/parameters/retry_after")
                        .and_then(Value::as_f64)
                        .filter(|v| *v > 0.0)
                } else if data["retry_after"].is_null() {
                    header
                } else {
                    data["retry_after"]
                        .as_f64()
                        .or_else(|| data["retry_after"].as_str()?.parse().ok())
                };
                let Some(sec) = delay.filter(|v| (0.0..=60.0).contains(v) && retries < 3) else {
                    return Err("Remote HTTP 429".into());
                };
                retries += 1;
                sleep(Duration::from_millis((sec * 1000.0).ceil() as u64)).await;
                continue;
            }
            if telegram
                && status == reqwest::StatusCode::BAD_REQUEST
                && body["parse_mode"].is_string()
            {
                body.as_object_mut().unwrap().remove("parse_mode");
                body["text"] = json!(text);
                continue;
            }
            if !status.is_success() {
                return Err(format!("Remote HTTP {}", status.as_u16()));
            }
            if telegram {
                if data["ok"] != true {
                    return Err("Telegram rejected message".into());
                }
                return Ok(data
                    .pointer("/result/message_id")
                    .and_then(Value::as_i64)
                    .map(|id| id.to_string()));
            }
            if !data.is_object() || data.get("code").is_some_and(|v| v != 0 && v != "0") {
                return Err("Discord rejected message".into());
            }
            return Ok(Some(identifier(&data["id"])));
        }
    }

    async fn send(
        &self,
        svc: &RemoteControlService,
        m: &Inbound,
        sid: Option<&str>,
        text: &str,
    ) -> Result<Option<String>, String> {
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err("Channel stopped".into()),
            result = async {
                let _guard = self.send_lock(self.endpoint(m)).lock_owned().await;
                self.send_chunks(svc,m,sid,text).await
            } => result,
        }
    }

    async fn send_chunks(
        &self,
        svc: &RemoteControlService,
        m: &Inbound,
        sid: Option<&str>,
        text: &str,
    ) -> Result<Option<String>, String> {
        // QQ permits four passive replies per direct message and five per group message.
        // Reserve room on the last reply for a readable handoff on overflow.
        let qq_limit = m.qq_limit();
        let mut split = MessageSplit::new(matches!(self.channel, "telegram" | "discord"));
        let mut remaining = text;
        let mut first = None;
        let mut seq = 0;
        while !remaining.is_empty() {
            if self.cancel.is_cancelled() || sid.is_some_and(|id| !self.bound(svc, m, id)) {
                return Err("Remote binding revoked".into());
            }
            let limit = match self.channel {
                "telegram" => 4000,
                "discord" => 1900,
                "qqbot" => 1500,
                "feishu" => FEISHU_OUTBOUND_TEXT_LIMIT,
                _ => 2000,
            };
            let chunk;
            (chunk, remaining) = match self.channel {
                // A full message each, as the replies are counted.
                "qqbot" => {
                    let (chunk, rest) =
                        remaining.split_at(fitting_end(remaining, limit, char::len_utf16));
                    (chunk.into(), rest)
                }
                "feishu" => split.next(remaining, limit, char::len_utf8),
                _ => split.next(remaining, limit, char::len_utf16),
            };
            let chunk = chunk.as_ref();
            if chunk.trim().is_empty() {
                continue;
            }
            seq += 1;
            let id = match self.channel {
                "telegram" | "discord" => self.send_chat_chunk(svc, m, sid, chunk).await?,
                "feishu" => Some(self.feishu_message(m, chunk, false).await?),
                "qqbot" => {
                    let kind = if m.group { "groups" } else { "users" };
                    if now_ms().saturating_sub(m.timestamp) >= 3_600_000 || m.qq_full() {
                        return Err("QQ reply window or message limit exceeded".into());
                    }
                    let seq = m.qq_replies.fetch_add(1, Ordering::Relaxed) + 1;
                    let truncated;
                    let chunk = if seq == qq_limit && !remaining.trim().is_empty() {
                        const SUFFIX: &str =
                            "…\nOpen this conversation in DeepChat to read the rest.";
                        let mut used = SUFFIX.encode_utf16().count();
                        let end = chunk
                            .char_indices()
                            .find(|(_, ch)| {
                                used += ch.len_utf16();
                                used > limit
                            })
                            .map_or(chunk.len(), |(i, _)| i);
                        truncated = format!("{}{SUFFIX}", &chunk[..end]);
                        remaining = "";
                        &truncated
                    } else if seq == qq_limit && chunk.starts_with("Permission Required\n") {
                        truncated = format!(
                            "{chunk}\nIf you answer in DeepChat, send /status or your next message here to get the rest."
                        );
                        &truncated
                    } else {
                        chunk
                    };
                    let token = self.token().await?;
                    let v = request(
                        self.client
                            .post(format!("{}/v2/{kind}/{}/messages", self.base, m.chat))
                            .header("Authorization", format!("QQBot {token}"))
                            .json(
                                &json!({"content":chunk,"msg_type":0,"msg_id":m.id,"msg_seq":seq}),
                            ),
                    )
                    .await?;
                    Some(identifier(&v["id"]))
                }
                _ => {
                    let mut body = json!({
                        "from_user_id": "", "to_user_id": m.chat,
                        "client_id": uuid::Uuid::new_v4().to_string(),
                        "message_type": 2, "message_state": 2,
                        "item_list": [{"type":1, "text_item":{"text":chunk}}]
                    });
                    let context = if m.context.is_empty() {
                        decrypt_secret(
                            svc.master_key(),
                            svc.setting(&format!(
                                "remote.context.{}",
                                field(&self.config, "accountId")
                            ))
                            .as_str()
                            .unwrap_or(""),
                        )
                    } else {
                        m.context.clone()
                    };
                    if !context.is_empty() {
                        body["context_token"] = json!(context)
                    }
                    let v = request(self.ilink_request("sendmessage", json!({"msg":body}))).await?;
                    if v["ret"] != 0 && v["errcode"] != 0 {
                        return Err("Missing iLink acknowledgement".into());
                    }
                    v.get("message_id")
                        .map(identifier)
                        .filter(|id| !id.is_empty())
                }
            };
            if self.channel != ILINK && id.as_deref().is_none_or(str::is_empty) {
                return Err("Missing platform message ID".into());
            }
            if seq == 1 {
                first = id
            }
        }
        if seq == 0 {
            return Err("Empty remote message".into());
        }
        Ok(first)
    }
}

/// How far `text` goes in `limit` units, `size` being those of a character.
fn fitting_end(text: &str, limit: usize, size: fn(char) -> usize) -> usize {
    let mut used = 0;
    text.char_indices()
        .find(|(_, ch)| {
            used += size(*ch);
            used > limit
        })
        .map_or(text.len(), |(i, _)| i)
}

/// Whether the first line of `text` would be a heading, a quote, a list item, a table, a rule or
/// the fence of a code block.
fn begins_with_mark(text: &str) -> bool {
    let line = text.split('\n').next().unwrap_or("").trim();
    let Some(mark) = line.chars().next() else {
        return false;
    };
    let after = line.trim_start_matches(mark);
    let count = line.len() - after.len();
    let spaced = after.starts_with(char::is_whitespace);
    match mark {
        '>' | '|' => true,
        '#' => count <= 6 && spaced,
        '+' => count == 1 && spaced,
        // Discord has small text too: `-# text`.
        '-' | '*' | '_' => {
            (count == 1 && (spaced || after.starts_with('#'))) || (count >= 3 && after.is_empty())
        }
        '`' | '~' => parse_code_fence(line).is_some(),
        _ => false,
    }
}

/// Splits a long reply into messages, at the end of a line or a word where there is one. With
/// `fences`, a Markdown code block that goes on in the next message is closed in this one and
/// opened again there, so that each message is formatted by itself.
struct MessageSplit {
    fences: bool,
    /// The code block that the last message left open.
    open: Option<CodeFence>,
    /// The last message ended within a line.
    within_line: bool,
}

/// A line of code that a message may end in.
struct CodeLine {
    start: usize,
    fence: CodeFence,
}

impl CodeLine {
    /// Whether the line, cut at `end`, would close its block: one that goes on after three
    /// backticks and a space does.
    fn closes_at(&self, text: &str, end: usize) -> bool {
        is_closing_fence(&text[self.start..end], &self.fence)
    }
}

impl MessageSplit {
    fn new(fences: bool) -> Self {
        Self {
            fences,
            open: None,
            within_line: false,
        }
    }

    /// The next message of `text`, and the text after it. The message is empty if only blank
    /// text was left out.
    fn next<'a>(
        &mut self,
        text: &'a str,
        limit: usize,
        size: fn(char) -> usize,
    ) -> (std::borrow::Cow<'a, str>, &'a str) {
        let units = |s: &str| s.chars().map(size).sum::<usize>();
        let opening = self
            .open
            .as_ref()
            .map(|f| {
                // The indentation of the fence is taken off every line, this one has none.
                let indent = if self.within_line { &f.indent } else { "" };
                format!("{}{}{}\n{indent}", f.indent, f.marker, f.info)
            })
            .unwrap_or_default();
        let room = limit - units(&opening);
        if fitting_end(text, room, size) == text.len() {
            return if text.trim().is_empty() {
                ("".into(), "")
            } else if opening.is_empty() {
                (text.into(), "")
            } else {
                (format!("{opening}{text}").into(), "")
            };
        }
        let mut reserved = 0;
        let (mut end, mut open, mut closing);
        loop {
            end = self.break_before(text, fitting_end(text, room - reserved, size));
            (open, closing) = self.open_after(&text[..end]);
            let over = (units(&text[..end]) + units(&closing)).saturating_sub(room);
            if over == 0 {
                break;
            }
            // Make room to close the block.
            reserved += over;
        }
        // A block that has only begun goes to the next message as a whole.
        if let Some((_, Some(start))) = open
            && !text[..start].trim().is_empty()
        {
            end = start;
            (open, closing) = (None, String::new());
        } else if let Some(before) = self.break_before_mark(text, end) {
            end = before;
            (open, closing) = self.open_after(&text[..end]);
        }
        let (body, mut rest) = text.split_at(end);
        self.open = open.map(|(fence, _)| fence);
        self.within_line = !body.ends_with('\n');
        if let Some(fence) = &self.open
            && !self.within_line
        {
            // The block ends right here, and this message closes it already.
            let line = rest.split_inclusive('\n').next().unwrap_or("");
            if is_closing_fence(line.trim_end_matches('\n'), fence) {
                rest = &rest[line.len()..];
                self.open = None;
            }
        }
        if body.trim().is_empty() {
            return ("".into(), rest);
        }
        if opening.is_empty() && closing.is_empty() {
            return (body.into(), rest);
        }
        (format!("{opening}{body}{closing}").into(), rest)
    }

    /// The last end of a line before `end`, or else of a word, if that isn't too far back. What
    /// follows a word begins the next message, so it must not be a mark that means something else
    /// at the start of a line, like the `#` of a heading.
    fn break_before(&self, text: &str, end: usize) -> usize {
        let window = &text[..end];
        let code = self.code_line(text, end);
        let closes = |i: usize| code.as_ref().is_some_and(|line| line.closes_at(text, i));
        let near = |i: &usize| *i * 2 >= end;
        window
            .rfind('\n')
            .map(|i| i + 1)
            .filter(near)
            .or_else(|| {
                window
                    .rmatch_indices(char::is_whitespace)
                    .map(|(i, s)| i + s.len())
                    .take_while(near)
                    .find(|i| !begins_with_mark(&text[*i..]) && !closes(*i))
            })
            .unwrap_or_else(|| match &code {
                // Nothing but space for as long as the message: only its marks can be parted.
                Some(line) if line.closes_at(text, end) => {
                    let marks = text[line.start..].trim_start();
                    text.len() - marks.len() + 1
                }
                _ => end,
            })
    }

    /// The line of code that `end` is in, unless it is the one that closes the block.
    fn code_line(&self, text: &str, end: usize) -> Option<CodeLine> {
        let start = text[..end].rfind('\n').map_or(0, |i| i + 1);
        let (fence, _) = self.open_after(&text[..start]).0?;
        let line = text[start..].split('\n').next().unwrap_or("");
        (!is_closing_fence(line, &fence)).then_some(CodeLine { start, fence })
    }

    /// Where to end instead of at `end`, within a line, if what is left of that line begins with a
    /// mark: before the last character in front of it that can begin a line.
    fn break_before_mark(&self, text: &str, end: usize) -> Option<usize> {
        let start = text[..end].rfind('\n').map_or(0, |i| i + 1);
        if start == end || !begins_with_mark(&text[end..]) {
            return None;
        }
        let code = self.code_line(text, end);
        let closes = |i: usize| code.as_ref().is_some_and(|line| line.closes_at(text, i));
        text[start..end]
            .char_indices()
            .rev()
            .map(|(i, c)| (start + i, c))
            .take_while(|(i, _)| *i * 2 >= end)
            .find(|(i, c)| !c.is_whitespace() && !begins_with_mark(&text[*i..]) && !closes(*i))
            .map(|(i, _)| i)
    }

    /// The code block that is open behind `body`, with where it starts if nothing of it is in
    /// `body` yet, and the text that closes it.
    fn open_after(&self, body: &str) -> (Option<(CodeFence, Option<usize>)>, String) {
        if !self.fences {
            return (None, String::new());
        }
        let mut open = self.open.clone().map(|fence| (fence, None));
        let mut at = 0;
        for (i, line) in body.split_inclusive('\n').enumerate() {
            let start = at;
            at += line.len();
            if i == 0 && self.within_line {
                continue;
            }
            let line = line.trim_end_matches('\n');
            match &mut open {
                Some((fence, _)) if is_closing_fence(line, fence) => open = None,
                Some((_, begun)) => {
                    if !line.trim().is_empty() {
                        *begun = None;
                    }
                }
                None => {
                    // One with a very long line would leave no room for the code.
                    open = parse_code_fence(line)
                        .filter(|_| line.len() <= 200)
                        .map(|fence| (fence, Some(start)));
                }
            }
        }
        let closing = open.as_ref().map_or_else(String::new, |(fence, _)| {
            let newline = if body.ends_with('\n') { "" } else { "\n" };
            format!("{newline}{}{}", fence.indent, fence.marker)
        });
        (open, closing)
    }
}

#[cfg(test)]
mod tests;
