use super::*;
use crate::scheduler::{CronNotice, dispatch_deliveries};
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
            svc.http_client(5).unwrap(),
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
            svc.http_client(4).unwrap(),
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
async fn rate_limits_preserve_chat_order_and_stop_with_the_channel() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = crate::tests::make_test_core(dir.path());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    use axum::response::{IntoResponse, Response};
    let (tx, mut rx) = mpsc::unbounded_channel::<(String, oneshot::Sender<Response>)>();
    let router = Router::new().fallback(post(move |Json(v): Json<Value>| async move {
        let text = v["text"].as_str().unwrap_or_else(|| field(&v, "content"));
        let (reply, answer) = oneshot::channel();
        tx.send((text.to_string(), reply)).unwrap();
        answer.await.unwrap()
    }));
    let server = serve(router, listener).await;
    let chat = |id: &str| Inbound {
        chat: id.into(),
        ..Default::default()
    };
    let seven = chat("7");
    let eight = chat("8");
    let success = || {
        (
            StatusCode::OK,
            [("retry-after", "0")],
            Json(json!({"ok":true,"id":"accepted","result":{"message_id":27}})),
        )
            .into_response()
    };
    let limit = |seconds: &str| {
        (StatusCode::TOO_MANY_REQUESTS, [("retry-after",seconds.to_owned())],Json(json!({"ok":false,"error_code":429,"parameters":{"retry_after":seconds.parse::<f64>().unwrap()}}))).into_response()
    };
    timeout(Duration::from_secs(6), async {
        for channel in ["telegram", "discord"] {
            let t = Transport::new(
                channel,
                base.clone(),
                json!({}),
                core.remote.http_client(2).unwrap(),
            );
            let send = |m, text| t.send(&core.remote, m, None, text);
            let (ready, start) = oneshot::channel();
            let requests = async {
                let (text, reply) = rx.recv().await.unwrap();
                assert_eq!(text, "one");
                reply.send(limit("0.1")).unwrap();
                ready.send(()).unwrap();
                let (text, reply) = rx.recv().await.unwrap();
                assert_eq!(text, "other");
                reply.send(success()).unwrap();
                for expected in ["one", "two"] {
                    let (text, reply) = rx.recv().await.unwrap();
                    assert_eq!(text, expected);
                    reply.send(success()).unwrap();
                }
            };
            let later = async {
                start.await.unwrap();
                tokio::try_join!(send(&seven, "two"), send(&eight, "other"))
            };
            let (first, rest, _) = tokio::join!(send(&seven, "one"), later, requests);
            first.unwrap();
            rest.unwrap();
            for (seconds, attempts) in [("61", 1), ("0.001", 4)] {
                let (result, _) = tokio::join!(send(&seven, "limited"), async {
                    for _ in 0..attempts {
                        let (text, reply) = rx.recv().await.unwrap();
                        assert_eq!(text, "limited");
                        reply.send(limit(seconds)).unwrap();
                    }
                });
                assert!(result.unwrap_err().contains("429"));
            }
            let (result, _) = tokio::join!(send(&seven, "stopped"), async {
                let (text, reply) = rx.recv().await.unwrap();
                assert_eq!(text, "stopped");
                reply.send(limit("60")).unwrap();
                sleep(Duration::from_millis(20)).await;
                t.cancel.cancel();
            });
            assert!(result.is_err());
            assert!(rx.try_recv().is_err());
        }
    })
    .await
    .unwrap();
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
            svc.http_client(2).unwrap(),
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
    let report = "文".repeat(700);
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
            if ok {
                CronNotice::Completed(&report)
            } else {
                CronNotice::Failed
            },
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
        CronNotice::Completed(&long),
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
    let t = Transport::new(
        "qqbot",
        base,
        json!({}),
        core.remote.http_client(5).unwrap(),
    );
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
        matches!(sessions.delivery_answer(sid,id).unwrap().1,DeliveryAnswer::Pending { text, .. } if text=="FINAL")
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
                let (tx, rx) = oneshot::channel::<Value>();
                requests.send(tx).unwrap();
                let delta = rx.await.unwrap_or_default();
                let reason = if delta["tool_calls"].is_array() {
                    "tool_calls"
                } else {
                    "stop"
                };
                let thought =
                    json!({"choices":[{"delta":{"reasoning_content":"secret".repeat(100)}}]});
                let answer = json!({"choices":[{"delta":delta,"finish_reason":reason}]});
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
        svc.http_client(3).unwrap(),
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
            first.send(json!({"content":"PARTIAL"})).unwrap();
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
            let _ = second.send(json!({"content":"FINAL"}));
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

        let started = core
            .handle_route("cronJobs.runNow", &json!({"id":job["job"]["id"]}), 1)
            .await
            .unwrap();
        let sid = field(&started["run"], "sessionId");
        let query = json!({"runId":started["run"]["id"]});
        let args = json!({"questions":[{"question":"Which fruit?", "options":["Apple","Plum"]}]});
        calls
            .recv()
            .await
            .unwrap()
            .send(json!({"tool_calls":[{"index":0,"id":"fruit",
            "type":"function","function":{"name":"ask_user","arguments":args.to_string()}}]}))
            .unwrap();
        let waiting = rx.recv().await.unwrap();
        let body = field(&waiting, "content");
        assert!(
            body.contains("waiting") && body.contains("Which fruit?"),
            "{body}"
        );
        sleep(Duration::from_millis(650)).await;
        assert!(rx.try_recv().is_err());
        assert_eq!(
            core.handle_route("cronJobs.getRun", &query, 1)
                .await
                .unwrap()["run"]["status"],
            "running"
        );
        let rows = core.sessions.list_messages(sid, -1).unwrap();
        let response = core
            .handle_route(
                "chat.respondToolInteraction",
                &json!({
                    "sessionId":sid,"messageId":rows.last().unwrap()["id"],"toolCallId":"fruit",
                    "response":{"kind":"question_option","optionLabel":"Plum"}
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(response["resumed"], true);
        calls
            .recv()
            .await
            .unwrap()
            .send(json!({"content":"Finished"}))
            .unwrap();
        assert!(field(&rx.recv().await.unwrap(), "content").contains("completed.\n\nFinished"));
        loop {
            let receipts = core
                .handle_route("cronJobs.listDeliveries", &query, 1)
                .await
                .unwrap();
            let entries = receipts["deliveries"].as_array().unwrap();
            if entries.len() >= 2 {
                assert_eq!(entries.len(), 2);
                assert!(entries.iter().all(|r| r["status"] == "success"));
                break;
            }
            sleep(Duration::from_millis(20)).await;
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
    use std::sync::atomic::{AtomicBool, Ordering};
    let limit = Arc::new(AtomicBool::new(false));
    let next = limit.clone();
    let server = serve(Router::new()
        .route("/sendMessage",post(move |Json(v): Json<Value>| {
            let limited = next.swap(false, Ordering::SeqCst);
            tx.send(field(&v,"text").to_owned()).unwrap();
            async move {
                if limited {
                    (StatusCode::TOO_MANY_REQUESTS, Json(json!({"parameters":{"retry_after":1}})))
                } else {
                    (StatusCode::OK, Json(json!({"ok":true,"result":{"message_id":1}})))
                }
            }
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
        svc.http_client(3).unwrap(),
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
        // An answer during backoff must release the send lock and suppress the retry.
        limit.store(true, Ordering::SeqCst);
        send(5, "ask");
        assert_eq!(rx.recv().await.unwrap(), prompt);
        send(12, "/tmp/a\nYes");
        send(12, "/tmp/a\nYes");
        assert_eq!(rx.recv().await.unwrap(), "path answered");
        limit.store(true, Ordering::SeqCst);
        send(16, "ask");
        assert_eq!(rx.recv().await.unwrap(), prompt);
        let rows = core.sessions.list_messages(&original, -1).unwrap();
        let message = field(rows.last().unwrap(), "id");
        let (_, batch, _) = core.chat.pending_question(&original, message).unwrap();
        let answers = questions::parse(&batch, "/tmp/a\nYes").unwrap();
        let response = core
            .handle_route(
                "chat.respondToolInteraction",
                &json!({
                    "sessionId":original,"messageId":message,"toolCallId":"same",
                    "response":{"kind":"question_option","answers":answers}
                }),
                1,
            )
            .await
            .unwrap();
        assert_eq!(response["resumed"], true);
        assert_eq!(rx.recv().await.unwrap(), "path answered");
        // Stop the initial prompt and any queued reminders during its retry delay.
        limit.store(true, Ordering::SeqCst);
        send(13, "ask");
        assert_eq!(rx.recv().await.unwrap(), prompt);
        send(6, "next");
        send(15, "/pending");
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
        svc.http_client(3).unwrap(),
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

#[tokio::test]
async fn acp_approvals_follow_the_bound_turn_across_app_and_chat_replies() {
    use crate::acp::{
        AcpPermissionDecision, AcpPermissionOption, AcpPermissionPrompt, AcpPromptOutcome,
        AcpPromptStatus,
    };
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = crate::tests::make_test_core(dir.path());
    let svc = &core.remote;
    with_main_db(&svc.storage, &svc.main_db_handle, |db| {
        db.execute("INSERT INTO agents (id,agent_type,source,name,enabled,protected,config_json,created_at,updated_at)
                VALUES ('peer','acp','manual','Peer',1,0,'{}',1,1)", []).unwrap();
        Ok(())
    }).unwrap();
    svc.persist_channel_settings(
        "qqbot",
        &json!({"defaultAgentId":"peer","pairedUserIds":["7"]}),
    )
    .unwrap();
    let (submitted, mut inputs) = mpsc::unbounded_channel();
    core.chat.set_acp_turn_runner(Arc::new(move |req| {
        submitted.send(req.prompt.clone()).unwrap();
        Box::pin(async move {
            let mut decisions = Vec::new();
            if req.prompt == "review" {
                let ask = req.on_permission_request.unwrap();
                for n in 0..5 {
                    let option = |id: &str, kind: &str| AcpPermissionOption {
                        option_id: id.into(),
                        kind: kind.into(),
                        name: id.into(),
                    };
                    let mut options = match n {
                        0 | 1 => vec![
                            option("edit-A", "allow_once"),
                            option("edit-B", "allow_once"),
                            option("no", "reject_once"),
                        ],
                        2 => vec![option("yes", "allow_always"), option("no", "reject_always")],
                        3 => vec![option("yes", "allow_once"), option("no", "reject_always")],
                        _ => vec![option("yes", "allow_always"), option("no", "reject_once")],
                    };
                    if n == 1 {
                        options.reverse();
                    }
                    let decision = ask(AcpPermissionPrompt {
                        local_session_id: req.local_session_id.clone(),
                        remote_session_id: "peer".into(),
                        agent_id: "peer".into(),
                        request_id: json!(n),
                        tool_call_id: "same".into(),
                        title: "Edit".into(),
                        kind: Some("edit".into()),
                        command: None,
                        raw_input: match n {
                            1 => None,
                            3 => Some(json!({"line": 42})),
                            _ => Some(json!({"oldText":"Draft","newText":"Final"})),
                        },
                        content: if matches!(n, 1 | 3) {
                            vec![json!({
                                "type":"diff", "path":"report.txt", "oldText":"Draft",
                                "newText":"Final", "_meta":{"marker":"private-metadata"}
                            })]
                        } else {
                            vec![]
                        },
                        locations: vec!["report.txt".into()],
                        options,
                    })
                    .await;
                    decisions.push(match decision {
                        AcpPermissionDecision::AllowOnce => "allowed",
                        AcpPermissionDecision::RejectOnce => "denied",
                        _ => "cancelled",
                    });
                }
            }
            Ok(AcpPromptOutcome {
                text: if decisions.is_empty() {
                    req.prompt
                } else {
                    decisions.join(" ")
                },
                status: AcpPromptStatus::Completed,
                stop_reason: "end_turn".into(),
                error: None,
                stderr_summary: None,
                diagnostic_detail: None,
                remote_session_id: "peer".into(),
                resumed: false,
                resume_notice: None,
            })
        })
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let server = serve(
        Router::new()
            .route(
                "/token",
                post(|| async { Json(json!({"access_token":"access","expires_in":7200})) }),
            )
            .route(
                "/v2/users/7/messages",
                post(move |Json(body): Json<Value>| async move {
                    tx.send(body).unwrap();
                    Json(json!({"id":"reply"}))
                }),
            ),
        listener,
    )
    .await;
    let t = Arc::new(Transport::new(
        "qqbot",
        base,
        json!({}),
        svc.http_client(5).unwrap(),
    ));
    let send = |id: &str, actor: &str, text: &str| {
        t.accept(
            svc,
            Inbound {
                id: id.into(),
                chat: "7".into(),
                principal: "7".into(),
                actor: actor.into(),
                timestamp: now_ms(),
                text: text.into(),
                ..Default::default()
            },
        )
        .unwrap();
    };
    let code = |v: &Value| {
        field(v, "content")
            .split_once("Reply with ")
            .unwrap()
            .1
            .split_whitespace()
            .nth(1)
            .unwrap()[..10]
            .to_string()
    };
    timeout(Duration::from_secs(12), async {
        send("a", "owner", "review");
        send("b", "owner", "next");
        assert_eq!(inputs.recv().await.unwrap(), "review");
        let sid = svc.load_bindings("qqbot")[0].session_id.clone();
        let mut last = String::new();
        for seq in 1..=4 {
            let part = rx.recv().await.unwrap();
            assert!(
                field(&part, "content").contains("Permission Required"),
                "{part}"
            );
            assert_eq!(part["msg_id"], "a");
            assert_eq!(part["msg_seq"], seq);
            let text = field(&part, "content");
            if seq == 3 {
                assert!(text.contains("Review the full request in DeepChat"));
                assert!(!text.contains("ALLOW") && !text.contains("DENY"));
                send("app", "owner", &format!("ALLOW {last}"));
                assert_eq!(field(&rx.recv().await.unwrap(), "content"), text);
            } else {
                assert!(
                    text.contains("report.txt") && text.contains("Draft") && text.contains("Final")
                );
                assert!(!text.contains("private-metadata"));
                if seq == 4 {
                    assert!(text.contains(r#""line":42"#));
                }
                assert_eq!(text.contains("ALLOW "), seq == 4);
                assert_eq!(text.contains("DENY "), seq < 3);
                assert_ne!(last, code(&part));
                last = code(&part);
                if seq < 3 {
                    send(
                        &format!("ambiguous-{seq}"),
                        "owner",
                        &format!("ALLOW {last}"),
                    );
                    assert!(field(&rx.recv().await.unwrap(), "content").contains("did not match"));
                }
            }
            assert_eq!(text.contains("send /status"), seq == 4);
            let mid = core.chat.active_acp_message(&sid).unwrap();
            let response = core
                .handle_route(
                    "chat.respondToolInteraction",
                    &json!({
                        "sessionId":sid, "messageId":mid,"toolCallId":"same",
                        "response":{"kind":"permission","granted":seq == 4,"cancelled":seq == 3}
                    }),
                    1,
                )
                .await
                .unwrap();
            assert_eq!(response["resumed"], true);
        }
        send("c", "owner", "/pending");
        let fifth = loop {
            let reply = rx.recv().await.unwrap();
            if field(&reply, "content").contains("Permission Required") {
                break reply;
            }
            assert!(field(&reply, "content").contains("No pending"));
        };
        let current = code(&fifth);
        assert!(!field(&fifth, "content").contains("ALLOW "));
        assert_ne!(current, last);
        send("d", "owner", &format!("DENY {last}"));
        assert!(field(&rx.recv().await.unwrap(), "content").contains("did not match"));
        send("unsupported", "owner", &format!("ALLOW {current}"));
        assert!(field(&rx.recv().await.unwrap(), "content").contains("did not match"));
        send("e", "other", &format!("ALLOW {current}"));
        assert!(field(&rx.recv().await.unwrap(), "content").contains("not awaiting"));
        assert!(inputs.try_recv().is_err());
        send("f", "owner", &format!("DENY {current}"));
        let done = rx.recv().await.unwrap();
        assert_eq!(
            field(&done, "content"),
            "denied denied cancelled allowed denied"
        );
        assert_eq!(done["msg_id"], "f");
        assert_eq!(done["msg_seq"], 1);
        assert_eq!(inputs.recv().await.unwrap(), "next");
        let next = rx.recv().await.unwrap();
        assert_eq!(field(&next, "content"), "next");
        assert_eq!(next["msg_id"], "b");
        assert!(inputs.try_recv().is_err());
    })
    .await
    .unwrap();
    t.cancel.cancel();
    core.shutdown();
    server.abort();
}

fn split_reply(text: &str, limit: usize, fences: bool) -> Vec<String> {
    let mut split = MessageSplit::new(fences);
    let (mut rest, mut messages) = (text, Vec::new());
    while !rest.is_empty() {
        let message;
        let before = rest.len();
        (message, rest) = split.next(rest, limit, char::len_utf16);
        assert!(rest.len() < before);
        assert!(message.encode_utf16().count() <= limit, "{message:?}");
        if !message.is_empty() {
            messages.push(message.into_owned());
        }
    }
    messages
}

#[test]
fn long_replies_break_at_lines_and_words() {
    assert_eq!(
        split_reply("one two\nthree four five\nsix", 14, true),
        ["one two\n", "three four ", "five\nsix"]
    );
    assert_eq!(
        split_reply("alpha beta gamma delta", 12, true),
        ["alpha beta ", "gamma delta"]
    );
    // Without a place to break, in the middle, but not in a character.
    assert_eq!(split_reply("📝📝📝", 3, true), ["📝", "📝", "📝"]);
    // A reply that fits is sent as it is, also with an open block.
    assert_eq!(split_reply("```\na", 6, true), ["```\na"]);
}

#[test]
fn a_code_block_goes_on_in_the_next_message() {
    assert_eq!(
        split_reply(
            "Run:\n```rust\nlet a = 1;\nlet b = 2;\n```\nDone.",
            30,
            true
        ),
        [
            "Run:\n```rust\nlet a = 1;\n```",
            "```rust\nlet b = 2;\n```\nDone."
        ]
    );
    // The closing line isn't left for a message of its own.
    assert_eq!(
        split_reply("```\naaaa\nbbbb\n```\nThe rest of it", 17, true),
        ["```\naaaa\nbbbb\n```", "The rest of it"]
    );
    // Nor does a block begin at the end of a message.
    assert_eq!(
        split_reply("Some words here\n```sh\nls -la\n```", 24, true),
        ["Some words here\n", "```sh\nls -la\n```"]
    );
    // A line of code longer than a message, and a fence inside of a longer one.
    assert_eq!(
        split_reply("~~~~\n```\nabcdefghijklmnopqrstuvwx\n~~~~", 26, true),
        ["~~~~\n```\nabcdefghijkl\n~~~~", "~~~~\nmnopqrstuvwx\n~~~~"]
    );
    // In an indented block, the rest of a line keeps its own spaces.
    let code = "a".repeat(20);
    assert_eq!(
        split_reply(&format!("   ```\n   {code}    b\n   ```"), 38, true),
        [
            format!("   ```\n   {code} \n   ```"),
            "   ```\n      b\n   ```".into()
        ]
    );
    assert_eq!(
        render_telegram_html("   ```\n      b\n   ```"),
        "<pre>   b</pre>"
    );
    // Backticks at the end of such a line don't close the block in the next message.
    assert_eq!(
        split_reply("```\nabcdefghijklmnop ```\nlet\n```", 24, true),
        ["```\nabcdefghijklmno\n```", "```\np ```\nlet\n```"]
    );
    assert_eq!(
        split_reply("```\naaaa\nbbbb\n```", 12, false),
        ["```\naaaa\n", "bbbb\n```"]
    );
}

#[test]
fn a_mark_within_a_line_does_not_begin_a_message() {
    // Telegram would show the second message as code, without the marker.
    for mark in ["```rust", "~~~", "# Title", "- an item"] {
        let text = format!("{}Use {mark}\nfor Rust examples.", "word ".repeat(798));
        let messages = split_reply(&text, text.find(mark).unwrap() + 1, true);
        assert_eq!(messages.len(), 2);
        assert!(messages[1].starts_with("Use "), "{:?}", messages[1]);
        let html = messages.iter().map(|m| render_telegram_html(m));
        assert_eq!(html.collect::<String>(), text);
    }
    // The same where there is no space to break at.
    for mark in [
        "```rust\nfor Rust examples.",
        ">output.txt",
        "# Title",
        "- an item",
        "| a cell",
        "---",
    ] {
        let text = format!("{}{mark}", "文".repeat(3996));
        let messages = split_reply(&text, 3996, true);
        assert_eq!(messages.len(), 2);
        assert_eq!(
            render_telegram_html(&messages[1]),
            format!("文{}", mark.replace('>', "&gt;"))
        );
    }
    // An option of a command is no list, so the command stays in one piece.
    let text = format!(
        "{}\n{} --help>output.txt",
        "x".repeat(3950),
        "文".repeat(3993)
    );
    let messages = split_reply(&text, 4000, true);
    assert_eq!(
        render_telegram_html(messages.last().unwrap()),
        "--help&gt;output.txt"
    );
    // A line of nothing but marks is still split.
    for mark in [">", "-", "|", "`"] {
        assert_eq!(
            split_reply(&mark.repeat(900), 400, true).concat(),
            mark.repeat(900)
        );
    }
}

#[test]
fn a_line_of_code_cut_after_backticks_does_not_close_its_block() {
    // Cut at a space, in the middle of the spaces, and where a mark would begin the next message.
    for (spaces, code) in [(2500, "x"), (9000, "x"), (3980, "x# y ")] {
        let text = format!("```\n```{}{}\n```", " ".repeat(spaces), code.repeat(3000));
        let messages = split_reply(&text, 4000, true);
        let mut shown = 0;
        for message in &messages {
            let html = render_telegram_html(message);
            let (_, rest) = html.split_once("<pre>").unwrap();
            let (inside, after) = rest.split_once("</pre>").unwrap();
            assert_eq!(after.trim(), "", "{after:?}");
            shown += inside.matches('x').count();
        }
        assert_eq!(shown, 3000);
    }
    // The line that does close the block may be cut.
    let text = format!("```\na\n```{}\nDone.", " ".repeat(5000));
    let messages = split_reply(&text, 4000, true);
    assert_eq!(messages.last().unwrap().trim(), "Done.");
}

#[test]
fn split_replies_keep_their_text_and_each_closes_its_blocks() {
    let lines = [
        "A line of text with several words in it.",
        "",
        "```rust",
        "    let value = compute(&input);",
        "```",
        "文字📝",
        "~~~",
        "averylongwordwithoutanyplacetobreakitapartinthemiddle",
        "```                                        `more`",
    ];
    let mut seed = 7u64;
    for limit in [60, 75, 120] {
        for _ in 0..400 {
            let text = (0..30)
                .map(|_| {
                    seed = seed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    lines[(seed >> 33) as usize % lines.len()]
                })
                .collect::<Vec<_>>()
                .join("\n");
            let messages = split_reply(&text, limit, true);
            let last = messages.len() - 1;
            let mut joined = String::new();
            for (i, message) in messages.iter().enumerate() {
                let (open, _) = MessageSplit::new(true).open_after(message);
                assert!(i == last || open.is_none(), "{text:?}\n{message:?}");
                joined.push_str(message);
            }
            // Apart from the lines of the fences, nothing is lost, doubled or moved.
            let plain = |s: &str| {
                s.replace("```rust", "")
                    .replace("```", "")
                    .replace("~~~", "")
                    .replace('`', "")
                    .split_whitespace()
                    .collect::<String>()
            };
            assert_eq!(plain(&joined), plain(&text));
        }
    }
}

#[tokio::test]
async fn long_telegram_and_discord_replies_keep_code_blocks_formatted() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = crate::tests::make_test_core(dir.path());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let discord = tx.clone();
    let app = Router::new()
        .route(
            "/sendMessage",
            post(move |Json(body): Json<Value>| async move {
                tx.send(body).unwrap();
                Json(json!({"ok":true,"result":{"message_id":1}}))
            }),
        )
        .route(
            "/channels/7/messages",
            post(move |Json(body): Json<Value>| async move {
                discord.send(body).unwrap();
                Json(json!({"id":"1"}))
            }),
        );
    let server = serve(app, listener).await;
    let code = (0..300)
        .map(|i| format!("    let value_{i} = {i};\n"))
        .collect::<String>();
    let answer = format!("Here it is:\n\n```rust\n{code}```\n\nThat is all.");
    for (channel, key, open, close) in [
        (
            "telegram",
            "text",
            "<pre><code class=\"language-rust\">",
            "</code></pre>",
        ),
        ("discord", "content", "```rust\n", ";\n```"),
    ] {
        let t = Transport::new(
            channel,
            base.clone(),
            json!({}),
            core.remote.http_client(5).unwrap(),
        );
        let msg = Inbound {
            chat: "7".into(),
            ..Default::default()
        };
        t.send(&core.remote, &msg, None, &answer).await.unwrap();
        let mut count = 0;
        let mut lines = 0;
        while let Ok(body) = rx.try_recv() {
            let text = field(&body, key);
            assert_eq!(text.matches(open).count(), 1, "{channel}: {text}");
            assert_eq!(text.matches(close).count(), 1, "{channel}: {text}");
            for line in text.lines().filter(|l| l.contains("value_")) {
                assert!(
                    line.ends_with(';') || line.ends_with(";</code></pre>"),
                    "{line}"
                );
                lines += 1;
            }
            count += 1;
        }
        assert!(count > 1);
        assert_eq!(lines, 300, "{channel}");
    }
    core.shutdown();
    server.abort();
}
