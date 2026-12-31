use deepchat_cli::{CliDiscoveryOptions, CliIo, run_cli_with_io};
use std::io;
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let env = std::env::vars().collect();
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    let stdin = tokio::io::stdin();

    let exit = run_cli_with_io(
        &argv,
        CliIo {
            env,
            discovery: CliDiscoveryOptions::default(),
            stdin,
            stdout: &mut stdout,
            stderr: &mut stderr,
            request_id: None,
            install_signal_handlers: true,
        },
    )
    .await;

    ExitCode::from(exit.as_u8())
}
