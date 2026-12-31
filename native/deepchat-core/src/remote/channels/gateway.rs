use super::*;

#[derive(Default)]
pub(super) struct Resume {
    session: String,
    url: String,
    sequence: Option<i64>,
    bot: String,
}

pub(super) async fn connect(
    url: &str,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    String,
> {
    if !(url.starts_with("wss://") || cfg!(test) && url.starts_with("ws://127.0.0.1:")) {
        return Err("Insecure gateway".into());
    }
    timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async(url),
    )
    .await
    .map_err(|_| "Gateway connect timeout")?
    .map(|v| v.0)
    .map_err(|_| "Gateway handshake failed".into())
}
impl Transport {
    pub(super) async fn gateway(
        self: &Arc<Self>,
        svc: &Arc<RemoteControlService>,
        resume: &mut Resume,
    ) -> Result<(), String> {
        let discord = self.channel == "discord";
        let (path, token, auth) = if discord {
            let token = field(&self.config, "botToken").to_owned();
            ("/gateway/bot", token.clone(), format!("Bot {token}"))
        } else {
            let token = format!("QQBot {}", self.token().await?);
            ("/gateway", token.clone(), token)
        };
        let resuming = !resume.session.is_empty() && resume.sequence.is_some();
        let mut url = if resuming && !resume.url.is_empty() {
            resume.url.clone()
        } else {
            let info = request(
                self.client
                    .get(format!("{}{path}", self.base))
                    .header("Authorization", auth),
            )
            .await?;
            field(&info, "url").to_owned()
        };
        if discord && !url.contains('?') {
            url.push_str("?v=10&encoding=json")
        }
        let mut socket = match connect(&url).await {
            Ok(socket) => socket,
            Err(err) => {
                resume.url.clear();
                return Err(err);
            }
        };
        let mut interval = Duration::from_secs(30);
        let mut next = Instant::now() + interval;
        let mut identified = false;
        let mut ready = false;
        let mut awaiting = false;
        loop {
            let event = tokio::select! {
                _ = tokio::time::sleep_until(next) => {
                    if !identified || !ready || awaiting {
                        return Err("Gateway heartbeat timed out".into());
                    }
                    next = Instant::now() + interval;
                    json!({"op":1})
                },
                result = socket.next() => match result {
                    Some(Ok(Message::Text(text))) => serde_json::from_str::<Value>(&text)
                        .map_err(|_| "Invalid gateway event")?,
                    Some(Ok(Message::Close(frame))) => {
                        if let Some(frame) = frame && matches!(u16::from(frame.code), 4007 | 4009) {
                            *resume = Default::default();
                        }
                        return Err("Gateway closed".into());
                    }
                    Some(Ok(_)) => continue,
                    _ => return Err("Gateway disconnected".into()),
                }
            };
            let data = &event["d"];
            let payload = match event["op"].as_u64() {
                Some(10) => {
                    interval = Duration::from_millis(
                        data["heartbeat_interval"]
                            .as_u64()
                            .ok_or("Missing heartbeat interval")?
                            .clamp(100, 120000),
                    );
                    next = Instant::now() + interval;
                    identified = true;
                    if resuming {
                        json!({"op":6,"d":{"token":token,"session_id":resume.session,"seq":resume.sequence}})
                    } else if discord {
                        json!({"op":2,"d":{"token":token,"intents":(1<<0)|(1<<9)|(1<<10)|(1<<12)|(1<<15),"properties":{"os":std::env::consts::OS,"browser":"deepchat","device":"deepchat"}}})
                    } else {
                        json!({"op":2,"d":{"token":token,"intents":1<<25,"shard":[0,1],"properties":{"$os":std::env::consts::OS,"$browser":"deepchat","$device":"deepchat"}}})
                    }
                }
                Some(11) => {
                    awaiting = false;
                    continue;
                }
                Some(1) => {
                    awaiting = true;
                    json!({"op":1,"d":resume.sequence})
                }
                Some(7) => return Ok(()),
                Some(9) => {
                    if data != true {
                        *resume = Default::default()
                    }
                    return Err("Gateway session expired".into());
                }
                Some(0) => {
                    match field(&event, "t") {
                        "READY" | "RESUMED"
                            if identified && (event["t"] == "READY" || resuming) =>
                        {
                            if event["t"] == "READY" {
                                resume.session = field(data, "session_id").into();
                                resume.url = field(data, "resume_gateway_url").into();
                                resume.sequence = None;
                                resume.bot = identifier(&data["user"]["id"]);
                                svc.set_channel_runtime(&self.key, |s| {
                                    s.bot_user = Some(data["user"].clone())
                                });
                            }
                            ready = true;
                            self.status(svc, "running", None);
                        }
                        // A resume replays missed dispatches before the RESUMED marker.
                        kind if ready || (identified && resuming) => {
                            if let Some(m) = parse(discord, kind, data, &resume.bot) {
                                self.accept(svc, m)?
                            }
                        }
                        _ => continue,
                    }
                    if let Some(seq) = event["s"].as_i64() {
                        resume.sequence = Some(seq)
                    }
                    continue;
                }
                _ => continue,
            };
            socket
                .send(Message::Text(payload.to_string().into()))
                .await
                .map_err(|_| "Gateway write failed")?;
        }
    }
}

fn parse(discord: bool, kind: &str, data: &Value, bot: &str) -> Option<Inbound> {
    let author = &data["author"];
    if author["bot"] == true || data.get("webhook_id").is_some_and(|x| !x.is_null()) {
        return None;
    }
    let mut text = field(data, "content").to_string();
    let (chat, group) = match (discord, kind) {
        (true, "MESSAGE_CREATE") => {
            let group = !field(data, "guild_id").is_empty();
            if group
                && (bot.is_empty()
                    || !data["mentions"]
                        .as_array()
                        .is_some_and(|v| v.iter().any(|a| a["id"] == bot)))
            {
                return None;
            }
            text = text
                .replace(&format!("<@{bot}>"), "")
                .replace(&format!("<@!{bot}>"), "");
            (field(data, "channel_id"), group)
        }
        (false, "C2C_MESSAGE_CREATE") => (field(author, "user_openid"), false),
        (false, "GROUP_AT_MESSAGE_CREATE") if !field(author, "member_openid").is_empty() => {
            (field(data, "group_openid"), true)
        }
        _ => return None,
    };
    let timestamp = chrono::DateTime::parse_from_rfc3339(field(data, "timestamp"))
        .map(|dt| dt.timestamp_millis())
        .unwrap_or_else(|_| now_ms());
    Some(Inbound {
        id: identifier(&data["id"]),
        chat: chat.into(),
        principal: chat.into(),
        actor: field(author, if discord { "id" } else { "member_openid" }).into(),
        group,
        text,
        timestamp,
        ..Default::default()
    })
}
