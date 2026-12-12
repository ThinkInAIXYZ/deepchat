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

/// Selects the product's authenticated desktop entry before assembling its runtime.
#[cfg(unix)]
pub fn require_in_process_unix_clients() {
    IN_PROCESS_UNIX_CLIENTS.get_or_init(|| ());
}

/// Mints a connected local RPC pair inside the host. The existing connection
/// handler owns the server end and participates in normal hub shutdown.
#[cfg(unix)]
pub struct DesktopRuntime(Arc<ConnectionHub>);

#[cfg(unix)]
impl DesktopRuntime {
    pub async fn connect(&self) -> io::Result<LocalStream> {
        if !self.0.control.opened().await || self.0.tasks.is_closed() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let (client, server) = LocalStream::pair()?;
        self.0.tasks.spawn(run_local(self.0.clone(), server));
        Ok(client)
    }
}
`

export function patchDesktopRuntimeTransport(source) {
  const stop = '            let stop = CancellationToken::new();'
  return (
    replaceOnce(
      source,
      stop,
      `            #[cfg(unix)]
            if in_process_unix_clients_required() {
                ctx.provide_as::<DesktopRuntime>(Arc::new(DesktopRuntime(hub)))?;
                ctx.provide_as::<ListenAddresses>(Arc::new(addresses))?;
                return Ok(Effect::Done);
            }
${stop}`
    ) + inProcessUnixClients
  )
}

export function patchDesktopRuntimeExports(source) {
  const imports = 'use transport::{ListenAddresses, TransportPlugin};'
  const register = '    register::<ListenAddresses>(catalog, None);'
  const internal = '        ("listenAddresses", "legacy-no-consumer"),'
  const endpoints = `    if config.unix_path.is_none()
        && config.pipe_name.is_none()
        && config.websocket_address.is_none()
    {`
  source = replaceOnce(
    source,
    imports,
    `${imports}\n#[cfg(unix)]\npub use transport::{require_in_process_unix_clients, DesktopRuntime};`
  )
  source = replaceOnce(
    source,
    register,
    `${register}\n    #[cfg(unix)]\n    register::<DesktopRuntime>(catalog, None);`
  )
  source = replaceOnce(
    source,
    internal,
    `${internal}\n        #[cfg(unix)]\n        ("desktopRuntime", "host-resource"),`
  )
  return replaceOnce(
    source,
    endpoints,
    `    let has_listener = config.unix_path.is_some()
        || config.pipe_name.is_some()
        || config.websocket_address.is_some();
    if transport::in_process_unix_clients_required() {
        if has_listener {
            return Err(ServerError::Configuration(
                "desktop runtime cannot open App Server listeners".into(),
            ));
        }
    } else if !has_listener {`
  )
}
