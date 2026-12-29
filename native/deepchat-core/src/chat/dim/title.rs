//! Adapt the two services consumed by Dim's session-title plugin. The desktop
//! remains the owner of user settings and title edits.
use super::*;
use capabilities::{
    SessionMetadata, Title, TitleSource,
    file_storage::{FileStorage, FileStoragePlugin},
    settings::{
        ImportUserDocument, ReplaceUserDocument, SettingsEngine, UserDocument, UserSettingsStore,
        UserWriteError, make_settings,
    },
};
use runtime::AgentError;
use rusqlite::params;
use rutis_bridge::session::{
    Error, HostDispatch, Reply, Value as RpcValue, decode_value, host_key,
};

struct DesktopTitles {
    sessions: Arc<SessionService>,
    registry: Arc<Registry>,
}

pub(super) async fn install(
    builder: &mut AgentBuilder,
    root: &Ctx,
    rt: &Runtime,
) -> Result<(), String> {
    let titles = Arc::new(DesktopTitles {
        sessions: rt.ports.sessions.clone(),
        registry: rt.registry.clone(),
    });
    builder.catalog_mut().register_shared("store");
    root.provide_at(host_key("store"), titles.clone() as Arc<dyn HostDispatch>)
        .map_err(|e| e.to_string())?;
    // SettingsEngine and Modality PluginFiles share one FileStorage root confined
    // to DeepChat's modality artifact dir (canonicalized so Unix O_NOFOLLOW opens
    // cleanly even when data_dir lives under a symlinked temp root like /var -> /private/var).
    let modality_root = rt
        .ports
        .sessions
        .data_dir()
        .join("artifacts")
        .join("dim-modality");
    let _ = std::fs::create_dir_all(&modality_root);
    let modality_root = std::fs::canonicalize(&modality_root).unwrap_or(modality_root);
    (&root.plugin(FileStoragePlugin::new(vec![modality_root])))
        .await
        .map_err(|e| e.to_string())?;
    let files = root
        .get::<FileStorage>()
        .ok_or("Dim file service did not start")?;
    let engine = SettingsEngine::new(
        files,
        rt.ports.sessions.data_dir(),
        Default::default(),
        Some(titles),
        root.clone(),
    );
    let owner = engine.clone();
    root.effect(move || async move {
        owner.shutdown().await;
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    root.provide(make_settings(engine))
        .map_err(|e| e.to_string())?;
    dim_session_title::install(builder);
    Ok(())
}

fn valid_model(value: Value) -> Option<types::ModelId> {
    serde_json::from_value::<types::ModelId>(value)
        .ok()
        .filter(|m| {
            !m.model_id.trim().is_empty()
                && !m.provider_id.trim().is_empty()
                && m.provider_id != "acp"
        })
}

pub(super) fn agent_model(sessions: &SessionService, agent: &str) -> Option<types::ModelId> {
    let raw: String = sessions
        .database(|db| {
            db.query_row(
                "SELECT config_json FROM agents WHERE id=?1",
                [agent],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())
        })
        .ok()?;
    let mut config = serde_json::from_str::<Value>(&raw).ok()?;
    valid_model(config.get_mut("assistantModel")?.take())
}

impl UserSettingsStore for DesktopTitles {
    fn read_user(
        &self,
        source: String,
    ) -> BoxFuture<'static, Result<Option<UserDocument>, AgentError>> {
        let sessions = self.sessions.clone();
        Box::pin(async move {
            if source != "session-title" {
                return Ok(None);
            }
            let model = sessions
                .database(|db| Ok(crate::schema::get_app_setting(db, "assistantModel")))
                .map_err(AgentError::Storage)?
                .and_then(valid_model);
            Ok(Some(UserDocument {
                version: 1,
                document: json!({"model":model}).to_string(),
            }))
        })
    }
    fn import_user_if_absent(
        &self,
        _: ImportUserDocument,
        _: CancellationToken,
        _: CancellationToken,
    ) -> BoxFuture<'static, Result<UserDocument, AgentError>> {
        Box::pin(async {
            Err(AgentError::InvalidInput(
                "Desktop preferences are read only".into(),
            ))
        })
    }
    fn replace_user(
        &self,
        request: ReplaceUserDocument,
        _: CancellationToken,
        _: CancellationToken,
    ) -> BoxFuture<'static, Result<Result<i64, UserWriteError>, AgentError>> {
        Box::pin(async move { Ok(Err(UserWriteError::Rejected(request.source))) })
    }
}

fn conflict() -> Error {
    Error::Binding {
        code: Some("conflict"),
        message: "The conversation title changed".into(),
        data: None,
    }
}

impl HostDispatch for DesktopTitles {
    fn invoke(&self, method: &str, args: RpcValue) -> Reply {
        let [args]: [Value; 1] = decode_value(args)?;
        let id = args["sessionId"].as_str().ok_or_else(conflict)?;
        let sessions = self.sessions.clone();
        match method {
            "metadata" => {
                let (revision, title): (i64, String) = sessions
                    .database(|db| {
                        db.query_row(
                            "SELECT s.revision, s.title FROM new_sessions s
                             JOIN deepchat_dim_sessions d ON d.session_id=s.id WHERE d.dim_id=?1",
                            [id],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .map_err(|e| e.to_string())
                    })
                    .map_err(Error::Transport)?;
                let placeholder = matches!(
                    title.as_str(),
                    "" | "New Chat" | "Untitled" | "新对话" | "新会话"
                );
                let metadata = SessionMetadata {
                    revision: revision as u64,
                    title: (!placeholder).then_some(Title {
                        text: title,
                        source: TitleSource::Manual,
                    }),
                };
                let reply = json!(metadata);
                // The plugin observes InputApplied. Defer its auxiliary request
                // until the originating turn has actually succeeded.
                if placeholder
                    && let Ok(p) = self.registry.current(id)
                    && let Some(live) = &p.live
                {
                    let mut done = live.title_ready.subscribe();
                    return Ok(RpcValue::cancellable_future(async move {
                        let completed = done
                            .wait_for(Option::is_some)
                            .await
                            .map_err(|_| conflict())?;
                        if *completed != Some(true) {
                            return Err(conflict());
                        }
                        Ok(reply.into())
                    }));
                }
                Ok(reply.into())
            }
            "setTitle" => {
                let revision = args["expectedRevision"].as_i64().ok_or_else(conflict)?;
                let title: Title =
                    serde_json::from_value(args["title"].clone()).map_err(|_| conflict())?;
                if title.source != TitleSource::Auto || title.text.trim().is_empty() {
                    return Err(conflict());
                }
                let updated = sessions
                    .database(|db| {
                        use rusqlite::OptionalExtension;
                        db.query_row(
                            "UPDATE new_sessions SET title=?1,updated_at=?2,revision=revision+1
                         WHERE id=(SELECT session_id FROM deepchat_dim_sessions WHERE dim_id=?3)
                         AND revision=?4 RETURNING id",
                            params![title.text, now_ms(), id, revision],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())
                    })
                    .map_err(Error::Transport)?
                    .ok_or_else(conflict)?;
                sessions.notify_title_change(&updated);
                Ok(json!(revision + 1).into())
            }
            _ => Err(Error::Transport("Unknown title store method".into())),
        }
    }
}
