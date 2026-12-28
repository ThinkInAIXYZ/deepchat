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
            .route("/ws",get(move|upgrade:WebSocketUpgrade|async move{
                upgrade.on_upgrade(move|mut socket|async move{
                    use axum::extract::ws::Message::Text;
                    let frame=|v:Value|Text(v.to_string().into());
                    socket.send(frame(json!({"op":10,"d":{"heartbeat_interval":30000}}))).await.unwrap();
                    let Some(Ok(Text(raw)))=socket.recv().await else{return};
                    let identify:Value=serde_json::from_str(&raw).unwrap();
                    let resuming=identify["op"]==6;
                    ops.send(identify).unwrap();
                    socket.send(frame(json!({"op":0,"t":if resuming{"RESUMED"}else{"READY"},"s":1,"d":{"user":{"id":"bot"},"session_id":"s"}}))).await.unwrap();
                    let message=|id:&str,mention:bool|if discord{
                        json!({"op":0,"t":"MESSAGE_CREATE","s":2,"d":{"id":id,"guild_id":"g","channel_id":"7","content":"<@bot> /status","author":{"id":"user"},"mentions":[{"id":if mention{"bot"}else{"other"}}]}})
                    }else{
                        json!({"op":0,"t":"GROUP_AT_MESSAGE_CREATE","s":2,"d":{"id":id,"group_openid":"7","author":{"member_openid":if mention{"user"}else{""}},"content":"/status"}})
                    };
                    for event in [message("ignored",false),message("one",true),message("one",true)] {
                        socket.send(frame(event)).await.unwrap();
                    }
                    if resuming{socket.send(frame(message("two",true))).await.unwrap();let _=socket.recv().await;}
                    else{socket.send(frame(json!({"op":7}))).await.unwrap();}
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
            assert_eq!(identified.recv().await.unwrap()["op"], 2);
            let first = rx.recv().await.unwrap();
            let resume = identified.recv().await.unwrap();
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
            assert_eq!(field(&body, "content").matches('文').count(), 500)
        }
    }
    assert!(rx.try_recv().is_err());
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
