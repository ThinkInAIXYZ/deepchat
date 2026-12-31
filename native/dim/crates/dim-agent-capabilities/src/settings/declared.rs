use super::*;
use dim_agent_runtime::{CancelledFn, call_until_cancelled, read_until_cancelled};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceDeclaration {
    pub source: String,
    pub user_file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_file: Option<String>,
    pub schema: Value,
    #[serde(default)]
    pub user_only: Vec<String>,
}

pub type DocumentCheck = fn(&Value) -> std::result::Result<(), &'static str>;

pub(super) struct Declared {
    declaration: SourceDeclaration,
    validator: jsonschema::Validator,
    check: Option<DocumentCheck>,
}
impl Declared {
    pub(super) fn compile(
        declaration: SourceDeclaration,
        check: Option<DocumentCheck>,
    ) -> std::result::Result<Self, String> {
        let error = |error: SettingsError| error.to_string();
        validate_namespace(&declaration.source).map_err(error)?;
        validate_file(&declaration.user_file).map_err(error)?;
        if let Some(file) = &declaration.project_file {
            validate_file(file).map_err(error)?;
        }
        if declaration.schema.get("type") != Some(&json!("object")) {
            return Err("schema root must be `type: object`".into());
        }
        let validator = jsonschema::draft202012::new(&declaration.schema)
            .map_err(|error| format!("schema does not compile: {}", error.masked()))?;
        for pointer in &declaration.user_only {
            if !reachable(&declaration.schema, pointer) {
                return Err(format!(
                    "user-only pointer {pointer} does not name a declared member"
                ));
            }
        }
        let declared = Self {
            declaration,
            validator,
            check,
        };
        declared
            .prepare_with(json!({}), true)
            .map_err(|error| format!("default document is invalid: {error}"))?;
        Ok(declared)
    }
    pub(super) fn declaration(&self) -> &SourceDeclaration {
        &self.declaration
    }
    pub(super) fn files(&self) -> (String, Option<String>) {
        (
            self.declaration.user_file.clone(),
            self.declaration.project_file.clone(),
        )
    }
    fn prepare(&self, document: Value) -> std::result::Result<Value, String> {
        self.prepare_with(document, false)
    }
    fn prepare_with(
        &self,
        mut document: Value,
        fill_required: bool,
    ) -> std::result::Result<Value, String> {
        if !document.is_object() {
            return Err("document must be an object".into());
        }
        fill(&self.declaration.schema, &mut document, fill_required);
        if let Some(error) = self.validator.iter_errors(&document).next() {
            return Err(format!("{}: {}", error.instance_path(), error.masked()));
        }
        if let Some(check) = self.check {
            check(&document).map_err(str::to_owned)?;
        }
        Ok(document)
    }
    fn user_only(&self, current: &Value, next: &Value) -> Result<()> {
        match self
            .declaration
            .user_only
            .iter()
            .find(|pointer| current.pointer(pointer) != next.pointer(pointer))
        {
            Some(pointer) => Err(SettingsError::UserOnlyField(pointer.clone())),
            None => Ok(()),
        }
    }
}
impl Format for Declared {
    type Document = Value;
    fn source(&self) -> &str {
        &self.declaration.source
    }
    fn decode(&self, bytes: Option<&[u8]>) -> Result<Value> {
        let (document, fill_required) = match bytes {
            Some(bytes) => (
                serde_json::from_slice(bytes)
                    .map_err(|_| SettingsError::Invalid("invalid settings document"))?,
                false,
            ),
            None => (json!({}), true),
        };
        self.prepare_with(document, fill_required).map_err(|_| {
            SettingsError::Invalid("persisted settings document does not match its schema")
        })
    }
}

fn without_write_only(schema: &Value, mut document: Value) -> (Value, Vec<String>) {
    fn hide(schema: &Value, value: &mut Value, at: &str, set: &mut Vec<String>) {
        let (Some(properties), Value::Object(members)) =
            (schema.get("properties").and_then(Value::as_object), value)
        else {
            return;
        };
        for (name, property) in properties {
            let path = format!("{at}/{}", name.replace('~', "~0").replace('/', "~1"));
            if property.get("writeOnly") == Some(&Value::Bool(true)) {
                if members.remove(name).is_some() {
                    set.push(path);
                }
            } else if let Some(member) = members.get_mut(name) {
                hide(property, member, &path, set);
            }
        }
    }
    let mut set = Vec::new();
    hide(schema, &mut document, "", &mut set);
    (document, set)
}

fn holds_write_only(schema: &Value) -> bool {
    schema.get("writeOnly") == Some(&Value::Bool(true))
        || schema
            .get("properties")
            .and_then(Value::as_object)
            .is_some_and(|properties| properties.values().any(holds_write_only))
}

fn fill(schema: &Value, value: &mut Value, fill_required: bool) {
    let required: BTreeSet<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let (Some(properties), Value::Object(members)) =
        (schema.get("properties").and_then(Value::as_object), value)
    else {
        return;
    };
    for (name, property) in properties {
        if let Some(default) = property.get("default")
            && !members.contains_key(name)
            && (fill_required || !required.contains(name.as_str()))
        {
            members.insert(name.clone(), default.clone());
        }
        if let Some(member) = members.get_mut(name) {
            fill(property, member, fill_required);
        }
    }
}
fn schema_at<'a>(schema: &'a Value, pointer: &str) -> Option<&'a Value> {
    let tokens = pointer.strip_prefix('/')?;
    tokens.split('/').try_fold(schema, |schema, token| {
        schema
            .get("properties")?
            .get(token.replace("~1", "/").replace("~0", "~"))
    })
}
fn reachable(schema: &Value, pointer: &str) -> bool {
    schema_at(schema, pointer).is_some()
}
fn set_pointer(root: &mut Value, pointer: &str, value: Value) -> bool {
    let Some(tokens) = pointer.strip_prefix('/') else {
        return false;
    };
    let mut parts = tokens
        .split('/')
        .map(|token| token.replace("~1", "/").replace("~0", "~"));
    let Some(last) = parts.next_back() else {
        return false;
    };
    let mut current = root;
    for part in parts {
        let Some(object) = current.as_object_mut() else {
            return false;
        };
        current = object.entry(part).or_insert_with(|| json!({}));
    }
    let Some(object) = current.as_object_mut() else {
        return false;
    };
    object.insert(last, value);
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceId {
    pub instance: String,
    pub source: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadSettings {
    pub source: SourceId,
    pub scope: SettingsScope,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Change {
    pub source: SourceId,
    pub scope: SettingsScope,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadUser {
    pub source: String,
    pub scope: SettingsScope,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplaceUser {
    pub source: String,
    pub scope: SettingsScope,
    pub expected_revision: String,
    pub document: Value,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSet {
    pub source: String,
    pub scope: SettingsScope,
    pub pointer: String,
    pub value: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeclaredSources {
    #[serde(default)]
    pub instance: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizeProject {
    pub cwd: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentDocument {
    pub document: Value,
    pub write_only: Vec<String>,
}
impl AgentDocument {
    fn redact(declaration: &SourceDeclaration, document: Value) -> Self {
        let (document, write_only) = without_write_only(&declaration.schema, document);
        Self {
            document,
            write_only,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclaredSource {
    pub id: SourceId,
    pub schema: Value,
    pub project: bool,
    pub user_only: Vec<String>,
    pub write_only_hint: bool,
}

#[derive(Debug, Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum SettingsFaceError {
    #[error("invalid settings source id")]
    Invalid,
    #[error("unknown settings source")]
    UnknownSource,
    #[error("invalid settings scope: {message}")]
    InvalidScope { message: String },
    #[error("invalid settings document: {message}")]
    InvalidDocument { message: String },
    #[error("settings field {pointer} is changed only by the user")]
    UserOnly { pointer: String },
    #[error("settings changed; read the document before changing it again")]
    Conflict,
    #[error("settings change was refused ({reason}): {message}")]
    Rejected { reason: String, message: String },
    #[error("settings write is not synced: {message}")]
    Unsynced { message: String },
    #[error("settings storage failed: {message}")]
    Storage { message: String },
    #[error("settings is closed")]
    Closed,
    #[error("settings operation was cancelled")]
    Cancelled,
}
impl From<SettingsError> for SettingsFaceError {
    fn from(error: SettingsError) -> Self {
        let message = error.to_string();
        match error {
            SettingsError::UnknownSource => Self::UnknownSource,
            SettingsError::InvalidSource => Self::Invalid,
            SettingsError::InvalidScope(_) => Self::InvalidScope { message },
            SettingsError::Document(_)
            | SettingsError::DocumentShape { .. }
            | SettingsError::Invalid(_)
            | SettingsError::Registration { .. } => Self::InvalidDocument { message },
            SettingsError::UserOnlyField(pointer) => Self::UserOnly { pointer },
            SettingsError::Conflict => Self::Conflict,
            SettingsError::Storage(FileError::Unsynced { .. }) => Self::Unsynced { message },
            SettingsError::Closed => Self::Closed,
            SettingsError::Cancelled => Self::Cancelled,
            SettingsError::Storage(_) | SettingsError::Persistence | SettingsError::Worker(_) => {
                Self::Storage { message }
            }
        }
    }
}

impl From<rutis::host::CallError> for SettingsFaceError {
    fn from(error: rutis::host::CallError) -> Self {
        let reason = error
            .raw()
            .and_then(|raw| raw.downcast_ref::<rutis_bridge::session::Error>())
            .and_then(|thrown| thrown.code())
            .unwrap_or("Error")
            .to_owned();
        Self::Rejected {
            reason,
            message: error.message().to_owned(),
        }
    }
}

pub struct Settings(pub(super) Arc<SettingsEngine>);

pub fn make_settings(engine: Arc<SettingsEngine>) -> Settings {
    Settings(engine)
}

pub async fn shutdown_settings(settings: &Settings) {
    settings.0.shutdown().await;
}

#[rutis::service(name = "settings")]
impl Settings {
    pub fn register(
        &self,
        caller: &Ctx,
        declaration: SourceDeclaration,
    ) -> std::result::Result<SourceId, SettingsFaceError> {
        Ok(self
            .0
            .register_declared_checked(caller, declaration, None)?)
    }

    pub async fn read(
        &self,
        request: ReadSettings,
        cancelled: CancelledFn,
    ) -> std::result::Result<Value, SettingsFaceError> {
        read_until_cancelled(
            cancelled,
            || SettingsFaceError::Cancelled,
            |cancel| async move {
                self.0.check_open(&cancel)?;
                let (declared, path) = self.0.declared_of(&request.source, request.scope)?;
                let snapshot = self
                    .0
                    .read_source(declared, path, request.scope, &cancel)
                    .await?;
                Ok(snapshot.document)
            },
        )
        .await
    }

    pub async fn change<F>(
        &self,
        request: Change,
        change: F,
        cancelled: CancelledFn,
    ) -> std::result::Result<Value, SettingsFaceError>
    where
        F: Fn(Value) -> BoxFuture<'static, std::result::Result<Value, SettingsFaceError>>
            + Send
            + Sync,
    {
        let cancel = CancellationToken::new();
        call_until_cancelled(cancelled, cancel.clone(), async {
            self.0.check_open(&cancel)?;
            let (declared, path) = self.0.declared_of(&request.source, request.scope)?;
            let snapshot = self
                .0
                .change_declared_at(declared, path, request.scope, &change, &cancel)
                .await?;
            Ok(snapshot.document)
        })
        .await
    }

    pub async fn read_user(
        &self,
        request: ReadUser,
        cancelled: CancelledFn,
    ) -> std::result::Result<SettingsSnapshot<Value>, SettingsFaceError> {
        read_until_cancelled(
            cancelled,
            || SettingsFaceError::Cancelled,
            |cancel| async move {
                Ok(self
                    .0
                    .read_user(&request.source, request.scope, &cancel)
                    .await?)
            },
        )
        .await
    }

    pub async fn replace_user(
        &self,
        request: ReplaceUser,
        cancelled: CancelledFn,
    ) -> std::result::Result<SettingsSnapshot<Value>, SettingsFaceError> {
        let cancel = CancellationToken::new();
        call_until_cancelled(cancelled, cancel.clone(), async {
            Ok(self
                .0
                .replace_user(
                    &request.source,
                    request.scope,
                    &request.expected_revision,
                    request.document,
                    &cancel,
                )
                .await?)
        })
        .await
    }

    pub async fn agent_read(
        &self,
        request: ReadUser,
        cancelled: CancelledFn,
    ) -> std::result::Result<AgentDocument, SettingsFaceError> {
        read_until_cancelled(
            cancelled,
            || SettingsFaceError::Cancelled,
            |cancel| async move {
                Ok(self
                    .0
                    .agent_read(&request.source, request.scope, &cancel)
                    .await?)
            },
        )
        .await
    }

    pub async fn agent_set(
        &self,
        request: AgentSet,
        cancelled: CancelledFn,
    ) -> std::result::Result<AgentDocument, SettingsFaceError> {
        let cancel = CancellationToken::new();
        call_until_cancelled(cancelled, cancel.clone(), async {
            self.0
                .agent_set(
                    &request.source,
                    request.scope,
                    request.pointer,
                    request.value,
                    &cancel,
                )
                .await
        })
        .await
    }

    pub fn declared_sources(&self, request: DeclaredSources) -> Vec<DeclaredSource> {
        self.0.declared_sources(request.instance.as_deref())
    }

    pub async fn authorize_project(
        &self,
        request: AuthorizeProject,
        cancelled: CancelledFn,
    ) -> std::result::Result<usize, SettingsFaceError> {
        let cancel = CancellationToken::new();
        call_until_cancelled(cancelled, cancel.clone(), async {
            Ok(self.0.authorize_project(request.cwd, &cancel).await?)
        })
        .await
    }

    pub fn authorized_projects(&self) -> Vec<ProjectAuthorized> {
        self.0
            .project_sources()
            .into_iter()
            .map(|(root, cwd)| ProjectAuthorized {
                name: project_authorizations(),
                root,
                cwd,
            })
            .collect()
    }
}

pub async fn read_private(
    settings: &Settings,
    source: &str,
    scope: SettingsScope,
    cancel: &CancellationToken,
) -> Result<SettingsSnapshot<Value>> {
    settings.0.check_open(cancel)?;
    let (declared, path) = settings.0.private(source, scope)?;
    settings.0.read_source(declared, path, scope, cancel).await
}

pub async fn replace_private(
    settings: &Settings,
    source: &str,
    scope: SettingsScope,
    expected_revision: &str,
    document: Value,
    cancel: &CancellationToken,
) -> Result<SettingsSnapshot<Value>> {
    settings.0.check_open(cancel)?;
    let (declared, path) = settings.0.private(source, scope)?;
    let document = declared
        .prepare(document)
        .map_err(SettingsError::Document)?;
    settings
        .0
        .replace(
            declared,
            path,
            scope,
            expected_revision,
            document,
            |_, _| Ok(()),
            cancel,
        )
        .await
}

impl SettingsEngine {
    fn locate_in(
        &self,
        registry: &Registrations<Source>,
        source: &str,
        scope: SettingsScope,
    ) -> Result<(Arc<Declared>, String)> {
        let declared = registry
            .get(source)
            .map(|registered| registered.value.declared.clone())
            .ok_or(SettingsError::UnknownSource)?;
        if let SettingsScope::Project(root) = scope {
            if declared.declaration.project_file.is_none() {
                return Err(SettingsError::InvalidScope("source has no project scope"));
            }
            if self.project_path(root).is_err() {
                return Err(SettingsError::InvalidScope("unauthorized project"));
            }
        }
        let path = self.locate(
            &declared.declaration.user_file,
            declared.declaration.project_file.as_deref(),
            scope,
        )?;
        Ok((declared, path))
    }
    pub(super) fn declared(
        &self,
        source: &str,
        scope: SettingsScope,
    ) -> Result<(Arc<Declared>, String)> {
        self.locate_in(&self.sources, source, scope)
    }
    pub(super) fn private(
        &self,
        source: &str,
        scope: SettingsScope,
    ) -> Result<(Arc<Declared>, String)> {
        self.locate_in(&self.private_sources, source, scope)
    }
    pub(super) fn declared_of(
        &self,
        id: &SourceId,
        scope: SettingsScope,
    ) -> Result<(Arc<Declared>, String)> {
        let registered = self
            .sources
            .get(&id.source)
            .ok_or(SettingsError::UnknownSource)?;
        if registered.value.owner != id.instance {
            return Err(SettingsError::InvalidSource);
        }
        self.declared(&id.source, scope)
    }
    pub(super) async fn read_user(
        &self,
        source: &str,
        scope: SettingsScope,
        cancel: &CancellationToken,
    ) -> Result<SettingsSnapshot<Value>> {
        self.check_open(cancel)?;
        let (declared, path) = self.declared(source, scope)?;
        self.read_source(declared, path, scope, cancel).await
    }
    pub(super) async fn replace_user(
        self: &Arc<Self>,
        source: &str,
        scope: SettingsScope,
        expected: &str,
        document: Value,
        cancel: &CancellationToken,
    ) -> Result<SettingsSnapshot<Value>> {
        self.check_open(cancel)?;
        let (declared, path) = self.declared(source, scope)?;
        let document = declared
            .prepare(document)
            .map_err(SettingsError::Document)?;
        self.replace(
            declared,
            path,
            scope,
            expected,
            document,
            |_, _| Ok(()),
            cancel,
        )
        .await
    }
    pub(super) async fn change_declared_at<F>(
        self: &Arc<Self>,
        declared: Arc<Declared>,
        path: String,
        scope: SettingsScope,
        change: &F,
        cancel: &CancellationToken,
    ) -> std::result::Result<SettingsSnapshot<Value>, SettingsFaceError>
    where
        F: Fn(Value) -> BoxFuture<'static, std::result::Result<Value, SettingsFaceError>>
            + Send
            + Sync,
    {
        loop {
            self.check_open(cancel)?;
            let current = self
                .read_source(declared.clone(), path.clone(), scope, cancel)
                .await?;
            let next = tokio::select! {
                biased;
                _ = self.stopping.cancelled() => return Err(SettingsError::Closed.into()),
                _ = cancel.cancelled() => return Err(SettingsError::Cancelled.into()),
                next = change(current.document) => next?,
            };
            let next = declared.prepare(next).map_err(SettingsError::Document)?;
            let rules = declared.clone();
            let written = self
                .replace(
                    declared.clone(),
                    path.clone(),
                    scope,
                    &current.revision,
                    next,
                    move |current, next| rules.user_only(current, next),
                    cancel,
                )
                .await;
            match written {
                Err(SettingsError::Conflict) => continue,
                written => return Ok(written?),
            }
        }
    }
    pub(super) async fn agent_read(
        &self,
        source: &str,
        scope: SettingsScope,
        cancel: &CancellationToken,
    ) -> Result<AgentDocument> {
        self.check_open(cancel)?;
        let (declared, path) = self.declared(source, scope)?;
        let snapshot = self
            .read_source(declared.clone(), path, scope, cancel)
            .await?;
        Ok(AgentDocument::redact(
            declared.declaration(),
            snapshot.document,
        ))
    }
    pub(super) async fn agent_set(
        self: &Arc<Self>,
        source: &str,
        scope: SettingsScope,
        pointer: String,
        value: Value,
        cancel: &CancellationToken,
    ) -> std::result::Result<AgentDocument, SettingsFaceError> {
        self.check_open(cancel)?;
        let (declared, path) = self.declared(source, scope)?;
        let declaration = declared.declaration().clone();
        let member = schema_at(&declaration.schema, &pointer)
            .ok_or_else(|| SettingsError::Document(format!("no declared member at {pointer}")))?;
        if holds_write_only(member) {
            return Err(SettingsFaceError::Rejected {
                reason: "write_only".into(),
                message: format!(
                    "settings member {pointer} holds a write-only value; only the user sets it"
                ),
            });
        }
        if declaration.user_only.iter().any(|name| name == &pointer) {
            return Err(SettingsError::UserOnlyField(pointer).into());
        }
        let change = move |mut next: Value| {
            let pointer = pointer.clone();
            let value = value.clone();
            Box::pin(async move {
                if !set_pointer(&mut next, &pointer, value) {
                    return Err(SettingsFaceError::Rejected {
                        reason: "unknown_member".into(),
                        message: format!("no member at {pointer}"),
                    });
                }
                Ok(next)
            }) as BoxFuture<'static, std::result::Result<Value, SettingsFaceError>>
        };
        let snapshot = self
            .change_declared_at(declared, path, scope, &change, cancel)
            .await?;
        Ok(AgentDocument::redact(&declaration, snapshot.document))
    }
    pub(super) fn declared_sources(&self, instance: Option<&str>) -> Vec<DeclaredSource> {
        self.sources
            .all()
            .iter()
            .filter(|registered| instance.is_none_or(|instance| registered.value.owner == instance))
            .map(|registered| {
                let declared = &registered.value.declared;
                let declaration = declared.declaration();
                DeclaredSource {
                    id: SourceId {
                        instance: registered.value.owner.clone(),
                        source: declaration.source.clone(),
                    },
                    schema: declaration.schema.clone(),
                    project: declaration.project_file.is_some(),
                    user_only: declaration.user_only.clone(),
                    write_only_hint: holds_write_only(&declaration.schema),
                }
            })
            .collect()
    }
}
