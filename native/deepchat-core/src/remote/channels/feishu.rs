use super::*;
use prost::Message as _;

// Lark Pbbp2 wire fields, as published in larksuite/oapi-sdk-go/ws/pbbp2.pb.go.
#[derive(Clone, prost::Message)]
struct Header {
    #[prost(string, required, tag = "1")]
    key: String,
    #[prost(string, required, tag = "2")]
    value: String,
}
#[derive(Clone, prost::Message)]
struct Frame {
    #[prost(uint64, required, tag = "1")]
    seq: u64,
    #[prost(uint64, required, tag = "2")]
    log: u64,
    #[prost(int32, required, tag = "3")]
    service: i32,
    #[prost(int32, required, tag = "4")]
    method: i32,
    #[prost(message, repeated, tag = "5")]
    headers: Vec<Header>,
    #[prost(string, optional, tag = "6")]
    encoding: Option<String>,
    #[prost(string, optional, tag = "7")]
    kind: Option<String>,
    #[prost(bytes, tag = "8")]
    payload: Vec<u8>,
}
impl Frame {
    fn header(&self, key: &str) -> &str {
        self.headers
            .iter()
            .find(|h| h.key == key)
            .map_or("", |h| &h.value)
    }
}
type FragmentSlot = (Instant, Vec<Option<Vec<u8>>>);

#[derive(Default)]
struct Fragments {
    messages: HashMap<String, FragmentSlot>,
}
impl Fragments {
    fn collect(&mut self, frame: &mut Frame) -> Result<bool, String> {
        let n = frame.header("sum").parse::<usize>().unwrap_or(1);
        if n <= 1 {
            return Ok(true);
        }
        let index = frame
            .header("seq")
            .parse::<usize>()
            .map_err(|_| "Invalid frame index")?;
        let key = frame.header("message_id").to_string();
        self.messages
            .retain(|_, (time, _)| time.elapsed() < Duration::from_secs(10));
        if n > 64
            || index >= n
            || key.is_empty()
            || self.messages.len() > 32
            || frame.payload.len() > 256 * 1024
        {
            return Err("Invalid fragmented event".into());
        }
        let (_, parts) = self
            .messages
            .entry(key.clone())
            .or_insert_with(|| (Instant::now(), vec![None; n]));
        if parts.len() != n {
            return Err("Inconsistent fragment count".into());
        }
        parts[index] = Some(std::mem::take(&mut frame.payload));
        if parts.iter().any(Option::is_none) {
            return Ok(false);
        }
        frame.payload = parts.iter_mut().flat_map(Option::take).flatten().collect();
        self.messages.remove(&key);
        Ok(true)
    }
}

// Feishu writes a mention as a placeholder. The names are in a separate list.
static MENTION: std::sync::LazyLock<Regex> =
    std::sync::LazyLock::new(|| Regex::new(r"@_user_\d+").unwrap());

// The name behind a placeholder, or nothing for the bot itself.
fn mention_name(key: &str, mentions: &[Value], bot: &str) -> Option<String> {
    let mention = mentions.iter().find(|mention| mention["key"] == key)?;
    if mention["id"]["open_id"] == bot {
        return Some(String::new());
    }
    let name = field(mention, "name");
    (!name.is_empty()).then(|| format!("@{name}"))
}

// Reads a rich text ("post") message: a title and rows of elements.
fn post_text(content: &Value, mentions: &[Value], bot: &str) -> String {
    let rows = content["content"].as_array().into_iter().flatten();
    let rows = rows.filter_map(Value::as_array).map(|row| {
        let text: String = row
            .iter()
            .map(|element| post_element(element, mentions, bot))
            .collect();
        text.trim_matches('\n').to_owned()
    });
    std::iter::once(field(content, "title").to_owned())
        .filter(|title| !title.is_empty())
        .chain(rows)
        .collect::<Vec<_>>()
        .join("\n")
}

fn post_element(element: &Value, mentions: &[Value], bot: &str) -> String {
    // Spaces at the ends separate the text from the next element.
    let text = element["text"].as_str().unwrap_or("");
    match field(element, "tag") {
        "a" => match field(element, "href") {
            "" => text.into(),
            href if text.is_empty() || text == href => href.into(),
            href => format!("[{text}]({href})"),
        },
        "at" => {
            let id = field(element, "user_id");
            mention_name(id, mentions, bot).unwrap_or_else(|| match field(element, "user_name") {
                "" => id.into(),
                name => format!("@{name}"),
            })
        }
        "code_block" => {
            let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
            let fence = "`".repeat(longest.max(2) + 1);
            let language = field(element, "language").to_lowercase();
            format!(
                "\n{fence}{language}\n{}\n{fence}\n",
                text.trim_end_matches('\n')
            )
        }
        _ => text.into(),
    }
}

fn parse(payload: &Value, bot: &str) -> Option<Inbound> {
    if payload["header"]["event_type"] != "im.message.receive_v1" {
        return None;
    }
    let event = &payload["event"];
    if event["sender"]["sender_type"] != "user" {
        return None;
    }
    let m = &event["message"];
    let group = m["chat_type"] != "p2p";
    let content: Value = serde_json::from_str(field(m, "content")).ok()?;
    let mentions = m["mentions"].as_array().map_or(&[][..], Vec::as_slice);
    if group
        && !mentions
            .iter()
            .any(|mention| mention["id"]["open_id"] == bot)
    {
        return None;
    }
    let text = match field(m, "message_type") {
        "text" => MENTION
            .replace_all(field(&content, "text"), |found: &regex::Captures| {
                mention_name(&found[0], mentions, bot).unwrap_or_else(|| found[0].into())
            })
            .into_owned(),
        "post" => post_text(&content, mentions, bot),
        _ => return None,
    };
    Some(Inbound {
        id: field(m, "message_id").into(),
        principal: field(&event["sender"]["sender_id"], "open_id").into(),
        chat: field(m, "chat_id").into(),
        group,
        text,
        thread: ["thread_id", "root_id"]
            .into_iter()
            .map(|k| field(m, k))
            .find(|id| !id.is_empty())
            .map(str::to_owned),
        ..Default::default()
    })
}
fn card(text: &str) -> String {
    json!({"config":{"wide_screen_mode":true,"update_multi":true},"elements":[{"tag":"markdown","content":feishu_card_markdown(text)}]}).to_string()
}
impl Transport {
    pub(super) async fn feishu(
        self: &Arc<Self>,
        svc: &Arc<RemoteControlService>,
    ) -> Result<(), String> {
        let token = self.token().await?;
        let info = request(
            self.client
                .get(format!("{}/open-apis/bot/v3/info", self.base))
                .bearer_auth(token),
        )
        .await?;
        let bot = info.get("bot").unwrap_or(&info["data"]["bot"]);
        let bot_id = field(bot, "open_id");
        if bot_id.is_empty() {
            return Err("Feishu bot identity unavailable".into());
        }
        let endpoint = request(
            self.client
                .post(format!("{}/callback/ws/endpoint", self.base))
                .header("locale", "en")
                .json(&json!({"AppID":self.config["appId"],"AppSecret":self.config["appSecret"]})),
        )
        .await?;
        let url = field(&endpoint["data"], "URL");
        let service = url::Url::parse(url)
            .map_err(|_| "Missing gateway URL")?
            .query_pairs()
            .find(|(k, _)| k == "service_id")
            .and_then(|(_, v)| v.parse::<i32>().ok())
            .ok_or("Missing gateway service")?;
        let mut socket = gateway::connect(url).await?;
        let interval = Duration::from_secs(
            endpoint["data"]["ClientConfig"]["PingInterval"]
                .as_u64()
                .unwrap_or(90)
                .clamp(1, 300),
        );
        let ping = Frame {
            service,
            headers: vec![Header {
                key: "type".into(),
                value: "ping".into(),
            }],
            ..Default::default()
        }
        .encode_to_vec();
        let mut next = Instant::now() + interval;
        let mut pending = false;
        let mut fragments = Fragments::default();
        svc.set_channel_runtime(&self.key, |s| {
            s.bot_user = Some(json!({"openId":bot_id,"name":bot["bot_name"]}))
        });
        self.status(svc, "running", None);
        loop {
            let bytes = tokio::select! {
                _ = tokio::time::sleep_until(next) => {
                    if pending { return Err("Feishu heartbeat timeout".into()); }
                    pending = true;
                    next = Instant::now() + interval;
                    ping.clone()
                }
                frame = socket.next() => {
                    let bytes = match frame {
                        Some(Ok(Message::Binary(bytes))) => bytes,
                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) =>
                            return Err("Feishu gateway disconnected".into()),
                        _ => continue,
                    };
                    let mut f = Frame::decode(bytes).map_err(|_| "Invalid gateway frame")?;
                    if f.method == 0 {
                        if f.header("type") == "pong" { pending = false; }
                        continue;
                    }
                    if f.header("type") != "event" || !fragments.collect(&mut f)? { continue; }
                    let payload = serde_json::from_slice::<Value>(&f.payload)
                        .map_err(|_| "Invalid Feishu event")?;
                    if let Some(msg) = parse(&payload, bot_id) { self.accept(svc, msg)?; }
                    f.payload = json!({"code":200}).to_string().into_bytes();
                    f.headers.push(Header { key: "biz_rt".into(), value: "0".into() });
                    f.encode_to_vec()
                }
            };
            socket
                .send(Message::Binary(bytes.into()))
                .await
                .map_err(|_| "Feishu gateway write failed")?;
        }
    }
    pub(super) async fn feishu_message(
        &self,
        m: &Inbound,
        text: &str,
        interactive: bool,
    ) -> Result<String, String> {
        let mut body = if interactive {
            json!({"msg_type":"interactive","content":card(text)})
        } else {
            json!({"msg_type":"text","content":json!({"text":text}).to_string()})
        };
        let path = if !m.id.is_empty() || m.thread.is_some() {
            let id = if !m.id.is_empty() {
                &m.id
            } else {
                m.thread.as_deref().unwrap_or("")
            };
            if !valid_id(id) {
                return Err("Invalid Feishu reply target".into());
            }
            body["reply_in_thread"] = json!(m.thread.is_some());
            format!("/{id}/reply")
        } else {
            body["receive_id"] = json!(m.chat);
            "?receive_id_type=chat_id".into()
        };
        let response = request(
            self.client
                .post(format!("{}/open-apis/im/v1/messages{path}", self.base))
                .bearer_auth(self.token().await?)
                .json(&body),
        )
        .await?;
        let id = field(&response["data"], "message_id");
        if !valid_id(id) {
            return Err("Missing Feishu receipt".into());
        }
        Ok(id.into())
    }
    pub(super) async fn update_card(
        &self,
        existing: Option<&(String, Instant)>,
        text: &str,
    ) -> bool {
        let Some((id, created)) = existing else {
            return false;
        };
        if created.elapsed() >= Duration::from_secs(9 * 60)
            || text.len() > FEISHU_OUTBOUND_TEXT_LIMIT
        {
            return false;
        }
        let Ok(token) = self.token().await else {
            return false;
        };
        request(
            self.client
                .patch(format!("{}/open-apis/im/v1/messages/{id}", self.base))
                .bearer_auth(token)
                .json(&json!({"content":card(text)})),
        )
        .await
        .is_ok_and(|v| v["code"] == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::WebSocketUpgrade,
        routing::{get, patch, post},
    };

    fn parsed(kind: &str, content: Value) -> String {
        let mentions = [("bot", "Bot"), ("ou_2", "Li Lei"), ("ou_3", "")];
        let mentions = mentions.iter().enumerate().map(|(i, (id, name))| {
            json!({"key": format!("@_user_{}", i + 1), "id": {"open_id": id}, "name": name})
        });
        let payload = json!({"header":{"event_type":"im.message.receive_v1"},"event":{
            "sender":{"sender_type":"user","sender_id":{"open_id":"owner"}},
            "message":{"chat_type":"group","chat_id":"chat","message_id":"om_1","message_type":kind,
                "content":content.to_string(),"mentions":mentions.collect::<Vec<_>>()}
        }});
        parse(&payload, "bot").unwrap().text.trim().to_owned()
    }

    #[test]
    fn mentions_of_other_people_keep_their_names() {
        let text = "@_user_1 write to @_user_2, @_user_3 and @_user_10";
        assert_eq!(
            parsed("text", json!({ "text": text })),
            "write to @Li Lei, @_user_3 and @_user_10"
        );
    }

    #[test]
    fn rich_text_keeps_titles_spaces_mentions_links_and_code() {
        let content = json!({"title":"Bug report","content":[
            [
                {"tag":"at","user_id":"@_user_1","user_name":"Bot"},
                {"tag":"text","text":"please "},
                {"tag":"text","text":"ask","style":["bold"]},
                {"tag":"text","text":" "},
                {"tag":"at","user_id":"@_user_2","user_name":"Li Lei"},
                {"tag":"text","text":", see "},
                {"tag":"a","text":"the log","href":"https://example.com/log"}
            ],
            [{"tag":"code_block","language":"PYTHON","text":"def run():\n    pass\n"}]
        ]});
        assert_eq!(
            parsed("post", content),
            "Bug report\nplease ask @Li Lei, see [the log](https://example.com/log)\n\
             ```python\ndef run():\n    pass\n```"
        );
        let command = json!({"title":"","content":[[
            {"tag":"at","user_id":"@_user_1","user_name":"Bot"},
            {"tag":"text","text":" /status"}
        ]]});
        assert_eq!(parsed("post", command), "/status");
        let question = json!({"content":[[
            {"tag":"at","user_id":"@_user_1","user_name":"Bot"},
            {"tag":"text","text":"2+2=?"}
        ]]});
        assert_eq!(parsed("post", question), "2+2=?");
    }

    #[tokio::test]
    async fn feishu_reassembles_acknowledges_and_recovers_topic_replies() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(dir.path());
        let svc = &core.remote;
        let cfg = json!({"appId":"app","appSecret":"test","remoteEnabled":true,"pairedUserOpenIds":["owner"]});
        svc.persist_channel_settings("feishu", &cfg).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (ack, mut acks) = mpsc::unbounded_channel();
        let app=Router::new()
            .route("/open-apis/auth/v3/tenant_access_token/internal",post(||async{Json(json!({"tenant_access_token":"access","expire":7200}))}))
            .route("/open-apis/bot/v3/info",get(||async{Json(json!({"bot":{"open_id":"bot"}}))}))
            .route("/callback/ws/endpoint",post(move||async move{Json(json!({"code":0,"data":{"URL":format!("ws://{addr}/ws?service_id=10")}}))}))
            .route("/ws",get(move|upgrade:WebSocketUpgrade|async move{
                upgrade.on_upgrade(move|mut socket|async move{
                    use axum::extract::ws::Message::Binary;
                    for (id,mention) in [("ignored","someone"),("om_1","bot"),("om_1","bot")]{
                        let event=json!({"header":{"event_type":"im.message.receive_v1"},"event":{
                            "sender":{"sender_type":"user","sender_id":{"open_id":"owner"}},
                            "message":{"chat_type":"group","chat_id":"chat","message_id":id,"message_type":"text","thread_id":"omt_1","content":json!({"text":"@_user_1 /help"}).to_string(),"mentions":[{"id":{"open_id":mention},"key":"@_user_1"}]}
                        }}).to_string().into_bytes();
                        let (left,right)=event.split_at(12);
                        for (index,part) in [("1",right),("0",left)]{
                            let headers=[("type","event"),("message_id",id),("sum","2"),("seq",index)].into_iter().map(|(k,v)|Header{key:k.into(),value:v.into()}).collect();
                            let frame=Frame{method:1,service:10,headers,payload:part.to_vec(),..Default::default()};
                            socket.send(Binary(frame.encode_to_vec().into())).await.unwrap();
                        }
                        let Some(Ok(Binary(bytes)))=socket.recv().await else{return};
                        let frame=Frame::decode(bytes).unwrap();
                        assert_eq!(serde_json::from_slice::<Value>(&frame.payload).unwrap()["code"],200);
                        ack.send(()).unwrap();
                    }
                    let _=socket.recv().await;
                })
            }))
            .route("/open-apis/im/v1/messages/om_1/reply",post(move|Json(body):Json<Value>|async move{
                tx.send(body).unwrap();
                Json(json!({"code":0,"data":{"message_id":"om_sent"}}))
            }))
            .route("/open-apis/im/v1/messages/om_sent",patch(||async{Json(json!({"code":230001}))}));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let transport = || {
            Transport::new(
                "feishu",
                format!("http://{addr}"),
                cfg.clone(),
                svc.http_client(4).unwrap(),
            )
        };
        svc.launch(transport());
        timeout(Duration::from_secs(8), async {
            for _ in 0..3 {
                acks.recv().await.unwrap()
            }
            let reply = rx.recv().await.unwrap();
            assert_eq!(reply["reply_in_thread"], true);
            let mut bindings = svc.load_bindings("feishu");
            assert_eq!(bindings.len(), 1);
            let b = &mut bindings[0];
            assert_eq!(b.endpoint_key, "feishu:chat:omt_1");
            let assistant = svc
                .sessions
                .append_message(
                    &b.session_id,
                    "assistant",
                    r#"{"text":"long result"}"#,
                    "sent",
                    &json!({"runOutcome":"completed","requestId":"restored"}),
                )
                .unwrap();
            b.reply_to = "om_1".into();
            b.pending = Some(PendingReply {
                assistant: field(&assistant, "id").into(),
                inbound: "om_1".into(),
                timestamp: now_ms() - 660_000,
                actor: String::new(),
                principal: "owner".into(),
            });
            svc.save_bindings("feishu", &bindings).unwrap();
            svc.launch(transport());
            let reply = rx.recv().await.unwrap();
            assert!(field(&reply, "content").contains("long result"), "{reply}");
            for _ in 0..3 {
                acks.recv().await.unwrap()
            }
            let t = svc.transports.lock().unwrap()["feishu"].clone();
            assert!(
                !t.update_card(Some(&("om_sent".into(), Instant::now())), "denied")
                    .await
            );
            assert!(
                !t.update_card(
                    Some(&("om_sent".into(), Instant::now() - Duration::from_secs(550))),
                    "late"
                )
                .await
            );
            assert_eq!(
                svc.deliver_cron("feishu", "feishu:chat:omt_1", "report")
                    .await
                    .unwrap()
                    .as_deref(),
                Some("om_sent")
            );
            assert!(field(&rx.recv().await.unwrap(), "content").contains("report"));
            assert!(rx.try_recv().is_err());
        })
        .await
        .unwrap();
        core.shutdown();
        server.abort();
    }
}
