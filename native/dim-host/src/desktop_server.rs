use crate::desktop_chat::Chat;
use crate::desktop_compaction::Compactions;
use crate::desktop_events::{EventWatch, WatchRegistry, event_notice};
use crate::desktop_protocol::{self, ErrorCode, Request, Response, Session, Token};
use dim_agent_runtime::{
    QueryOrder, QueryOrderKey, QueryOutput, QueryPage, QuerySelect, QuerySpec, QueryValue,
    TimelineKey, TimelineQueryDirection, TimelineReadScope, TimelineReadSegment, TimelineStore,
};
use dim_app_server::{AgentIndex, provider::ProviderService, storage::SessionStore};
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, TypeKey};
use std::{
    io::{self, Read},
    num::NonZeroU64,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

/// Standalone probe entry: `desktop-server --socket <path>`.
/// The first stdin line is the capability token; closing stdin shuts the host down.
pub fn probe_main(mut args: impl Iterator<Item = String>) -> i32 {
    let (Some(flag), Some(path), None) = (args.next(), args.next(), args.next()) else {
        eprintln!("desktop-server requires --socket <path>");
        return 2;
    };
    if flag != "--socket" {
        eprintln!("desktop-server requires --socket <path>");
        return 2;
    }
    let Some(token) = read_token() else {
        eprintln!("Invalid desktop capability authentication");
        return 2;
    };
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("desktop-server runtime failed: {error}");
            return 1;
        }
    };
    let shutdown = CancellationToken::new();
    let stdin_shutdown = shutdown.clone();
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        stdin_shutdown.cancel();
    });
    match runtime.block_on(serve_unix(path, Arc::new(token), shutdown)) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("desktop-server failed: {error}");
            1
        }
    }
}

pub(crate) fn read_token() -> Option<Token> {
    let mut line = [0; 65];
    io::stdin().read_exact(&mut line).ok()?;
    Token::parse(&line)
}

pub(crate) struct Launch {
    pub path: PathBuf,
    pub product_home: PathBuf,
    pub token: Arc<Token>,
}

pub(crate) static LAUNCH: OnceLock<Launch> = OnceLock::new();

pub(crate) struct RuntimeListener(
    pub Arc<WatchRegistry>,
    pub Arc<Compactions>,
    pub Arc<crate::desktop_workspace_tool::WorkspaceApprovals>,
);

impl DynPlugin for RuntimeListener {
    fn name(&self) -> &str {
        "DeepChatDesktopSocket"
    }

    fn injects(&self) -> Vec<TypeKey> {
        vec![
            TypeKey::of::<SessionStore>(),
            TypeKey::of::<dim_app_server::DesktopRuntime>(),
            TypeKey::of::<dim_app_server::settings::SettingsService>(),
            TypeKey::of::<ProviderService>(),
            TypeKey::of::<AgentIndex>(),
        ]
    }

    fn apply<'a>(&'a self, ctx: &'a rutis::Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let launch = LAUNCH.get().expect("desktop listener launch configuration");
            let store = ctx.require::<SessionStore>()?;
            let failure = |_: io::Error| {
                rutis::Error::from(rutis::host::ErrorKind::PluginFailed(
                    "Could not open private desktop socket".into(),
                ))
            };
            check_private_parent(&launch.path).map_err(failure)?;
            let (listener, file) = bind(&launch.path).map_err(failure)?;
            let shutdown = ctx.cancellation_token();
            let stop = shutdown.clone();
            let token = launch.token.clone();
            let events = RuntimeEvents {
                registry: self.0.clone(),
                store: store.timeline_store(),
            };
            let chat = Chat {
                #[cfg(target_os = "macos")]
                product_home: launch.product_home.clone(),
                runtime: ctx.require::<dim_app_server::DesktopRuntime>()?,
                archives: launch.product_home.join("native-preview-archives"),
                agent_settings: launch.product_home.join("native-agent-settings.json"),
                generations: Arc::new(tokio::sync::RwLock::new(())),
                watches: self.0.clone(),
                chat_mutations: Arc::new(tokio::sync::Mutex::new(())),
                compactions: self.1.clone(),
                workspace: self.2.clone(),
                settings: ctx.require::<dim_app_server::settings::SettingsService>()?,
                providers: ctx.require::<ProviderService>()?,
                index: ctx.require::<AgentIndex>()?,
                store,
            };
            let task = tokio::spawn(async move {
                let _file = file;
                accept_connections(listener, token, shutdown, Some(events), Some(chat)).await
            });
            ctx.effect(move || async move {
                stop.cancel();
                let _ = task.await;
                Ok(())
            })?;
            Ok(Effect::Done)
        })
    }
}

#[derive(Clone)]
struct RuntimeEvents {
    registry: Arc<WatchRegistry>,
    store: Arc<dyn TimelineStore>,
}

struct SocketFile {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Drop for SocketFile {
    fn drop(&mut self) {
        if std::fs::symlink_metadata(&self.path).is_ok_and(|metadata| {
            metadata.file_type().is_socket()
                && metadata.dev() == self.device
                && metadata.ino() == self.inode
        }) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

async fn serve_unix(
    socket_path: impl AsRef<Path>,
    token: Arc<Token>,
    shutdown: CancellationToken,
) -> io::Result<()> {
    let (listener, _file) = bind(socket_path.as_ref())?;
    accept_connections(listener, token, shutdown, None, None).await
}

fn bind(socket_path: &Path) -> io::Result<(UnixListener, SocketFile)> {
    if socket_path.as_os_str().len() >= 104 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "desktop socket path is too long",
        ));
    }
    match std::fs::symlink_metadata(socket_path) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "desktop socket path already exists",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(socket_path)?;
    let metadata = std::fs::symlink_metadata(socket_path)?;
    let file = SocketFile {
        path: socket_path.to_owned(),
        device: metadata.dev(),
        inode: metadata.ino(),
    };
    std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
    Ok((listener, file))
}

fn check_private_parent(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|_| path.is_absolute())
        .ok_or(io::ErrorKind::InvalidInput)?;
    let metadata = std::fs::symlink_metadata(parent)?;
    if !metadata.is_dir() || metadata.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

async fn accept_connections(
    listener: UnixListener,
    token: Arc<Token>,
    shutdown: CancellationToken,
    events: Option<RuntimeEvents>,
    chat: Option<Chat>,
) -> io::Result<()> {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = connections.join_next(), if !connections.is_empty() => {},
            accepted = listener.accept(), if connections.len() < 128 => {
                let (stream, _) = accepted?;
                let token = token.clone();
                let events = events.clone();
                let chat = chat.clone();
                connections.spawn(async move { let _ = handle_connection(stream, &token, events, chat).await; });
            }
        }
    }
    connections.shutdown().await;
    Ok(())
}

async fn handle_connection(
    mut stream: UnixStream,
    token: &Token,
    events: Option<RuntimeEvents>,
    chat: Option<Chat>,
) -> io::Result<()> {
    let mut session = Session::new(token, events.is_some());
    let first = tokio::time::timeout(IO_TIMEOUT, read_frame(&mut stream)).await??;
    let mut request = first;
    loop {
        let (response, close) = match request {
            Request::Subscribe {
                request_id,
                session_id,
                branch_id,
                after_sequence,
                generation,
            } if session.can_subscribe() => {
                let events = events.as_ref().expect("event-enabled session");
                let subscription = tokio::time::timeout(IO_TIMEOUT, async {
                    let chat = chat.as_ref().ok_or("Desktop conversation unavailable")?;
                    // Register the watch under the same guard that pins the binding.
                    let _generation = chat.generations.read().await;
                    let (_, session_id) =
                        chat.resolve_conversation(&session_id, generation).await?;
                    chat.authorize_subscription(&session_id, &branch_id)
                        .await
                        .map_err(|_| "Desktop conversation unavailable")?;
                    let key = TimelineKey {
                        session_id,
                        branch_id,
                    };
                    let (watch, head) = events.subscribe(&key, after_sequence).await?;
                    Ok((key, watch, head))
                })
                .await
                .unwrap_or(Err("The desktop subscription timed out."));
                match subscription {
                    Ok((key, watch, head)) => {
                        return stream_events(
                            stream,
                            &*events.store,
                            key,
                            watch,
                            request_id,
                            after_sequence,
                            head,
                        )
                        .await;
                    }
                    Err(message) => (invalid_request(message), false),
                }
            }
            Request::Chat {
                request_id,
                action,
                generation,
            } if chat.is_some()
                && (session.can_chat(&action, generation) || session.reads_one_mcp_catalog(&action)) =>
            {
                let one_read = session.reads_one_mcp_catalog(&action);
                let result_kind = action.result_kind();
                let operation = chat
                    .as_ref()
                    .unwrap()
                    .execute(&request_id, action, generation);
                let result = if one_read {
                    let Some(result) = catalog_while_connected(&mut stream, operation).await else {
                        return Ok(());
                    };
                    result
                } else {
                    operation.await
                };
                let response = match result {
                    Ok(result) => Response::ChatResult {
                        request_id,
                        result_kind,
                        result,
                    },
                    Err(message) => Response::Error {
                        code: ErrorCode::ChatFailed,
                        message: message.into(),
                    },
                };
                (response, one_read)
            }
            other => session.dispatch(other),
        };
        write_frame(&mut stream, &response).await?;
        if close {
            return Ok(());
        }
        request = read_frame(&mut stream).await?;
    }
}

/// The one-shot catalog scope has no next frame. EOF, a read error, or pipelined data
/// releases the pending query and its cancellation guard. Legacy streams can half-close
/// or pipeline requests, so only the explicitly negotiated catalog read uses this race.
async fn catalog_while_connected<T>(
    stream: &mut UnixStream,
    query: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        biased;
        _ = stream.read_u8() => None,
        result = query => Some(result),
    }
}

const REPLAY_WINDOW: u64 = 4096;
const PAGE_EVENTS: u64 = 128;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

fn invalid_request(message: &str) -> Response {
    Response::Error {
        code: ErrorCode::InvalidRequest,
        message: message.into(),
    }
}

impl RuntimeEvents {
    async fn subscribe(
        &self,
        key: &TimelineKey,
        after: u64,
    ) -> Result<(EventWatch, u64), &'static str> {
        // Register before reading the durable head so a commit racing the read is not lost.
        let watch = self
            .registry
            .watch(key.clone())
            .ok_or("Too many desktop subscriptions")?;
        let head = self
            .store
            .head(key)
            .await
            .map_err(|_| "Desktop branch unavailable")?;
        if after > head || after == u64::MAX {
            return Err("Desktop event cursor is ahead of the branch");
        }
        Ok((watch, head))
    }
}

async fn stream_events(
    mut stream: UnixStream,
    store: &dyn TimelineStore,
    key: TimelineKey,
    mut watch: EventWatch,
    request_id: String,
    after: u64,
    mut head: u64,
) -> io::Result<()> {
    let subscription_id = watch.id.to_string();
    let mut next = after + 1;
    let subscribed = Response::Subscribed {
        request_id,
        subscription_id: subscription_id.clone(),
        next_sequence: next,
    };
    let invalidated = watch.invalidated.clone();
    tokio::select! {
        biased;
        _ = invalidated.cancelled() => return Ok(()),
        result = write_frame(&mut stream, &subscribed) => result?,
    };
    let (mut reader, mut writer) = stream.split();
    loop {
        // Retain the read future across outgoing pages: dropping a partial read
        // would lose the frame boundary if a client sends unsubscribe in fragments.
        let incoming = read_frame(&mut reader);
        tokio::pin!(incoming);
        let request = loop {
            let outgoing = async {
                while next > head {
                    watch.sequence.changed().await.map_err(io::Error::other)?;
                    head = head.max(*watch.sequence.borrow_and_update());
                }
                head = head.max(*watch.sequence.borrow_and_update());
                let oldest = head.saturating_sub(REPLAY_WINDOW - 1).max(1);
                if next < oldest {
                    let from = next;
                    next = oldest;
                    return Ok(vec![Response::Gap {
                        subscription_id: subscription_id.clone(),
                        from_sequence: from,
                        to_sequence: oldest - 1,
                    }]);
                }
                let through = head.min(next.saturating_add(PAGE_EVENTS - 1));
                let events = read_events(store, &key, &subscription_id, next, through).await?;
                next = through + 1;
                Ok::<_, io::Error>(events)
            };
            tokio::select! {
                biased;
                _ = invalidated.cancelled() => return Ok(()),
                request = &mut incoming => break request?,
                responses = outgoing => {
                    // Bound the whole page: a stalled peer is disconnected rather than
                    // keeping its subscription alive on partial progress indefinitely.
                    let responses = responses?;
                    tokio::select! {
                        biased;
                        _ = invalidated.cancelled() => return Ok(()),
                        result = tokio::time::timeout(IO_TIMEOUT, async {
                            for response in responses {
                                if invalidated.is_cancelled() {
                                    break;
                                }
                                writer.write_all(&desktop_protocol::encode(&response)?).await?;
                            }
                            Ok::<_, io::Error>(())
                        }) => result??,
                    }
                }
            }
        };
        match request {
            Request::Unsubscribe {
                request_id,
                subscription_id: id,
            } if id == subscription_id => {
                drop(watch);
                return write_frame(
                    &mut writer,
                    &Response::Unsubscribed {
                        request_id,
                        subscription_id,
                    },
                )
                .await;
            }
            Request::Unsubscribe { .. } => {
                write_frame(
                    &mut writer,
                    &invalid_request("Unknown desktop subscription"),
                )
                .await?;
            }
            _ => {
                write_frame(
                    &mut writer,
                    &invalid_request("Only unsubscribe is accepted on an event stream"),
                )
                .await?
            }
        }
    }
}

async fn read_events(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    subscription_id: &str,
    from: u64,
    through: u64,
) -> io::Result<Vec<Response>> {
    let failure = || io::Error::other("Desktop event replay unavailable");
    let scope = TimelineReadScope {
        key: key.clone(),
        through,
        segments: vec![TimelineReadSegment {
            branch_id: key.branch_id.clone(),
            from,
            through,
            stored_through: through,
            tail: vec![],
        }],
    };
    let query = QuerySpec {
        filter: None,
        select: QuerySelect::Fields {
            fields: ["sequence", "id", "create_at", "kind"]
                .map(str::to_owned)
                .into(),
        },
        group_by: vec![],
        pick: None,
        order_by: vec![QueryOrder {
            key: QueryOrderKey::Position,
            direction: TimelineQueryDirection::Ascending,
        }],
    };
    let page = QueryPage {
        limit: NonZeroU64::new(PAGE_EVENTS).unwrap(),
        after: None,
    };
    let result = store
        .query(&scope, &query, Some(&page))
        .await
        .map_err(|_| failure())?;
    let QueryOutput::Rows { rows } = result.result else {
        return Err(failure());
    };
    if rows.len() as u64 != through - from + 1 || result.next.is_some() {
        return Err(failure());
    }
    rows.into_iter()
        .zip(from..=through)
        .map(|(row, sequence)| {
            let [
                QueryValue::Value { value: seq },
                QueryValue::Value { value: id },
                QueryValue::Value { value: create_at },
                QueryValue::Value { value: kind },
            ] = row.values.as_slice()
            else {
                return Err(failure());
            };
            if seq.as_u64() != Some(sequence) {
                return Err(failure());
            }
            let notice = event_notice(
                id.as_str().ok_or_else(failure)?,
                sequence,
                create_at.as_u64().ok_or_else(failure)?,
                kind.as_str().ok_or_else(failure)?,
            );
            Ok(Response::Event {
                subscription_id: subscription_id.into(),
                sequence,
                event: notice,
            })
        })
        .collect()
}

async fn read_frame(stream: &mut (impl AsyncReadExt + Unpin)) -> io::Result<Request> {
    let length = desktop_protocol::check_length(stream.read_u32().await?)?;
    let mut payload = vec![0; length];
    stream.read_exact(&mut payload).await?;
    desktop_protocol::decode_payload(&payload)
}

async fn write_frame(
    stream: &mut (impl AsyncWriteExt + Unpin),
    value: &Response,
) -> io::Result<()> {
    tokio::time::timeout(
        IO_TIMEOUT,
        stream.write_all(&desktop_protocol::encode(value)?),
    )
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_protocol::{HandshakeRequest, HandshakeResponse, PROTOCOL_VERSION};

    fn socket_path() -> std::path::PathBuf {
        std::path::PathBuf::from(format!("/tmp/dc-{}.sock", uuid::Uuid::new_v4().simple()))
    }

    async fn send<T: serde::Serialize>(stream: &mut UnixStream, value: &T) {
        let payload = serde_json::to_vec(value).unwrap();
        stream.write_u32(payload.len() as u32).await.unwrap();
        stream.write_all(&payload).await.unwrap();
    }

    async fn receive<T: for<'de> serde::Deserialize<'de>>(stream: &mut UnixStream) -> T {
        let length = stream.read_u32().await.unwrap() as usize;
        let mut payload = vec![0; length];
        stream.read_exact(&mut payload).await.unwrap();
        serde_json::from_slice(&payload).unwrap()
    }

    #[tokio::test]
    async fn disconnect_drops_an_in_flight_catalog_waiter() {
        tokio::time::timeout(Duration::from_secs(2), async {
            let (client, mut server) = UnixStream::pair().unwrap();
            let (started, waiting) = tokio::sync::oneshot::channel();
            let cancel = CancellationToken::new();
            let guard = cancel.clone().drop_guard();
            let waiter = tokio::spawn(async move {
                catalog_while_connected(&mut server, async move {
                    let _guard = guard;
                    started.send(()).unwrap();
                    std::future::pending::<()>().await
                })
                .await
            });
            waiting.await.unwrap();
            drop(client);
            assert_eq!(waiter.await.unwrap(), None);
            assert!(cancel.is_cancelled());
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn replays_durable_metadata_reports_gap_and_resumes_live() {
        use dim_agent_runtime::{SessionConfig, StoredEvent};
        use dim_agent_types::{AgentEvent, DeltaData, EventKind};
        use dim_app_server::storage::{SqliteStorage, SqliteTimelineStore};

        async fn append(
            store: &dyn TimelineStore,
            key: &TimelineKey,
            from: u64,
            through: u64,
        ) -> Arc<AgentEvent> {
            let records: Vec<_> = (from..=through)
                .map(|sequence| StoredEvent {
                    event: Arc::new(AgentEvent {
                        id: format!("event-{sequence}"),
                        sequence,
                        create_at: 1000 + sequence,
                        tags: None,
                        parent_call_id: None,
                        kind: EventKind::Text(DeltaData {
                            turn_id: "turn".into(),
                            request_id: "request".into(),
                            delta: "private content".into(),
                        }),
                    }),
                    batch_end: through,
                    trace: None,
                })
                .collect();
            let event = records.last().unwrap().event.clone();
            let (done, result) = tokio::sync::oneshot::channel();
            store
                .append(
                    key.clone(),
                    records,
                    Box::new(move |result| {
                        let _ = done.send(result);
                    }),
                )
                .unwrap();
            result.await.unwrap().unwrap();
            event
        }

        tokio::time::timeout(Duration::from_secs(15), async {
            struct TestDirectory(PathBuf);
            impl Drop for TestDirectory {
                fn drop(&mut self) {
                    let _ = std::fs::remove_dir_all(&self.0);
                }
            }
            let dir = TestDirectory(std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()));
            std::fs::create_dir(&dir.0).unwrap();
            let db = SqliteStorage::open(dir.0.join("timeline.db")).unwrap();
            let store = SqliteTimelineStore::new(db.clone());
            let key = TimelineKey { session_id: "session".into(), branch_id: "main".into() };
            store.create_session(&key.session_id, &SessionConfig::default()).await.unwrap();
            let head = REPLAY_WINDOW + 1;
            append(&*store, &key, 1, head).await;
            let registry = Arc::new(WatchRegistry::default());
            let events = RuntimeEvents { registry: registry.clone(), store: store.clone() };
            assert!(matches!(
                events.subscribe(&key, head + 1).await,
                Err("Desktop event cursor is ahead of the branch")
            ));
            let (watch, start_head) = events.subscribe(&key, 0).await.unwrap();
            assert_eq!(start_head, head);
            let (mut client, server) = UnixStream::pair().unwrap();
            let watch_key = key.clone();
            let task = tokio::spawn(async move {
                stream_events(
                    server,
                    &*events.store,
                    watch_key,
                    watch,
                    "subscribe".into(),
                    0,
                    start_head,
                )
                .await
            });
            let Response::Subscribed { subscription_id, next_sequence, .. } = receive(&mut client).await else { panic!("subscription rejected") };
            assert_eq!(next_sequence, 1);
            assert_eq!(receive::<Response>(&mut client).await, Response::Gap { subscription_id: subscription_id.clone(), from_sequence: 1, to_sequence: 1 });
            for sequence in 2..=head + 1 {
                if sequence > head {
                    let event = append(&*store, &key, sequence, sequence).await;
                    registry.notify_event(&key.session_id, &key.branch_id, &event);
                }
                assert_eq!(receive::<Response>(&mut client).await, Response::Event {
                    subscription_id: subscription_id.clone(), sequence, event: serde_json::json!({
                        "id": format!("event-{sequence}"), "sequence": sequence, "create_at": 1000 + sequence,
                        "type": "step", "name": "text", "data": {},
                    }),
                });
            }
            send(&mut client, &Request::Unsubscribe { request_id: "stop".into(), subscription_id: subscription_id.clone() }).await;
            assert_eq!(receive::<Response>(&mut client).await, Response::Unsubscribed { request_id: "stop".into(), subscription_id });
            assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
            task.await.unwrap().unwrap();

            let other = registry.watch(TimelineKey { session_id: "other".into(), branch_id: "main".into() }).unwrap();
            let (old_peer, old_server) = UnixStream::pair().unwrap();
            let mut old_peer = old_peer;
            let watch = registry.watch(key.clone()).unwrap();
            let old_store = store.clone();
            let old_key = key.clone();
            let retired = tokio::spawn(async move {
                stream_events(old_server, &*old_store, old_key, watch, "old".into(), head + 1, head + 1).await
            });
            assert!(matches!(receive::<Response>(&mut old_peer).await, Response::Subscribed { .. }));
            registry.invalidate_desktop_streams(&key.session_id);
            assert_eq!(old_peer.read(&mut [0]).await.unwrap(), 0);
            retired.await.unwrap().unwrap();
            assert!(!other.invalidated.is_cancelled());
            store.close().await.unwrap();
            db.close().await.unwrap();
        }).await.unwrap();
    }

    #[tokio::test]
    async fn refuses_to_replace_existing_path() {
        let path = socket_path();
        std::fs::write(&path, b"keep me").unwrap();
        let token = Arc::new(
            Token::parse(b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n")
                .unwrap(),
        );
        let error = serve_unix(&path, token, CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"keep me");
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn serves_handshake_and_ping() {
        let path = socket_path();
        let shutdown = CancellationToken::new();
        let token = Arc::new(
            Token::parse(b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n")
                .unwrap(),
        );
        let task = tokio::spawn(serve_unix(path.clone(), token, shutdown.clone()));
        for _ in 0..20 {
            if path.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let metadata = std::fs::metadata(&path).unwrap();
        assert!(metadata.file_type().is_socket());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        let mut stream = UnixStream::connect(&path).await.unwrap();
        send(
            &mut stream,
            &Request::Handshake(HandshakeRequest {
                protocol_version: PROTOCOL_VERSION,
                product_version: "test".into(),
                nonce: "nonce".into(),
                capability_scope: vec!["ping".into()],
                token: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            }),
        )
        .await;
        let response: Response = receive(&mut stream).await;
        assert_eq!(
            response,
            Response::Handshake(HandshakeResponse {
                protocol_version: PROTOCOL_VERSION,
                host_version: env!("CARGO_PKG_VERSION").into(),
                capabilities: vec!["ping".into(), "cancel".into()],
                nonce: "nonce".into(),
            })
        );
        send(
            &mut stream,
            &Request::Ping {
                request_id: "request-1".into(),
            },
        )
        .await;
        assert_eq!(
            receive::<Response>(&mut stream).await,
            Response::Pong {
                request_id: "request-1".into()
            }
        );
        shutdown.cancel();
        task.await.unwrap().unwrap();
        assert!(!path.exists());
    }
}
