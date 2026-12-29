use deepchat_cli::{
    CliDiscoveryOptions, CliExitCode, LOCAL_CONTROL_AGENT_TOKEN_ENV,
    LOCAL_CONTROL_DESCRIPTOR_FILENAME, LOCAL_CONTROL_PROTOCOL_VERSION,
    LOCAL_CONTROL_SURFACE_VERSION, LocalControlDescriptor, LocalControlEndpoint,
    LocalControlErrorCode, Platform, load_local_control_descriptor, resolve_cli_user_data_path,
    select_local_control_token,
};
use serde_json::json;
use std::collections::BTreeMap;

fn env_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn mirrors_electron_default_and_explicit_profile_paths() {
    assert_eq!(
        resolve_cli_user_data_path(&CliDiscoveryOptions {
            env: env_map(&[]),
            platform: Platform::Darwin,
            home_directory: Some("/Users/test".to_string()),
            explicit_user_data_dir: None,
            process_alive: None,
        }),
        "/Users/test/Library/Application Support/DeepChat"
    );

    assert_eq!(
        resolve_cli_user_data_path(&CliDiscoveryOptions {
            env: env_map(&[]),
            platform: Platform::Linux,
            home_directory: Some("/home/test".to_string()),
            explicit_user_data_dir: None,
            process_alive: None,
        }),
        "/home/test/.config/DeepChat"
    );

    assert_eq!(
        resolve_cli_user_data_path(&CliDiscoveryOptions {
            env: env_map(&[("XDG_CONFIG_HOME", "/xdg/custom")]),
            platform: Platform::Linux,
            home_directory: Some("/home/test".to_string()),
            explicit_user_data_dir: None,
            process_alive: None,
        }),
        "/xdg/custom/DeepChat"
    );

    assert_eq!(
        resolve_cli_user_data_path(&CliDiscoveryOptions {
            env: env_map(&[("APPDATA", r"D:\Profiles")]),
            platform: Platform::Win32,
            home_directory: Some(r"C:\Users\test".to_string()),
            explicit_user_data_dir: None,
            process_alive: None,
        }),
        r"D:\Profiles\DeepChat"
    );

    assert_eq!(
        resolve_cli_user_data_path(&CliDiscoveryOptions {
            env: env_map(&[]),
            platform: Platform::Win32,
            home_directory: Some(r"C:\Users\test".to_string()),
            explicit_user_data_dir: None,
            process_alive: None,
        }),
        r"C:\Users\test\AppData\Roaming\DeepChat"
    );

    let cwd = std::env::current_dir().unwrap();
    assert_eq!(
        resolve_cli_user_data_path(&CliDiscoveryOptions {
            env: env_map(&[("DEEPCHAT_E2E_USER_DATA_DIR", "  ./profile  ")]),
            platform: Platform::current(),
            home_directory: Some("/unused".to_string()),
            explicit_user_data_dir: None,
            process_alive: None,
        }),
        cwd.join("profile").to_string_lossy()
    );

    assert_eq!(
        resolve_cli_user_data_path(&CliDiscoveryOptions {
            env: env_map(&[("DEEPCHAT_USER_DATA_DIR", "  ./nsh-profile  ")]),
            platform: Platform::current(),
            home_directory: Some("/unused".to_string()),
            explicit_user_data_dir: None,
            process_alive: None,
        }),
        cwd.join("nsh-profile").to_string_lossy()
    );

    assert_eq!(
        resolve_cli_user_data_path(&CliDiscoveryOptions {
            env: env_map(&[("DEEPCHAT_USER_DATA_DIR", "./ignored")]),
            platform: Platform::current(),
            home_directory: Some("/unused".to_string()),
            explicit_user_data_dir: Some("./cli-flag-profile".to_string()),
            process_alive: None,
        }),
        cwd.join("cli-flag-profile").to_string_lossy()
    );
}

#[test]
fn fails_closed_when_agent_token_variable_is_present_but_invalid() {
    let descriptor = LocalControlDescriptor {
        protocol_version: LOCAL_CONTROL_PROTOCOL_VERSION,
        surface_version: LOCAL_CONTROL_SURFACE_VERSION,
        app_version: "1.3.0-beta.0".to_string(),
        endpoint: LocalControlEndpoint::Unix {
            path: "/tmp/deepchat.sock".to_string(),
        },
        pid: 1234,
        token: "h".repeat(43),
        started_at: 1_700_000_000_000,
    };

    assert_eq!(
        select_local_control_token(&descriptor, &env_map(&[])).unwrap(),
        "h".repeat(43)
    );
    assert_eq!(
        select_local_control_token(
            &descriptor,
            &env_map(&[(LOCAL_CONTROL_AGENT_TOKEN_ENV, &"a".repeat(43))]),
        )
        .unwrap(),
        "a".repeat(43)
    );
    let err = select_local_control_token(
        &descriptor,
        &env_map(&[(LOCAL_CONTROL_AGENT_TOKEN_ENV, "")]),
    )
    .unwrap_err();
    assert_eq!(err.code, LocalControlErrorCode::AuthenticationFailed);
    assert_eq!(err.exit_code, CliExitCode::Authorization);
    assert!(err.message.contains("refusing human-token fallback"));
}

#[cfg(unix)]
#[tokio::test]
async fn loads_private_descriptor_and_rejects_insecure_permissions_or_dead_pid() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let control_dir = tmp.path().join("local-control");
    std::fs::create_dir_all(&control_dir).unwrap();
    std::fs::set_permissions(&control_dir, std::fs::Permissions::from_mode(0o700)).unwrap();

    let sock_path = format!("/tmp/dc-disc-{}.sock", uuid::Uuid::new_v4().simple());
    let _listener = tokio::net::UnixListener::bind(&sock_path).unwrap();
    std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600)).unwrap();

    let desc_path = control_dir.join(LOCAL_CONTROL_DESCRIPTOR_FILENAME);
    let body = json!({
        "protocolVersion": LOCAL_CONTROL_PROTOCOL_VERSION,
        "surfaceVersion": LOCAL_CONTROL_SURFACE_VERSION,
        "appVersion": "1.3.0-beta.0",
        "endpoint": { "kind": "unix", "path": sock_path },
        "pid": std::process::id(),
        "token": "t".repeat(43),
        "startedAt": 1_700_000_000_000u64
    });
    std::fs::write(&desc_path, body.to_string()).unwrap();
    std::fs::set_permissions(&desc_path, std::fs::Permissions::from_mode(0o600)).unwrap();

    let opts = CliDiscoveryOptions {
        env: env_map(&[]),
        platform: Platform::current(),
        home_directory: None,
        explicit_user_data_dir: Some(tmp.path().to_string_lossy().into_owned()),
        process_alive: None,
    };
    let loaded = load_local_control_descriptor(&opts)
        .await
        .expect("valid descriptor");
    assert_eq!(loaded.pid, std::process::id());
    assert_eq!(loaded.token, "t".repeat(43));

    // Dead PID is rejected
    let dead_opts = CliDiscoveryOptions {
        process_alive: Some(|_| false),
        ..opts.clone()
    };
    let err = load_local_control_descriptor(&dead_opts).await.unwrap_err();
    assert_eq!(err.code, LocalControlErrorCode::Unavailable);
    assert!(err.message.contains("stopped process"));

    // World-readable descriptor permissions are rejected
    std::fs::set_permissions(&desc_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let err = load_local_control_descriptor(&opts).await.unwrap_err();
    assert_eq!(err.code, LocalControlErrorCode::Unavailable);
    assert!(err.message.contains("not private"));

    // Version mismatch produces unsupported_version
    std::fs::set_permissions(&desc_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let bad_ver = json!({
        "protocolVersion": 99,
        "surfaceVersion": 2,
        "appVersion": "1.3.0-beta.0",
        "endpoint": { "kind": "unix", "path": sock_path },
        "pid": std::process::id(),
        "token": "t".repeat(43),
        "startedAt": 1_700_000_000_000u64
    });
    std::fs::write(&desc_path, bad_ver.to_string()).unwrap();
    let err = load_local_control_descriptor(&opts).await.unwrap_err();
    assert_eq!(err.code, LocalControlErrorCode::UnsupportedVersion);
    assert_eq!(err.exit_code, CliExitCode::Unavailable);

    let _ = std::fs::remove_file(&sock_path);
}
