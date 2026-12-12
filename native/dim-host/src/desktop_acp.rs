//! One ACP v1 text turn over two inherited, connected Unix stream socket pairs.
//! The caller supplies a private control channel on fd 0 and an ACP channel on fd 1.
//! An agent can use its end of the ACP socket for both stdin and stdout. The caller
//! sends a JSON line `{"type":"prompt","cwd":"/chosen","text":"..."}` and keeps its
//! write half open. `{"type":"cancel"}` or EOF requests cancellation. The single
//! result line is `completed` (with `text` and ACP `stopReason`), `cancelled`,
//! `failed`, or `unknown` after uncertain delivery. An initial `{"type":"check"}`
//! asks only for v1 initialization, returning `ready` on success. The helper then exits.
#[cfg(target_os = "macos")]
mod session;
mod wire;

use serde::{Deserialize, Serialize};
use std::{io, os::fd::AsFd, path::Path, time::Duration};
use tokio::{
    io::BufReader,
    net::UnixStream,
    time::{Instant, timeout, timeout_at},
};
use wire::{Peer, StopReason, read_json_line, write_json_line};

const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
const TURN_TIMEOUT: Duration = Duration::from_secs(120);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_PROMPT: usize = 32 * 1024;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
enum Command {
    Check {},
    Prompt { cwd: String, text: String },
    Cancel,
}

#[derive(Serialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Outcome {
    Ready,
    TimedOut,
    Failed,
    Cancelled,
    /// Delivery or completion could not be established after starting the prompt write.
    Unknown,
    Completed {
        text: String,
        stop_reason: StopReason,
    },
}

fn inherited_stream(descriptor: impl AsFd) -> io::Result<UnixStream> {
    let socket = std::os::unix::net::UnixStream::from(descriptor.as_fd().try_clone_to_owned()?);
    if !socket.peer_addr()?.is_unnamed() || !socket.local_addr()?.is_unnamed() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    socket.set_nonblocking(true)?;
    UnixStream::from_std(socket)
}

pub(crate) fn main() -> i32 {
    if std::env::args_os().len() != 2 {
        return 2;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let Ok(runtime) = runtime else { return 1 };
    #[cfg(target_os = "macos")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("acp-session")) {
        return if runtime.block_on(session::serve()).is_ok() {
            0
        } else {
            1
        };
    }
    if runtime.block_on(serve()).is_err() {
        // ACP and control messages can contain private data. Keep diagnostics static.
        eprintln!("ACP text transport unavailable");
        return 1;
    }
    0
}

async fn serve() -> Result<(), ()> {
    let control = inherited_stream(io::stdin()).map_err(|_| ())?;
    let (reader, mut writer) = control.into_split();
    let mut control = BufReader::new(reader);
    let result = match timeout(SETUP_TIMEOUT, read_json_line(&mut control, 256 * 1024)).await {
        Ok(Ok(Command::Check {})) => match inherited_stream(io::stdout()) {
            Ok(socket) => {
                let mut peer = Peer::new(socket);
                tokio::select! {
                    biased;
                    command = read_json_line::<Command>(&mut control, 128) => match command {
                        Ok(Command::Cancel) => Outcome::Cancelled,
                        _ => Outcome::Failed,
                    },
                    result = timeout(SETUP_TIMEOUT, peer.initialize()) => match result {
                        Ok(Ok(())) => Outcome::Ready,
                        Err(_) => Outcome::TimedOut,
                        Ok(Err(())) => Outcome::Failed,
                    },
                }
            }
            Err(_) => Outcome::Failed,
        },
        Ok(Ok(Command::Prompt { cwd, text }))
            if Path::new(&cwd).is_absolute()
                && cwd.len() <= 4096
                && !cwd.chars().any(char::is_control)
                && !text.trim().is_empty()
                && text.len() <= MAX_PROMPT =>
        {
            match inherited_stream(io::stdout()) {
                Ok(socket) => run(&mut control, Peer::new(socket), &cwd, &text).await,
                Err(_) => Outcome::Failed,
            }
        }
        _ => Outcome::Failed,
    };
    write_json_line(&mut writer, &result).await
}

async fn run(
    control: &mut BufReader<tokio::net::unix::OwnedReadHalf>,
    mut peer: Peer,
    cwd: &str,
    text: &str,
) -> Outcome {
    // A cancelled read may have consumed a partial line. Keep the same future for
    // the entire turn. EOF also revokes the caller's intent.
    let stop = read_json_line::<Command>(control, 128);
    tokio::pin!(stop);
    let session = tokio::select! {
        biased;
        command = &mut stop => return if matches!(command, Ok(Command::Cancel)) {
            Outcome::Cancelled
        } else { Outcome::Failed },
        result = timeout(SETUP_TIMEOUT, peer.open(cwd)) => match result {
            Ok(Ok(session)) => session,
            _ => return Outcome::Failed,
        },
    };
    tokio::select! {
        biased;
        _ = &mut stop => return Outcome::Unknown,
        sent = peer.prompt(wire::FIRST_PROMPT, &session, text) => if sent.is_err() { return Outcome::Unknown },
    }
    let mut reply = String::new();
    let mut deadline = Instant::now() + TURN_TIMEOUT;
    let mut stopping = false;
    loop {
        // Select cancellation only at frame boundaries: never append a cancel to
        // a partially written JSON-RPC response. Every write has its own deadline.
        let frame = tokio::select! {
            biased;
            _ = &mut stop, if !stopping => {
                stopping = true;
                deadline = deadline.min(Instant::now() + CANCEL_TIMEOUT);
                if !matches!(timeout_at(deadline, peer.cancel(&session)).await, Ok(Ok(()))) {
                    return Outcome::Unknown;
                }
                continue;
            }
            frame = timeout_at(deadline, peer.next()) => match frame {
                Ok(Ok(frame)) => frame,
                _ => return Outcome::Unknown,
            },
        };
        match timeout_at(
            deadline,
            peer.process(frame, wire::FIRST_PROMPT, &session, &mut reply),
        )
        .await
        {
            Ok(Ok(Some(StopReason::Cancelled))) => return Outcome::Cancelled,
            Ok(Ok(Some(reason))) => {
                return Outcome::Completed {
                    text: reply,
                    stop_reason: reason,
                };
            }
            Ok(Ok(None)) => (),
            _ => return Outcome::Unknown,
        }
    }
}
