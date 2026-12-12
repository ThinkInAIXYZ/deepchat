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
    fs, io,
    os::{fd::OwnedFd, unix::fs::MetadataExt},
    path::Path,
    process::Stdio,
};
use tokio::{
    io::BufReader,
    net::{UnixStream, unix::OwnedWriteHalf},
    process::{Child, Command},
    sync::mpsc,
    time::{Instant, timeout, timeout_at},
};
use uuid::Uuid;
use wire::{Peer, StopReason, read_json_line, write_json_line};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Identity {
    device: u64,
    inode: u64,
    size: u64,
    changed_seconds: i64,
    changed_nanoseconds: i64,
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
    Prompt {
        turn_id: String,
        text: String,
    },
    Cancel {
        turn_id: String,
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
    Ready,
    Failed {
        #[serde(skip_serializing_if = "Option::is_none")]
        turn_id: Option<&'a str>,
    },
    TimedOut,
    Delta {
        turn_id: &'a str,
        text: &'a str,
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

pub(super) async fn serve() -> Result<(), ()> {
    let (reader, mut writer) = inherited_stream(io::stdin()).map_err(|_| ())?.into_split();
    let mut reader = BufReader::new(reader);
    let open = timeout(SETUP_TIMEOUT, read_json_line(&mut reader, 32 * 1024)).await;
    let Ok(Ok(Request::Open {
        executable,
        identity,
        product_home,
        agent_id,
        conversation_id,
    })) = open
    else {
        return write_json_line(&mut writer, &Event::Failed { turn_id: None }).await;
    };
    let cwd = std::env::current_dir().map_err(|_| ())?;
    let Ok(mut history) = AcpHistory::create(Path::new(&product_home), &agent_id, &conversation_id)
    else {
        return write_json_line(&mut writer, &Event::Failed { turn_id: None }).await;
    };
    let Ok((mut child, mut peer)) = spawn_peer(&executable, identity, &cwd) else {
        return write_json_line(&mut writer, &Event::Failed { turn_id: None }).await;
    };
    // One owner retains partial lines across turn completion and peer updates. A
    // bounded channel also keeps a busy UI from queuing unbounded prompt data.
    let (send, mut requests) = mpsc::channel(1);
    let pump = tokio::spawn(async move {
        while let Ok(command) = read_json_line(&mut reader, 256 * 1024).await {
            if send.send(command).await.is_err() {
                break;
            }
        }
    });
    let result = session(
        &mut history,
        &mut child,
        &mut peer,
        &mut writer,
        &mut requests,
        &cwd,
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

async fn session(
    history: &mut AcpHistory,
    child: &mut Child,
    peer: &mut Peer,
    writer: &mut OwnedWriteHalf,
    requests: &mut mpsc::Receiver<Request>,
    cwd: &Path,
) -> Result<(), ()> {
    let setup = tokio::select! {
        biased;
        _ = requests.recv() => return Ok(()),
        _ = child.wait() => return write_json_line(writer, &Event::Failed { turn_id: None }).await,
        result = timeout(SETUP_TIMEOUT, peer.open(cwd.to_str().ok_or(())?)) => result,
    };
    let session_id = match setup {
        Ok(Ok(id)) => id,
        Ok(Err(())) => return write_json_line(writer, &Event::Failed { turn_id: None }).await,
        Err(_) => return write_json_line(writer, &Event::TimedOut).await,
    };
    write_json_line(writer, &Event::Ready).await?;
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
            Some(Request::Cancel { .. }) => continue, // A completed turn can race Stop.
            Some(Request::Prompt { turn_id, text }) => {
                let Ok(id) = Uuid::parse_str(&turn_id) else {
                    return Err(());
                };
                if id.to_string() != turn_id
                    || text.trim().is_empty()
                    || text.len() > MAX_PROMPT
                    || history.begin_turn(&turn_id, &text).is_err()
                {
                    return write_json_line(
                        writer,
                        &Event::Failed {
                            turn_id: Some(&turn_id),
                        },
                    )
                    .await;
                }
                peer.reset_budget();
                let turn = Turn {
                    id: &turn_id,
                    rpc_id,
                    session: &session_id,
                };
                match turn
                    .run(history, child, peer, writer, requests, &text)
                    .await
                {
                    Ok(true) => rpc_id = rpc_id.checked_add(1).ok_or(())?,
                    Ok(false) => return Ok(()),
                    Err(()) => {
                        return write_json_line(writer, &Event::Unknown { turn_id: &turn_id })
                            .await;
                    }
                }
            }
            Some(Request::Open { .. }) => return Err(()),
        }
    }
}

struct Turn<'a> {
    id: &'a str,
    rpc_id: u64,
    session: &'a str,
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
        let mut deadline = Instant::now() + TURN_TIMEOUT;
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
                    None | Some(Request::Close {}) => {
                        if !stopping { let _ = peer.cancel(self.session).await; }
                        return Ok(false);
                    }
                    _ => return Err(()),
                },
                frame = timeout_at(deadline, peer.next()) => frame.map_err(|_| ())??,
                _ = child.wait(), if !peer_exited => {
                    // SIGCHLD may become readable before the peer socket's last
                    // update or result. Drain frames to EOF with a bounded grace
                    // period if a descendant inherited the other socket endpoint.
                    peer_exited = true;
                    deadline = deadline.min(Instant::now() + CANCEL_TIMEOUT);
                    continue;
                },
            };
            let previous = reply.len();
            let reason = timeout_at(
                deadline,
                peer.process(frame, self.rpc_id, self.session, &mut reply),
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
            if let Some(reason) = reason {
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
