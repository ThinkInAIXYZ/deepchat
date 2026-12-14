//! A process-backed ACP session owned by this helper. The app holds its private
//! control socket and the dedicated process group. No agent-selected commands,
//! environment, MCP servers, filesystem methods or terminal methods are accepted.
use super::{CANCEL_TIMEOUT, MAX_PROMPT, SETUP_TIMEOUT, TURN_TIMEOUT, inherited_stream, wire};
use crate::desktop_acp_history::AcpHistory;
use nix::{
    fcntl::{OFlag, open},
    mount::MntFlags,
    sys::{
        stat::{Mode, fstat},
        statfs::fstatfs,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    os::{fd::OwnedFd, unix::fs::MetadataExt},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, BufReader},
    net::{UnixStream, unix::OwnedWriteHalf},
    process::{Child, Command},
    sync::mpsc,
    time::{Instant, timeout, timeout_at},
};
use uuid::Uuid;
use wire::{Peer, ProcessOutcome, StopReason, read_json_line, sanitize_error_text, write_json_line};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Identity {
    device: u64,
    inode: u64,
    size: u64,
    changed_seconds: i64,
    changed_nanoseconds: i64,
}

const SPEC_SETUP_TIMEOUT: Duration = Duration::from_secs(90);
const SPEC_TURN_TIMEOUT: Duration = Duration::from_secs(600);
const SPEC_MAX_PROMPT: usize = 256 * 1024;
const PERMISSION_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_SPEC_ARGS: usize = 64;
const MAX_SPEC_ENV: usize = 256;
const MAX_STDERR_CAPTURE: usize = 4096;

#[derive(Clone, Default)]
struct StderrCapture {
    buf: Arc<Mutex<Vec<u8>>>,
}

impl StderrCapture {
    fn spawn(mut stderr: tokio::process::ChildStderr) -> Self {
        let capture = Self::default();
        let buf = capture.buf.clone();
        tokio::spawn(async move {
            let mut chunk = [0u8; 512];
            while let Ok(n) = stderr.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                if let Ok(mut guard) = buf.lock() {
                    if guard.len() + n > MAX_STDERR_CAPTURE {
                        let excess = (guard.len() + n).saturating_sub(MAX_STDERR_CAPTURE);
                        let drain = excess.min(guard.len());
                        guard.drain(..drain);
                    }
                    let take = n.min(MAX_STDERR_CAPTURE);
                    guard.extend_from_slice(&chunk[n - take..n]);
                }
            }
        });
        capture
    }

    fn summary(&self) -> Option<String> {
        let raw = self.buf.lock().ok()?;
        if raw.is_empty() {
            return None;
        }
        let text = String::from_utf8_lossy(&raw);
        let tail = text
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default();
        let clean = sanitize_error_text(tail);
        if clean.is_empty() { None } else { Some(clean) }
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Request {
    Open {
        executable: String,
        identity: Identity,
        product_home: String,
        agent_id: String,
        conversation_id: String,
    },
    OpenSpec {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        cwd: String,
        product_home: String,
        agent_id: String,
        conversation_id: String,
    },
    CheckSpec {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        cwd: String,
    },
    Prompt {
        turn_id: String,
        text: String,
    },
    Cancel {
        turn_id: String,
    },
    PermissionResponse {
        request_id: String,
        #[serde(default)]
        option_id: Option<String>,
    },
    Close {},
}

#[derive(Serialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Event<'a> {
    Ready {
        #[serde(skip_serializing_if = "Option::is_none")]
        agent_name: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent_version: Option<&'a str>,
    },
    Failed {
        #[serde(skip_serializing_if = "Option::is_none")]
        turn_id: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<&'a str>,
    },
    TimedOut,
    Delta {
        turn_id: &'a str,
        text: &'a str,
    },
    ToolActivity {
        turn_id: &'a str,
        call_id: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<&'a str>,
        kind: &'a str,
        tool_status: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<&'a str>,
    },
    PermissionRequest {
        request_id: &'a str,
        turn_id: &'a str,
        tool_call_id: &'a str,
        title: &'a str,
        kind: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<&'a str>,
        options: &'a [wire::PermissionOptionInfo],
    },
    Completed {
        turn_id: &'a str,
        text: &'a str,
        stop_reason: StopReason,
    },
    Cancelled {
        turn_id: &'a str,
    },
    Unknown {
        turn_id: &'a str,
    },
}

fn spawn_peer(path: &str, identity: Identity, cwd: &Path) -> Result<(Child, Peer), ()> {
    let executable = Path::new(path);
    if !executable.is_absolute()
        || path.len() > 4096
        || path.chars().any(char::is_control)
        || fs::canonicalize(executable).map_err(|_| ())?.as_os_str() != executable.as_os_str()
        || fs::metadata(cwd).map_err(|_| ())?.mode() & 0o777 != 0o700
        || fs::read_dir(cwd).map_err(|_| ())?.next().is_some()
    {
        return Err(());
    }
    let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let file = open(executable, flags, Mode::empty()).map_err(|_| ())?;
    let stat = fstat(&file).map_err(|_| ())?;
    if stat.st_mode & nix::libc::S_IFMT != nix::libc::S_IFREG
        || stat.st_mode & 0o6000 != 0
        || stat.st_dev as u32 as u64 != identity.device
        || stat.st_ino != identity.inode
        || u64::try_from(stat.st_size).ok() != Some(identity.size)
        || stat.st_ctime != identity.changed_seconds
        || stat.st_ctime_nsec != identity.changed_nanoseconds
        || !fstatfs(&file)
            .map_err(|_| ())?
            .flags()
            .contains(MntFlags::MNT_LOCAL)
    {
        return Err(());
    }
    let (host_stream, agent_stream) = std::os::unix::net::UnixStream::pair().map_err(|_| ())?;
    host_stream.set_nonblocking(true).map_err(|_| ())?;
    let peer = Peer::new(UnixStream::from_std(host_stream).map_err(|_| ())?);
    let input = OwnedFd::from(agent_stream.try_clone().map_err(|_| ())?);
    let output = OwnedFd::from(agent_stream);
    // Darwin spawns by path. Resolve its volume file-ID path while the verified
    // inode is held open so replacing the selected path cannot select a new image.
    let by_id = format!("/.vol/{}/{}", identity.device, identity.inode);
    let object = fs::metadata(&by_id).map_err(|_| ())?;
    if object.dev() != identity.device || object.ino() != identity.inode {
        return Err(());
    }
    let child = Command::new(by_id)
        .arg0(executable)
        .env_clear()
        .env("HOME", cwd)
        .env("TMPDIR", cwd)
        .env("LANG", "C")
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .current_dir(cwd)
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(output))
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| ())?;
    Ok((child, peer))
}

fn spawn_peer_spec(
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: &Path,
) -> Result<(Child, Peer, Option<StderrCapture>), ()> {
    if command.trim().is_empty()
        || command.len() > 4096
        || command.chars().any(char::is_control)
        || args.len() > MAX_SPEC_ARGS
        || args
            .iter()
            .any(|arg| arg.len() > 4096 || arg.contains('\0'))
        || env.len() > MAX_SPEC_ENV
        || env.iter().any(|(k, v)| {
            k.is_empty()
                || k.len() > 256
                || k.contains('=')
                || k.contains('\0')
                || k.chars().any(char::is_control)
                || v.len() > 16 * 1024
                || v.contains('\0')
        })
        || !cwd.is_absolute()
        || !cwd.is_dir()
    {
        return Err(());
    }
    let mut cmd = Command::new(command);
    cmd.args(args)
        .env_clear()
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|_| ())?;
    let stdin = child.stdin.take().ok_or(())?;
    let stdout = child.stdout.take().ok_or(())?;
    let peer = Peer::from_pipes(stdin, stdout);
    let stderr = child.stderr.take().map(StderrCapture::spawn);
    Ok((child, peer, stderr))
}

fn collect_diagnostic(stderr: Option<&StderrCapture>, peer: &Peer) -> Option<String> {
    stderr
        .and_then(StderrCapture::summary)
        .or_else(|| peer.last_stdout_note())
}

pub(super) async fn serve() -> Result<(), ()> {
    let (reader, mut writer) = inherited_stream(io::stdin()).map_err(|_| ())?.into_split();
    let mut reader = BufReader::new(reader);
    let open = timeout(SETUP_TIMEOUT, read_json_line(&mut reader, 64 * 1024)).await;
    let first = match open {
        Ok(Ok(req)) => req,
        _ => {
            return write_json_line(
                &mut writer,
                &Event::Failed {
                    turn_id: None,
                    message: None,
                },
            )
            .await;
        }
    };

    if let Request::CheckSpec {
        command,
        args,
        env,
        cwd,
    } = first
    {
        let cwd_path = PathBuf::from(&cwd);
        let Ok((mut child, mut peer, stderr)) = spawn_peer_spec(&command, &args, &env, &cwd_path)
        else {
            return write_json_line(
                &mut writer,
                &Event::Failed {
                    turn_id: None,
                    message: Some("Could not launch the ACP command. Check command path and workspace."),
                },
            )
            .await;
        };
        let (send, mut requests) = mpsc::channel(1);
        let pump = tokio::spawn(async move {
            while let Ok(cmd) = read_json_line::<Request>(&mut reader, 1024).await {
                if send.send(cmd).await.is_err() {
                    break;
                }
            }
        });
        let outcome: Result<wire::InitInfo, (bool, Option<String>)> = tokio::select! {
            biased;
            _ = requests.recv() => Err((true, None)),
            _ = child.wait() => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                Err((false, collect_diagnostic(stderr.as_ref(), &peer)))
            }
            res = timeout(SPEC_SETUP_TIMEOUT, peer.initialize_with_info()) => match res {
                Ok(Ok(info)) => Ok(info),
                Ok(Err(msg)) => {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    Err((false, msg.or_else(|| collect_diagnostic(stderr.as_ref(), &peer))))
                }
                Err(_) => {
                    pump.abort();
                    drop(peer);
                    let _ = write_json_line(&mut writer, &Event::TimedOut).await;
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                    return Ok(());
                }
            }
        };
        pump.abort();
        drop(peer);
        let write_result = match outcome {
            Ok(info) => {
                write_json_line(
                    &mut writer,
                    &Event::Ready {
                        agent_name: info.agent_name.as_deref(),
                        agent_version: info.agent_version.as_deref(),
                    },
                )
                .await
            }
            Err((true, _)) => Ok(()),
            Err((false, msg)) => {
                write_json_line(
                    &mut writer,
                    &Event::Failed {
                        turn_id: None,
                        message: msg.as_deref(),
                    },
                )
                .await
            }
        };
        if child.try_wait().map_err(|_| ())?.is_none() {
            let _ = child.start_kill();
        }
        let _ = child.wait().await;
        return write_result;
    }

    let (product_home, agent_id, conversation_id, cwd_path, setup_timeout, is_spec, spawned) =
        match first {
            Request::Open {
                executable,
                identity,
                product_home,
                agent_id,
                conversation_id,
            } => {
                let cwd = std::env::current_dir().map_err(|_| ())?;
                let spawned = spawn_peer(&executable, identity, &cwd).map(|(c, p)| (c, p, None));
                (
                    product_home,
                    agent_id,
                    conversation_id,
                    cwd,
                    SETUP_TIMEOUT,
                    false,
                    spawned,
                )
            }
            Request::OpenSpec {
                command,
                args,
                env,
                cwd,
                product_home,
                agent_id,
                conversation_id,
            } => {
                let cwd_path = PathBuf::from(&cwd);
                let spawned = spawn_peer_spec(&command, &args, &env, &cwd_path);
                (
                    product_home,
                    agent_id,
                    conversation_id,
                    cwd_path,
                    SPEC_SETUP_TIMEOUT,
                    true,
                    spawned,
                )
            }
            _ => {
                return write_json_line(
                    &mut writer,
                    &Event::Failed {
                        turn_id: None,
                        message: None,
                    },
                )
                .await;
            }
        };

    let history_result = if is_spec {
        AcpHistory::open_or_create(Path::new(&product_home), &agent_id, &conversation_id)
    } else {
        AcpHistory::create(Path::new(&product_home), &agent_id, &conversation_id)
    };
    let Ok(mut history) = history_result else {
        return write_json_line(
            &mut writer,
            &Event::Failed {
                turn_id: None,
                message: None,
            },
        )
        .await;
    };
    let Ok((mut child, mut peer, stderr)) = spawned else {
        return write_json_line(
            &mut writer,
            &Event::Failed {
                turn_id: None,
                message: is_spec.then_some(
                    "Could not launch the ACP command. Check command path and workspace.",
                ),
            },
        )
        .await;
    };
    // One owner retains partial lines across turn completion and peer updates. A
    // bounded channel also keeps a busy UI from queuing unbounded prompt data.
    let (send, mut requests) = mpsc::channel(4);
    let pump = tokio::spawn(async move {
        while let Ok(command) = read_json_line(&mut reader, 512 * 1024).await {
            if send.send(command).await.is_err() {
                break;
            }
        }
    });
    let result = session(
        &mut history,
        &mut child,
        &mut peer,
        stderr.as_ref(),
        &mut writer,
        &mut requests,
        &cwd_path,
        setup_timeout,
        is_spec,
    )
    .await;
    pump.abort();
    drop(peer);
    if child.try_wait().map_err(|_| ())?.is_none() {
        let _ = child.start_kill();
    }
    child.wait().await.map_err(|_| ())?;
    result
}

#[allow(clippy::too_many_arguments)]
async fn session(
    history: &mut AcpHistory,
    child: &mut Child,
    peer: &mut Peer,
    stderr: Option<&StderrCapture>,
    writer: &mut OwnedWriteHalf,
    requests: &mut mpsc::Receiver<Request>,
    cwd: &Path,
    setup_timeout: Duration,
    is_spec: bool,
) -> Result<(), ()> {
    let max_prompt = if is_spec { SPEC_MAX_PROMPT } else { MAX_PROMPT };
    let turn_timeout = if is_spec {
        SPEC_TURN_TIMEOUT
    } else {
        TURN_TIMEOUT
    };
    let setup = tokio::select! {
        biased;
        _ = requests.recv() => return Ok(()),
        _ = child.wait() => {
            if is_spec {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let msg = if is_spec {
                collect_diagnostic(stderr, peer)
            } else {
                None
            };
            return write_json_line(writer, &Event::Failed { turn_id: None, message: msg.as_deref() }).await;
        }
        result = timeout(setup_timeout, peer.open_with_info(cwd.to_str().ok_or(())?)) => result,
    };
    let (session_id, init_info) = match setup {
        Ok(Ok(pair)) => pair,
        Ok(Err(msg)) => {
            if is_spec {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            let detail = if is_spec {
                msg.or_else(|| collect_diagnostic(stderr, peer))
            } else {
                msg
            };
            return write_json_line(
                writer,
                &Event::Failed {
                    turn_id: None,
                    message: detail.as_deref(),
                },
            )
            .await;
        }
        Err(_) => return write_json_line(writer, &Event::TimedOut).await,
    };
    write_json_line(
        writer,
        &Event::Ready {
            agent_name: init_info.agent_name.as_deref(),
            agent_version: init_info.agent_version.as_deref(),
        },
    )
    .await?;
    let mut rpc_id = wire::FIRST_PROMPT;
    loop {
        let command = tokio::select! {
            biased;
            _ = child.wait() => return Ok(()),
            frame = peer.next() => { peer.idle_frame(frame?).await?; continue; },
            command = requests.recv() => command,
        };
        match command {
            None | Some(Request::Close {}) => return Ok(()),
            Some(Request::Cancel { .. }) | Some(Request::PermissionResponse { .. }) => continue, // A completed turn can race Stop or late permission click.
            Some(Request::Prompt { turn_id, text }) => {
                let Ok(id) = Uuid::parse_str(&turn_id) else {
                    return Err(());
                };
                if id.to_string() != turn_id
                    || text.trim().is_empty()
                    || text.len() > max_prompt
                    || history.begin_turn(&turn_id, &text).is_err()
                {
                    return write_json_line(
                        writer,
                        &Event::Failed {
                            turn_id: Some(&turn_id),
                            message: None,
                        },
                    )
                    .await;
                }
                peer.reset_budget();
                let turn = Turn {
                    id: &turn_id,
                    rpc_id,
                    session: &session_id,
                    turn_timeout,
                };
                match turn
                    .run(history, child, peer, writer, requests, &text)
                    .await
                {
                    Ok(true) => rpc_id = rpc_id.checked_add(1).ok_or(())?,
                    Ok(false) => return Ok(()),
                    Err(()) => {
                        if is_spec {
                            tokio::time::sleep(Duration::from_millis(30)).await;
                            if let Some(detail) = collect_diagnostic(stderr, peer) {
                                let _ = history.finish_turn(&turn_id, "cancelled", None);
                                return write_json_line(
                                    writer,
                                    &Event::Failed {
                                        turn_id: Some(&turn_id),
                                        message: Some(&detail),
                                    },
                                )
                                .await;
                            }
                        }
                        return write_json_line(writer, &Event::Unknown { turn_id: &turn_id })
                            .await;
                    }
                }
            }
            Some(Request::Open { .. })
            | Some(Request::OpenSpec { .. })
            | Some(Request::CheckSpec { .. }) => return Err(()),
        }
    }
}

struct Turn<'a> {
    id: &'a str,
    rpc_id: u64,
    session: &'a str,
    turn_timeout: Duration,
}

impl<'a> Turn<'a> {
    async fn run(
        &self,
        history: &mut AcpHistory,
        child: &mut Child,
        peer: &mut Peer,
        writer: &mut OwnedWriteHalf,
        requests: &mut mpsc::Receiver<Request>,
        text: &str,
    ) -> Result<bool, ()> {
        peer.prompt(self.rpc_id, self.session, text).await?;
        let mut reply = String::new();
        let mut stopping = false;
        let mut peer_exited = false;
        let mut deadline = Instant::now() + self.turn_timeout;
        loop {
            if Instant::now() >= deadline {
                return Err(());
            }
            let frame = tokio::select! {
                biased;
                command = requests.recv() => match command {
                    Some(Request::Cancel { turn_id }) => {
                        if turn_id == self.id && !stopping {
                            stopping = true;
                            deadline = deadline.min(Instant::now() + CANCEL_TIMEOUT);
                            timeout_at(deadline, peer.cancel(self.session)).await.map_err(|_| ())??;
                        }
                        continue;
                    }
                    Some(Request::PermissionResponse { .. }) => continue,
                    None | Some(Request::Close {}) => {
                        if !stopping { let _ = peer.cancel(self.session).await; }
                        return Ok(false);
                    }
                    _ => return Err(()),
                },
                frame = timeout_at(deadline, peer.next()) => frame.map_err(|_| ())??,
                _ = child.wait(), if !peer_exited => {
                    // SIGCHLD may become readable before the peer pipe's last
                    // update or result. Drain frames to EOF with a bounded grace
                    // period if a descendant inherited the other pipe endpoint.
                    peer_exited = true;
                    deadline = deadline.min(Instant::now() + CANCEL_TIMEOUT);
                    continue;
                },
            };
            let previous = reply.len();
            let outcome = timeout_at(
                deadline,
                peer.process_session_frame(frame, self.rpc_id, self.session, &mut reply),
            )
            .await
            .map_err(|_| ())??;
            if reply.len() > previous
                && write_json_line(
                    writer,
                    &Event::Delta {
                        turn_id: self.id,
                        text: &reply[previous..],
                    },
                )
                .await
                .is_err()
            {
                // An interrupted write may have emitted part of its frame.
                return Ok(false);
            }
            match outcome {
                ProcessOutcome::Continue => {}
                ProcessOutcome::ToolActivity(tool) => {
                    if write_json_line(
                        writer,
                        &Event::ToolActivity {
                            turn_id: self.id,
                            call_id: &tool.call_id,
                            title: tool.title.as_deref(),
                            kind: &tool.kind,
                            tool_status: &tool.status,
                            detail: tool.detail.as_deref(),
                        },
                    )
                    .await
                    .is_err()
                    {
                        return Ok(false);
                    }
                }
                ProcessOutcome::PermissionRequest(prompt) => {
                    let request_id = Uuid::new_v4().to_string();
                    if write_json_line(
                        writer,
                        &Event::PermissionRequest {
                            request_id: &request_id,
                            turn_id: self.id,
                            tool_call_id: &prompt.tool_call_id,
                            title: &prompt.title,
                            kind: &prompt.kind,
                            detail: prompt.detail.as_deref(),
                            options: &prompt.options,
                        },
                    )
                    .await
                    .is_err()
                    {
                        return Ok(false);
                    }
                    let perm_deadline = Instant::now() + PERMISSION_TIMEOUT;
                    let rpc_id = prompt.rpc_id;
                    let decision = loop {
                        tokio::select! {
                            biased;
                            command = requests.recv() => match command {
                                Some(Request::PermissionResponse { request_id: resp_id, option_id }) => {
                                    if resp_id == request_id {
                                        break Some(option_id);
                                    }
                                }
                                Some(Request::Cancel { turn_id }) => {
                                    if turn_id == self.id {
                                        let _ = peer.respond_permission(rpc_id.clone(), None).await;
                                        if !stopping {
                                            stopping = true;
                                            deadline = deadline.min(Instant::now() + CANCEL_TIMEOUT);
                                            let _ = timeout_at(deadline, peer.cancel(self.session)).await;
                                        }
                                        break None;
                                    }
                                }
                                None | Some(Request::Close {}) => {
                                    let _ = peer.respond_permission(rpc_id, None).await;
                                    if !stopping {
                                        let _ = peer.cancel(self.session).await;
                                    }
                                    return Ok(false);
                                }
                                _ => return Err(()),
                            },
                            _ = child.wait(), if !peer_exited => {
                                peer_exited = true;
                                deadline = deadline.min(Instant::now() + CANCEL_TIMEOUT);
                                break None;
                            }
                            _ = tokio::time::sleep_until(perm_deadline) => {
                                break Some(None);
                            }
                        }
                    };
                    if let Some(option_id) = decision {
                        peer.respond_permission(rpc_id, option_id.as_deref()).await?;
                        deadline = Instant::now() + self.turn_timeout;
                    }
                }
                ProcessOutcome::RpcError(msg) => {
                    let _ = history.finish_turn(self.id, "cancelled", None);
                    return Ok(write_json_line(
                        writer,
                        &Event::Failed {
                            turn_id: Some(self.id),
                            message: Some(&msg),
                        },
                    )
                    .await
                    .is_ok());
                }
                ProcessOutcome::Completed(reason) => {
                    let event = if matches!(reason, StopReason::Cancelled) {
                        history.finish_turn(self.id, "cancelled", None)?;
                        Event::Cancelled { turn_id: self.id }
                    } else {
                        history.finish_turn(self.id, "completed", Some(&reply))?;
                        Event::Completed {
                            turn_id: self.id,
                            text: &reply,
                            stop_reason: reason,
                        }
                    };
                    return Ok(write_json_line(writer, &event).await.is_ok());
                }
            }
        }
    }
}
