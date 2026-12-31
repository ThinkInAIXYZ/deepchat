use deepchat_cli::{
    CliExitCode, LocalControlError, LocalControlErrorCode, exit_code_for_remote_error,
};

fn make_error(code: LocalControlErrorCode) -> LocalControlError {
    LocalControlError {
        code,
        message: code.as_str().to_string(),
        retriable: false,
        details: None,
    }
}

#[test]
fn maps_remote_error_codes_to_expected_exit_codes() {
    let cases = [
        (LocalControlErrorCode::InvalidRequest, CliExitCode::Usage, 2),
        (
            LocalControlErrorCode::UnsupportedVersion,
            CliExitCode::Unavailable,
            3,
        ),
        (
            LocalControlErrorCode::Unavailable,
            CliExitCode::Unavailable,
            3,
        ),
        (
            LocalControlErrorCode::AuthenticationFailed,
            CliExitCode::Authorization,
            4,
        ),
        (
            LocalControlErrorCode::PermissionDenied,
            CliExitCode::Authorization,
            4,
        ),
        (
            LocalControlErrorCode::ApprovalDenied,
            CliExitCode::Approval,
            5,
        ),
        (
            LocalControlErrorCode::ApprovalTimeout,
            CliExitCode::Approval,
            5,
        ),
        (LocalControlErrorCode::NotFound, CliExitCode::Domain, 6),
        (LocalControlErrorCode::Conflict, CliExitCode::Domain, 6),
        (LocalControlErrorCode::RateLimited, CliExitCode::Domain, 6),
        (LocalControlErrorCode::BodyTooLarge, CliExitCode::Domain, 6),
        (
            LocalControlErrorCode::ResultTooLarge,
            CliExitCode::Domain,
            6,
        ),
        (LocalControlErrorCode::Cancelled, CliExitCode::Cancelled, 7),
        (LocalControlErrorCode::Timeout, CliExitCode::Cancelled, 7),
        (
            LocalControlErrorCode::InternalError,
            CliExitCode::Internal,
            8,
        ),
    ];

    for (code, expected_enum, expected_num) in cases {
        let actual = exit_code_for_remote_error(&make_error(code));
        assert_eq!(actual, expected_enum, "mismatch for {code}");
        assert_eq!(actual.as_u8(), expected_num, "numeric mismatch for {code}");
    }
}
