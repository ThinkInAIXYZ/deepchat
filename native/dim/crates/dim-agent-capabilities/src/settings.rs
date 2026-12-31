mod declared;
mod native;

use crate::file_storage::{
    AddRoot, Bytes, FileError, FileStorage, FileStorageRoots, ReadRequest, UpdateRequest,
};
use dim_agent_runtime::{AgentError, Registrations};
use rutis::host::{BoxFuture, CtxHost, ErrorKind};
use rutis::{Ctx, Event};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    result::Result as StdResult,
    sync::{Arc, Mutex},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use declared::Declared;
pub use declared::{
    AgentDocument, AgentSet, AuthorizeProject, Change, DeclaredSource, DeclaredSources,
    DocumentCheck, ReadSettings, ReadUser, ReplaceUser, Settings, SettingsFaceError,
    SourceDeclaration, SourceId, make_settings, read_private, replace_private, shutdown_settings,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingsScope {
    User,
    Project(usize),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsChanged {
    #[serde(skip)]
    pub name: String,
    pub source: String,
    pub scope: SettingsScope,
    pub revision: String,
}
impl Event for SettingsChanged {
    const NAME: &'static str = "settings.changed";
    type Value = ();
    fn name(&self) -> &str {
        &self.name
    }
}
pub fn settings_changes(source: &str) -> String {
    format!("settings/{source}")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectAuthorized {
    #[serde(skip)]
    pub name: String,
    pub root: usize,
    pub cwd: String,
}
impl Event for ProjectAuthorized {
    const NAME: &'static str = "";
    type Value = ();
    fn name(&self) -> &str {
        &self.name
    }
}
pub fn project_authorizations() -> String {
    "settings/projects".to_owned()
}

#[derive(Serialize)]
pub struct UserDocument {
    pub version: i64,
    pub document: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportUserDocument {
    pub source: String,
    pub document: String,
    pub imported_revision: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplaceUserDocument {
    pub source: String,
    pub expected_version: i64,
    pub decision: UserDecision,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum UserDecision {
    Write { document: String },
    Reject { field: String },
}

#[derive(Debug, thiserror::Error)]
pub enum UserWriteError {
    #[error("persisted settings source is missing")]
    Missing,
    #[error("settings revision conflict")]
    Conflict,
    #[error("settings revision overflow")]
    Overflow,
    #[error("settings field {0} is changed only by the user")]
    Rejected(String),
}

pub trait UserSettingsStore: Send + Sync + 'static {
    fn read_user(
        &self,
        source: String,
    ) -> BoxFuture<'static, std::result::Result<Option<UserDocument>, AgentError>>;
    fn import_user_if_absent(
        &self,
        request: ImportUserDocument,
        cancel: CancellationToken,
        closing: CancellationToken,
    ) -> BoxFuture<'static, std::result::Result<UserDocument, AgentError>>;
    fn replace_user(
        &self,
        request: ReplaceUserDocument,
        cancel: CancellationToken,
        closing: CancellationToken,
    ) -> BoxFuture<'static, StdResult<StdResult<i64, UserWriteError>, AgentError>>;
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error(transparent)]
    Storage(FileError),
    #[error("invalid settings: {0}")]
    Invalid(&'static str),
    #[error("unknown settings source")]
    UnknownSource,
    #[error("invalid settings scope: {0}")]
    InvalidScope(&'static str),
    #[error("invalid settings document: {0}")]
    Document(String),
    #[error("invalid settings document: {reason}{position}", position = render_position(*position))]
    DocumentShape {
        reason: &'static str,
        position: Option<(usize, usize)>,
    },
    #[error("settings field {0} is changed only by the user")]
    UserOnlyField(String),
    #[error("settings changed; read the current version before updating")]
    Conflict,
    #[error("settings service is closed")]
    Closed,
    #[error("settings operation cancelled")]
    Cancelled,
    #[error("settings persistence failed; read the current revision before retrying")]
    Persistence,
    #[error("settings worker failed: {0}")]
    Worker(#[from] tokio::task::JoinError),
    #[error("settings source {namespace}: {reason}")]
    Registration { namespace: String, reason: String },
    #[error("invalid settings source id")]
    InvalidSource,
}
impl From<FileError> for SettingsError {
    fn from(error: FileError) -> Self {
        match error {
            FileError::Cancelled { .. } => Self::Cancelled,
            FileError::Closed { .. } => Self::Closed,
            FileError::Rejected { ref reason, .. } if reason == "conflict" => Self::Conflict,
            error => Self::Storage(error),
        }
    }
}
fn render_position(position: Option<(usize, usize)>) -> String {
    match position {
        Some((line, column)) => format!(" at line {line} column {column}"),
        None => String::new(),
    }
}
impl SettingsError {
    pub const fn shape(reason: &'static str, position: Option<(usize, usize)>) -> Self {
        Self::DocumentShape { reason, position }
    }
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            Self::Invalid(reason) => Some(*reason),
            Self::DocumentShape { reason, .. } => Some(*reason),
            _ => None,
        }
    }
}
pub type Result<T> = std::result::Result<T, SettingsError>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingsSnapshot<D> {
    pub revision: String,
    pub document: D,
}

trait Format: Send + Sync + 'static {
    type Document: Serialize + Send + 'static;
    fn source(&self) -> &str;
    fn decode(&self, bytes: Option<&[u8]>) -> Result<Self::Document>;
}

struct Source {
    owner: String,
    user_file: String,
    project_file: Option<String>,
    declared: Arc<Declared>,
}

pub struct SettingsEngine {
    files: Arc<FileStorage>,
    roots: Arc<FileStorageRoots>,
    home: PathBuf,
    database: Option<Arc<dyn UserSettingsStore>>,
    native_publication: tokio::sync::Mutex<()>,
    projects: Arc<Mutex<BTreeMap<PathBuf, usize>>>,
    stopping: CancellationToken,
    gate: Mutex<()>,
    updates: TaskTracker,
    events: Ctx,
    sources: Arc<Registrations<Source>>,
    private_sources: Arc<Registrations<Source>>,
    registering: Mutex<()>,
}
impl SettingsEngine {
    pub fn new(
        files: Arc<FileStorage>,
        home: PathBuf,
        projects: Arc<Mutex<BTreeMap<PathBuf, usize>>>,
        database: Option<Arc<dyn UserSettingsStore>>,
        events: Ctx,
    ) -> Arc<Self> {
        let roots = Arc::new(FileStorageRoots::new(files.clone()));
        Arc::new(Self {
            files,
            roots,
            home,
            database,
            native_publication: Default::default(),
            projects,
            stopping: CancellationToken::new(),
            gate: Mutex::new(()),
            updates: TaskTracker::new(),
            events,
            sources: Arc::default(),
            private_sources: Arc::default(),
            registering: Mutex::new(()),
        })
    }

    pub async fn shutdown(&self) {
        {
            let _guard = self.gate.lock().unwrap();
            self.stopping.cancel();
            self.updates.close();
        }
        self.updates.wait().await;
    }

    pub(crate) fn register_declared_checked(
        &self,
        ctx: &Ctx,
        declaration: SourceDeclaration,
        check: Option<DocumentCheck>,
    ) -> Result<SourceId> {
        self.register_in(&self.sources, ctx, declaration, check)
    }
    pub(crate) fn register_private_checked(
        &self,
        ctx: &Ctx,
        declaration: SourceDeclaration,
        check: Option<DocumentCheck>,
    ) -> Result<SourceId> {
        self.register_in(&self.private_sources, ctx, declaration, check)
    }
    fn register_in(
        &self,
        target: &Arc<Registrations<Source>>,
        ctx: &Ctx,
        declaration: SourceDeclaration,
        check: Option<DocumentCheck>,
    ) -> Result<SourceId> {
        let source = declaration.source.clone();
        let declared = Declared::compile(declaration, check).map_err(|reason| {
            SettingsError::Registration {
                namespace: source.clone(),
                reason,
            }
        })?;
        let (user_file, project_file) = declared.files();
        self.insert_into(
            target,
            ctx,
            &source,
            Source {
                owner: ctx.instance().to_string(),
                user_file,
                project_file,
                declared: Arc::new(declared),
            },
        )
    }
    fn insert_into(
        &self,
        target: &Arc<Registrations<Source>>,
        ctx: &Ctx,
        name: &str,
        source: Source,
    ) -> Result<SourceId> {
        let _guard = self.registering.lock().unwrap();
        let taken = [&*self.sources, &*self.private_sources]
            .into_iter()
            .any(|registry| {
                registry.get(name).is_some()
                    || registry.all().iter().any(|other| {
                        other.value.user_file == source.user_file
                            || (other.value.project_file.is_some()
                                && other.value.project_file == source.project_file)
                    })
            });
        let refused = |reason: String| SettingsError::Registration {
            namespace: name.to_owned(),
            reason,
        };
        if taken {
            return Err(refused("its name or file is registered already".into()));
        }
        target
            .register(ctx, name, source)
            .map_err(|error| refused(error.to_string()))?;
        Ok(SourceId {
            instance: ctx.instance().to_string(),
            source: name.to_owned(),
        })
    }
    pub(crate) async fn authorize_project(
        self: &Arc<Self>,
        cwd: String,
        cancel: &CancellationToken,
    ) -> Result<usize> {
        let task = {
            let _guard = self.gate.lock().unwrap();
            self.check_open(cancel)?;
            let owner = self.clone();
            let cancel = cancel.clone();
            self.updates.spawn(async move {
                let root = owner
                    .roots
                    .add_root(AddRoot { path: cwd.clone() })
                    .await?
                    .root;
                let _guard = owner.gate.lock().unwrap();
                owner.check_open(&cancel)?;
                if owner
                    .projects
                    .lock()
                    .unwrap()
                    .insert(PathBuf::from(&cwd), root)
                    != Some(root)
                {
                    owner.emit(ProjectAuthorized {
                        name: project_authorizations(),
                        root,
                        cwd,
                    });
                }
                Ok(root)
            })
        };
        task.await?
    }
    pub(crate) fn project_path(&self, root: usize) -> Result<PathBuf> {
        self.projects
            .lock()
            .unwrap()
            .iter()
            .find(|(_, index)| **index == root)
            .map(|(path, _)| path.clone())
            .ok_or(SettingsError::Invalid("unauthorized project"))
    }
    pub(crate) fn project_sources(&self) -> Vec<(usize, String)> {
        self.projects
            .lock()
            .unwrap()
            .iter()
            .map(|(path, index)| (*index, path.to_string_lossy().into_owned()))
            .collect()
    }
    pub fn project_root(&self, cwd: &Path) -> Option<usize> {
        self.projects.lock().unwrap().get(cwd).copied()
    }
    pub fn release_project(&self, cwd: &Path) {
        if let Some(root) = self.project_root(cwd) {
            crate::file_storage::release_root(&self.files, root);
        }
    }
    fn publish(&self, source: &str, scope: SettingsScope, revision: &str) {
        self.emit(SettingsChanged {
            name: settings_changes(source),
            source: source.to_owned(),
            scope,
            revision: revision.to_owned(),
        });
    }
    fn emit<E: Event>(&self, event: E) {
        let name = event.name().to_owned();
        if let Err(error) = self.events.emit(event) {
            tracing::warn!(event = name, %error, "Settings change was not announced");
        }
    }
    fn locate(
        &self,
        user_file: &str,
        project_file: Option<&str>,
        scope: SettingsScope,
    ) -> Result<String> {
        let (directory, file) = match scope {
            SettingsScope::User => (self.home.clone(), user_file),
            SettingsScope::Project(root) => {
                let directory = self.project_path(root)?;
                let file =
                    project_file.ok_or(SettingsError::Invalid("document has no project source"))?;
                (directory, file)
            }
        };
        Ok(directory.join(file).to_string_lossy().into_owned())
    }
    fn check_open(&self, cancel: &CancellationToken) -> Result<()> {
        if self.stopping.is_cancelled() {
            Err(SettingsError::Closed)
        } else if cancel.is_cancelled() {
            Err(SettingsError::Cancelled)
        } else {
            Ok(())
        }
    }
    async fn read_source<F: Format>(
        &self,
        format: Arc<F>,
        path: String,
        scope: SettingsScope,
        cancel: &CancellationToken,
    ) -> Result<SettingsSnapshot<F::Document>> {
        if scope == SettingsScope::User && self.database.is_some() {
            return self
                .native_read(format, path, cancel)
                .await
                .map(|(_, snapshot)| snapshot);
        }
        let reply = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(SettingsError::Cancelled),
            reply = self.files.read(ReadRequest {
                path,
                offset: None,
                length: None,
            }) => reply?,
        };
        let bytes = match reply.data {
            None => None,
            Some(data) => Some(data.decode()?),
        };
        snapshot(&*format, bytes.as_deref())
    }
    #[expect(
        clippy::too_many_arguments,
        reason = "one parameter per part of the compare-and-set write"
    )]
    async fn replace<F: Format>(
        self: &Arc<Self>,
        format: Arc<F>,
        path: String,
        scope: SettingsScope,
        expected: &str,
        document: F::Document,
        check: impl FnOnce(&F::Document, &F::Document) -> Result<()> + Send + 'static,
        cancel: &CancellationToken,
    ) -> Result<SettingsSnapshot<F::Document>> {
        let task = {
            let _guard = self.gate.lock().unwrap();
            self.check_open(cancel)?;
            let owner = self.clone();
            let expected = expected.to_owned();
            let cancel = cancel.clone();
            self.updates.spawn(async move {
                let stopping = owner.stopping.clone();
                let write_cancel = CancellationToken::new();
                let bridge = {
                    let caller = cancel.clone();
                    let stopping = stopping.clone();
                    let target = write_cancel.clone();
                    tokio::spawn(async move {
                        tokio::select! {
                            _ = caller.cancelled() => {}
                            _ = stopping.cancelled() => {}
                        }
                        target.cancel();
                    })
                };
                let result = async move {
                    if scope == SettingsScope::User && owner.database.is_some() {
                        return owner
                            .native_replace(format, path, expected, document, check, &write_cancel)
                            .await;
                    }
                    let file = async move {
                        let check = std::sync::Mutex::new(Some(check));
                        let changed = format.clone();
                        let expected_for_change = expected.clone();
                        let document = std::sync::Mutex::new(Some(document));
                        let value = Arc::new(std::sync::Mutex::new(None));
                        let observed = value.clone();
                        let document_slot = Arc::new(std::sync::Mutex::new(None));
                        let written_document = document_slot.clone();
                        let outcome = owner
                            .roots
                            .update(&write_cancel, UpdateRequest { path }, move |current| {
                                let format = changed.clone();
                                let expected = expected_for_change.clone();
                                let document = document
                                    .lock()
                                    .unwrap()
                                    .take()
                                    .expect("the settings document is written once");
                                let check = check
                                    .lock()
                                    .unwrap()
                                    .take()
                                    .expect("the settings change runs once");
                                let value = value.clone();
                                let written_document = written_document.clone();
                                Box::pin(async move {
                                    let bytes = match current {
                                        None => None,
                                        Some(data) => Some(data.decode().map_err(|error| {
                                            FileError::rejected("invalid", error.to_string())
                                        })?),
                                    };
                                    let current =
                                        snapshot(&*format, bytes.as_deref()).map_err(|error| {
                                            FileError::rejected("invalid", error.to_string())
                                        })?;
                                    if current.revision != expected {
                                        return Err(FileError::rejected(
                                            "conflict",
                                            "settings changed before the update",
                                        ));
                                    }
                                    check(&current.document, &document).map_err(
                                        |error| match error {
                                            SettingsError::UserOnlyField(field) => {
                                                FileError::rejected("user_only_field", field)
                                            }
                                            error => {
                                                FileError::rejected("invalid", error.to_string())
                                            }
                                        },
                                    )?;
                                    let mut bytes =
                                        serde_json::to_vec_pretty(&document).map_err(|_| {
                                            FileError::rejected("invalid", "cannot encode settings")
                                        })?;
                                    bytes.push(b'\n');
                                    *value.lock().unwrap() = Some(revision(Some(&bytes)));
                                    *written_document.lock().unwrap() = Some(document);
                                    Ok(Some(Bytes::new(bytes)))
                                })
                            })
                            .await;
                        let revision = observed
                            .lock()
                            .unwrap()
                            .take()
                            .unwrap_or_else(|| expected.clone());
                        match outcome {
                            Ok(_) => {
                                let document = document_slot
                                    .lock()
                                    .unwrap()
                                    .take()
                                    .expect("a written settings document");
                                owner.publish(format.source(), scope, &revision);
                                Ok(SettingsSnapshot { revision, document })
                            }
                            Err(FileError::Unsynced { .. }) => {
                                owner.publish(format.source(), scope, &revision);
                                Err(SettingsError::Storage(FileError::Unsynced {
                                    message:
                                        "settings changed but durability could not be confirmed"
                                            .into(),
                                }))
                            }
                            Err(FileError::Rejected { reason, message })
                                if reason == "user_only_field" =>
                            {
                                Err(SettingsError::UserOnlyField(message))
                            }
                            Err(error) => Err(error.into()),
                        }
                    };
                    file.await
                }
                .await;
                bridge.abort();
                result
            })
        };
        task.await?
    }
}

pub fn register_declared_checked(
    settings: &Settings,
    ctx: &Ctx,
    declaration: SourceDeclaration,
    check: DocumentCheck,
) -> rutis::Result<SourceId> {
    settings
        .0
        .register_declared_checked(ctx, declaration, Some(check))
        .map_err(|error| rutis::Error::from(ErrorKind::PluginFailed(error.to_string().into())))
}

pub fn register_private_checked(
    settings: &Settings,
    ctx: &Ctx,
    declaration: SourceDeclaration,
    check: DocumentCheck,
) -> rutis::Result<SourceId> {
    settings
        .0
        .register_private_checked(ctx, declaration, Some(check))
        .map_err(|error| rutis::Error::from(ErrorKind::PluginFailed(error.to_string().into())))
}

pub fn release_project(settings: &Settings, cwd: &Path) {
    settings.0.release_project(cwd);
}

pub fn project_root(settings: &Settings, cwd: &Path) -> Option<usize> {
    settings.0.project_root(cwd)
}

fn validate_namespace(value: &str) -> Result<()> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_')
    {
        return Err(SettingsError::Invalid("invalid document namespace"));
    }
    Ok(())
}
fn validate_file(value: &str) -> Result<()> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || value.contains(['/', '\\', '\0'])
        || Path::new(value).is_absolute()
    {
        return Err(SettingsError::Invalid("invalid document filename"));
    }
    Ok(())
}
fn revision(bytes: Option<&[u8]>) -> String {
    bytes.map_or_else(
        || "missing".into(),
        |bytes| format!("{:x}", Sha256::digest(bytes)),
    )
}
fn snapshot<F: Format>(format: &F, bytes: Option<&[u8]>) -> Result<SettingsSnapshot<F::Document>> {
    Ok(SettingsSnapshot {
        document: format.decode(bytes)?,
        revision: revision(bytes),
    })
}
