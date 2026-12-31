use deepchat_cli::{CliExitCode, LocalControlErrorCode, read_bounded_utf8_stdin};
use std::io::Cursor;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn rejects_malformed_utf8() {
    let input = Cursor::new(vec![0xc3u8, 0x28u8]);
    let err = read_bounded_utf8_stdin(input, CancellationToken::new(), 8)
        .await
        .unwrap_err();
    assert_eq!(err.code, LocalControlErrorCode::InvalidRequest);
    assert_eq!(err.exit_code, CliExitCode::Usage);
}

#[tokio::test]
async fn rejects_input_exceeding_byte_limit() {
    let input = Cursor::new(b"123456789".to_vec());
    let err = read_bounded_utf8_stdin(input, CancellationToken::new(), 8)
        .await
        .unwrap_err();
    assert_eq!(err.code, LocalControlErrorCode::BodyTooLarge);
    assert_eq!(err.exit_code, CliExitCode::Usage);
}

#[tokio::test]
async fn reads_valid_utf8_within_limit_and_honors_cancellation() {
    let input = Cursor::new("hello 世界\n".as_bytes().to_vec());
    let text = read_bounded_utf8_stdin(input, CancellationToken::new(), 64)
        .await
        .expect("valid utf8");
    assert_eq!(text, "hello 世界\n");

    let token = CancellationToken::new();
    token.cancel();
    let err = read_bounded_utf8_stdin(Cursor::new(b"ignored".to_vec()), token, 64)
        .await
        .unwrap_err();
    assert_eq!(err.code, LocalControlErrorCode::Cancelled);
    assert_eq!(err.exit_code, CliExitCode::Cancelled);
}
