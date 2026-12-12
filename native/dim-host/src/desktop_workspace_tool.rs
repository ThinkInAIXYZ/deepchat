//! Per-call consent for the fixed, argument-free desktop workspace tool. Only its
//! actual handler can create a waiter. Dim dispatches it from the committed
//! top-level tool call. The waiter and its review nonce die with that execution.
use dim_agent_capabilities::{
    host::{HostFuture, ToolExecutionContext},
    tool_registry::{ToolContribution, ToolHandler, ToolRegistry, definition},
};
use dim_agent_runtime::{AgentBuilder, Feature, SessionConfig, SessionIdentity};
use dim_agent_types::{ToolCall, ToolResult};
use dim_app_server::storage::SessionStore;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) const NAME: &str = "list_workspace_names";
const CHANGED: &str = "The selected local workspace folder is unavailable or has changed.";
const GRANT_ERROR: &str = "Could not access this conversation’s workspace listing permission.";
const NOT_PENDING: &str = "This workspace request is no longer pending. Refresh the conversation.";
const REVIEW_EXPIRED: &str = "Review this workspace request again before allowing it.";
const REVIEW_TTL: Duration = Duration::from_secs(90);
const LIMIT: usize = 64;
const MAX_SCANNED: usize = 256;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectoryIdentity {
    device: u64,
    inode: u64,
    birth_seconds: i64,
    birth_nanos: i64,
}

// Controls, bidi overrides and zero-width formatting could disguise the exact
// folder in the review. Require a representable path, and omit such entry names.
fn displayable(text: &str) -> bool {
    !text.chars().any(|c| {
        c.is_control()
            || matches!(c,
        '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' |
        '\u{2060}'..='\u{206f}' | '\u{feff}')
    })
}

struct Directory {
    path: String,
    identity: DirectoryIdentity,
    #[cfg(target_os = "macos")]
    descriptor: std::os::fd::OwnedFd,
}

impl DirectoryIdentity {
    #[cfg(target_os = "macos")]
    fn open(self, path: &str) -> Result<Directory, &'static str> {
        use nix::{
            fcntl::{OFlag, open},
            mount::MntFlags,
            sys::{
                stat::{Mode, fstat},
                statfs::fstatfs,
            },
        };
        let root = Path::new(path);
        if !root.is_absolute()
            || path.len() > 4096
            || !displayable(path)
            || self.inode == 0
            || self.birth_seconds <= 0
            || !(0..1_000_000_000).contains(&self.birth_nanos)
            || fs::canonicalize(root).ok().as_deref().map(Path::as_os_str) != Some(root.as_os_str())
        {
            return Err(CHANGED);
        }
        let flags = OFlag::O_RDONLY
            | OFlag::O_DIRECTORY
            | OFlag::O_CLOEXEC
            | OFlag::O_NOFOLLOW
            | OFlag::O_NONBLOCK;
        let descriptor = open(root, flags, Mode::empty()).map_err(|_| CHANGED)?;
        let info = fstat(&descriptor).map_err(|_| CHANGED)?;
        // SF_DATALESS is the public Darwin stat flag for a file-provider placeholder.
        if info.st_dev as u32 as u64 != self.device
            || info.st_ino != self.inode
            || info.st_birthtime != self.birth_seconds
            || info.st_birthtime_nsec != self.birth_nanos
            || info.st_flags & 0x40000000 != 0
            || !fstatfs(&descriptor)
                .map_err(|_| CHANGED)?
                .flags()
                .contains(MntFlags::MNT_LOCAL)
        {
            return Err(CHANGED);
        }
        Ok(Directory {
            path: path.into(),
            identity: self,
            descriptor,
        })
    }

    #[cfg(not(target_os = "macos"))]
    fn open(self, _: &str) -> Result<Directory, &'static str> {
        Err(CHANGED)
    }

    pub(crate) fn validate(self, path: &str) -> Result<(), &'static str> {
        self.open(path).map(drop)
    }
}

impl Directory {
    #[cfg(target_os = "macos")]
    fn names(&self, cancel: &CancellationToken) -> Result<Value, &'static str> {
        use nix::{dir::Dir, fcntl::OFlag, sys::stat::Mode};
        self.identity.validate(&self.path)?;
        let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW;
        let mut directory =
            Dir::openat(&self.descriptor, ".", flags, Mode::empty()).map_err(|_| CHANGED)?;
        let mut names = Vec::new();
        let mut entries = directory.iter();
        let mut truncated = true;
        for _ in 0..MAX_SCANNED {
            if cancel.is_cancelled() {
                return Err(NOT_PENDING);
            }
            let Some(entry) = entries.next() else {
                truncated = false;
                break;
            };
            let entry = entry.map_err(|_| CHANGED)?;
            if let Ok(name) = entry.file_name().to_str()
                && !name.starts_with('.')
                && displayable(name)
            {
                if names.len() == LIMIT {
                    break;
                }
                names.push(name.to_owned());
            }
        }
        self.identity.validate(&self.path)?;
        names.sort();
        Ok(json!({"names": names, "truncated": truncated}))
    }

    #[cfg(not(target_os = "macos"))]
    fn names(&self, _: &CancellationToken) -> Result<Value, &'static str> {
        Err(CHANGED)
    }
}

struct Pending {
    physical: String,
    turn: String,
    root: Arc<Directory>,
    cancel: CancellationToken,
    review: Option<(Uuid, Instant)>,
    result: oneshot::Sender<ToolResult>,
}

impl Pending {
    fn matches(&self, physical: &str, turn: &str) -> bool {
        self.physical == physical
            && self.turn == turn
            && !self.cancel.is_cancelled()
            && !self.result.is_closed()
    }
}

pub(crate) struct WorkspaceApprovals {
    product_home: PathBuf,
    pending: Mutex<BTreeMap<Uuid, Pending>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    product: Uuid,
    cwd: String,
    identity: DirectoryIdentity,
}

impl WorkspaceApprovals {
    pub(crate) fn new(product_home: PathBuf) -> Self {
        Self {
            product_home,
            pending: Mutex::default(),
        }
    }

    fn grant_file(&self, product: Uuid) -> PathBuf {
        self.product_home
            .join(format!("native-workspace-list-{product}.json"))
    }

    fn private_home(&self) -> Result<fs::Metadata, &'static str> {
        let directory = fs::symlink_metadata(&self.product_home).map_err(|_| GRANT_ERROR)?;
        if !directory.is_dir() || directory.mode() & 0o077 != 0 {
            return Err(GRANT_ERROR);
        }
        Ok(directory)
    }

    pub(crate) fn save(
        &self,
        product: Uuid,
        cwd: &str,
        identity: DirectoryIdentity,
    ) -> Result<(), &'static str> {
        self.private_home()?;
        let bytes = serde_json::to_vec(&Grant {
            product,
            cwd: cwd.into(),
            identity,
        })
        .map_err(|_| GRANT_ERROR)?;
        let temporary = self
            .product_home
            .join(format!(".workspace-grant-{}.tmp", Uuid::new_v4()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(|_| GRANT_ERROR)?;
        let grant = self.grant_file(product);
        if file
            .write_all(&bytes)
            .and_then(|_| file.sync_all())
            .and_then(|_| fs::hard_link(&temporary, &grant))
            .is_err()
        {
            let _ = fs::remove_file(temporary);
            return Err(GRANT_ERROR);
        }
        if fs::remove_file(&temporary).is_err() {
            // Roll back only the link this call published. Another desktop
            // process may already have removed or replaced the grant.
            if let (Ok(ours), Ok(published)) = (file.metadata(), fs::symlink_metadata(&grant))
                && (ours.dev(), ours.ino()) == (published.dev(), published.ino())
            {
                let _ = fs::remove_file(grant);
            }
            return Err(GRANT_ERROR);
        }
        Ok(())
    }

    pub(crate) fn forget(&self, product: Uuid) -> Result<(), &'static str> {
        match fs::remove_file(self.grant_file(product)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err(GRANT_ERROR),
        }
    }

    #[cfg(target_os = "macos")]
    fn directory(&self, product: Uuid, path: &str) -> Result<Directory, &'static str> {
        use nix::fcntl::OFlag;
        const MAX_GRANT: u64 = 32 * 1024;
        let home = self.private_home()?;
        let flags = OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
        let file = File::options()
            .read(true)
            .custom_flags(flags.bits())
            .open(self.grant_file(product))
            .map_err(|_| GRANT_ERROR)?;
        let metadata = file.metadata().map_err(|_| GRANT_ERROR)?;
        if !metadata.is_file()
            || metadata.mode() & 0o077 != 0
            || metadata.nlink() != 1
            || metadata.len() > MAX_GRANT
            || metadata.uid() != home.uid()
        {
            return Err(GRANT_ERROR);
        }
        let mut bytes = Vec::new();
        file.take(MAX_GRANT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| GRANT_ERROR)?;
        if bytes.len() as u64 > MAX_GRANT {
            return Err(GRANT_ERROR);
        }
        let grant: Grant = serde_json::from_slice(&bytes).map_err(|_| GRANT_ERROR)?;
        if grant.product != product || grant.cwd != path {
            return Err(GRANT_ERROR);
        }
        grant.identity.open(path)
    }

    #[cfg(not(target_os = "macos"))]
    fn directory(&self, _: Uuid, _: &str) -> Result<Directory, &'static str> {
        Err(GRANT_ERROR)
    }

    pub(crate) fn is_pending(&self, physical: &str, turn: &str, id: Uuid) -> bool {
        self.pending
            .lock()
            .unwrap()
            .get(&id)
            .is_some_and(|p| p.matches(physical, turn))
    }

    pub(crate) fn rows(&self, physical: &str, turn: &str) -> Vec<Value> {
        self.pending
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p.matches(physical, turn))
            .map(|(id, _)| json!({"id":id,"toolName":NAME,"reviewKind":"workspaceList"}))
            .collect()
    }

    pub(crate) fn review(
        &self,
        physical: &str,
        turn: &str,
        id: Uuid,
    ) -> Result<Value, &'static str> {
        let root = {
            let table = self.pending.lock().unwrap();
            table
                .get(&id)
                .filter(|p| p.matches(physical, turn))
                .ok_or(NOT_PENDING)?
                .root
                .clone()
        };
        root.identity.validate(&root.path)?;
        let mut table = self.pending.lock().unwrap();
        let pending = table
            .get_mut(&id)
            .filter(|p| p.matches(physical, turn))
            .ok_or(NOT_PENDING)?;
        let review = Uuid::new_v4();
        pending.review = Some((review, Instant::now() + REVIEW_TTL));
        Ok(json!({"reviewId":review,"workspacePath":root.path}))
    }

    pub(crate) fn settle(
        &self,
        physical: &str,
        turn: &str,
        id: Uuid,
        review: Option<Uuid>,
    ) -> Result<(), &'static str> {
        let pending = {
            let mut table = self.pending.lock().unwrap();
            let pending = table
                .get(&id)
                .filter(|p| p.matches(physical, turn))
                .ok_or(NOT_PENDING)?;
            if let Some(review) = review
                && !pending
                    .review
                    .is_some_and(|(current, until)| current == review && Instant::now() < until)
            {
                return Err(REVIEW_EXPIRED);
            }
            table.remove(&id).expect("the waiting call is locked")
        };
        if pending.cancel.is_cancelled() {
            return Err(NOT_PENDING);
        }
        let (result, status) = if review.is_some() {
            match pending.root.names(&pending.cancel) {
                Ok(value) => (ToolResult::text(value.to_string()), Ok(())),
                Err(error) => (ToolResult::error(error), Err(error)),
            }
        } else {
            (
                ToolResult::error("The user declined to share workspace names."),
                Ok(()),
            )
        };
        if pending.cancel.is_cancelled() {
            return Err(NOT_PENDING);
        }
        pending.result.send(result).map_err(|_| NOT_PENDING)?;
        status
    }
}

struct Waiting<'a>(&'a WorkspaceApprovals, Uuid);
impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.pending.lock().unwrap().remove(&self.1);
    }
}

struct WorkspaceTool {
    approvals: Arc<WorkspaceApprovals>,
    store: Arc<SessionStore>,
    physical: Uuid,
    cwd: String,
}
impl ToolHandler for WorkspaceTool {
    fn risk(&self, call: &ToolCall) -> Option<&'static str> {
        // execute rejects every argument before touching storage. Prevent the
        // SDK's generic file-read admission from resolving a fabricated path.
        (!call.input.is_empty()).then_some("session")
    }

    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            if call.name != NAME
                || !call.input.is_empty()
                || context.branch_id != "main"
                || dim_agent_runtime::core::current_parent_call_id().is_some()
                || cancel.is_cancelled()
            {
                return Ok(ToolResult::error(
                    "This tool accepts only an empty object on the main branch.",
                ));
            }
            let Ok(Some((product, _))) = self.store.desktop_history_product(self.physical).await
            else {
                return Ok(ToolResult::error(GRANT_ERROR));
            };
            let root = match self.approvals.directory(product, &self.cwd) {
                Ok(root) => Arc::new(root),
                Err(error) => return Ok(ToolResult::error(error)),
            };
            let id = Uuid::new_v4();
            let (result, response) = oneshot::channel();
            {
                let mut pending = self.approvals.pending.lock().unwrap();
                if pending.len() >= 128 || cancel.is_cancelled() {
                    return Ok(ToolResult::error(NOT_PENDING));
                }
                pending.insert(
                    id,
                    Pending {
                        physical: self.physical.to_string(),
                        turn: context.turn_id,
                        root,
                        cancel: cancel.clone(),
                        review: None,
                        result,
                    },
                );
            }
            let _waiting = Waiting(&self.approvals, id);
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Ok(ToolResult::error(NOT_PENDING)),
                result = response => Ok(result.unwrap_or_else(|_| ToolResult::error(NOT_PENDING))),
            }
        })
    }
}

pub(crate) fn install(builder: &mut AgentBuilder, approvals: Arc<WorkspaceApprovals>) {
    builder.require_feature(Feature::new("DesktopWorkspaceList").session(
        "DesktopWorkspaceList",
        move |names| {
            Ok(Box::new(Plugin {
                approvals: approvals.clone(),
                registry: names.key()?,
                identity: names.key()?,
                config: names.key()?,
            }))
        },
    ));
}

struct Plugin {
    approvals: Arc<WorkspaceApprovals>,
    registry: Key<ToolRegistry>,
    identity: Key<SessionIdentity>,
    config: Key<SessionConfig>,
}
impl DynPlugin for Plugin {
    fn name(&self) -> &str {
        "DesktopWorkspaceList"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.registry.erase(),
            self.identity.erase(),
            self.config.erase(),
            TypeKey::of::<SessionStore>(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let config = ctx.require_at(&self.config)?;
            let identity = ctx.require_at(&self.identity)?;
            if !config
                .tools
                .as_ref()
                .is_some_and(|tools| tools.iter().any(|t| t == NAME))
                || !crate::desktop_chat::supported_chat(&config)
            {
                return Ok(Effect::Done);
            }
            let Ok(physical) = Uuid::parse_str(&identity.session_id) else {
                return Ok(Effect::Done);
            };
            let mut definition = definition(
                NAME,
                "Ask the user to share up to 64 non-dot entry names directly inside this conversation’s selected workspace. Takes no arguments. No file contents are read.",
                json!({"type":"object","properties":{},"additionalProperties":false}),
            );
            definition.risk = Some("read_filesystem".into());
            ctx.require_at(&self.registry)?.register(
                ctx,
                ToolContribution {
                    definition,
                    handler: Arc::new(WorkspaceTool {
                        approvals: self.approvals.clone(),
                        store: ctx.require::<SessionStore>()?,
                        physical,
                        cwd: config.cwd.clone(),
                    }),
                },
            )?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use nix::{
        sys::stat::{Mode, stat},
        unistd::mkfifo,
    };
    use std::os::unix::fs::{DirBuilderExt, symlink};

    #[test]
    fn grant_rejects_a_copied_identity_symlink_or_fifo() {
        let path = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("workspace-grant-{}", Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        let info = stat(&path).unwrap();
        let identity = DirectoryIdentity {
            device: info.st_dev as u32 as u64,
            inode: info.st_ino,
            birth_seconds: info.st_birthtime,
            birth_nanos: info.st_birthtime_nsec,
        };
        let store = WorkspaceApprovals::new(path.clone());
        let cwd = path.to_str().unwrap();
        let product = Uuid::new_v4();
        let fork = Uuid::new_v4();
        store.save(product, cwd, identity).unwrap();
        assert!(store.directory(product, cwd).is_ok());
        assert!(store.directory(fork, cwd).is_err());
        fs::copy(store.grant_file(product), store.grant_file(fork)).unwrap();
        assert!(store.directory(fork, cwd).is_err());
        store.forget(fork).unwrap();
        let original = path.join("original-grant");
        let grant = store.grant_file(product);
        fs::rename(&grant, &original).unwrap();
        symlink(&original, &grant).unwrap();
        assert!(store.directory(product, cwd).is_err());
        fs::remove_file(&grant).unwrap();
        mkfifo(&grant, Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        assert!(store.directory(product, cwd).is_err());
        fs::remove_dir_all(path).unwrap();
    }
}
