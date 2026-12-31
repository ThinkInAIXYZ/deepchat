pub mod args;
pub mod artifacts;
pub mod contracts;
pub mod discovery;
pub mod errors;
pub mod format;
pub mod http_local;
pub mod protocol;
pub mod run;
pub mod stdin;
pub mod transport;

pub use args::{
    CLI_OUTPUT_ENV, CLI_TIMEOUT_ENV, CliCommandOperation, CliOutputMode, DEFAULT_CLI_TIMEOUT_MS,
    DEFAULT_COMPUTE_TIMEOUT_MS, DEFAULT_MUTATION_TIMEOUT_MS, MAX_CLI_TIMEOUT_MS,
    ParsedCliArguments, format_cli_help, infer_cli_output_mode, parse_cli_arguments,
};
pub use artifacts::{
    ArtifactDownloadInput, ArtifactMetadata, download_artifact, publish_artifact_download,
};
pub use contracts::CliContract;
pub use discovery::{
    CliDiscoveryOptions, Platform, load_local_control_descriptor, resolve_cli_user_data_path,
    select_local_control_token,
};
pub use errors::{
    CliClientError, CliExitCode, CliUsageError, LocalControlError, LocalControlErrorCode,
    exit_code_for_remote_error,
};
pub use format::{format_human_result, sanitize_terminal_text, serialize_machine_response};
pub use protocol::{
    LOCAL_CONTROL_AGENT_TOKEN_ENV, LOCAL_CONTROL_ARTIFACT_PATH_PREFIX,
    LOCAL_CONTROL_DESCRIPTOR_FILENAME, LOCAL_CONTROL_MAX_JSON_RESPONSE_BYTES,
    LOCAL_CONTROL_MAX_REQUEST_TIMEOUT_MS, LOCAL_CONTROL_MAX_STREAM_RECORD_BYTES,
    LOCAL_CONTROL_MAX_UPLOAD_REQUEST_HEADER_BYTES, LOCAL_CONTROL_METHOD_HEADER,
    LOCAL_CONTROL_PROTOCOL_VERSION, LOCAL_CONTROL_RPC_PATH, LOCAL_CONTROL_STREAM_PATH,
    LOCAL_CONTROL_SURFACE_VERSION, LOCAL_CONTROL_UPLOAD_PATH, LOCAL_CONTROL_UPLOAD_REQUEST_HEADER,
    LocalControlDescriptor, LocalControlEndpoint, LocalControlEventEnvelope,
    LocalControlRpcRequest, LocalControlRpcResponse, LocalControlStreamRecord,
    LocalControlUploadBinding, LocalControlUploadRequest,
};
pub use run::{CliIo, run_cli_with_io};
pub use stdin::{MAX_CLI_STDIN_BYTES, read_bounded_utf8_stdin};
pub use transport::{
    CLI_VERSION, CliRpcInvocation, CliUploadInvocation, invoke_local_control_rpc,
    invoke_local_control_stream, invoke_local_control_upload,
};
