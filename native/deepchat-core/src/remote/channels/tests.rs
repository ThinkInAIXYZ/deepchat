use super::*;
use crate::scheduler::dispatch_deliveries;
use axum::{
    Json, Router,
    extract::WebSocketUpgrade,
    http::{StatusCode, Uri},
    routing::{get, post},
};

async fn serve(router: Router, listener: tokio::net::TcpListener) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() })
}

#[tokio::test]
async fn discord_and_qq_resume_deduplicate_and_filter_groups() {
    for discord in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(dir.path());
        let svc = &core.remote;
        let channel = if discord { "discord" } else { "qqbot" };
        let cfg = json!({"remoteEnabled":true,"botToken":"test","appId":"app","clientSecret":"test","pairedChannelIds":["7"],"pairedGroupIds":["7"]});
        svc.persist_channel_settings(channel, &cfg).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (ops, mut identified) = mpsc::unbounded_channel();
        let router=Router::new()
            .route("/token",post(||async{Json(json!({"access_token":"access","expires_in":7200}))}))
            .route(if discord{"/gateway/bot"}else{"/gateway"},get(move||async move{Json(json!({"url":format!("ws://{addr}/ws")}))}))
            .route("/{gateway}",get(move|uri:Uri,upgrade:WebSocketUpgrade|async move{
                upgrade.on_upgrade(move|mut socket|async move{
                    use axum::extract::ws::Message::Text;
                    let frame=|v:Value|Text(v.to_string().into());
                    socket.send(frame(json!({"op":10,"d":{"heartbeat_interval":30000}}))).await.unwrap();
                    let Some(Ok(Text(raw)))=socket.recv().await else{return};
                    let identify:Value=serde_json::from_str(&raw).unwrap();
                    let resuming=identify["op"]==6;
                    ops.send((identify,uri.path().to_owned())).unwrap();
                    let message=|id:&str,mention:bool|if discord{
                        json!({"op":0,"t":"MESSAGE_CREATE","s":2,"d":{"id":id,"guild_id":"g","channel_id":"7","content":"<@bot> /status","author":{"id":"user"},"mentions":[{"id":if mention{"bot"}else{"other"}}]}})
                    }else{
                        json!({"op":0,"t":"GROUP_AT_MESSAGE_CREATE","s":2,"d":{"id":id,"group_openid":"7","author":{"member_openid":if mention{"user"}else{""}},"content":"/status"}})
                    };
                    if resuming {
                        for id in ["one","two","two"] {
                            socket.send(frame(message(id,true))).await.unwrap();
                        }
                        socket.send(frame(json!({"op":0,"t":"RESUMED","s":4,"d":{}}))).await.unwrap();
                        let _=socket.recv().await;
                    } else {
                        socket.send(frame(message("early",true))).await.unwrap();
                        socket.send(frame(json!({"op":0,"t":"READY","s":1,"d":{
                            "user":{"id":"bot"},"session_id":"s","resume_gateway_url":format!("ws://{addr}/resume")
                        }}))).await.unwrap();
                        for event in [message("ignored",false),message("one",true),message("one",true)] {
                            socket.send(frame(event)).await.unwrap();
                        }
                        socket.send(frame(json!({"op":7}))).await.unwrap();
                    }
                })
            }))
            .route(if discord{"/channels/7/messages"}else{"/v2/groups/7/messages"},post(move|Json(body):Json<Value>|async move{
                tx.send(body).unwrap();Json(json!({"id":"receipt"}))
            }));
        let server = serve(router, listener).await;
        svc.launch(Transport::new(
            channel,
            format!("http://{addr}"),
            cfg,
            svc.http_client(5),
        ));
        timeout(Duration::from_secs(10), async {
            assert_eq!(identified.recv().await.unwrap().0["op"], 2);
            let first = rx.recv().await.unwrap();
            let (resume, path) = identified.recv().await.unwrap();
            assert_eq!(path, "/resume");
            assert_eq!(resume["op"], 6);
            assert_eq!(resume["d"]["seq"], 2);
            let second = rx.recv().await.unwrap();
            assert_eq!(first["content"], second["content"]);
            if discord {
                assert_eq!(first["allowed_mentions"]["parse"], json!([]))
            } else {
                assert_eq!(first["msg_id"], "one");
                assert_eq!(second["msg_id"], "two")
            }
            assert!(
                timeout(Duration::from_millis(150), rx.recv())
                    .await
                    .is_err()
            );
        })
        .await
        .unwrap();
        let t = svc.transports.lock().unwrap()[channel].clone();
        if !discord {
            let msg = Inbound {
                timestamp: now_ms() - 3_600_001,
                ..Default::default()
            };
            assert!(
                t.send(svc, &msg, None, "late")
                    .await
                    .unwrap_err()
                    .contains("window")
            );
        }
        svc.handle_route(
            "remoteControl.saveChannelSettings",
            &json!({"channel":channel,"settings":{"remoteEnabled":false}}),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(t.cancel.is_cancelled());
        assert_eq!(svc.load_bindings(channel).len(), 1);
        core.shutdown();
        server.abort();
    }
}

#[tokio::test]
async fn ilink_polls_only_the_owner_and_keeps_credentials_out_of_settings() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = crate::tests::make_test_core(dir.path());
    let svc = &core.remote;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let router=Router::new()
        .route("/ilink/bot/getupdates",post(|headers:axum::http::HeaderMap,Json(body):Json<Value>|async move{
            let token=headers["authorization"].to_str().unwrap().strip_prefix("Bearer ").unwrap().to_owned();
            if body["get_updates_buf"]!=""{std::future::pending::<()>().await}
            let msg=|user:&str|json!({"message_type":1,"from_user_id":user,"message_id":1,"context_token":token,"item_list":[{"text_item":{"text":"/help"}}]});
            Json(json!({"ret":0,"msgs":[msg("stranger"),msg("user"),msg("user")],"get_updates_buf":token}))
        }))
        .route("/ilink/bot/sendmessage",post(move|headers:axum::http::HeaderMap,Json(body):Json<Value>|async move{
            assert_eq!(headers["authorization"],format!("Bearer {}",field(&body["msg"],"context_token")));
            tx.send(body["msg"].clone()).unwrap();
            Json(json!({"ret":0}))
        }));
    let server = serve(router, listener).await;
    for aid in ["wx1", "wx2"] {
        let mut cfg = json!({"accountId":aid,"ownerUserId":"user","baseUrl":WEIXIN_ILINK_BASE_URL,"enabled":true});
        let token = format!("token-{aid}");
        svc.store_ilink_login(&cfg, &token).unwrap();
        assert!(
            !svc.setting(&format!("remote.ilink.{aid}"))
                .to_string()
                .contains(&token)
        );
        cfg["botToken"] = json!(token);
        svc.launch(Transport::new(
            ILINK,
            format!("http://{addr}"),
            cfg,
            svc.http_client(4),
        ));
    }
    for _ in 0..2 {
        let msg = timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(msg["to_user_id"], "user");
    }
    assert_eq!(svc.load_bindings(ILINK).len(), 2);
    for aid in ["wx1", "wx2"] {
        assert_eq!(
            decrypt_secret(
                svc.master_key(),
                svc.setting(&format!("remote.cursor.{aid}"))
                    .as_str()
                    .unwrap()
            ),
            format!("token-{aid}")
        );
        assert_eq!(
            svc.deliver_cron(ILINK, &format!("weixin-ilink:{aid}:user"), "report")
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            rx.recv().await.unwrap()["context_token"],
            format!("token-{aid}")
        );
    }
    core.shutdown();
    server.abort();
}

#[tokio::test]
async fn scheduled_delivery_records_acknowledgements_once_and_reports_rejections() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = crate::tests::make_test_core(dir.path());
    let svc = &core.remote;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let router = Router::new().fallback(post(move |uri: Uri, Json(v): Json<Value>| async move {
        tx.send(v.clone()).unwrap();
        match uri.path() {
            "/sendMessage" => (
                StatusCode::OK,
                Json(json!({"ok":true,"result":{"message_id":99}})),
            ),
            "/channels/7/messages" => (StatusCode::OK, Json(json!({"id":"d1"}))),
            "/channels/8/messages" => (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"error":"private payload"})),
            ),
            "/channels/9/messages" => (StatusCode::OK, Json(json!({}))),
            _ => std::future::pending().await,
        }
    }));
    let server = serve(router, listener).await;
    svc.save_telegram_allowlist(&[7]).unwrap();
    let mut targets = vec![];
    for channel in ["telegram", "discord"] {
        let cfg =
            json!({"botToken":"secret","pairedChannelIds":["7","8","9","10"],"remoteEnabled":true});
        svc.persist_channel_settings(channel, &cfg).unwrap();
        let t = Arc::new(Transport::new(
            channel,
            base.clone(),
            cfg,
            svc.http_client(2),
        ));
        svc.transports
            .lock()
            .unwrap()
            .insert(channel.into(), t.clone());
        t.status(svc, "running", None);
        for chat in if channel == "telegram" {
            vec!["7"]
        } else {
            vec!["7", "8", "9", "10"]
        } {
            let key = if channel == "telegram" {
                "telegram:7:42".into()
            } else {
                format!("discord:dm:{chat}")
            };
            svc.bind(
                channel,
                &key,
                chat,
                chat,
                (channel == "telegram").then(|| "42".into()),
                false,
                false,
            )
            .unwrap();
            targets.push(json!({"type":"remote","remoteId":channel,"channelId":key,"mode":if channel=="telegram"{"full"}else{"summary"}}));
        }
    }
    let delivery = json!({"targets":targets});
    let notify = |id: &str, d: &Value, ok| {
        dispatch_deliveries(
            &svc.storage,
            &svc.main_db_handle,
            Some(svc.clone()),
            "job",
            id,
            "Report",
            "sid",
            123,
            d,
            ok,
            &"文".repeat(700),
        )
    };
    for _ in 0..2 {
        notify("run", &delivery, true)
    }
    notify(
        "silent",
        &json!({"targets":targets,"suppressSuccessNotification":true}),
        true,
    );
    notify(
        "silent",
        &json!({"targets":targets,"notifyOnFailure":false}),
        false,
    );
    timeout(Duration::from_secs(8), async {
        loop {
            let v = core
                .handle_route("cronJobs.listDeliveries", &json!({"runId":"run"}), 1)
                .await
                .unwrap();
            if v["deliveries"].as_array().unwrap().len() == 5 {
                let rows = v["deliveries"].as_array().unwrap();
                assert_eq!(rows.len(), 5);
                assert_eq!(rows.iter().filter(|r| r["status"] == "success").count(), 2);
                assert!(rows.iter().any(|r| r["remoteMessageId"] == "99"));
                assert!(rows.iter().any(|r| r["remoteMessageId"] == "d1"));
                for err in ["429", "Missing platform", "timed out"] {
                    assert!(v.to_string().contains(err), "{v}")
                }
                assert!(!v.to_string().contains("private payload"));
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    for _ in 0..5 {
        let body = rx.try_recv().unwrap();
        if body["chat_id"] == 7 {
            assert_eq!(body["message_thread_id"], 42);
            assert!(field(&body, "text").contains("Run ID: run"));
            assert_eq!(field(&body, "text").matches('文').count(), 700);
        } else {
            assert_eq!(field(&body, "content").matches('文').count(), 700)
        }
    }
    assert!(rx.try_recv().is_err());
    let long = "📝文".repeat(1800) + "Final line.";
    dispatch_deliveries(
        &svc.storage,
        &svc.main_db_handle,
        Some(svc.clone()),
        "job",
        "long",
        "Report",
        "sid",
        123,
        &json!({"targets":[targets[1]]}),
        true,
        &long,
    );
    let mut joined = String::new();
    timeout(Duration::from_secs(5), async {
        while !joined.ends_with("Final line.") {
            let msg = rx.recv().await.unwrap();
            let chunk = field(&msg, "content");
            assert!(chunk.encode_utf16().count() <= 1900);
            joined.push_str(chunk);
        }
    })
    .await
    .unwrap();
    assert_eq!(
        joined,
        format!("Scheduled task \"Report\" completed.\n\n{long}")
    );
    svc.handle_route(
        "remoteControl.removeChannelPrincipal",
        &json!({"channel":"discord","principalId":"7"}),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        svc.deliver_cron("discord", "discord:dm:7", "revoked")
            .await
            .is_err()
    );
    assert!(
        svc.deliver_cron("qqbot", "qqbot:c2c:7", "unsupported")
            .await
            .is_err()
    );
    notify("failure", &json!({"targets":[targets[0]]}), false);
    assert!(
        field(
            &timeout(Duration::from_secs(4), rx.recv())
                .await
                .unwrap()
                .unwrap(),
            "text"
        )
        .contains("failed")
    );
    core.shutdown();
    server.abort();
}

#[tokio::test]
async fn qq_truncates_only_overflowing_replies_within_direct_and_group_limits() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = crate::tests::make_test_core(dir.path());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let app = Router::new()
        .route(
            "/token",
            post(|| async { Json(json!({"access_token":"access","expires_in":7200})) }),
        )
        .route(
            "/v2/{kind}/7/messages",
            post(move |Json(body): Json<Value>| async move {
                tx.send(body).unwrap();
                Json(json!({"id":"reply"}))
            }),
        );
    let server = serve(app, listener).await;
    let t = Transport::new("qqbot", base, json!({}), core.remote.http_client(5));
    for (group, max) in [(false, 4), (true, 5)] {
        for overflow in [false, true] {
            let msg = Inbound {
                chat: "7".into(),
                id: "qq".into(),
                group,
                timestamp: now_ms(),
                ..Default::default()
            };
            let mut answer = "a".repeat(1500 * max);
            if overflow {
                answer.push('b')
            }
            t.send(&core.remote, &msg, None, &answer).await.unwrap();
            for i in 1..=max {
                let body = rx.try_recv().unwrap();
                assert_eq!(body["msg_seq"], i);
                let chunk = field(&body, "content");
                assert!(chunk.encode_utf16().count() <= 1500);
                assert_eq!(chunk.contains("DeepChat"), overflow && i == max);
                if !overflow {
                    assert_eq!(chunk.len(), 1500)
                }
            }
            assert!(rx.try_recv().is_err());
        }
    }
    core.shutdown();
    server.abort();
}

#[tokio::test]
async fn delivery_excludes_reasoning_errors_and_other_requests() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = crate::tests::make_test_core(dir.path());
    let sessions = &core.sessions;
    let session = sessions
        .create_session("deepchat", "Delivery", None, "", "", false)
        .unwrap();
    let sid = field(&session, "id");
    let reasoning = json!({"type":"reasoning_content","content":"x".repeat(520)});
    let blocks = json!([reasoning,{"type":"tool_call","content":"private"},{"type":"error","content":"diagnostic"},{"type":"content","content":"FINAL"}]);
    let first = sessions
        .append_message(
            sid,
            "assistant",
            &blocks.to_string(),
            "pending",
            &json!({"requestId":"r"}),
        )
        .unwrap();
    let id = field(&first, "id");
    assert!(
        matches!(sessions.delivery_answer(sid,id).unwrap().1,DeliveryAnswer::Pending(text) if text=="FINAL")
    );
    sessions
        .update_message_content(
            id,
            &blocks.to_string(),
            "sent",
            Some(&json!({"requestId":"r","runOutcome":"completed"})),
        )
        .unwrap();
    sessions
        .append_message(
            sid,
            "assistant",
            "[]",
            "sent",
            &json!({"requestId":"other","runOutcome":"cancelled"}),
        )
        .unwrap();
    assert!(
        matches!(sessions.delivery_answer(sid,id).unwrap().1,DeliveryAnswer::Completed(text) if text=="FINAL")
    );
    let hidden = json!([reasoning]).to_string();
    sessions
        .update_message_content(id, &hidden, "sent", None)
        .unwrap();
    assert!(
        matches!(sessions.delivery_answer(sid,id).unwrap().1,DeliveryAnswer::Completed(text) if text.is_empty())
    );
    core.shutdown();
}

#[tokio::test]
async fn cron_waits_for_the_steered_answer_and_never_publishes_cancelled_turns() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = crate::tests::make_test_core(dir.path());
    let svc = &core.remote;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (requests, mut calls) = mpsc::unbounded_channel();
    let router = Router::new()
        .route(
            "/channels/7/messages",
            post(move |Json(v): Json<Value>| async move {
                tx.send(v).unwrap();
                Json(json!({"id":"accepted"}))
            }),
        )
        .route(
            "/v1/chat/completions",
            post(move || async move {
                let (tx, rx) = oneshot::channel::<String>();
                requests.send(tx).unwrap();
                let text = rx.await.unwrap_or_default();
                let thought =
                    json!({"choices":[{"delta":{"reasoning_content":"secret".repeat(100)}}]});
                let answer = json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}]});
                format!("data: {thought}\n\ndata: {answer}\n\ndata: [DONE]\n\n")
            }),
        );
    let server = serve(router, listener).await;
    let cfg = json!({"botToken":"fixture","pairedChannelIds":["7"],"remoteEnabled":true});
    svc.persist_channel_settings("discord", &cfg).unwrap();
    let t = Arc::new(Transport::new(
        "discord",
        base.clone(),
        cfg,
        svc.http_client(3),
    ));
    svc.transports
        .lock()
        .unwrap()
        .insert("discord".into(), t.clone());
    t.status(svc, "running", None);
    svc.bind("discord", "discord:dm:7", "7", "7", None, false, false)
        .unwrap();
    core.providers.upsert_provider(&json!({"id":"fixture","apiType":"openai-compatible","name":"Fixture","apiKey":"fixture","baseUrl":format!("{base}/v1"),"enable":true,"custom":true}),None).unwrap();
    with_main_db(&svc.storage, &svc.main_db_handle, |conn| {
        conn.execute(
            "INSERT INTO model_status VALUES('fixture-test','fixture','test',1,0)",
            [],
        )
        .unwrap();
        Ok(())
    })
    .unwrap();
    let job=core.handle_route("cronJobs.upsert",&json!({
        "name":"Check","enabled":true,"cronExpr":"0 9 * * *","timezone":"UTC","taskPrompt":"Start",
        "delivery":{"targets":[{"type":"remote","remoteId":"discord","channelId":"discord:dm:7","mode":"summary"}]}
    }),1).await.unwrap();
    timeout(Duration::from_secs(15), async {
        for cancel in [false, true] {
            let started = core
                .handle_route("cronJobs.runNow", &json!({"id":job["job"]["id"]}), 1)
                .await
                .unwrap();
            let sid = field(&started["run"], "sessionId");
            let query = json!({"runId":started["run"]["id"]});
            let first = calls.recv().await.unwrap();
            core.chat
                .steer_active_turn(sid, &json!({"text":"Follow up"}), None)
                .unwrap();
            first.send("PARTIAL".into()).unwrap();
            let second = calls.recv().await.unwrap();
            sleep(Duration::from_millis(400)).await;
            let waiting = core
                .handle_route("cronJobs.getRun", &query, 1)
                .await
                .unwrap();
            assert_eq!(waiting["run"]["status"], "running");
            assert!(rx.try_recv().is_err());
            if cancel {
                let res = core
                    .handle_route("chat.stopStream", &json!({"sessionId":sid}), 1)
                    .await
                    .unwrap();
                assert_eq!(res["stopped"], true);
            }
            let _ = second.send("FINAL".into());
            let run = loop {
                let res = core
                    .handle_route("cronJobs.getRun", &query, 1)
                    .await
                    .unwrap();
                if res["run"]["status"] != "running" {
                    break res["run"].clone();
                }
                sleep(Duration::from_millis(30)).await;
            };
            if cancel {
                assert_eq!(run["status"], "cancelled");
                assert!(run["outputPreview"].is_null());
                let receipts = core
                    .handle_route("cronJobs.listDeliveries", &query, 1)
                    .await
                    .unwrap();
                assert_eq!(receipts["deliveries"], json!([]));
            } else {
                assert_eq!(run["outputPreview"], "FINAL");
                let body = rx.recv().await.unwrap();
                assert_eq!(
                    body["content"],
                    "Scheduled task \"Check\" completed.\n\nFINAL"
                );
            }
            assert!(rx.try_recv().is_err());
        }
    })
    .await
    .unwrap();
    core.shutdown();
    server.abort();
}

#[tokio::test]
async fn remote_questions_and_stop_bypass_the_waiting_turn_without_consuming_the_next() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = crate::tests::make_test_core(dir.path());
    let svc = &core.remote;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let server = serve(Router::new()
        .route("/sendMessage",post(move |Json(v): Json<Value>| async move {
            tx.send(field(&v,"text").to_owned()).unwrap();
            Json(json!({"ok":true,"result":{"message_id":1}}))
        }))
        .route("/v1/chat/completions",post(|Json(body): Json<Value>| async move {
            let last = body["messages"].as_array().unwrap().last().unwrap();
            let text = field(last,"content");
            let frame = if text == "ask" {
                let args=json!({"questions":[
                    {"question":"Targets?", "options":["Logs","Caches","/tmp/a","/tmp/b"], "multiSelect":true,"allowCustom":false},
                    {"question":"Back up?", "options":["Yes","No"]}
                ]}).to_string();
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"same","type":"function",
                    "function":{"name":"ask_user","arguments":args}}]},"finish_reason":"tool_calls"}]})
            } else {
                let result = if last["role"]=="tool" && text.contains("Logs") && text.contains("Caches")
                    && text.contains("only logs") {"answered"}
                    else if last["role"]=="tool" && text.contains("/tmp/a") && text.contains("Yes") {"path answered"}
                    else { text };
                json!({"choices":[{"delta":{"content":result},"finish_reason":"stop"}]})
            };
            format!("data: {frame}\n\ndata: [DONE]\n\n")
        })),listener).await;
    core.providers.upsert_provider(&json!({"id":"fixture","apiType":"openai-compatible","name":"Fixture","apiKey":"fixture","baseUrl":format!("{base}/v1"),"enable":true,"custom":true}),None).unwrap();
    with_main_db(&svc.storage, &svc.main_db_handle, |conn| {
        conn.execute(
            "INSERT INTO model_status VALUES('fixture-test','fixture','test',1,0)",
            [],
        )
        .unwrap();
        Ok(())
    })
    .unwrap();
    svc.save_telegram_allowlist(&[7]).unwrap();
    let t = Arc::new(Transport::new(
        "telegram",
        base,
        json!({}),
        svc.http_client(3),
    ));
    let send = |id: i32, text: &str| {
        t.accept(
            svc,
            Inbound {
                id: id.to_string(),
                chat: "7".into(),
                principal: "7".into(),
                text: text.into(),
                ..Default::default()
            },
        )
        .unwrap()
    };
    timeout(Duration::from_secs(15), async {
        send(1, "ask");
        let prompt = rx.recv().await.unwrap();
        assert!(
            prompt.contains("Question 1: Targets?") && prompt.contains("Question 2: Back up?"),
            "{prompt}"
        );
        let original = svc.load_bindings("telegram")[0].session_id.clone();
        send(10, "/new");
        assert!(rx.recv().await.unwrap().contains("/stop"));
        assert_eq!(svc.load_bindings("telegram")[0].session_id, original);
        send(11, "/status");
        assert!(rx.recv().await.unwrap().contains(&original));
        send(2, "/pending");
        assert_eq!(rx.recv().await.unwrap(), prompt);
        send(3, "1");
        assert_eq!(rx.recv().await.unwrap(), prompt);
        send(4, "1, 2\nonly logs");
        assert_eq!(rx.recv().await.unwrap(), "answered");
        send(5, "ask");
        assert_eq!(rx.recv().await.unwrap(), prompt);
        send(12, "/tmp/a\nYes");
        send(12, "/tmp/a\nYes");
        assert_eq!(rx.recv().await.unwrap(), "path answered");
        send(13, "ask");
        assert_eq!(rx.recv().await.unwrap(), prompt);
        send(6, "next");
        assert_eq!(rx.recv().await.unwrap(), prompt);
        send(7, "/stop");
        send(8, "next");
        let mut replies = [rx.recv().await.unwrap(), rx.recv().await.unwrap()];
        replies.sort();
        assert_eq!(replies, ["Stop requested.", "next"]);
        send(14, "/new");
        assert!(rx.recv().await.unwrap().starts_with("New session:"));
        assert_ne!(svc.load_bindings("telegram")[0].session_id, original);
        assert!(rx.try_recv().is_err());
    })
    .await
    .unwrap();
    core.shutdown();
    server.abort();
}

#[tokio::test]
async fn feishu_preference_save_keeps_queued_messages_and_revocation_blocks_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = crate::tests::make_test_core(dir.path());
    let svc = &core.remote;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, mut calls) = mpsc::unbounded_channel();
    let server = serve(Router::new()
        .route("/v1/chat/completions",post(move |Json(body): Json<Value>| async move {
            let last = body["messages"].as_array().unwrap().last().unwrap();
            let (release, wait) = oneshot::channel::<()>();
            tx.send((last["content"].clone(),release)).unwrap();
            let _ = wait.await;
            "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
        }))
        .fallback(post(|| async {Json(json!({"code":0,"tenant_access_token":"test","data":{"message_id":"sent"}}))})),listener).await;
    core.providers.upsert_provider(&json!({"id":"fixture","apiType":"openai-compatible","name":"Fixture","apiKey":"fixture","baseUrl":format!("{base}/v1"),"enable":true,"custom":true}),None).unwrap();
    with_main_db(&svc.storage, &svc.main_db_handle, |conn| {
        conn.execute(
            "INSERT INTO model_status VALUES('fixture-test','fixture','test',1,0)",
            [],
        )
        .unwrap();
        Ok(())
    })
    .unwrap();
    let mut cfg = svc.persist_channel_settings("feishu",&json!({
        "appId":"app","appSecret":"secret","pairedUserOpenIds":["owner"],"remoteEnabled":true
    })).unwrap();
    let t = Arc::new(Transport::new(
        "feishu",
        base,
        cfg.clone(),
        svc.http_client(3),
    ));
    svc.transports
        .lock()
        .unwrap()
        .insert("feishu".into(), t.clone());
    let send = |id: &str| {
        t.accept(
            svc,
            Inbound {
                id: id.into(),
                chat: "room".into(),
                principal: "owner".into(),
                text: id.into(),
                ..Default::default()
            },
        )
        .unwrap()
    };
    timeout(Duration::from_secs(15), async {
        send("A");
        let (first, release) = calls.recv().await.unwrap();
        assert_eq!(first, "A");
        send("B");
        cfg["enableStreamingCards"] = json!(false);
        svc.handle_route(
            "remoteControl.saveChannelSettings",
            &json!({"channel":"feishu","settings":cfg}),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!t.cancel.is_cancelled());
        send("B");
        release.send(()).unwrap();
        let (next, release) = calls.recv().await.unwrap();
        assert_eq!(next, "B");
        send("C");
        svc.handle_route(
            "remoteControl.removeChannelPrincipal",
            &json!({"channel":"feishu","principalId":"owner"}),
        )
        .await
        .unwrap()
        .unwrap();
        release.send(()).unwrap();
        while !t.queues.lock().unwrap().is_empty() {
            sleep(Duration::from_millis(25)).await;
        }
        assert!(calls.try_recv().is_err());
    })
    .await
    .unwrap();
    core.shutdown();
    server.abort();
}
