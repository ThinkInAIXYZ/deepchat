function replaceOnce(source, before, after) {
  if (source.split(before).length !== 2)
    throw new Error('Pinned desktop runtime transport seam changed')
  return source.replace(before, after)
}

const inProcessUnixClients = `
#[cfg(unix)]
static IN_PROCESS_UNIX_CLIENTS: std::sync::OnceLock<()> = std::sync::OnceLock::new();

pub(crate) fn in_process_unix_clients_required() -> bool {
    #[cfg(unix)]
    { IN_PROCESS_UNIX_CLIENTS.get().is_some() }
    #[cfg(not(unix))]
    { false }
}

/// Restricts the Unix App Server transport to clients in this process. The
/// desktop product exposes its separately authenticated desktop API instead.
#[cfg(unix)]
pub fn require_in_process_unix_clients() -> io::Result<()> {
    if !cfg!(any(target_os = "macos", target_os = "linux")) {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "Unix peer PID is unavailable"));
    }
    IN_PROCESS_UNIX_CLIENTS.get_or_init(|| ());
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn unix_peer_is_in_process(stream: &LocalStream) -> bool {
    use std::os::fd::AsRawFd;

    let mut pid: libc::pid_t = 0;
    let mut length = std::mem::size_of_val(&pid) as libc::socklen_t;
    // LOCAL_PEERPID is populated by the kernel from the connected Unix peer.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut length,
        )
    };
    result == 0 && length as usize == std::mem::size_of_val(&pid) && pid > 0
        && pid as u32 == std::process::id()
}

#[cfg(target_os = "linux")]
pub fn unix_peer_is_in_process(stream: &LocalStream) -> bool {
    stream.peer_cred().ok().and_then(|cred| cred.pid())
        .is_some_and(|pid| pid > 0 && pid as u32 == std::process::id())
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
pub fn unix_peer_is_in_process(_: &LocalStream) -> bool {
    false
}
`

export function patchDesktopRuntimeTransport(source) {
  return (
    replaceOnce(
      source,
      '                        };\n                        let hub = hub.clone();\n                        hub.tasks.clone().spawn(async move {\n                            run_local(hub, stream).await;',
      '                        };\n                        if in_process_unix_clients_required()\n                            && !unix_peer_is_in_process(&stream)\n                        {\n                            continue;\n                        }\n                        let hub = hub.clone();\n                        hub.tasks.clone().spawn(async move {\n                            run_local(hub, stream).await;'
    ) + inProcessUnixClients
  )
}

export function patchDesktopRuntimeExports(source) {
  return replaceOnce(
    source,
    'use transport::{ListenAddresses, TransportPlugin};',
    'use transport::{ListenAddresses, TransportPlugin};\n#[cfg(unix)]\npub use transport::{require_in_process_unix_clients, unix_peer_is_in_process};'
  )
}
