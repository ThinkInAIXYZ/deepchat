use crate::desktop_protocol::{self, Request, Response};
use std::io;
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio_util::sync::CancellationToken;

/// Standalone probe entry: `desktop-server --socket <path>`. Exits when stdin closes.
pub fn probe_main(mut args: impl Iterator<Item = String>) -> i32 {
    let (Some(flag), Some(path), None) = (args.next(), args.next(), args.next()) else {
        eprintln!("desktop-server requires --socket <path>");
        return 2;
    };
    if flag != "--socket" {
        eprintln!("desktop-server requires --socket <path>");
        return 2;
    }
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
    match runtime.block_on(serve_unix(path, shutdown)) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("desktop-server failed: {error}");
            1
        }
    }
}

pub async fn serve_unix(
    socket_path: impl AsRef<Path>,
    shutdown: CancellationToken,
) -> io::Result<()> {
    let socket_path = socket_path.as_ref();
    if socket_path.as_os_str().len() >= 104 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "desktop socket path is too long",
        ));
    }
    if socket_path.exists() {
        std::fs::remove_file(socket_path)?;
    }
    let listener = UnixListener::bind(socket_path)?;
    let result = accept_connections(listener, shutdown.clone()).await;
    let _ = std::fs::remove_file(socket_path);
    result
}

async fn accept_connections(listener: UnixListener, shutdown: CancellationToken) -> io::Result<()> {
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => return Ok(()),
            accepted = listener.accept() => {
                let (stream, _) = accepted?;
                let connection_shutdown = shutdown.clone();
                tokio::spawn(async move {
                    let _ = handle_connection(stream, connection_shutdown).await;
                });
            }
        }
    }
}

async fn handle_connection(mut stream: UnixStream, shutdown: CancellationToken) -> io::Result<()> {
    loop {
        let request: Request = read_frame(&mut stream).await?;
        let response = desktop_protocol::dispatch(request);
        write_frame(&mut stream, &response).await?;
        if shutdown.is_cancelled() {
            return Ok(());
        }
    }
}

async fn read_frame(stream: &mut UnixStream) -> io::Result<Request> {
    let length = desktop_protocol::check_length(stream.read_u32().await?)?;
    let mut payload = vec![0; length];
    stream.read_exact(&mut payload).await?;
    desktop_protocol::decode_payload(&payload)
}

async fn write_frame(stream: &mut UnixStream, value: &Response) -> io::Result<()> {
    stream.write_all(&desktop_protocol::encode(value)?).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_protocol::{HandshakeRequest, HandshakeResponse, PROTOCOL_VERSION};
    use std::time::Duration;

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
    async fn serves_handshake_and_ping() {
        let path = socket_path();
        let shutdown = CancellationToken::new();
        let task = tokio::spawn(serve_unix(path.clone(), shutdown.clone()));
        for _ in 0..20 {
            if path.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mut stream = UnixStream::connect(&path).await.unwrap();
        send(
            &mut stream,
            &Request::Handshake(HandshakeRequest {
                protocol_version: PROTOCOL_VERSION,
                product_version: "test".into(),
                nonce: "nonce".into(),
                capability_scope: vec!["ping".into()],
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
