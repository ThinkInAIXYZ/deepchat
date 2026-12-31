use dim_agent_capabilities::{
    host::HostError,
    workspace_tools::{file_reads::FileReads, files::FileTools},
};
use dim_agent_runtime::{MemoryTimelineStore, Timeline, TimelineKey};
use dim_agent_types::{ToolCall, ToolContent, ToolResult};
use rutis::host::CtxHost;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

fn branch() -> FileReads {
    FileReads::new(Arc::new(Timeline::new(
        rutis::Ctx::root().unwrap(),
        TimelineKey {
            session_id: "workspace".into(),
            branch_id: "main".into(),
        },
        Vec::new(),
        Arc::new(MemoryTimelineStore::default()),
    )))
}

struct Workspace {
    root: PathBuf,
    tools: FileTools,
}
impl Workspace {
    fn new() -> Self {
        let root = std::env::temp_dir()
            .join(format!("dim-workspace-files-{}", uuid::Uuid::new_v4()))
            .join("work");
        fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let home = root.parent().unwrap().to_owned();
        Self {
            tools: FileTools::new(root.clone(), home.clone(), home.join("outputs")),
            root,
        }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    fn put(&self, name: &str, bytes: &[u8]) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    fn bytes(&self, name: &str) -> Vec<u8> {
        fs::read(self.path(name)).unwrap()
    }
    async fn call(&self, reads: &FileReads, name: &str, input: Value) -> ToolResult {
        self.try_call(reads, name, input, CancellationToken::new())
            .await
            .unwrap()
    }
    async fn try_call(
        &self,
        reads: &FileReads,
        name: &str,
        input: Value,
        cancel: CancellationToken,
    ) -> Result<ToolResult, HostError> {
        let call = ToolCall {
            id: "call".into(),
            name: name.into(),
            input: input.as_object().unwrap().clone(),
        };
        self.tools.execute(&call, reads, cancel).await
    }
    async fn read(&self, reads: &FileReads, name: &str) -> ToolResult {
        self.call(reads, "read", json!({ "path": name })).await
    }
    async fn edit(&self, reads: &FileReads, name: &str, old: &str, new: &str) -> ToolResult {
        self.call(
            reads,
            "edit",
            json!({ "path": name, "oldText": old, "newText": new }),
        )
        .await
    }
    async fn edits(&self, reads: &FileReads, name: &str, edits: Value) -> ToolResult {
        self.call(reads, "edit", json!({ "path": name, "edits": edits }))
            .await
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.root.parent().unwrap());
    }
}

fn text(result: &ToolResult) -> &str {
    match &result.content {
        ToolContent::Text(text) => text,
        other => panic!("unexpected content {other:?}"),
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn atomic_mutations_preserve_native_metadata() {
    use std::{os::unix::fs::MetadataExt, process::Command};
    for tool in ["write", "edit"] {
        let workspace = Workspace::new();
        workspace.put("file", b"before\n");
        let path = workspace.path("file");
        assert!(
            Command::new("xattr")
                .args(["-w", "com.dim.regression", "private"])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        fs::write(path.join("..namedfork/rsrc"), b"resource fork").unwrap();
        let user =
            String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout).unwrap();
        assert!(
            Command::new("chmod")
                .arg("+a")
                .arg(format!(
                    "{} allow read,write,readattr,writeattr,readextattr,writeextattr,readsecurity",
                    user.trim()
                ))
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let acl = Command::new("ls")
            .arg("-le")
            .arg(&path)
            .output()
            .unwrap()
            .stdout;
        let acl = String::from_utf8(acl)
            .unwrap()
            .lines()
            .skip(1)
            .collect::<Vec<_>>()
            .join("\n");
        let before = fs::metadata(&path).unwrap();
        let reads = branch();
        workspace.read(&reads, "file").await;
        let result = workspace.call(&reads, tool, json!({"path": "file", "content": "after\n", "oldText": "before", "newText": "after"})).await;
        assert_eq!(result.is_error, None, "{}", text(&result));
        assert_eq!(workspace.bytes("file"), b"after\n");
        assert_eq!(
            fs::read(path.join("..namedfork/rsrc")).unwrap(),
            b"resource fork"
        );
        assert_eq!(
            Command::new("xattr")
                .args(["-p", "com.dim.regression"])
                .arg(&path)
                .output()
                .unwrap()
                .stdout,
            b"private\n"
        );
        let after_acl = Command::new("ls")
            .arg("-le")
            .arg(&path)
            .output()
            .unwrap()
            .stdout;
        assert_eq!(
            String::from_utf8(after_acl)
                .unwrap()
                .lines()
                .skip(1)
                .collect::<Vec<_>>()
                .join("\n"),
            acl
        );
        let after = fs::metadata(&path).unwrap();
        assert_eq!(
            (after.uid(), after.gid(), after.mode()),
            (before.uid(), before.gid(), before.mode())
        );
    }
}

#[cfg(target_os = "windows")]
#[tokio::test]
async fn atomic_mutations_preserve_native_security() {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            ACL_REVISION, AddAccessAllowedAce,
            Authorization::{
                ConvertStringSidToSidW, GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo,
            },
            DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, InitializeAcl,
            OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
            SE_DACL_AUTO_INHERITED,
        },
        Storage::FileSystem::{READ_CONTROL, WRITE_DAC, WRITE_OWNER},
    };

    fn sid(text: &str) -> *mut core::ffi::c_void {
        let mut wide = text.encode_utf16().chain([0]).collect::<Vec<_>>();
        let mut sid = std::ptr::null_mut();
        assert_ne!(
            unsafe { ConvertStringSidToSidW(wide.as_mut_ptr(), &mut sid) },
            0
        );
        sid
    }

    fn open(path: &Path, access: u32) -> fs::File {
        fs::OpenOptions::new()
            .read(true)
            .access_mode(access)
            .open(path)
            .unwrap()
    }

    fn security(path: &Path) -> Vec<u8> {
        let file = open(path, READ_CONTROL);
        let (mut owner, mut group, mut dacl, mut sacl) = (
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        let mut descriptor = std::ptr::null_mut();
        let error = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION,
                &mut owner,
                &mut group,
                &mut dacl,
                &mut sacl,
                &mut descriptor,
            )
        };
        assert_eq!(
            error,
            0,
            "read security: {}",
            std::io::Error::last_os_error()
        );
        let length =
            unsafe { windows_sys::Win32::Security::GetSecurityDescriptorLength(descriptor) };
        let mut bytes = unsafe {
            std::slice::from_raw_parts(descriptor.cast::<u8>(), length as usize).to_vec()
        };
        unsafe { LocalFree(descriptor) };
        let control = u16::from_le_bytes([bytes[2], bytes[3]]) & !SE_DACL_AUTO_INHERITED;
        bytes[2..4].copy_from_slice(&control.to_le_bytes());
        bytes
    }

    fn set_group(path: &Path, group: *mut core::ffi::c_void) {
        let file = open(path, READ_CONTROL | WRITE_OWNER);
        let error = unsafe {
            SetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                GROUP_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                group,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(error, 0, "set group: {}", std::io::Error::last_os_error());
    }

    fn deny_owner_rights(path: &Path) {
        const MODIFY: u32 = 0x1301bf;
        let file = open(path, READ_CONTROL | WRITE_DAC);
        let everyone = sid("S-1-1-0");
        let mut buffer = [0u64; 8];
        let acl = buffer.as_mut_ptr().cast();
        let capacity = size_of_val(&buffer) as u32;
        assert_ne!(unsafe { InitializeAcl(acl, capacity, ACL_REVISION) }, 0);
        assert_ne!(
            unsafe { AddAccessAllowedAce(acl, ACL_REVISION, MODIFY, everyone) },
            0
        );
        let error = unsafe {
            SetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                acl,
                std::ptr::null_mut(),
            )
        };
        unsafe { LocalFree(everyone) };
        assert_eq!(
            error,
            0,
            "deny owner rights: {}",
            std::io::Error::last_os_error()
        );
    }

    fn group_of(descriptor: &[u8]) -> Vec<u8> {
        let offset = u32::from_le_bytes(descriptor[8..12].try_into().unwrap()) as usize;
        let length = 8 + 4 * descriptor[offset + 1] as usize;
        descriptor[offset..offset + length].to_vec()
    }

    let group = sid("S-1-5-32-545");
    for bounded in [false, true] {
        for (tool, denied) in [
            ("write", true),
            ("edit", true),
            ("write", false),
            ("edit", false),
        ] {
            let mut workspace = Workspace::new();
            if bounded {
                let home = workspace.root.parent().unwrap().to_owned();
                workspace.tools = FileTools::with_boundary(
                    workspace.root.clone(),
                    home.join("outputs"),
                    dim_agent_capabilities::host_platform::FileToolBoundary {
                        workspace: workspace.root.clone(),
                        home,
                        write_roots: Vec::new(),
                        read_only_roots: Vec::new(),
                    },
                );
            }
            workspace.put("file", b"before\n");
            let path = workspace.path("file");
            let inherited = security(&path);
            set_group(&path, group);
            assert_ne!(
                group_of(&security(&path)),
                group_of(&inherited),
                "bounded={bounded} {tool}: the target group is not the process default"
            );
            if denied {
                let permissive = security(&path);
                deny_owner_rights(&path);
                assert_ne!(
                    security(&path),
                    permissive,
                    "bounded={bounded} {tool}: the target DACL was tightened"
                );
            }
            let before = security(&path);
            let reads = branch();
            workspace.read(&reads, "file").await;
            let result = workspace
                .call(
                    &reads,
                    tool,
                    json!({"path": "file", "content": "after\n", "oldText": "before", "newText": "after"}),
                )
                .await;
            assert_eq!(
                result.is_error,
                None,
                "bounded={bounded} {tool}: {}",
                text(&result)
            );
            assert_eq!(workspace.bytes("file"), b"after\n");
            assert_eq!(
                security(&path),
                before,
                "bounded={bounded} {tool} kept the security descriptor"
            );
        }
    }
    unsafe { LocalFree(group) };
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn atomic_mutations_advance_modification_time() {
    use std::time::{Duration, SystemTime};
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
    for tool in ["write", "edit"] {
        let workspace = Workspace::new();
        workspace.put("file", b"before\n");
        let path = workspace.path("file");
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(old))
            .unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), old);
        let recent = SystemTime::now() - Duration::from_secs(300);
        let reads = branch();
        workspace.read(&reads, "file").await;
        let result = workspace.call(&reads, tool, json!({"path": "file", "content": "after\n", "oldText": "before", "newText": "after"})).await;
        assert_eq!(result.is_error, None, "{}", text(&result));
        assert_eq!(workspace.bytes("file"), b"after\n");
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        assert!(
            modified > old && modified >= recent,
            "{tool} kept the previous modification time: {modified:?}"
        );
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn atomic_mutations_preserve_bsd_flags() {
    use std::{
        os::macos::fs::MetadataExt,
        process::Command,
        time::{Duration, SystemTime},
    };
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
    let recent = SystemTime::now() - Duration::from_secs(300);
    for tool in ["write", "edit"] {
        let workspace = Workspace::new();
        workspace.put("file", b"before\n");
        let path = workspace.path("file");
        assert!(
            Command::new("chflags")
                .arg("nodump")
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(old))
            .unwrap();
        assert_ne!(fs::metadata(&path).unwrap().st_flags() & libc::UF_NODUMP, 0);
        let reads = branch();
        workspace.read(&reads, "file").await;
        let result = workspace.call(&reads, tool, json!({"path": "file", "content": "after\n", "oldText": "before", "newText": "after"})).await;
        assert_eq!(result.is_error, None, "{} {}", tool, text(&result));
        assert_eq!(workspace.bytes("file"), b"after\n");
        let after = fs::metadata(&path).unwrap();
        assert_ne!(
            after.st_flags() & libc::UF_NODUMP,
            0,
            "{tool} dropped the BSD flags"
        );
        let modified = after.modified().unwrap();
        assert!(
            modified > old && modified >= recent,
            "{tool} kept the previous modification time: {modified:?}"
        );
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn atomic_mutations_succeed_when_acl_denies_writeattr() {
    use std::{
        process::Command,
        time::{Duration, SystemTime},
    };
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
    let user = String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout).unwrap();
    for tool in ["write", "edit"] {
        let workspace = Workspace::new();
        workspace.put("file", b"before\n");
        let path = workspace.path("file");
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(old))
            .unwrap();
        for entry in [
            "everyone deny writeattr".to_owned(),
            format!("{} allow read,write", user.trim()),
        ] {
            assert!(
                Command::new("chmod")
                    .arg("+a")
                    .arg(&entry)
                    .arg(&path)
                    .status()
                    .unwrap()
                    .success(),
                "{entry}"
            );
        }
        let acl = || {
            let output = Command::new("ls").arg("-le").arg(&path).output().unwrap();
            String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .skip(1)
                .filter(|line| {
                    line.trim_start()
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_digit())
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let before = acl();
        assert!(before.contains("deny writeattr"), "{before}");
        assert!(before.contains("allow read,write"), "{before}");
        let recent = SystemTime::now() - Duration::from_secs(300);
        let reads = branch();
        workspace.read(&reads, "file").await;
        let result = workspace.call(&reads, tool, json!({"path": "file", "content": "after\n", "oldText": "before", "newText": "after"})).await;
        assert_eq!(result.is_error, None, "{} {}", tool, text(&result));
        assert_eq!(workspace.bytes("file"), b"after\n");
        assert_eq!(acl(), before);
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        assert!(
            modified > old && modified >= recent,
            "{tool} kept the previous modification time: {modified:?}"
        );
    }
}

fn structured(result: &ToolResult) -> &serde_json::Map<String, Value> {
    result.structured_content.as_ref().unwrap()
}
fn code(result: &ToolResult) -> &str {
    assert_eq!(result.is_error, Some(true), "{}", text(result));
    structured(result)["code"].as_str().unwrap()
}
fn ok(result: &ToolResult) -> &str {
    assert_eq!(result.is_error, None, "{}", text(result));
    text(result)
}

fn displayed(path: &Path) -> String {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        let Some(tail) = text.strip_prefix(r"\\?\") else {
            return text.into_owned();
        };
        let Some(unc) = tail.strip_prefix(r"UNC\") else {
            return tail.to_owned();
        };
        format!(r"\\{unc}")
    }
    #[cfg(not(windows))]
    {
        path.display().to_string()
    }
}
fn utf16le(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

#[cfg(unix)]
#[tokio::test]
async fn coordinated_sessions_reject_stale_mutations() {
    use dim_agent_capabilities::workspace_tools::files::FileWriteCoordinator;
    use std::sync::Arc;
    let mut workspace = Workspace::new();
    let coordinator = Arc::new(FileWriteCoordinator::default());
    workspace.tools = FileTools::with_coordinator(
        workspace.root.clone(),
        workspace.root.clone(),
        workspace.root.join("outputs"),
        coordinator.clone(),
        None,
    );
    let other = FileTools::with_coordinator(
        workspace.root.clone(),
        workspace.root.clone(),
        workspace.root.join("outputs"),
        coordinator,
        None,
    );
    workspace.put("shared", b"before\r\n");
    let (a, b) = (branch(), branch());
    workspace.read(&a, "shared").await;
    let call = |name: &str, input: Value| ToolCall {
        id: "other".into(),
        name: name.into(),
        input: input.as_object().unwrap().clone(),
    };
    other
        .execute(
            &call("read", json!({"path": "shared"})),
            &b,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let second_call = call("write", json!({"path": "shared", "content": "two\n"}));
    let (first, second) = tokio::join!(
        workspace.call(&a, "write", json!({"path": "shared", "content": "one\n"})),
        other.execute(&second_call, &b, CancellationToken::new())
    );
    let second = second.unwrap();
    assert_ne!(first.is_error, second.is_error);
    let rejected = if first.is_error == Some(true) {
        &first
    } else {
        &second
    };
    assert_eq!(code(rejected), "file_modified_since_read");
    assert!(matches!(
        workspace.bytes("shared").as_slice(),
        b"one\r\n" | b"two\r\n"
    ));
    assert_eq!(fs::read_dir(&workspace.root).unwrap().count(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn replacement_preserves_permissions_and_open_original() {
    use std::{io::Read, os::unix::fs::PermissionsExt};
    let workspace = Workspace::new();
    workspace.put("private", b"before\r\n");
    fs::set_permissions(workspace.path("private"), fs::Permissions::from_mode(0o600)).unwrap();
    let mut original = fs::File::open(workspace.path("private")).unwrap();
    let reads = branch();
    workspace.read(&reads, "private").await;
    ok(&workspace
        .call(
            &reads,
            "write",
            json!({"path": "private", "content": "after\n"}),
        )
        .await);
    let mut old = Vec::new();
    original.read_to_end(&mut old).unwrap();
    assert_eq!(old, b"before\r\n");
    assert_eq!(workspace.bytes("private"), b"after\r\n");
    assert_eq!(
        fs::metadata(workspace.path("private"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(fs::read_dir(&workspace.root).unwrap().count(), 1);
}

#[cfg(unix)]
const CHILD_UMASK: &str = "DIM_TEST_NEW_FILE_UMASK";

#[cfg(unix)]
fn private_workspace() -> Workspace {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("dim-workspace-files-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&base).unwrap();
    fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
    let root = base.join("work");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let tools = FileTools::new(root.clone(), base.clone(), base.join("outputs"));
    Workspace { root, tools }
}

#[cfg(unix)]
fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
fn entry_names(directory: &Path) -> Vec<String> {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[cfg(unix)]
fn run_under_umask(test: &str, umask: &str, variable: &str) -> String {
    let binary = std::env::current_exe().unwrap();
    let script = format!(r#"umask "$1" && exec "$0" {test} --nocapture"#);
    let child = std::process::Command::new("sh")
        .args(["-c", &script])
        .arg(&binary)
        .arg(umask)
        .env(variable, umask)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&child.stdout).into_owned();
    assert!(
        child.status.success(),
        "{test} under umask {umask}: {stdout}{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert!(
        stdout.contains("test result: ok. 1 passed"),
        "{test} under umask {umask} ran the child: {stdout}"
    );
    stdout
}

#[cfg(target_os = "linux")]
fn setfacl(path: &Path, spec: &str) {
    let status = std::process::Command::new("setfacl")
        .args(["-m", spec])
        .arg(path)
        .status()
        .unwrap_or_else(|error| panic!("setfacl is required for this manual test: {error}"));
    assert!(status.success(), "setfacl -m {spec} on {path:?}");
}

#[cfg(target_os = "linux")]
fn acl_text(path: &Path) -> Vec<String> {
    let output = std::process::Command::new("getfacl")
        .arg("-cp")
        .arg(path)
        .output()
        .unwrap_or_else(|error| panic!("getfacl is required for this manual test: {error}"));
    assert!(output.status.success(), "getfacl -cp {path:?}");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(unix)]
#[tokio::test]
async fn a_new_file_takes_the_process_umask() {
    if let Some(umask) = std::env::var_os(CHILD_UMASK) {
        use std::os::unix::fs::PermissionsExt;
        let umask = u32::from_str_radix(umask.to_str().unwrap(), 8).unwrap();
        #[cfg(target_os = "macos")]
        dim_agent_capabilities::workspace_tools::files::install_process_umask();
        let workspace = private_workspace();
        let reads = branch();
        ok(&workspace
            .call(&reads, "write", json!({"path": "new", "content": "text\n"}))
            .await);
        if umask & 0o400 == 0 {
            assert_eq!(workspace.bytes("new"), b"text\n");
        }
        assert_eq!(
            entry_names(&workspace.root),
            ["new".to_owned()],
            "a successful write leaves no staging entry"
        );
        let control = workspace.root.join("control");
        fs::File::create(&control).unwrap();
        let (mode, control_mode) = (mode_of(&workspace.path("new")), mode_of(&control));
        println!("new file mode {mode:03o} control {control_mode:03o}");
        assert_eq!(
            mode, control_mode,
            "a new file takes the mode of a direct creation under umask {umask:03o}"
        );
        assert_eq!(mode, 0o666 & !umask, "under umask {umask:03o}");
        workspace.put("existing", b"before\n");
        fs::set_permissions(
            workspace.path("existing"),
            fs::Permissions::from_mode(0o640),
        )
        .unwrap();
        ok(&workspace.read(&reads, "existing").await);
        ok(&workspace
            .call(
                &reads,
                "write",
                json!({"path": "existing", "content": "after\n"}),
            )
            .await);
        assert_eq!(workspace.bytes("existing"), b"after\n");
        assert_eq!(
            mode_of(&workspace.path("existing")),
            0o640,
            "a replacement keeps the original mode under umask {umask:03o}"
        );
        return;
    }
    for umask in ["022", "002", "300", "700"] {
        let stdout = run_under_umask("a_new_file_takes_the_process_umask", umask, CHILD_UMASK);
        let expected = 0o666 & !u32::from_str_radix(umask, 8).unwrap();
        assert!(
            stdout.contains(&format!(
                "new file mode {expected:03o} control {expected:03o}"
            )),
            "umask {umask}: {stdout}"
        );
    }
}

#[cfg(target_os = "linux")]
const CHILD_FALLBACK_UMASK: &str = "DIM_TEST_NEW_FILE_FALLBACK_UMASK";

#[cfg(target_os = "linux")]
struct ForcedNamedStaging(PathBuf);
#[cfg(target_os = "linux")]
impl ForcedNamedStaging {
    fn new(parent: &Path) -> Self {
        dim_agent_capabilities::workspace_tools::files::testing::force_named_staging(parent);
        Self(parent.to_owned())
    }
}
#[cfg(target_os = "linux")]
impl Drop for ForcedNamedStaging {
    fn drop(&mut self) {
        dim_agent_capabilities::workspace_tools::files::testing::allow_anonymous_staging(&self.0);
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_new_file_takes_the_creation_mode_on_the_named_fallback() {
    if let Some(umask) = std::env::var_os(CHILD_FALLBACK_UMASK) {
        let umask = u32::from_str_radix(umask.to_str().unwrap(), 8).unwrap();
        let workspace = private_workspace();
        let _forced = ForcedNamedStaging::new(&workspace.root);
        let reads = branch();
        ok(&workspace
            .call(&reads, "write", json!({"path": "new", "content": "text\n"}))
            .await);
        if umask & 0o400 == 0 {
            assert_eq!(workspace.bytes("new"), b"text\n");
        }
        assert_eq!(
            entry_names(&workspace.root),
            ["new".to_owned()],
            "a successful fallback write leaves no staging entry"
        );
        let control = workspace.root.join("control");
        fs::File::create(&control).unwrap();
        let (mode, control_mode) = (mode_of(&workspace.path("new")), mode_of(&control));
        println!("fallback mode {mode:03o} control {control_mode:03o}");
        assert_eq!(
            mode, control_mode,
            "the fallback takes the mode of a direct creation under umask {umask:03o}"
        );
        assert_eq!(mode, 0o666 & !umask, "under umask {umask:03o}");
        return;
    }
    for umask in ["022", "002", "300", "700"] {
        let stdout = run_under_umask(
            "a_new_file_takes_the_creation_mode_on_the_named_fallback",
            umask,
            CHILD_FALLBACK_UMASK,
        );
        let expected = 0o666 & !u32::from_str_radix(umask, 8).unwrap();
        assert!(
            stdout.contains(&format!(
                "fallback mode {expected:03o} control {expected:03o}"
            )),
            "umask {umask}: {stdout}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_new_file_in_a_write_only_parent_is_created() {
    new_file_in_write_only_parent(false).await;
    #[cfg(target_os = "linux")]
    new_file_in_write_only_parent(true).await;
}

#[cfg(unix)]
async fn new_file_in_write_only_parent(named: bool) {
    use std::os::unix::fs::PermissionsExt;
    let workspace = Workspace::new();
    let parent = workspace.path("write-only");
    fs::create_dir(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o300)).unwrap();
    #[cfg(target_os = "linux")]
    let _forced = named.then(|| ForcedNamedStaging::new(&parent));
    #[cfg(not(target_os = "linux"))]
    let _ = named;
    let result = workspace
        .call(
            &branch(),
            "write",
            json!({"path": "write-only/new", "content": "text\n"}),
        )
        .await;
    assert_eq!(
        result.is_error,
        Some(true),
        "the unreadable parent fails the sync that follows publication"
    );
    let structured = result.structured_content.unwrap();
    assert_eq!(structured["code"], "permission_denied");
    assert_eq!(structured["mayHaveModified"], true);
    assert_eq!(fs::read(parent.join("new")).unwrap(), b"text\n");
    assert_eq!(mode_of(&parent.join("new")), 0o600);
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        entry_names(&parent),
        ["new".to_owned()],
        "the write leaves no staging entry behind"
    );
}

#[cfg(target_os = "macos")]
const CHILD_ACL_UMASK: &str = "DIM_TEST_NEW_FILE_ACL_UMASK";

#[cfg(unix)]
fn current_group() -> String {
    let output = std::process::Command::new("id")
        .arg("-gn")
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[cfg(target_os = "macos")]
fn set_acl(path: &Path, acl: &str) {
    let status = std::process::Command::new("chmod")
        .arg("+a")
        .arg(acl)
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "chmod +a {acl} on {path:?}");
}

#[cfg(target_os = "macos")]
fn clear_acl(path: &Path) {
    let _ = std::process::Command::new("chmod")
        .arg("-N")
        .arg(path)
        .status();
}

#[cfg(target_os = "macos")]
fn acl_entries(path: &Path) -> Vec<String> {
    let output = std::process::Command::new("ls")
        .arg("-le")
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "ls -le {path:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.trim_start().starts_with(|c: char| c.is_ascii_digit()))
        .map(|line| line.trim().to_owned())
        .collect()
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_new_file_takes_the_parents_acl_on_macos() {
    use std::os::unix::fs::MetadataExt;
    if let Some(umask) = std::env::var_os(CHILD_ACL_UMASK) {
        let umask = u32::from_str_radix(umask.to_str().unwrap(), 8).unwrap();
        dim_agent_capabilities::workspace_tools::files::install_process_umask();
        let group = current_group();
        let shapes = [
            (
                "file-and-directory",
                format!(
                    "group:{group} allow list,search,add_file,delete_child,file_inherit,directory_inherit"
                ),
            ),
            (
                "file-only",
                format!("group:{group} allow read,write,file_inherit"),
            ),
            (
                "directory-only",
                format!("group:{group} allow list,search,directory_inherit"),
            ),
            (
                "only-inherit",
                format!("group:{group} allow read,only_inherit"),
            ),
            ("deny", format!("group:{group} deny append,file_inherit")),
        ];
        for (shape, acl) in shapes {
            let workspace = private_workspace();
            set_acl(&workspace.root, &acl);
            let reads = branch();
            ok(&workspace
                .call(&reads, "write", json!({"path": "new", "content": "text\n"}))
                .await);
            let control = workspace.root.join("control");
            let mut options = fs::OpenOptions::new();
            options.write(true).create_new(true);
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o666);
            options.open(&control).unwrap();
            let new = workspace.path("new");
            let (mode, control_mode) = (mode_of(&new), mode_of(&control));
            let (gid, control_gid) = (
                fs::metadata(&new).unwrap().gid(),
                fs::metadata(&control).unwrap().gid(),
            );
            let (entries, control_entries) = (acl_entries(&new), acl_entries(&control));
            println!("acl {shape}: mode {mode:03o} control {control_mode:03o}");
            assert_eq!(mode, control_mode, "{shape} under umask {umask:03o}");
            assert_eq!(mode, 0o666 & !umask, "{shape} under umask {umask:03o}");
            assert_eq!(gid, control_gid, "{shape} under umask {umask:03o}");
            assert_eq!(entries, control_entries, "{shape} under umask {umask:03o}");
            clear_acl(&new);
            clear_acl(&control);
            clear_acl(&workspace.root);
        }
        return;
    }
    for umask in ["022", "002", "300", "700"] {
        let stdout = run_under_umask(
            "a_new_file_takes_the_parents_acl_on_macos",
            umask,
            CHILD_ACL_UMASK,
        );
        assert_eq!(stdout.matches("acl ").count(), 5, "umask {umask}: {stdout}");
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_new_file_under_a_deny_delete_acl_keeps_its_staging_entry() {
    let workspace = private_workspace();
    let group = current_group();
    set_acl(
        &workspace.root,
        &format!("group:{group} deny delete,file_inherit,only_inherit"),
    );
    let reads = branch();
    ok(&workspace
        .call(&reads, "write", json!({"path": "new", "content": "text\n"}))
        .await);
    assert_eq!(workspace.bytes("new"), b"text\n");
    let names = entry_names(&workspace.root);
    let staging = names
        .iter()
        .find(|name| name.starts_with(".dim-write-"))
        .unwrap_or_else(|| panic!("the denied delete leaves the staging entry: {names:?}"));
    clear_acl(&workspace.path("new"));
    clear_acl(&workspace.root.join(staging));
    clear_acl(&workspace.root);
}

#[cfg(target_os = "linux")]
#[ignore = "needs setfacl on an ACL-enabled filesystem"]
#[tokio::test]
async fn a_new_file_takes_a_posix_default_acl_on_linux() {
    use std::os::unix::fs::MetadataExt;
    let workspace = Workspace::new();
    let group = current_group();
    setfacl(&workspace.root, &format!("d:g:{group}:rwx"));
    setfacl(&workspace.root, &format!("g:{group}:rwx"));
    let reads = branch();
    ok(&workspace
        .call(&reads, "write", json!({"path": "new", "content": "text\n"}))
        .await);
    let control = workspace.root.join("control");
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o666);
    options.open(&control).unwrap();
    let new = workspace.path("new");
    assert_eq!(mode_of(&new), mode_of(&control));
    assert_eq!(
        fs::metadata(&new).unwrap().gid(),
        fs::metadata(&control).unwrap().gid()
    );
    assert_eq!(acl_text(&new), acl_text(&control));
}

#[cfg(target_os = "linux")]
#[ignore = "needs setfacl on an ACL-enabled filesystem"]
#[tokio::test]
async fn a_named_staging_new_file_keeps_0600_under_a_posix_default_acl() {
    let workspace = Workspace::new();
    let group = current_group();
    setfacl(&workspace.root, &format!("d:g:{group}:rwx"));
    setfacl(&workspace.root, &format!("g:{group}:rwx"));
    let _forced = ForcedNamedStaging::new(&workspace.root);
    let reads = branch();
    ok(&workspace
        .call(&reads, "write", json!({"path": "new", "content": "text\n"}))
        .await);
    assert_eq!(
        mode_of(&workspace.path("new")) & 0o077,
        0,
        "the fallback keeps the new file private under a default ACL"
    );
}

#[cfg(target_os = "linux")]
#[ignore = "needs a setgid directory owned by a group the caller is not in"]
#[tokio::test]
async fn a_new_file_takes_the_group_of_an_out_of_group_setgid_parent() {
    use std::os::unix::fs::MetadataExt;
    let parent = PathBuf::from(
        std::env::var_os("DIM_TEST_SETGID_PARENT")
            .expect("set DIM_TEST_SETGID_PARENT to the prepared setgid directory"),
    );
    let metadata = fs::metadata(&parent).unwrap();
    assert_ne!(metadata.mode() & 0o2000, 0, "the parent must be setgid");
    // SAFETY: `getegid` has no preconditions.
    assert_ne!(
        metadata.gid(),
        unsafe { libc::getegid() },
        "the parent must belong to another group"
    );
    let tools = FileTools::new(parent.clone(), parent.clone(), parent.join("outputs"));
    let reads = branch();
    let call = ToolCall {
        id: "manual".into(),
        name: "write".into(),
        input: json!({"path": "new", "content": "text\n"})
            .as_object()
            .unwrap()
            .clone(),
    };
    ok(&tools
        .execute(&call, &reads, CancellationToken::new())
        .await
        .unwrap());
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o666);
    options.open(parent.join("control")).unwrap();
    let new = parent.join("new");
    let control = parent.join("control");
    assert_eq!(mode_of(&new), mode_of(&control));
    assert_eq!(
        fs::metadata(&new).unwrap().gid(),
        fs::metadata(&control).unwrap().gid()
    );
    fs::remove_file(&new).unwrap();
    fs::remove_file(&control).unwrap();
}

#[cfg(target_os = "linux")]
#[ignore = "needs a filesystem where O_TMPFILE is unsupported"]
#[tokio::test]
async fn a_new_file_falls_back_where_tmpfile_is_unsupported() {
    use std::os::fd::{AsRawFd, FromRawFd};
    let parent = PathBuf::from(
        std::env::var_os("DIM_TEST_NO_TMPFILE_PARENT")
            .expect("set DIM_TEST_NO_TMPFILE_PARENT to a directory without O_TMPFILE"),
    );
    let directory = fs::File::open(&parent).unwrap();
    // SAFETY: `directory` is an open directory handle and the path is a live
    // NUL-terminated string for the call.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            c".".as_ptr(),
            libc::O_TMPFILE | libc::O_WRONLY | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd >= 0 {
        // SAFETY: `fd` is non-negative and owned by this call.
        drop(unsafe { std::fs::File::from_raw_fd(fd) });
        panic!("the filesystem supports O_TMPFILE, so it cannot exercise the fallback");
    }
    let error = std::io::Error::last_os_error().raw_os_error();
    assert!(
        matches!(
            error,
            Some(libc::EOPNOTSUPP | libc::EISDIR | libc::EINVAL | libc::ENOENT)
        ),
        "O_TMPFILE failed with an unexpected error: {error:?}"
    );
    let tools = FileTools::new(parent.clone(), parent.clone(), parent.join("outputs"));
    let reads = branch();
    let call = ToolCall {
        id: "manual".into(),
        name: "write".into(),
        input: json!({"path": "new", "content": "text\n"})
            .as_object()
            .unwrap()
            .clone(),
    };
    ok(&tools
        .execute(&call, &reads, CancellationToken::new())
        .await
        .unwrap());
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o666);
    options.open(parent.join("control")).unwrap();
    let new = parent.join("new");
    let control = parent.join("control");
    assert_eq!(mode_of(&new), mode_of(&control));
    assert!(
        entry_names(&parent)
            .iter()
            .all(|name| !name.starts_with(".dim-write-")),
        "the fallback leaves no staging entry"
    );
    fs::remove_file(&new).unwrap();
    fs::remove_file(&control).unwrap();
}

#[test]
fn definitions_match_the_ts_tool_contracts() {
    let definitions = FileTools::definitions();
    let summary: Vec<(&str, Option<&str>)> = definitions
        .iter()
        .map(|definition| (definition.name.as_str(), definition.risk.as_deref()))
        .collect();
    assert_eq!(
        summary,
        [
            ("read", Some("read_filesystem")),
            ("write", Some("write_filesystem")),
            ("edit", Some("write_filesystem")),
            ("glob", Some("read_filesystem")),
            ("grep", Some("read_filesystem")),
        ]
    );
    assert!(
        definitions
            .iter()
            .all(|definition| FileTools::handles(&definition.name))
    );
    assert!(!FileTools::handles("exec"));
    for name in ["glob", "grep"] {
        let definition = definitions
            .iter()
            .find(|definition| definition.name == name)
            .unwrap();
        let limit =
            serde_json::to_value(&definition.input_schema.properties.as_ref().unwrap()["limit"])
                .unwrap();
        assert_eq!(limit["type"], "integer", "{name}: {limit}");
        assert!(limit.get("minimum").is_none(), "{name}: {limit}");
        assert!(limit.get("maximum").is_none(), "{name}: {limit}");
    }
    assert_eq!(
        definitions[0].description,
        "Read a file from the filesystem. Text comes back with line numbers; use offset and limit for large files. A PNG, JPEG, WebP or GIF image comes back with one line giving its path and pixel size, and as an image itself when the model accepts images in that format; otherwise it comes back as an img: reference or an omission placeholder."
    );
    let edit = definitions
        .iter()
        .find(|definition| definition.name == "edit")
        .unwrap();
    assert!(
        edit.description.contains("10000 UTF-16 code units"),
        "{}",
        edit.description
    );
    assert!(
        edit.description.contains("multiple edit calls"),
        "{}",
        edit.description
    );
    assert!(edit.description.contains("write"), "{}", edit.description);
    let edits_schema =
        serde_json::to_value(&edit.input_schema.properties.as_ref().unwrap()["edits"]).unwrap();
    let edits_description = edits_schema["description"].as_str().unwrap();
    assert!(
        edits_description.contains("10000 UTF-16 code units"),
        "{edits_description}"
    );
    let item_properties = edits_schema["items"]["properties"].as_object().unwrap();
    assert!(item_properties["oldText"].get("maxLength").is_none());
    assert!(item_properties["newText"].get("maxLength").is_none());
}

fn apply_change(workspace: &Workspace, before: Option<&[u8]>, result: &ToolResult) {
    let change = &structured(result)["fileChange"];
    let target = workspace.path("file");
    assert_eq!(change["path"], json!(target));
    let expected = workspace.bytes("file");
    let old = if let Some(bytes) = before {
        assert_eq!(change["operation"], "modify");
        workspace.put("file", bytes);
        "a/file"
    } else {
        assert_eq!(change["operation"], "add");
        fs::remove_file(target).unwrap();
        "/dev/null"
    };
    let hunks = change["hunks"].as_str().expect("exact file change");
    workspace.put(
        "change.patch",
        format!("--- {old}\n+++ b/file\n{hunks}").as_bytes(),
    );
    let output = std::process::Command::new("git")
        .current_dir(&workspace.root)
        .args([
            "-c",
            "core.autocrlf=false",
            "apply",
            "--whitespace=nowarn",
            "change.patch",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(workspace.bytes("file"), expected);
}

#[tokio::test]
async fn file_change_hunks_apply_to_the_original_bytes() {
    for (before, tool, input) in [
        (None, "write", json!({"content":"héllo\r\nworld"})),
        (Some(""), "write", json!({"content":"first\n"})),
        (Some("last\n"), "write", json!({"content":""})),
        (Some("old"), "write", json!({"content":"old\n"})),
        (Some("old\n"), "write", json!({"content":"old"})),
        (Some("b\na\n"), "write", json!({"content":"a\na\n"})),
        (Some("b\na\n"), "edit", json!({"oldText":"b","newText":"a"})),
        (Some("a\na\na\n"), "write", json!({"content":"b\na\n"})),
        (
            Some("b\na\n1\n2\n3\n4\n5\n6\n7\n8\nb\na\n"),
            "write",
            json!({"content":"a\na\na\n1\n2\n3\n4\n5\n6\n7\n8\na\na\n"}),
        ),
        (
            Some("a\na\n1\n2\n3\n4\n5\n6\n7\n8\nb\na\n"),
            "write",
            json!({"content":"a\n1\n2\n3\n4\n5\n6\n7\n8\na\na\n"}),
        ),
        (
            Some("one\r\ntwo\r\n"),
            "write",
            json!({"content":"one\nthree\n"}),
        ),
        (
            Some("one\rtwo\r"),
            "write",
            json!({"content":"one\rthree\r"}),
        ),
        (Some("\u{feff}old\r\n"), "write", json!({"content":"new\n"})),
        (
            Some("old"),
            "edit",
            json!({"oldText":"old","newText":"new"}),
        ),
        (
            Some("old\r\nend"),
            "edit",
            json!({"oldText":"old","newText":"a\nb"}),
        ),
        (
            Some("\u{feff}old\r\nsecond\nlast\r"),
            "edit",
            json!({"oldText":"old","newText":"new"}),
        ),
        (
            Some("old\r\n1\n2\n3\n4\n5\n6\n7\n8\nlast"),
            "edit",
            json!({"edits":[
                {"oldText":"old","newText":"a\nb"}, {"oldText":"last","newText":"end\n"}
            ]}),
        ),
    ] {
        let workspace = Workspace::new();
        let reads = branch();
        if let Some(text) = before {
            workspace.put("file", text.as_bytes());
            ok(&workspace.read(&reads, "file").await);
        }
        let mut args = input;
        args["path"] = json!("file");
        let result = workspace.call(&reads, tool, args).await;
        let verb = if tool == "write" { "Wrote" } else { "Edited" };
        assert_eq!(ok(&result), format!("{verb} file"));
        if before.is_none() {
            assert_eq!(
                structured(&result)["diff"],
                "--- /dev/null\n+++ file\n@@ -0,0 +1,2 @@\n+héllo\n+world"
            );
        }
        if tool == "edit" && before == Some("old") {
            assert_eq!(structured(&result)["diff"], "@@ -1,1 +1,1 @@\n-old\n+new");
        }
        apply_change(&workspace, before.map(str::as_bytes), &result);
    }
}

#[tokio::test]
async fn file_changes_bound_each_file_and_the_complete_hunks_independently() {
    const LIMIT: usize = 64 * 1024;
    let prefix = "a\n1\n2\n3\n4\n";
    let file = |len: usize| format!("{prefix}{}", "x".repeat(len - prefix.len()));
    for (old, replacement, new) in [
        (LIMIT, "b", LIMIT),
        (LIMIT + 1, "", LIMIT),
        (LIMIT, "bb", LIMIT + 1),
    ] {
        let workspace = Workspace::new();
        let reads = branch();
        let before = file(old);
        workspace.put("file", before.as_bytes());
        ok(&workspace.read(&reads, "file").await);
        let result = workspace.edit(&reads, "file", "a", replacement).await;
        assert_eq!(ok(&result), "Edited file");
        assert_eq!(workspace.bytes("file").len(), new);
        if old == LIMIT && new == LIMIT {
            apply_change(&workspace, Some(before.as_bytes()), &result);
        } else {
            assert_eq!(
                structured(&result)["fileChange"],
                json!({
                    "path":workspace.path("file"),"operation":"modify"
                })
            );
        }
    }

    for size in [LIMIT, LIMIT + 1] {
        let workspace = Workspace::new();
        let content = "x".repeat(size - "@@ -0,0 +1 @@\n+\n".len()) + "\n";
        let result = workspace
            .call(&branch(), "write", json!({"path":"file","content":content}))
            .await;
        ok(&result);
        let change = &structured(&result)["fileChange"];
        if size == LIMIT {
            assert_eq!(change["hunks"].as_str().unwrap().len(), size);
            apply_change(&workspace, None, &result);
        } else {
            assert_eq!(
                change,
                &json!({"path":workspace.path("file"),"operation":"add"})
            );
        }
    }
}

#[tokio::test]
async fn rewrites_omit_hunks_when_unmatched_lines_alone_exceed_the_limit() {
    let p = "const p = 1;\n";
    let q = "const q = 2;\n";
    for common in [0, 1] {
        let workspace = Workspace::new();
        let reads = branch();
        let before = p.repeat(5000 - common) + &q.repeat(common);
        let after = p.repeat(common) + &q.repeat(5000 - common);
        workspace.put("file", before.as_bytes());
        ok(&workspace.read(&reads, "file").await);
        let result = workspace
            .call(&reads, "write", json!({"path":"file","content":after}))
            .await;
        ok(&result);
        assert_eq!(workspace.bytes("file"), after.as_bytes());
        assert_eq!(
            structured(&result)["fileChange"],
            json!({"path":workspace.path("file"),"operation":"modify"})
        );
    }
}

#[tokio::test]
async fn empty_unchanged_binary_and_non_utf8_files_keep_only_the_change_identity() {
    let workspace = Workspace::new();
    let reads = branch();
    for content in ["", "a\0b"] {
        let result = workspace
            .call(&reads, "write", json!({"path":"file","content":content}))
            .await;
        ok(&result);
        assert_eq!(
            structured(&result)["fileChange"],
            json!({
                "path":workspace.path("file"), "operation":"add"
            })
        );
        fs::remove_file(workspace.path("file")).unwrap();
    }
    let rejected = workspace.edit(&reads, "file", "old", "old").await;
    assert_eq!(code(&rejected), "no_change");
    assert!(!structured(&rejected).contains_key("fileChange"));
    for (bytes, edits) in [
        (
            b"old".to_vec(),
            json!([
                {"oldText":"old","newText":"new"},
                {"oldText":"new","newText":"old"}
            ]),
        ),
        (
            [vec![0xff, 0xfe], utf16le("old")].concat(),
            json!([{"oldText":"old","newText":"new"}]),
        ),
    ] {
        workspace.put("file", &bytes);
        ok(&workspace.read(&reads, "file").await);
        for result in [
            workspace.edits(&reads, "file", edits).await,
            workspace
                .call(&reads, "write", json!({"path":"file","content":"old"}))
                .await,
        ] {
            ok(&result);
            assert_eq!(
                structured(&result)["fileChange"],
                json!({
                    "path":workspace.path("file"),"operation":"modify"
                })
            );
        }
        assert_eq!(workspace.bytes("file"), bytes);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn file_change_follows_the_target_of_a_symlink() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("file", b"old");
    std::os::unix::fs::symlink("file", workspace.path("link")).unwrap();
    ok(&workspace.read(&reads, "link").await);
    let result = workspace.edit(&reads, "link", "old", "new").await;
    assert_eq!(ok(&result), "Edited link");
    assert_eq!(structured(&result)["path"], "link");
    apply_change(&workspace, Some(b"old"), &result);
}

#[tokio::test]
async fn write_comparisons_stay_bounded_without_limiting_the_mutation() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put(
        "large.txt",
        format!("{}\n", "a".repeat(17 * 1024 * 1024)).as_bytes(),
    );
    ok(&workspace
        .call(&reads, "read", json!({ "path": "large.txt", "limit": 1 }))
        .await);
    let result = workspace
        .call(
            &reads,
            "write",
            json!({ "path": "large.txt", "content": "small\n" }),
        )
        .await;
    ok(&result);
    assert_eq!(
        structured(&result)["fileChange"],
        json!({
            "path":workspace.path("large.txt"),"operation":"modify"
        })
    );
    assert_eq!(workspace.bytes("large.txt"), b"small\n");
    assert!(
        structured(&result)["diff"].is_null(),
        "Oversized comparisons must not enter durable results"
    );
    assert!(text(&result).contains("comparison omitted"));
    assert!(serde_json::to_vec(&result).unwrap().len() < 1024);
    assert_eq!(structured(&result)["bytesWritten"], 6);
    assert!(structured(&result)["revision"].is_string());

    let prefix = "--- /dev/null\n+++ new.txt\n@@ -0,0 +1,1 @@\n+";
    for (length, recorded) in [
        (64 * 1024 - prefix.len(), true),
        (64 * 1024 - prefix.len() + 1, false),
        (64 * 1024 + 1, false),
    ] {
        let content = "é".repeat(length / 2) + if length % 2 == 1 { "a" } else { "" };
        let result = workspace
            .call(
                &reads,
                "write",
                json!({ "path": "new.txt", "content": content }),
            )
            .await;
        ok(&result);
        assert_eq!(workspace.bytes("new.txt"), content.as_bytes());
        if recorded {
            assert_eq!(structured(&result)["diff"], format!("{prefix}{content}"));
        } else {
            assert!(structured(&result)["diff"].is_null());
            assert!(text(&result).contains("comparison omitted"));
        }
        assert!(serde_json::to_vec(&result).unwrap().len() < 512 * 1024);
        fs::remove_file(workspace.path("new.txt")).unwrap();
    }
}

#[tokio::test]
async fn edits_and_writes_preserve_bom_and_line_endings() {
    let workspace = Workspace::new();
    let reads = branch();

    for (content, hunks) in [("", ""), ("héllo\r\n", "@@ -0,0 +1,1 @@\n+héllo")] {
        let created = workspace
            .call(
                &reads,
                "write",
                json!({ "path": "new.txt", "content": content }),
            )
            .await;
        ok(&created);
        assert_eq!(
            structured(&created)["diff"],
            format!("--- /dev/null\n+++ new.txt\n{hunks}")
        );
        assert_eq!(workspace.bytes("new.txt"), content.as_bytes());
        fs::remove_file(workspace.path("new.txt")).unwrap();
    }

    workspace.put("empty.txt", b"");
    ok(&workspace.read(&reads, "empty.txt").await);
    for (content, hunks) in [("", ""), ("added\n", "@@ -0,0 +1,1 @@\n+added")] {
        let overwritten = workspace
            .call(
                &reads,
                "write",
                json!({ "path": "empty.txt", "content": content }),
            )
            .await;
        ok(&overwritten);
        assert_eq!(
            structured(&overwritten)["diff"],
            format!("--- empty.txt\n+++ empty.txt\n{hunks}")
        );
    }

    workspace.put("crlf.txt", b"one\r\ntwo\r\nthree\r\n");
    ok(&workspace.read(&reads, "crlf.txt").await);
    ok(&workspace.edit(&reads, "crlf.txt", "two", "2a\n2b").await);
    assert_eq!(workspace.bytes("crlf.txt"), b"one\r\n2a\r\n2b\r\nthree\r\n");
    let written = workspace
        .call(
            &reads,
            "write",
            json!({ "path": "crlf.txt", "content": "x\ny\n" }),
        )
        .await;
    ok(&written);
    assert_eq!(
        structured(&written)["diff"],
        "--- crlf.txt\n+++ crlf.txt\n@@ -1,4 +1,2 @@\n-one\n-2a\n-2b\n-three\n+x\n+y"
    );
    assert_eq!(workspace.bytes("crlf.txt"), b"x\r\ny\r\n");

    workspace.put("bom.txt", b"\xef\xbb\xbfalpha\nbeta\n");
    let read = workspace.read(&reads, "bom.txt").await;
    assert_eq!(ok(&read), "1\talpha\n2\tbeta");
    assert_eq!(structured(&read)["bom"], "utf8");
    ok(&workspace.edit(&reads, "bom.txt", "beta", "gamma").await);
    assert_eq!(workspace.bytes("bom.txt"), b"\xef\xbb\xbfalpha\ngamma\n");
    let written = workspace
        .call(
            &reads,
            "write",
            json!({ "path": "bom.txt", "content": "delta\n" }),
        )
        .await;
    ok(&written);
    assert_eq!(
        structured(&written)["diff"],
        "--- bom.txt\n+++ bom.txt\n@@ -1,2 +1,1 @@\n-alpha\n-gamma\n+delta"
    );
    assert_eq!(workspace.bytes("bom.txt"), b"\xef\xbb\xbfdelta\n");

    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend(utf16le("héllo\r\nwörld\r\n"));
    workspace.put("utf16.txt", &utf16);
    let read = workspace.read(&reads, "utf16.txt").await;
    assert_eq!(ok(&read), "1\théllo\n2\twörld");
    assert_eq!(structured(&read)["encoding"], json!({ "kind": "utf16le" }));
    ok(&workspace.edit(&reads, "utf16.txt", "wörld", "wörld!").await);
    let mut expected = vec![0xff, 0xfe];
    expected.extend(utf16le("héllo\r\nwörld!\r\n"));
    assert_eq!(workspace.bytes("utf16.txt"), expected);
    let written = workspace
        .call(
            &reads,
            "write",
            json!({ "path": "utf16.txt", "content": "héllo\nmöön\n" }),
        )
        .await;
    ok(&written);
    assert_eq!(
        structured(&written)["diff"],
        "--- utf16.txt\n+++ utf16.txt\n@@ -1,2 +1,2 @@\n héllo\n-wörld!\n+möön"
    );
    let mut expected = vec![0xff, 0xfe];
    expected.extend(utf16le("héllo\r\nmöön\r\n"));
    assert_eq!(workspace.bytes("utf16.txt"), expected);

    workspace.put("mixed.txt", b"a\r\nb\nc\r\nd\n");
    let read = workspace.read(&reads, "mixed.txt").await;
    assert_eq!(structured(&read)["eol"], "mixed");
    ok(&workspace.edit(&reads, "mixed.txt", "d", "d1\nd2").await);
    assert_eq!(workspace.bytes("mixed.txt"), b"a\r\nb\nc\r\nd1\nd2\n");
    ok(&workspace.edit(&reads, "mixed.txt", "c\nd1", "C\nD1").await);
    assert_eq!(workspace.bytes("mixed.txt"), b"a\r\nb\nC\r\nD1\nd2\n");
    ok(&workspace.edit(&reads, "mixed.txt", "a", "a1\na2").await);
    assert_eq!(
        workspace.bytes("mixed.txt"),
        b"a1\r\na2\r\nb\nC\r\nD1\nd2\n"
    );

    workspace.put("quotes.txt", "say “hi”  \nnext\n".as_bytes());
    ok(&workspace.read(&reads, "quotes.txt").await);
    let edited = workspace
        .edit(&reads, "quotes.txt", "say \"hi\"\nnext", "said hi\nnext")
        .await;
    ok(&edited);
    assert_eq!(workspace.bytes("quotes.txt"), b"said hi\nnext\n");
    assert!(
        structured(&edited)["diff"]
            .as_str()
            .unwrap()
            .contains("-say “hi”")
    );
}

#[tokio::test]
async fn writes_require_a_fresh_read_on_the_same_branch() {
    let workspace = Workspace::new();
    let main = branch();
    workspace.put("a.txt", b"original\n");

    let unread = workspace
        .call(&main, "write", json!({ "path": "a.txt", "content": "new" }))
        .await;
    assert_eq!(code(&unread), "text_binding_required");
    assert_eq!(
        code(&workspace.edit(&main, "a.txt", "original", "x").await),
        "text_binding_required"
    );

    ok(&workspace.read(&main, "a.txt").await);
    let child = branch();
    let foreign = workspace
        .call(
            &child,
            "write",
            json!({ "path": "a.txt", "content": "child" }),
        )
        .await;
    assert_eq!(code(&foreign), "text_binding_required");
    assert_eq!(
        code(&workspace.edit(&child, "a.txt", "original", "x").await),
        "text_binding_required"
    );

    workspace.put("a.txt", b"changed outside\n");
    let stale = workspace
        .call(
            &main,
            "write",
            json!({ "path": "./a.txt", "content": "new" }),
        )
        .await;
    assert_eq!(code(&stale), "file_modified_since_read");
    assert_eq!(
        code(&workspace.edit(&main, "a.txt", "changed", "x").await),
        "file_modified_since_read"
    );
    assert_eq!(workspace.bytes("a.txt"), b"changed outside\n");

    let created = workspace
        .call(
            &child,
            "write",
            json!({ "path": "sub/new.txt", "content": "one\n" }),
        )
        .await;
    assert_eq!(ok(&created), "Wrote sub/new.txt");
    ok(&workspace.edit(&child, "sub/new.txt", "one", "two").await);
    assert_eq!(workspace.bytes("sub/new.txt"), b"two\n");
}

#[test]
fn edits_of_one_file_run_in_fifo_order_and_waiters_can_cancel() {
    use futures_util::FutureExt;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let workspace = Workspace::new();
        let reads = branch();
        workspace.put("pair.txt", b"left right\n");
        ok(&workspace.read(&reads, "pair.txt").await);
        let (first, second) = tokio::join!(
            workspace.edit(&reads, "pair.txt", "left", "L"),
            workspace.edit(&reads, "pair.txt", "right", "R"),
        );
        ok(&first);
        ok(&second);
        assert_eq!(workspace.bytes("pair.txt"), b"L R\n");

        let gate = |release: std::sync::mpsc::Receiver<()>| {
            let (started, running) = tokio::sync::oneshot::channel();
            tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                release.recv().unwrap();
            });
            running
        };
        let (open_first, first_gate) = std::sync::mpsc::channel();
        gate(first_gate).await.unwrap();
        let waiter = CancellationToken::new();
        let mut holder = std::pin::pin!(workspace.edit(&reads, "pair.txt", "L", "HEAD"));
        let mut queued = std::pin::pin!(workspace.try_call(
            &reads,
            "edit",
            json!({ "path": "pair.txt", "oldText": "HEAD", "newText": "late" }),
            waiter.clone(),
        ));
        assert!(holder.as_mut().now_or_never().is_none());
        assert!(queued.as_mut().now_or_never().is_none());
        let (open_second, second_gate) = std::sync::mpsc::channel();
        let second = gate(second_gate);
        open_first.send(()).unwrap();
        second.await.unwrap();
        assert!(holder.as_mut().now_or_never().is_none());
        assert!(queued.as_mut().now_or_never().is_none());
        waiter.cancel();
        let queued = queued
            .now_or_never()
            .expect("a cancelled waiter returns at once");
        assert!(matches!(queued, Err(HostError::Cancelled(_))), "{queued:?}");
        open_second.send(()).unwrap();
        ok(&holder.await);
        assert_eq!(workspace.bytes("pair.txt"), b"HEAD R\n");

        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let result = workspace
            .try_call(&reads, "read", json!({ "path": "pair.txt" }), cancelled)
            .await;
        assert!(matches!(result, Err(HostError::Cancelled(_))));
    });
}

#[tokio::test]
async fn read_rejects_non_text_targets() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("latin.txt", b"caf\xe9\n");
    workspace.put("blob.dat", b"ab\0cd");
    workspace.put("archive.zip", b"PK");
    fs::create_dir(workspace.path("dir")).unwrap();

    assert_eq!(
        code(&workspace.read(&reads, "latin.txt").await),
        "text_encoding_required"
    );
    assert_eq!(
        code(&workspace.read(&reads, "blob.dat").await),
        "binary_unsupported"
    );
    assert_eq!(
        code(&workspace.read(&reads, "archive.zip").await),
        "binary_unsupported"
    );
    let directory = workspace.read(&reads, "dir").await;
    assert_eq!(code(&directory), "is_directory");
    assert_eq!(text(&directory), "Cannot read directory: dir");
    let missing = workspace.read(&reads, "Latin.TXT.missing").await;
    assert_eq!(code(&missing), "file_not_found");
    assert_eq!(
        code(&workspace.call(&reads, "read", json!({ "path": "" })).await),
        "invalid_input"
    );
}

#[tokio::test]
async fn read_pages_long_files() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("lines.txt", b"a\nb\nc\nd\n");
    let page = workspace
        .call(
            &reads,
            "read",
            json!({ "path": "lines.txt", "offset": 2, "limit": 2 }),
        )
        .await;
    assert_eq!(
        ok(&page),
        "2\tb\n3\tc\n\nThe requested limit was reached; a larger limit returns more. Showing lines 2-3 of 4. Continue with read({ path: \"lines.txt\", offset: 4 })."
    );
    let beyond = workspace
        .call(&reads, "read", json!({ "path": "lines.txt", "offset": 9 }))
        .await;
    assert_eq!(code(&beyond), "offset_out_of_range");
    assert_eq!(text(&beyond), "Read offset 9 exceeds file length.");
}

#[tokio::test]
async fn read_offloads_large_results_to_the_output_directory() {
    let workspace = Workspace::new();
    let reads = branch();
    let line = "x".repeat(99);
    let body: String = (0..400).map(|_| format!("{line}\n")).collect();
    workspace.put("big.txt", body.as_bytes());
    let result = workspace.read(&reads, "big.txt").await;
    let content = ok(&result);
    assert_eq!(structured(&result)["offloaded"], true);
    let output = structured(&result)["outputPath"].as_str().unwrap();
    assert!(
        output.starts_with(
            workspace
                .root
                .parent()
                .unwrap()
                .join("outputs")
                .to_str()
                .unwrap()
        )
    );
    let full = fs::read_to_string(output).unwrap();
    assert_eq!(full.lines().count(), 400);
    assert!(full.starts_with(&format!("1\t{line}\n2\t")));
    let (head, preview) = content
        .split_once("\n\nPreview (first 2000 chars):\n")
        .unwrap();
    assert_eq!(
        head,
        format!(
            "Read output too large ({} bytes). Full output: {output}",
            full.len()
        )
    );
    assert_eq!(preview, &full[..2000]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(Path::new(output)), 0o600);
        assert_eq!(mode(Path::new(output).parent().unwrap()), 0o700);
    }
    let last = format!("{line}\n");
    let edit = workspace
        .call(
            &reads,
            "edit",
            json!({ "path": "big.txt", "oldText": last, "newText": "y\n", "replaceAll": true }),
        )
        .await;
    ok(&edit);
    assert_eq!(workspace.bytes("big.txt"), "y\n".repeat(400).into_bytes());

    workspace.put("small.txt", b"hi\n");
    let small = workspace.read(&reads, "small.txt").await;
    assert_eq!(ok(&small), "1\thi");
    assert!(!structured(&small).contains_key("offloaded"));
}

#[tokio::test]
async fn oversized_lines_report_partial_content_without_skipping_the_tail() {
    let workspace = Workspace::new();
    let reads = branch();
    for (body, partial) in [
        (format!("{}TAIL", "a".repeat(262_138)), false),
        (format!("{}TAIL", "a".repeat(300_000)), true),
        (format!("{}TAIL\r\nnext", "😀".repeat(150_000)), true),
    ] {
        workspace.put("long.txt", body.as_bytes());
        let result = workspace.read(&reads, "long.txt").await;
        ok(&result);
        let full = fs::read_to_string(structured(&result)["outputPath"].as_str().unwrap()).unwrap();
        if partial {
            assert!(text(&result).contains("truncated"));
            assert!(full.contains("truncated"));
            assert!(!full.contains("TAIL"));
            assert!(!full.contains("offset: 2"));
        } else {
            assert!(full.ends_with("TAIL"));
            assert!(!full.contains("truncated"));
        }
        workspace.put("long.txt", body.replace("TAIL", "CHANGED").as_bytes());
        let edit = workspace.edit(&reads, "long.txt", "a", "b").await;
        assert_eq!(code(&edit), "file_modified_since_read");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn special_files_are_refused_without_blocking() {
    let workspace = Workspace::new();
    let reads = branch();
    let fifo = workspace.path("pipe");
    let c_path = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    // SAFETY: plain syscall creating a FIFO in the test directory.
    assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        workspace.read(&reads, "pipe"),
    )
    .await
    .expect("read of a FIFO returns");
    assert_eq!(code(&result), "not_regular_file");
    let socket_path = std::env::temp_dir().join(uuid::Uuid::new_v4().simple().to_string());
    let listener = std::os::unix::net::UnixListener::bind(&socket_path).unwrap();
    let socket = workspace.read(&reads, socket_path.to_str().unwrap()).await;
    drop(listener);
    fs::remove_file(socket_path).unwrap();
    assert_eq!(code(&socket), "read_error");
}

#[tokio::test]
async fn read_windows_far_into_a_file_and_rejects_overflowing_offsets() {
    let workspace = Workspace::new();
    let reads = branch();
    let body: String = (1..=5000).map(|n| format!("line {n}\n")).collect();
    workspace.put("log.txt", body.as_bytes());
    let page = workspace
        .call(
            &reads,
            "read",
            json!({ "path": "log.txt", "offset": 4999, "limit": 5 }),
        )
        .await;
    assert_eq!(ok(&page), "4999\tline 4999\n5000\tline 5000");
    let beyond = workspace
        .call(
            &reads,
            "read",
            json!({ "path": "log.txt", "offset": u64::MAX as f64, "limit": 2 }),
        )
        .await;
    assert_eq!(code(&beyond), "offset_out_of_range");
    let mut broken = body.into_bytes();
    broken.push(0xFF);
    workspace.put("broken.txt", &broken);
    let beyond = workspace
        .call(
            &reads,
            "read",
            json!({ "path": "broken.txt", "offset": u64::MAX as f64, "limit": 2 }),
        )
        .await;
    assert_eq!(code(&beyond), "offset_out_of_range");
}

#[tokio::test]
async fn a_failed_offload_does_not_bind_the_file() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("blocker", b"");
    let tools = FileTools::new(
        workspace.root.clone(),
        workspace.root.clone(),
        workspace.path("blocker").join("outputs"),
    );
    let body: String = (0..400).map(|_| format!("{}\n", "x".repeat(99))).collect();
    workspace.put("big.txt", body.as_bytes());
    let call = |name: &str, input: Value| ToolCall {
        id: "call".into(),
        name: name.into(),
        input: input.as_object().unwrap().clone(),
    };
    let read = tools
        .execute(
            &call("read", json!({ "path": "big.txt" })),
            &reads,
            CancellationToken::new(),
        )
        .await;
    assert!(read.is_err(), "the offload failed");
    let write = tools
        .execute(
            &call("write", json!({ "path": "big.txt", "content": "replaced" })),
            &reads,
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(code(&write), "text_binding_required");
    assert_eq!(workspace.bytes("big.txt"), body.into_bytes());
}

#[tokio::test]
async fn edit_inserts_new_text_literally() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("run.sh", b"echo PID\n");
    ok(&workspace.read(&reads, "run.sh").await);
    ok(&workspace.edit(&reads, "run.sh", "PID", "$$ $& $' $`").await);
    assert_eq!(workspace.bytes("run.sh"), b"echo $$ $& $' $`\n");
}

#[tokio::test]
async fn edit_applies_every_replacement_in_order_in_one_call() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("code.rs", b"fn one() {}\nfn two() {}\n");
    ok(&workspace.read(&reads, "code.rs").await);

    let both = workspace
        .edits(
            &reads,
            "code.rs",
            json!([
                { "oldText": "one", "newText": "first" },
                { "oldText": "two", "newText": "second" },
            ]),
        )
        .await;
    ok(&both);
    assert_eq!(structured(&both)["replacementCount"], 2);
    assert_eq!(
        workspace.bytes("code.rs"),
        b"fn first() {}\nfn second() {}\n"
    );
}

#[tokio::test]
async fn a_later_replacement_matches_the_text_the_previous_one_produced() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("steps.txt", b"a\nb\nc\n");
    ok(&workspace.read(&reads, "steps.txt").await);

    let chained = workspace
        .edits(
            &reads,
            "steps.txt",
            json!([
                { "oldText": "a\nb", "newText": "x\ny" },
                { "oldText": "y\nc", "newText": "Y\nC" },
            ]),
        )
        .await;
    ok(&chained);
    assert_eq!(workspace.bytes("steps.txt"), b"x\nY\nC\n");
}

#[tokio::test]
async fn a_failed_replacement_writes_nothing_and_names_its_index() {
    let workspace = Workspace::new();
    let reads = branch();
    let original = b"alpha\nbeta\n";
    workspace.put("pair.txt", original);
    ok(&workspace.read(&reads, "pair.txt").await);

    let failed = workspace
        .edits(
            &reads,
            "pair.txt",
            json!([
                { "oldText": "alpha", "newText": "A" },
                { "oldText": "missing", "newText": "B" },
            ]),
        )
        .await;
    assert_eq!(code(&failed), "oldtext_not_found");
    assert_eq!(structured(&failed)["index"], 1);
    assert!(text(&failed).starts_with("edits[1]: "), "{}", text(&failed));
    assert_eq!(workspace.bytes("pair.txt"), original);
}

#[tokio::test]
async fn a_replacement_that_does_not_parse_names_its_index() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("parse.txt", b"alpha\nbeta\n");
    ok(&workspace.read(&reads, "parse.txt").await);

    let failed = workspace
        .edits(
            &reads,
            "parse.txt",
            json!([
                { "oldText": "alpha", "newText": "A" },
                { "oldText": "beta" },
            ]),
        )
        .await;
    assert_eq!(code(&failed), "invalid_input");
    assert_eq!(structured(&failed)["index"], 1);
    assert!(text(&failed).starts_with("edits[1]: "), "{}", text(&failed));
    assert_eq!(workspace.bytes("parse.txt"), b"alpha\nbeta\n");
}

#[tokio::test]
async fn edit_reads_a_recorded_single_pair_and_refuses_two_shapes_at_once() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("legacy.txt", b"before\n");
    ok(&workspace.read(&reads, "legacy.txt").await);
    ok(&workspace
        .edit(&reads, "legacy.txt", "before", "after")
        .await);
    assert_eq!(workspace.bytes("legacy.txt"), b"after\n");

    for input in [
        json!({
            "path": "legacy.txt",
            "oldText": "after",
            "newText": "again",
            "edits": [{ "oldText": "after", "newText": "again" }],
        }),
        json!({ "path": "legacy.txt", "edits": [] }),
    ] {
        let refused = workspace.call(&reads, "edit", input.clone()).await;
        assert_eq!(code(&refused), "invalid_input", "{input}");
        assert!(
            text(&refused).contains("edits"),
            "{input}: {}",
            text(&refused)
        );
    }
    assert_eq!(workspace.bytes("legacy.txt"), b"after\n");
}

#[tokio::test]
async fn the_replacement_list_is_bounded_by_one_total() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("exact.txt", b"a\nb\n");
    ok(&workspace.read(&reads, "exact.txt").await);

    let emoji_fit = "😀".repeat(2_499);
    let ascii_fit = "x".repeat(5_000);
    ok(&workspace
        .edits(
            &reads,
            "exact.txt",
            json!([
                { "oldText": "a", "newText": emoji_fit },
                { "oldText": "b", "newText": ascii_fit },
            ]),
        )
        .await);
    assert_eq!(
        workspace.bytes("exact.txt"),
        format!("{emoji_fit}\n{ascii_fit}\n").into_bytes()
    );

    workspace.put("over.txt", b"a\nb\n");
    ok(&workspace.read(&reads, "over.txt").await);

    let emoji_over = "😀".repeat(2_500);
    let ascii_over = "x".repeat(4_999);
    let too_large = workspace
        .edits(
            &reads,
            "over.txt",
            json!([
                { "oldText": "a", "newText": emoji_over },
                { "oldText": "b", "newText": ascii_over },
            ]),
        )
        .await;
    assert_eq!(code(&too_large), "input_too_large");
    assert_eq!(structured(&too_large)["chars"], 10_001);
    assert_eq!(structured(&too_large)["limit"], 10_000);
    let message = text(&too_large);
    assert!(message.contains("10001 UTF-16 code units"), "{message}");
    assert!(message.contains("10000 UTF-16 code units"), "{message}");
    assert!(message.contains("multiple edit calls"), "{message}");
    assert!(message.contains("write"), "{message}");
    assert_eq!(workspace.bytes("over.txt"), b"a\nb\n");
}

#[tokio::test]
async fn an_entry_that_would_grow_the_text_past_the_limit_fails_before_it_is_built() {
    let workspace = Workspace::new();
    let reads = branch();
    let original = format!("marker\n{}", "x".repeat(1_048_569));
    assert_eq!(original.len(), 1_048_576);
    workspace.put("grow.txt", original.as_bytes());
    ok(&workspace.read(&reads, "grow.txt").await);

    let grown = workspace
        .edits(
            &reads,
            "grow.txt",
            json!([
                { "oldText": "marker", "newText": "bucket" },
                { "oldText": "x", "newText": "z".repeat(513), "replaceAll": true },
            ]),
        )
        .await;
    assert_eq!(code(&grown), "edit_target_file_too_large");
    assert_eq!(structured(&grown)["index"], 1);
    assert!(text(&grown).starts_with("edits[1]: "), "{}", text(&grown));
    assert_eq!(workspace.bytes("grow.txt"), original.as_bytes());
}

#[tokio::test]
async fn legacy_encodings_round_trip_and_reject_unrepresentable_text() {
    let workspace = Workspace::new();
    let reads = branch();
    let (gbk, _, _) = encoding_rs::GBK.encode("中文内容\r\n第二行\r\n");
    workspace.put("gbk.txt", &gbk);

    assert_eq!(
        code(&workspace.read(&reads, "gbk.txt").await),
        "text_encoding_required"
    );
    let read = workspace
        .call(
            &reads,
            "read",
            json!({ "path": "gbk.txt", "encoding": "gbk" }),
        )
        .await;
    assert_eq!(ok(&read), "1\t中文内容\n2\t第二行");
    assert_eq!(
        structured(&read)["encoding"],
        json!({ "kind": "legacy", "name": "gbk" })
    );
    assert_eq!(structured(&read)["encodingSource"], "user");

    ok(&workspace.edit(&reads, "gbk.txt", "第二行", "第三行").await);
    let (expected, _, _) = encoding_rs::GBK.encode("中文内容\r\n第三行\r\n");
    assert_eq!(workspace.bytes("gbk.txt"), expected.as_ref());

    let before = workspace.bytes("gbk.txt");
    let emoji = workspace.edit(&reads, "gbk.txt", "第三行", "😀").await;
    assert_eq!(code(&emoji), "text_not_representable");
    let overwrite = workspace
        .call(
            &reads,
            "write",
            json!({ "path": "gbk.txt", "content": "😀" }),
        )
        .await;
    assert_eq!(code(&overwrite), "text_not_representable");
    assert_eq!(workspace.bytes("gbk.txt"), before);

    let cp936 = workspace
        .call(
            &reads,
            "read",
            json!({ "path": "gbk.txt", "encoding": "cp936" }),
        )
        .await;
    assert_eq!(ok(&cp936), "1\t中文内容\n2\t第三行");
    let conflict = {
        workspace.put("bom.txt", b"\xef\xbb\xbfx");
        workspace
            .call(
                &reads,
                "read",
                json!({ "path": "bom.txt", "encoding": "gbk" }),
            )
            .await
    };
    assert_eq!(code(&conflict), "text_encoding_conflict");
}

fn search_fixture(workspace: &Workspace) {
    fs::create_dir_all(workspace.path(".git")).unwrap();
    workspace.put(".ignore", b"ignored.ts\n");
    workspace.put(".hidden.ts", b"needle hidden\n");
    workspace.put("ignored.ts", b"needle ignored\n");
    let visible: Vec<String> = (0..7)
        .map(|index| format!("needle visible {index}"))
        .collect();
    workspace.put("visible.ts", visible.join("\n").as_bytes());
    workspace.put("bundle.min.js", b"needle minified\n");
    workspace.put("node_modules/excluded.ts", b"needle excluded\n");
    fs::File::create(workspace.path("large.bin"))
        .unwrap()
        .set_len(10 * 1024 * 1024 + 1)
        .unwrap();
}

fn glob_paths(result: &ToolResult) -> Vec<String> {
    let mut paths: Vec<String> = structured(result)["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap().to_owned())
        .collect();
    paths.sort();
    paths
}

#[tokio::test]
async fn glob_matches_the_ripgrep_runner() {
    let workspace = Workspace::new();
    let reads = branch();
    search_fixture(&workspace);

    let all = workspace
        .call(&reads, "glob", json!({ "pattern": "*.ts" }))
        .await;
    assert_eq!(glob_paths(&all), [".hidden.ts", "ignored.ts", "visible.ts"]);
    assert_eq!(structured(&all)["truncated"], false);
    assert!(ok(&all).starts_with("Matched 3 files. Showing 3 files. Not truncated.\n\n"));
    let first = &structured(&all)["files"][0];
    assert_eq!(first["label"], first["path"]);
    assert_eq!(
        Path::new(first["fsPath"].as_str().unwrap()),
        workspace.path(first["path"].as_str().unwrap())
    );

    for name in [
        "src/a.ts",
        "src/]file.ts",
        "src/nested/b.ts",
        "src/nested/afile.ts",
        "src/nested/c.ts",
    ] {
        workspace.put(name, b"");
    }
    let scoped = workspace
        .call(&reads, "glob", json!({ "pattern": "src/**/[ab].ts" }))
        .await;
    assert_eq!(glob_paths(&scoped), ["src/a.ts", "src/nested/b.ts"]);
    let bracket = workspace
        .call(&reads, "glob", json!({ "pattern": "src/**/[]a]file.ts" }))
        .await;
    assert_eq!(
        glob_paths(&bracket),
        ["src/]file.ts", "src/nested/afile.ts"]
    );

    let limited = workspace
        .call(&reads, "glob", json!({ "pattern": "**/*.TS", "limit": 2 }))
        .await;
    assert_eq!(structured(&limited)["truncated"], true);
    assert!(ok(&limited).starts_with(
        "Matched at least 2 files. Showing 2 files. More files may remain; narrow path or pattern and retry.\n\n"
    ));

    let at_limit = workspace
        .call(&reads, "glob", json!({ "pattern": "*.ts", "limit": 3 }))
        .await;
    assert_eq!(structured(&at_limit)["truncated"], true);
    assert!(ok(&at_limit).starts_with(
        "Matched at least 3 files. Showing 3 files. More files may remain; narrow path or pattern and retry.\n\n"
    ));

    let clamped = workspace
        .call(&reads, "glob", json!({ "pattern": "*.ts", "limit": 500 }))
        .await;
    assert_eq!(structured(&clamped)["truncated"], false);
    assert!(ok(&clamped).starts_with(
        "Requested limit 500 is outside 1 to 100; using 100.\n\nMatched 8 files. Showing 8 files. Not truncated.\n\n"
    ));
    let fractional = workspace
        .call(&reads, "glob", json!({ "pattern": "*.ts", "limit": 1.5 }))
        .await;
    assert_eq!(code(&fractional), "invalid_input");
    assert_eq!(text(&fractional), "limit must be an integer");

    let file = workspace
        .call(
            &reads,
            "glob",
            json!({ "pattern": "*.ts", "path": "src/a.ts" }),
        )
        .await;
    assert_eq!(glob_paths(&file), ["a.ts"]);

    for pattern in [
        "*",
        "a*",
        "**",
        "/abs/*.ts",
        "a/../b.ts",
        "*.{ts,js}",
        "!x.ts",
    ] {
        let rejected = workspace
            .call(&reads, "glob", json!({ "pattern": pattern }))
            .await;
        assert_eq!(code(&rejected), "invalid_input", "{pattern}");
        assert_eq!(
            text(&rejected),
            "pattern must be a relative git-style glob with at least two consecutive literal characters in its final component, for example *.mjs or **/*.rs; bare *, **, **/*, leading ./, absolute paths, .., braces, and backslashes are not supported. Use path to choose the search directory"
        );
    }
    let home = FileTools::new(
        workspace.root.clone(),
        workspace.root.clone(),
        workspace.root.join("outputs"),
    );
    let call = ToolCall {
        id: "call".into(),
        name: "glob".into(),
        input: json!({ "pattern": "*.ts" }).as_object().unwrap().clone(),
    };
    let open_ended = home
        .execute(&call, &reads, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        text(&open_ended),
        "Open-ended searches cannot use the filesystem root or user home"
    );
}

#[tokio::test]
async fn grep_survives_byte_matches_and_rejects_bad_include_globs() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("accent.txt", "café\n".as_bytes());
    let result = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "(?-u:\\xA9)", "path": "accent.txt", "outputMode": "content" }),
        )
        .await;
    assert_eq!(result.is_error, None, "{}", text(&result));
    assert_eq!(structured(&result)["matches"][0]["column"], 4);
    for pattern in ["(?-u:\\xA9)", "(?-u:\\xC3)"] {
        let result = workspace
            .call(
                &reads,
                "grep",
                json!({ "pattern": pattern, "path": "accent.txt", "outputMode": "content", "multiline": true }),
            )
            .await;
        assert_eq!(result.is_error, None, "{}", text(&result));
        assert_eq!(structured(&result)["matches"][0]["column"], 4);
        assert_eq!(structured(&result)["matches"][0]["content"], "é");
    }
    for path in ["accent.txt", "."] {
        let rejected = workspace
            .call(
                &reads,
                "grep",
                json!({ "pattern": "caf", "path": path, "include": "[" }),
            )
            .await;
        assert_eq!(code(&rejected), "invalid_input", "path: {path}");
        assert!(
            text(&rejected).contains("Invalid glob"),
            "{}",
            text(&rejected)
        );
    }
}

#[tokio::test]
async fn grep_matches_the_ripgrep_runner() {
    let workspace = Workspace::new();
    let reads = branch();
    search_fixture(&workspace);

    let found = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "needle", "literal": true, "lineNumbers": true }),
        )
        .await;
    let matches = structured(&found)["matches"].as_array().unwrap();
    let mut files: Vec<&str> = matches
        .iter()
        .map(|row| row["file"].as_str().unwrap())
        .collect();
    files.dedup();
    files.sort();
    assert_eq!(files, [".hidden.ts", "visible.ts"]);
    assert_eq!(structured(&found)["truncated"], false);
    assert_eq!(
        matches
            .iter()
            .filter(|row| row["file"] == "visible.ts")
            .count(),
        7
    );
    assert_eq!(
        ok(&found),
        "Matched 8 records in 2 shown files. Not truncated.\n\n\
         .hidden.ts\n  1| needle hidden\n\
         visible.ts\n  1| needle visible 0\n  2| needle visible 1\n  3| needle visible 2\n  4| needle visible 3\n  5| needle visible 4\n  6| needle visible 5\n  7| needle visible 6"
    );

    let large = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "needle", "path": "large.bin" }),
        )
        .await;
    assert_eq!(
        structured(&large)["skippedFiles"],
        json!([{ "file": "large.bin", "reason": "too_large" }])
    );

    workspace.put(
        "ctx/a.txt",
        b"zero\nOne target\ntwo\nthree\nfour target\nfive\n",
    );
    let context = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "target", "path": "ctx", "-C": 1, "-n": true }),
        )
        .await;
    assert_eq!(
        ok(&context),
        "Matched 2 records in 1 shown files. Not truncated.\n\n\
         a.txt\n  1| zero\n  2| One target\n  3| two\n  4| three\n  5| four target\n  6| five"
    );
    assert_eq!(structured(&context)["matches"][0]["column"], 5);

    let at_limit = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "target", "path": "ctx", "limit": 2 }),
        )
        .await;
    assert_eq!(structured(&at_limit)["truncated"], true);
    assert!(ok(&at_limit).starts_with(
        "Matched at least 2 records in 1 shown files. More matches may remain; narrow path or include and retry.\n\n"
    ));

    let clamped = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "target", "path": "ctx", "limit": 400 }),
        )
        .await;
    assert_eq!(structured(&clamped)["truncated"], false);
    assert!(ok(&clamped).starts_with(
        "Requested limit 400 is outside 1 to 100; using 100.\n\nMatched 2 records in 1 shown files. Not truncated.\n\n"
    ));

    let files_mode = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "Target", "include": "*.{txt,md}", "outputMode": "files" }),
        )
        .await;
    assert_eq!(
        ok(&files_mode),
        "Matched 0 files in 0 shown files. Not truncated."
    );
    let files_mode = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "target", "include": "*.{txt,md}", "output_mode": "files" }),
        )
        .await;
    assert_eq!(
        ok(&files_mode),
        "Matched 1 files in 1 shown files. Not truncated.\n\nctx/a.txt: 2 matches"
    );

    let multiline = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "two\\nthree", "path": "ctx", "multiline": true }),
        )
        .await;
    assert_eq!(structured(&multiline)["matches"][0]["line"], 3);
    assert_eq!(
        structured(&multiline)["matches"][0]["content"],
        "two\nthree"
    );

    for (input, message) in [
        (
            json!({ "pattern": "(a+)+" }),
            "Potentially catastrophic quantifier pattern detected (group with alternation/wildcard + broad quantifier)",
        ),
        (
            json!({ "pattern": "(x)\\1" }),
            "Backreferences (\\1, \\k<name>) are not allowed",
        ),
        (
            json!({ "pattern": "x", "ignoreCase": true }),
            "ignoreCase is no longer supported",
        ),
        (
            json!({ "pattern": "x", "limit": 1.5 }),
            "limit must be an integer",
        ),
        (
            json!({ "pattern": "x", "-A": 11 }),
            "afterContext must be an integer from 0 to 10",
        ),
    ] {
        let rejected = workspace.call(&reads, "grep", input).await;
        assert_eq!(code(&rejected), "invalid_input");
        assert_eq!(text(&rejected), message);
    }
}

#[tokio::test]
async fn grep_per_file_cap_defaults_to_ten_and_accepts_an_override() {
    let workspace = Workspace::new();
    let reads = branch();
    let body: String = (0..12).map(|i| format!("needle {i}\n")).collect();
    workspace.put("needles.txt", body.as_bytes());

    let default_cap = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "needle", "path": "needles.txt" }),
        )
        .await;
    assert_eq!(
        structured(&default_cap)["matches"]
            .as_array()
            .unwrap()
            .len(),
        10
    );
    assert_eq!(structured(&default_cap)["truncated"], true);

    let raised = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "needle", "path": "needles.txt", "matchesPerFile": 20 }),
        )
        .await;
    assert_eq!(structured(&raised)["matches"].as_array().unwrap().len(), 12);
    assert_eq!(structured(&raised)["truncated"], false);

    let clamped = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "needle", "path": "needles.txt", "matchesPerFile": 0 }),
        )
        .await;
    assert_eq!(structured(&clamped)["matches"].as_array().unwrap().len(), 1);
    assert!(
        ok(&clamped).starts_with(
            "Requested matchesPerFile 0 is outside 1 to 100; using 1.\n\nMatched at least 1 records in 1 shown files. More matches may remain; narrow path or include and retry.\n\n"
        ),
        "{}",
        ok(&clamped)
    );

    let rejected = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "needle", "path": "needles.txt", "matchesPerFile": 1.5 }),
        )
        .await;
    assert_eq!(code(&rejected), "invalid_input");
    assert_eq!(text(&rejected), "matchesPerFile must be an integer");
}

#[tokio::test]
async fn file_tools_declare_the_file_they_published() {
    use dim_agent_types::ToolEffect;
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("file.txt", b"before\n");
    let path = workspace.path("file.txt");
    let path = path.to_str().unwrap().to_owned();

    let refused = workspace
        .call(
            &reads,
            "write",
            json!({ "path": path, "content": "after\n" }),
        )
        .await;
    assert_eq!(code(&refused), "text_binding_required");
    assert_eq!(refused.effects, None);

    ok(&workspace.read(&reads, &path).await);
    let written = workspace
        .call(
            &reads,
            "write",
            json!({ "path": path, "content": "after\n" }),
        )
        .await;
    assert_eq!(
        written.effects,
        Some(vec![ToolEffect::FileWritten { path: path.clone() }])
    );
    let edited = workspace.edit(&reads, &path, "after", "changed").await;
    assert_eq!(
        edited.effects,
        Some(vec![ToolEffect::FileWritten { path: path.clone() }])
    );
    let unmatched = workspace.edit(&reads, &path, "missing", "x").await;
    assert_eq!(code(&unmatched), "oldtext_not_found");
    assert_eq!(unmatched.effects, None);
    assert_eq!(workspace.bytes("file.txt"), b"changed\n");
}

use base64::Engine as _;
use dim_agent_capabilities::file_storage::images;
use dim_agent_types::{ImageSource, ImageSourceType, ToolContentBlock};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};

fn png_bytes(image: RgbaImage) -> Vec<u8> {
    let mut encoded = std::io::Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(image)
        .write_to(&mut encoded, ImageFormat::Png)
        .unwrap();
    encoded.into_inner()
}

fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> Rgba<u8>) -> Vec<u8> {
    png_bytes(RgbaImage::from_fn(width, height, pixel))
}

fn noise_png(width: u32, height: u32) -> Vec<u8> {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    png_bytes(RgbaImage::from_fn(width, height, |_, _| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        Rgba([state as u8, (state >> 8) as u8, (state >> 16) as u8, 255])
    }))
}

fn jpeg(image: &DynamicImage, quality: u8) -> Vec<u8> {
    let mut encoded = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, quality)
        .encode_image(image)
        .unwrap();
    encoded
}

fn image_blocks(result: &ToolResult) -> (&str, &ImageSource) {
    let ToolContent::Blocks(blocks) = &result.content else {
        panic!("not an image result: {:?}", result.content);
    };
    let ToolContentBlock::Text { text } = &blocks[0] else {
        panic!("the first block is not the line: {blocks:?}");
    };
    let ToolContentBlock::Image { source } = &blocks[1] else {
        panic!("the second block is not the image: {blocks:?}");
    };
    (text, source)
}

fn sent(source: &ImageSource) -> Vec<u8> {
    assert_eq!(source.source_type, ImageSourceType::Base64);
    base64::engine::general_purpose::STANDARD
        .decode(source.data.as_deref().expect("image data"))
        .unwrap()
}

fn decoded(source: &ImageSource) -> RgbaImage {
    image::load_from_memory(&sent(source)).unwrap().to_rgba8()
}

#[test]
fn decode_refusal_maps_a_memory_limit_to_the_pixel_guard() {
    let stored = images::ImageSize {
        width: 4000,
        height: 3000,
    };
    let limit = image::ImageError::Limits(image::error::LimitError::from_kind(
        image::error::LimitErrorKind::InsufficientMemory,
    ));
    assert_eq!(
        images::decode_refusal(images::ImageKind::Png, stored, limit),
        images::ImageRefusal::TooManyPixels(stored)
    );
    let broken = image::ImageError::IoError(std::io::Error::other("truncated"));
    assert!(matches!(
        images::decode_refusal(images::ImageKind::Tiff, stored, broken),
        images::ImageRefusal::Invalid {
            kind: images::ImageKind::Tiff,
            ..
        }
    ));
}

#[tokio::test]
async fn read_returns_a_png_as_an_image_block_and_a_line() {
    let workspace = Workspace::new();
    let reads = branch();
    let bytes = png(320, 240, |x, _| {
        if x < 160 {
            Rgba([255, 0, 0, 255])
        } else {
            Rgba([0, 0, 255, 255])
        }
    });
    workspace.put("screen.png", &bytes);
    let result = workspace.read(&reads, "screen.png").await;
    assert_eq!(result.is_error, None);
    let (line, source) = image_blocks(&result);
    assert_eq!(line, "Read image: screen.png (320x240 px).");
    assert_eq!(source.media_type, "image/png");
    assert_eq!(
        sent(source),
        bytes,
        "an image within the limits is sent as read"
    );
    assert_eq!(decoded(source).dimensions(), (320, 240));
    let structured = structured(&result);
    assert_eq!(structured["kind"], "image");
    assert_eq!(structured["width"], 320);
    assert_eq!(structured["height"], 240);
    assert!(structured.get("sentWidth").is_none());

    let windowed = workspace
        .call(&reads, "read", json!({ "path": "screen.png", "offset": 2 }))
        .await;
    let (line, _) = image_blocks(&windowed);
    assert!(
        line.ends_with(" Offset and limit do not apply to images."),
        "{line}"
    );

    workspace.put("fake.png", b"plain text\n");
    assert_eq!(
        ok(&workspace.read(&reads, "fake.png").await),
        "1\tplain text"
    );
}

#[tokio::test]
async fn read_recognizes_an_image_ahead_of_the_binary_extension_refusal() {
    let workspace = Workspace::new();
    let reads = branch();
    let bytes = png(320, 240, |x, _| {
        if x < 160 {
            Rgba([255, 0, 0, 255])
        } else {
            Rgba([0, 0, 255, 255])
        }
    });
    workspace.put("screenshot.bin", &bytes);
    let result = workspace.read(&reads, "screenshot.bin").await;
    assert_eq!(result.is_error, None);
    let (line, source) = image_blocks(&result);
    assert_eq!(line, "Read image: screenshot.bin (320x240 px).");
    assert_eq!(source.media_type, "image/png");
    assert_eq!(sent(source), bytes);
    assert_eq!(structured(&result)["kind"], "image");

    workspace.put("blob.bin", b"ab\0cd");
    assert_eq!(
        code(&workspace.read(&reads, "blob.bin").await),
        "binary_unsupported"
    );
    workspace.put("notes.bin", b"plain text\n");
    assert_eq!(
        code(&workspace.read(&reads, "notes.bin").await),
        "binary_unsupported"
    );
}

#[tokio::test]
async fn read_reports_a_missing_file_before_its_binary_extension() {
    let workspace = Workspace::new();
    let reads = branch();
    assert_eq!(
        code(&workspace.read(&reads, "missing.zip").await),
        "file_not_found"
    );
}

#[tokio::test]
async fn read_scales_a_large_jpeg_within_the_limits() {
    let workspace = Workspace::new();
    let reads = branch();
    let mut image = RgbImage::new(3000, 2000);
    let mut state = 0x2545_f491_4f6c_dd1du64;
    for pixel in image.pixels_mut() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *pixel = Rgb([state as u8, (state >> 8) as u8, (state >> 16) as u8]);
    }
    let bytes = jpeg(&DynamicImage::ImageRgb8(image), 95);
    assert!(
        images::base64_len(bytes.len() as u64) > images::MAX_BASE64_BYTES,
        "the fixture is over the base64 limit: {}",
        images::base64_len(bytes.len() as u64)
    );
    workspace.put("photo.jpg", &bytes);
    let result = workspace.read(&reads, "photo.jpg").await;
    assert_eq!(result.is_error, None);
    let (line, source) = image_blocks(&result);
    assert!(line.contains("(3000x2000 px)"), "{line}");
    assert!(line.contains("as image/jpeg"), "{line}");
    assert!(line.contains("Sent 2048x1365 px"), "{line}");
    let sent = sent(source);
    assert!(
        images::base64_len(sent.len() as u64) <= images::MAX_BASE64_BYTES,
        "{}",
        images::base64_len(sent.len() as u64)
    );
    assert!(line.contains(&format!("({} bytes)", sent.len())), "{line}");
    assert_eq!(decoded(source).dimensions(), (2048, 1365));
    assert_eq!(structured(&result)["sentWidth"], 2048);
}

#[tokio::test]
async fn read_reencodes_an_image_whose_base64_exceeds_the_limit() {
    let workspace = Workspace::new();
    let reads = branch();
    let bytes = noise_png(1000, 1000);
    assert!(
        bytes.len() as u64 <= 4 * 1024 * 1024,
        "within the 4 MiB of raw bytes the old limit measured: {}",
        bytes.len()
    );
    assert!(
        images::base64_len(bytes.len() as u64) > images::MAX_BASE64_BYTES,
        "over the base64 limit: {}",
        images::base64_len(bytes.len() as u64)
    );
    workspace.put("noise.png", &bytes);
    let result = workspace.read(&reads, "noise.png").await;
    assert_eq!(result.is_error, None);
    let (line, source) = image_blocks(&result);
    assert!(line.contains("(1000x1000 px)"), "{line}");
    assert!(line.contains("Sent 1000x1000 px as image/jpeg"), "{line}");
    assert_ne!(sent(source), bytes, "the image is re-encoded");
    assert!(
        images::base64_len(sent(source).len() as u64) <= images::MAX_BASE64_BYTES,
        "the re-encoded base64 fits: {}",
        images::base64_len(sent(source).len() as u64)
    );
}

fn pad_png_to(mut bytes: Vec<u8>, target: u64) -> Vec<u8> {
    assert!(target > bytes.len() as u64 + 12 + 8, "the padding fits");
    let data_len = (target - bytes.len() as u64 - 12) as usize;
    let mut data = b"Comment\0".to_vec();
    data.resize(data_len, b'x');
    let mut typed = b"tEXt".to_vec();
    typed.extend_from_slice(&data);
    let iend = bytes.split_off(bytes.len() - 12);
    bytes.extend_from_slice(&(data_len as u32).to_be_bytes());
    bytes.extend_from_slice(&typed);
    bytes.extend_from_slice(&crc32(&typed).to_be_bytes());
    bytes.extend_from_slice(&iend);
    bytes
}

#[tokio::test]
async fn read_sends_an_image_whose_base64_just_fits_byte_for_byte() {
    let workspace = Workspace::new();
    let reads = branch();
    let fits_raw = images::MAX_BASE64_BYTES / 4 * 3;
    assert_eq!(
        fits_raw, 3_750_000,
        "the raw length whose base64 is 5,000,000"
    );
    let bytes = pad_png_to(noise_png(900, 900), fits_raw);
    assert_eq!(
        images::base64_len(bytes.len() as u64),
        images::MAX_BASE64_BYTES
    );
    workspace.put("exact.png", &bytes);
    let result = workspace.read(&reads, "exact.png").await;
    assert_eq!(result.is_error, None);
    let (line, source) = image_blocks(&result);
    assert_eq!(line, "Read image: exact.png (900x900 px).");
    assert_eq!(
        sent(source),
        bytes,
        "an image whose base64 exactly fits is sent as read"
    );
    assert_eq!(
        source.data.as_deref().unwrap().len() as u64,
        images::MAX_BASE64_BYTES
    );
}

#[tokio::test]
async fn read_reencodes_an_image_one_byte_over_the_raw_fit() {
    let workspace = Workspace::new();
    let reads = branch();
    let over_raw = images::MAX_BASE64_BYTES / 4 * 3 + 1;
    let bytes = pad_png_to(noise_png(900, 900), over_raw);
    assert_eq!(bytes.len() as u64, 3_750_001);
    assert_eq!(
        images::base64_len(bytes.len() as u64),
        images::MAX_BASE64_BYTES + 4
    );
    workspace.put("over.png", &bytes);
    let result = workspace.read(&reads, "over.png").await;
    assert_eq!(result.is_error, None);
    let (line, source) = image_blocks(&result);
    assert!(line.contains("(900x900 px)"), "{line}");
    assert_ne!(sent(source), bytes, "the image is re-encoded");
    assert!(
        images::base64_len(sent(source).len() as u64) <= images::MAX_BASE64_BYTES,
        "the re-encoded base64 fits: {}",
        images::base64_len(sent(source).len() as u64)
    );
}

fn tiff_orientation(orientation: u16) -> Vec<u8> {
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II\x2a\x00");
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x0112u16.to_le_bytes());
    tiff.extend_from_slice(&3u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&orientation.to_le_bytes());
    tiff.extend_from_slice(&0u16.to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes());
    tiff
}

fn with_orientation(jpeg: Vec<u8>, orientation: u16) -> Vec<u8> {
    let mut app1 = Vec::new();
    app1.extend_from_slice(b"Exif\x00\x00");
    app1.extend_from_slice(&tiff_orientation(orientation));
    let mut out = Vec::new();
    out.extend_from_slice(&jpeg[..2]);
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&app1);
    out.extend_from_slice(&jpeg[2..]);
    out
}

#[tokio::test]
async fn read_turns_an_exif_rotated_photo_upright() {
    let workspace = Workspace::new();
    let reads = branch();
    let image = RgbaImage::from_fn(40, 20, |x, _| {
        if x < 20 {
            Rgba([255, 0, 0, 255])
        } else {
            Rgba([0, 0, 255, 255])
        }
    });
    workspace.put(
        "portrait.jpg",
        &with_orientation(jpeg(&DynamicImage::ImageRgba8(image), 95), 6),
    );
    let result = workspace.read(&reads, "portrait.jpg").await;
    assert_eq!(result.is_error, None);
    let (line, source) = image_blocks(&result);
    assert!(line.contains("(20x40 px)"), "{line}");
    assert!(line.contains("Sent 20x40 px as image/jpeg"), "{line}");
    let image = decoded(source);
    assert_eq!(image.dimensions(), (20, 40), "the sent pixels are upright");
    let top = image.get_pixel(0, 0);
    let bottom = image.get_pixel(0, 39);
    assert!(top[0] > 200 && top[2] < 60, "top {top:?}");
    assert!(bottom[2] > 200 && bottom[0] < 60, "bottom {bottom:?}");
    let structured = structured(&result);
    assert_eq!(structured["width"], 20);
    assert_eq!(structured["height"], 40);
}

#[tokio::test]
async fn read_keeps_a_scaled_screenshot_png() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put(
        "wide.png",
        &png(3000, 1000, |_, _| Rgba([250, 250, 250, 255])),
    );
    let result = workspace.read(&reads, "wide.png").await;
    let (line, source) = image_blocks(&result);
    assert!(line.contains("(3000x1000 px)"), "{line}");
    assert!(line.contains("Sent 2048x683 px as image/png"), "{line}");
    assert_eq!(source.media_type, "image/png");
    assert_eq!(decoded(source).dimensions(), (2048, 683));
}

#[tokio::test]
async fn read_returns_the_first_frame_of_an_animated_gif() {
    let workspace = Workspace::new();
    let reads = branch();
    let mut gif = Vec::new();
    {
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
        encoder
            .encode_frames([
                image::Frame::new(RgbaImage::from_pixel(20, 20, Rgba([255, 0, 0, 255]))),
                image::Frame::new(RgbaImage::from_pixel(20, 20, Rgba([0, 0, 255, 255]))),
            ])
            .unwrap();
    }
    workspace.put("anim.gif", &gif);
    let result = workspace.read(&reads, "anim.gif").await;
    let (line, source) = image_blocks(&result);
    assert!(
        line.contains("Animated GIF: only the first frame was sent."),
        "{line}"
    );
    let image = decoded(source);
    assert_eq!(image.dimensions(), (20, 20));
    let pixel = image.get_pixel(10, 10);
    assert!(pixel[0] > 200 && pixel[2] < 60, "{pixel:?}");
    assert_eq!(structured(&result)["animated"], true);
}

fn riff_chunk(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = fourcc.to_vec();
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn vp8l(frame: &RgbaImage) -> Vec<u8> {
    let mut encoded = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut encoded)
        .encode(
            frame.as_raw(),
            frame.width(),
            frame.height(),
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    assert_eq!(&encoded[..4], b"RIFF");
    assert_eq!(&encoded[12..16], b"VP8L");
    let size = u32::from_le_bytes(encoded[16..20].try_into().unwrap()) as usize;
    encoded[20..20 + size].to_vec()
}

fn animated_webp(frames: [&RgbaImage; 2], orientation: u16) -> Vec<u8> {
    let (width, height) = frames[0].dimensions();
    let alpha = frames
        .iter()
        .any(|frame| frame.pixels().any(|pixel| pixel[3] < 255));
    let mut body = Vec::new();
    let mut vp8x = vec![0x0A | if alpha { 0x10 } else { 0 }, 0, 0, 0];
    vp8x.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
    vp8x.extend_from_slice(&(height - 1).to_le_bytes()[..3]);
    body.extend_from_slice(&riff_chunk(b"VP8X", &vp8x));
    body.extend_from_slice(&riff_chunk(b"ANIM", &[0, 0, 0, 0, 0, 0]));
    for frame in frames {
        let mut anmf = vec![0; 16];
        anmf[6..9].copy_from_slice(&(width - 1).to_le_bytes()[..3]);
        anmf[9..12].copy_from_slice(&(height - 1).to_le_bytes()[..3]);
        anmf[12..15].copy_from_slice(&100u32.to_le_bytes()[..3]);
        anmf.extend_from_slice(&riff_chunk(b"VP8L", &vp8l(frame)));
        body.extend_from_slice(&riff_chunk(b"ANMF", &anmf));
    }
    body.extend_from_slice(&riff_chunk(b"EXIF", &tiff_orientation(orientation)));
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&body);
    out
}

#[tokio::test]
async fn read_turns_an_animated_webp_first_frame_upright() {
    let workspace = Workspace::new();
    let reads = branch();
    let first = RgbaImage::from_fn(40, 20, |x, _| {
        if x < 20 {
            Rgba([255, 0, 0, 255])
        } else {
            Rgba([0, 0, 255, 255])
        }
    });
    let second = RgbaImage::from_pixel(40, 20, Rgba([0, 255, 0, 255]));
    workspace.put("anim.webp", &animated_webp([&first, &second], 6));
    let result = workspace.read(&reads, "anim.webp").await;
    assert_eq!(result.is_error, None);
    let (line, source) = image_blocks(&result);
    assert!(line.contains("(20x40 px)"), "{line}");
    assert!(
        line.contains("Animated WebP: only the first frame was sent."),
        "{line}"
    );
    assert!(line.contains("Sent 20x40 px as image/jpeg"), "{line}");
    let image = decoded(source);
    assert_eq!(image.dimensions(), (20, 40), "the sent pixels are upright");
    let top = image.get_pixel(0, 0);
    let bottom = image.get_pixel(0, 39);
    assert!(top[0] > 200 && top[2] < 60, "top {top:?}");
    assert!(bottom[2] > 200 && bottom[0] < 60, "bottom {bottom:?}");
    let structured = structured(&result);
    assert_eq!(structured["animated"], true);
    assert_eq!(structured["sentWidth"], 20);
    assert_eq!(structured["sentHeight"], 40);
}

#[tokio::test]
async fn read_sends_transparent_pixels_on_white_when_it_encodes_jpeg() {
    let workspace = Workspace::new();
    let reads = branch();
    let first = RgbaImage::from_fn(20, 20, |x, _| {
        if x < 10 {
            Rgba([255, 0, 0, 0])
        } else {
            Rgba([0, 0, 255, 255])
        }
    });
    let second = RgbaImage::from_pixel(20, 20, Rgba([0, 255, 0, 255]));
    workspace.put("clear.webp", &animated_webp([&first, &second], 1));
    let result = workspace.read(&reads, "clear.webp").await;
    assert_eq!(result.is_error, None);
    let (line, source) = image_blocks(&result);
    assert!(line.contains("as image/jpeg"), "{line}");
    let image = decoded(source);
    let clear = image.get_pixel(0, 0);
    assert!(
        clear[0] > 240 && clear[1] > 240 && clear[2] > 240,
        "transparent pixel on white {clear:?}"
    );
    let opaque = image.get_pixel(19, 0);
    assert!(opaque[2] > 200 && opaque[0] < 60, "opaque pixel {opaque:?}");
}

fn webp_with_oversized_exif() -> Vec<u8> {
    let frame = RgbaImage::from_pixel(20, 20, Rgba([255, 0, 0, 255]));
    let mut body = Vec::new();
    let mut vp8x = vec![0x0A, 0, 0, 0];
    vp8x.extend_from_slice(&19u32.to_le_bytes()[..3]);
    vp8x.extend_from_slice(&19u32.to_le_bytes()[..3]);
    body.extend_from_slice(&riff_chunk(b"VP8X", &vp8x));
    body.extend_from_slice(&riff_chunk(b"ANIM", &[0, 0, 0, 0, 0, 0]));
    let mut anmf = vec![0; 16];
    anmf[6..9].copy_from_slice(&19u32.to_le_bytes()[..3]);
    anmf[9..12].copy_from_slice(&19u32.to_le_bytes()[..3]);
    anmf[12..15].copy_from_slice(&100u32.to_le_bytes()[..3]);
    anmf.extend_from_slice(&riff_chunk(b"VP8L", &vp8l(&frame)));
    body.extend_from_slice(&riff_chunk(b"ANMF", &anmf));
    body.extend_from_slice(b"EXIF");
    body.extend_from_slice(&0x4000_0000u32.to_le_bytes());
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&body);
    out
}

#[tokio::test]
async fn read_refuses_a_webp_exif_chunk_larger_than_the_file() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("exif.webp", &webp_with_oversized_exif());
    let result = workspace.read(&reads, "exif.webp").await;
    assert_eq!(code(&result), "binary_unsupported");
    assert!(text(&result).contains("EXIF metadata"), "{}", text(&result));
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (index, entry) in table.iter_mut().enumerate() {
        let mut value = index as u32;
        for _ in 0..8 {
            value = if value & 1 == 1 {
                0xEDB8_8320 ^ (value >> 1)
            } else {
                value >> 1
            };
        }
        *entry = value;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc = table[((crc ^ u32::from(*byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut typed = b"IHDR".to_vec();
    typed.extend_from_slice(&ihdr);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(&typed);
    out.extend_from_slice(&crc32(&typed).to_be_bytes());
    let mut idat = b"IDAT".to_vec();
    idat.extend_from_slice(&[0x78, 0x9c, 0x03, 0x00]);
    out.extend_from_slice(&4u32.to_be_bytes());
    out.extend_from_slice(&idat);
    out.extend_from_slice(&crc32(&idat).to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(b"IEND");
    out.extend_from_slice(&0xAE42_6082u32.to_be_bytes());
    out
}

#[tokio::test]
async fn read_refuses_a_header_above_the_pixel_guard_before_decoding() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("huge.png", &png_header(20_000, 20_000));
    let result = workspace.read(&reads, "huge.png").await;
    assert_eq!(code(&result), "binary_unsupported");
    let message = text(&result);
    assert!(message.contains("20000x20000"), "{message}");
    assert!(message.contains("Make a smaller copy"), "{message}");
}

#[tokio::test]
async fn read_refuses_a_sparse_file_before_reading_it() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("huge-sparse.png", &png_header(20_000, 20_000));
    std::fs::OpenOptions::new()
        .write(true)
        .open(workspace.path("huge-sparse.png"))
        .unwrap()
        .set_len(1 << 30)
        .unwrap();
    let result = workspace.read(&reads, "huge-sparse.png").await;
    assert_eq!(code(&result), "binary_unsupported");
    let message = text(&result);
    assert!(message.contains("20000x20000"), "{message}");
    assert!(message.contains("Make a smaller copy"), "{message}");
}

#[tokio::test]
async fn read_refuses_formats_it_cannot_decode_and_other_binaries() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put(
        "photo.heic",
        b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00mif1heic",
    );
    let heic = workspace.read(&reads, "photo.heic").await;
    assert_eq!(code(&heic), "binary_unsupported");
    assert!(text(&heic).contains("HEIC/HEIF"), "{}", text(&heic));
    workspace.put(
        "photo.heif",
        b"\x00\x00\x00\x18ftypmif1\x00\x00\x00\x00mif1avif",
    );
    let heif = workspace.read(&reads, "photo.heif").await;
    assert_eq!(code(&heif), "binary_unsupported");
    assert!(text(&heif).contains("HEIF/AVIF"), "{}", text(&heif));
    workspace.put("archive.zip", b"PK\x03\x04");
    assert_eq!(
        code(&workspace.read(&reads, "archive.zip").await),
        "binary_unsupported"
    );
}

#[test]
fn the_mention_index_drops_roots_whose_walk_is_past_its_ttl() {
    use dim_agent_capabilities::workspace_tools::mentions::MentionIndex;
    use std::time::Duration;
    let index = MentionIndex::with_ttl(Duration::from_millis(50));
    let first = std::env::temp_dir().join(format!("dim-mentions-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&first).unwrap();
    let first = fs::canonicalize(&first).unwrap();
    let second = std::env::temp_dir().join(format!("dim-mentions-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&second).unwrap();
    let second = fs::canonicalize(&second).unwrap();
    fs::write(first.join("gone.txt"), "x").unwrap();
    fs::write(second.join("kept.txt"), "x").unwrap();

    assert_eq!(index.search(&first, "gone.txt", 10).len(), 1);
    assert_eq!(index.walked_roots(), 1);
    fs::remove_file(first.join("gone.txt")).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(index.search(&second, "kept.txt", 10).len(), 1);
    assert_eq!(
        index.walked_roots(),
        1,
        "the expired root is dropped, not kept"
    );
    assert!(
        index.search(&first, "gone.txt", 10).is_empty(),
        "the expired root is walked again"
    );

    let _ = fs::remove_dir_all(&first);
    let _ = fs::remove_dir_all(&second);
}

#[tokio::test]
async fn search_path_failures_are_distinguished_and_name_the_working_directory() {
    let workspace = Workspace::new();
    let reads = branch();
    let missing = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "needle", "path": "ghost.txt" }),
        )
        .await;
    assert_eq!(code(&missing), "file_not_found");
    assert_eq!(
        text(&missing),
        format!(
            "Search path not found: {}\nSearched from: {}",
            displayed(&workspace.path("ghost.txt")),
            displayed(&workspace.root),
        )
    );
    let glob_missing = workspace
        .call(
            &reads,
            "glob",
            json!({ "pattern": "*.txt", "path": "ghost-dir" }),
        )
        .await;
    assert_eq!(code(&glob_missing), "file_not_found");
    assert_eq!(
        text(&glob_missing),
        format!(
            "Search path not found: {}\nSearched from: {}",
            displayed(&workspace.path("ghost-dir")),
            displayed(&workspace.root),
        )
    );
    let malformed = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "needle", "path": "bad\0name.txt" }),
        )
        .await;
    assert_eq!(code(&malformed), "invalid_input");
    assert!(
        text(&malformed).contains("Search path is not a valid path:")
            && text(&malformed).contains("Searched from:"),
        "{}",
        text(&malformed)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        workspace.put("secret.txt", b"needle\n");
        fs::set_permissions(
            workspace.path("secret.txt"),
            fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        if fs::read(workspace.path("secret.txt")).is_err() {
            let denied = workspace
                .call(
                    &reads,
                    "grep",
                    json!({ "pattern": "needle", "path": "secret.txt" }),
                )
                .await;
            assert_eq!(code(&denied), "permission_denied");
            assert_eq!(
                text(&denied),
                format!(
                    "Search path permission denied: {}\nSearched from: {}",
                    displayed(&workspace.path("secret.txt")),
                    displayed(&workspace.root),
                )
            );
        }
    }
}

#[cfg(target_os = "windows")]
#[tokio::test]
async fn windows_path_spellings_resolve_existing_targets_in_every_file_tool() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("sub/notes.txt", b"needle\n");
    let root = workspace.root.to_string_lossy();
    let canonical = root.strip_prefix(r"\\?\").unwrap();
    assert!(
        canonical.as_bytes().get(1) == Some(&b':'),
        "the Windows path fixture needs a drive-backed temp directory, got {root}"
    );
    let drive = canonical;
    let drive_forward = drive.replace('\\', "/");
    let cygdrive = format!(
        "/cygdrive/{}{}",
        drive[..1].to_ascii_lowercase(),
        &drive_forward[2..]
    );
    let file_spellings = [
        "sub/notes.txt".to_owned(),
        format!(r"{drive}\sub\notes.txt"),
        format!("{drive_forward}/sub/notes.txt"),
        format!(r"{root}\sub\notes.txt"),
        format!(r"\\?\{drive_forward}\sub\notes.txt"),
        format!("/{drive_forward}/sub/notes.txt"),
        format!("{cygdrive}/sub/notes.txt"),
        format!(r"{drive}\sub/notes.txt"),
    ];
    for spelling in &file_spellings {
        let read = workspace
            .call(&reads, "read", json!({ "path": spelling }))
            .await;
        assert_eq!(read.is_error, None, "{spelling}: {read:?}");
        assert!(
            text(&read).contains("needle"),
            "{spelling}: {}",
            text(&read)
        );
        let edited = workspace
            .call(
                &reads,
                "edit",
                json!({ "path": spelling, "oldText": "needle", "newText": "needles" }),
            )
            .await;
        assert_eq!(edited.is_error, None, "{spelling}: {edited:?}");
        let reverted = workspace
            .call(
                &reads,
                "edit",
                json!({ "path": spelling, "oldText": "needles", "newText": "needle" }),
            )
            .await;
        assert_eq!(reverted.is_error, None, "{spelling}: {reverted:?}");
        let written = workspace
            .call(
                &reads,
                "write",
                json!({ "path": spelling, "content": "written\n" }),
            )
            .await;
        assert_eq!(written.is_error, None, "{spelling}: {written:?}");
        assert_eq!(
            workspace.bytes("sub/notes.txt"),
            b"written\n",
            "{spelling} must have rewritten the fixture file"
        );
        let grep = workspace
            .call(
                &reads,
                "grep",
                json!({ "pattern": "written", "path": spelling }),
            )
            .await;
        assert_eq!(grep.is_error, None, "{spelling}: {grep:?}");
        assert!(
            text(&grep).contains("written"),
            "{spelling}: {}",
            text(&grep)
        );
        let glob = workspace
            .call(
                &reads,
                "glob",
                json!({ "pattern": "*.txt", "path": spelling }),
            )
            .await;
        assert_eq!(glob.is_error, None, "{spelling}: {glob:?}");
        assert!(
            text(&glob).contains("notes.txt"),
            "{spelling}: {}",
            text(&glob)
        );
        let restored = workspace
            .call(
                &reads,
                "write",
                json!({ "path": spelling, "content": "needle\n" }),
            )
            .await;
        assert_eq!(restored.is_error, None, "{spelling}: {restored:?}");
        assert_eq!(
            workspace.bytes("sub/notes.txt"),
            b"needle\n",
            "{spelling} must have restored the fixture file"
        );
    }
    let dir_spellings = [
        "sub".to_owned(),
        format!(r"{drive}\sub"),
        format!(r"{root}\sub"),
        format!(r"\\?\{drive_forward}\sub"),
        format!("/{drive_forward}/sub"),
        format!("{cygdrive}/sub"),
    ];
    for spelling in &dir_spellings {
        let glob = workspace
            .call(
                &reads,
                "glob",
                json!({ "pattern": "*.txt", "path": spelling }),
            )
            .await;
        assert_eq!(glob.is_error, None, "{spelling}: {glob:?}");
        assert!(
            text(&glob).contains("notes.txt"),
            "{spelling}: {}",
            text(&glob)
        );
        let grep = workspace
            .call(
                &reads,
                "grep",
                json!({ "pattern": "needle", "path": spelling }),
            )
            .await;
        assert_eq!(grep.is_error, None, "{spelling}: {grep:?}");
        assert!(
            text(&grep).contains("needle"),
            "{spelling}: {}",
            text(&grep)
        );
    }
}

#[cfg(target_os = "windows")]
#[tokio::test]
async fn windows_drive_relative_paths_are_rejected_by_every_file_tool() {
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("notes.txt", b"needle\n");
    let root = workspace.root.to_string_lossy();
    let canonical = root.strip_prefix(r"\\?\").unwrap();
    assert!(
        canonical.as_bytes().get(1) == Some(&b':'),
        "the Windows path fixture needs a drive-backed temp directory, got {root}"
    );
    let drive = &canonical[..2];
    for path in [format!("{drive}relative"), format!(r"\\?\{drive}relative")] {
        for tool in ["read", "edit", "write", "glob", "grep"] {
            let input = match tool {
                "read" => json!({ "path": path }),
                "edit" => json!({ "path": path, "oldText": "needle", "newText": "needles" }),
                "write" => json!({ "path": path, "content": "needle\n" }),
                "glob" => json!({ "pattern": "*.txt", "path": path }),
                "grep" => json!({ "pattern": "needle", "path": path }),
                _ => unreachable!(),
            };
            let result = workspace.call(&reads, tool, input).await;
            assert_eq!(code(&result), "invalid_input", "{tool} {path}");
            assert!(
                text(&result).contains("Drive-relative path is not supported"),
                "{tool} {path}: {}",
                text(&result)
            );
        }
    }
}

#[cfg(target_os = "windows")]
#[tokio::test]
async fn windows_search_reports_missing_and_locked_paths_separately() {
    use std::os::windows::fs::OpenOptionsExt;
    let workspace = Workspace::new();
    let reads = branch();
    workspace.put("locked.txt", b"needle\n");
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(workspace.path("locked.txt"))
        .unwrap();
    let locked = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "needle", "path": "locked.txt" }),
        )
        .await;
    assert_eq!(code(&locked), "read_error");
    let message = text(&locked);
    assert!(
        message.contains("Search path is unreadable:")
            && message.contains("Searched from:")
            && !message.contains(r"\\?\"),
        "{message}"
    );
    drop(lock);
    let missing = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "needle", "path": "ghost.txt" }),
        )
        .await;
    assert_eq!(code(&missing), "file_not_found");
    let message = text(&missing);
    assert!(!message.contains(r"\\?\"), "{message}");
    assert!(
        message.contains(r"Searched from: ") && message.contains(&displayed(&workspace.root)),
        "{message}"
    );
    let root = workspace.root.to_string_lossy();
    let canonical = root.strip_prefix(r"\\?\").unwrap();
    assert!(
        canonical.as_bytes().get(1) == Some(&b':'),
        "the Windows path fixture needs a drive-backed temp directory, got {root}"
    );
    let wildcard = workspace
        .call(
            &reads,
            "grep",
            json!({ "pattern": "needle", "path": format!(r"{canonical}\*.txt") }),
        )
        .await;
    assert_eq!(code(&wildcard), "invalid_input");
    assert!(
        text(&wildcard).contains("Search path is not a valid path:")
            && text(&wildcard).contains("Searched from:"),
        "{}",
        text(&wildcard)
    );
}

#[cfg(target_os = "windows")]
#[tokio::test]
async fn bounded_windows_path_spellings_resolve_in_every_file_tool() {
    use dim_agent_capabilities::host_platform::FileToolBoundary;
    let base = std::env::temp_dir().join(format!(
        "dim-windows-bounded-spellings-{}",
        uuid::Uuid::new_v4()
    ));
    for dir in ["workspace/sub", "home/sub", "read-only", "outside"] {
        fs::create_dir_all(base.join(dir)).unwrap();
    }
    fs::write(base.join("workspace/sub/notes.txt"), b"needle\n").unwrap();
    fs::write(base.join("home/marker.txt"), b"home-marker\n").unwrap();
    fs::write(base.join("home/sub/marker.txt"), b"home-sub\n").unwrap();
    fs::write(base.join("read-only/facts.txt"), b"read-only-facts\n").unwrap();
    let base = base.canonicalize().unwrap();
    let workspace = base.join("workspace");
    let home = base.join("home");
    let read_only = base.join("read-only");
    let tools = FileTools::with_boundary(
        workspace.clone(),
        base.join("outputs"),
        FileToolBoundary {
            workspace: workspace.clone(),
            home: home.clone(),
            write_roots: Vec::new(),
            read_only_roots: vec![read_only.clone()],
        },
    );
    let reads = branch();
    let exec = |name: &str, input: Value| {
        let tools = &tools;
        let reads = &reads;
        let name = name.to_owned();
        async move {
            tools
                .execute(
                    &ToolCall {
                        id: "bounded-windows".into(),
                        name,
                        input: input.as_object().unwrap().clone(),
                    },
                    reads,
                    CancellationToken::new(),
                )
                .await
                .unwrap()
        }
    };
    let root = workspace.to_string_lossy();
    let canonical = root.strip_prefix(r"\\?\").unwrap();
    assert!(
        canonical.as_bytes().get(1) == Some(&b':'),
        "the Windows path fixture needs a drive-backed temp directory, got {root}"
    );
    let drive = canonical;
    let drive_forward = drive.replace('\\', "/");
    let drive_lower = drive_forward.to_ascii_lowercase();
    let letter = drive[..1].to_ascii_lowercase();
    let cygdrive = format!("/cygdrive/{letter}{}", &drive_forward[2..]);
    let cygdrive_mixed = format!("/cygdrive/{letter}{}", &drive[2..]);
    let file_spellings = [
        "sub/notes.txt".to_owned(),
        format!(r"{drive}\sub\notes.txt"),
        format!("{drive_forward}/sub/notes.txt"),
        format!("{drive_lower}/sub/notes.txt"),
        format!(r"{root}\sub\notes.txt"),
        format!(r"\\?\{drive_forward}/sub/notes.txt"),
        format!(r"\\?\{drive_forward}\sub\notes.txt"),
        format!("/{drive_forward}/sub/notes.txt"),
        format!("{cygdrive}/sub/notes.txt"),
        format!(r"{cygdrive_mixed}\sub/notes.txt"),
        format!(r"{drive}\sub/notes.txt"),
    ];
    for spelling in &file_spellings {
        let read = exec("read", json!({ "path": spelling })).await;
        assert_eq!(read.is_error, None, "{spelling}: {read:?}");
        assert!(
            text(&read).contains("needle"),
            "{spelling}: {}",
            text(&read)
        );
        let edited = exec(
            "edit",
            json!({ "path": spelling, "oldText": "needle", "newText": "needles" }),
        )
        .await;
        assert_eq!(edited.is_error, None, "{spelling}: {edited:?}");
        let reverted = exec(
            "edit",
            json!({ "path": spelling, "oldText": "needles", "newText": "needle" }),
        )
        .await;
        assert_eq!(reverted.is_error, None, "{spelling}: {reverted:?}");
        let written = exec("write", json!({ "path": spelling, "content": "written\n" })).await;
        assert_eq!(written.is_error, None, "{spelling}: {written:?}");
        assert_eq!(
            fs::read(workspace.join("sub/notes.txt")).unwrap(),
            b"written\n",
            "{spelling} must have rewritten the fixture file"
        );
        let grep = exec("grep", json!({ "pattern": "written", "path": spelling })).await;
        assert_eq!(grep.is_error, None, "{spelling}: {grep:?}");
        assert!(
            text(&grep).contains("written"),
            "{spelling}: {}",
            text(&grep)
        );
        let glob = exec("glob", json!({ "pattern": "*.txt", "path": spelling })).await;
        assert_eq!(glob.is_error, None, "{spelling}: {glob:?}");
        assert!(
            text(&glob).contains("notes.txt"),
            "{spelling}: {}",
            text(&glob)
        );
        let restored = exec("write", json!({ "path": spelling, "content": "needle\n" })).await;
        assert_eq!(restored.is_error, None, "{spelling}: {restored:?}");
    }
    let dir_spellings = [
        "sub".to_owned(),
        format!(r"{drive}\sub"),
        format!(r"{root}\sub"),
        format!(r"\\?\{drive_forward}/sub"),
        format!("/{drive_forward}/sub"),
        format!("{cygdrive}/sub"),
        format!(r"{cygdrive_mixed}\sub"),
    ];
    for spelling in &dir_spellings {
        let glob = exec("glob", json!({ "pattern": "*.txt", "path": spelling })).await;
        assert_eq!(glob.is_error, None, "{spelling}: {glob:?}");
        assert!(
            text(&glob).contains("notes.txt"),
            "{spelling}: {}",
            text(&glob)
        );
        let grep = exec("grep", json!({ "pattern": "needle", "path": spelling })).await;
        assert_eq!(grep.is_error, None, "{spelling}: {grep:?}");
        assert!(
            text(&grep).contains("needle"),
            "{spelling}: {}",
            text(&grep)
        );
    }
    let created = exec(
        "write",
        json!({ "path": "nested/dir/created.txt", "content": "created\n" }),
    )
    .await;
    assert_eq!(created.is_error, None, "{created:?}");
    assert_eq!(
        fs::read(workspace.join("nested/dir/created.txt")).unwrap(),
        b"created\n"
    );
    let home_read = exec("read", json!({ "path": "~/marker.txt" })).await;
    assert_eq!(home_read.is_error, None, "{home_read:?}");
    assert!(text(&home_read).contains("home-marker"));
    let home_glob = exec("glob", json!({ "pattern": "*.txt", "path": "~/sub" })).await;
    assert_eq!(home_glob.is_error, None, "{home_glob:?}");
    assert!(text(&home_glob).contains("marker.txt"));
    let ro_read = exec("read", json!({ "path": read_only.join("facts.txt") })).await;
    assert_eq!(ro_read.is_error, None, "{ro_read:?}");
    assert!(text(&ro_read).contains("read-only-facts"));
    for (tool, input) in [
        ("write", json!({ "path": "~/made.txt", "content": "x\n" })),
        (
            "edit",
            json!({ "path": "~/marker.txt", "oldText": "home-marker", "newText": "x" }),
        ),
        (
            "write",
            json!({ "path": read_only.join("made.txt"), "content": "x\n" }),
        ),
        (
            "edit",
            json!({ "path": read_only.join("facts.txt"), "oldText": "read-only-facts", "newText": "x" }),
        ),
    ] {
        let denied = exec(tool, input).await;
        assert_eq!(code(&denied), "outside_file_roots", "{tool}: {denied:?}");
    }
    let drive_prefix = &canonical[..2];
    for path in [
        format!("{drive_prefix}relative"),
        format!(r"\\?\{drive_prefix}relative"),
    ] {
        for tool in ["read", "edit", "write", "glob", "grep"] {
            let input = match tool {
                "read" => json!({ "path": path }),
                "edit" => json!({ "path": path, "oldText": "needle", "newText": "needles" }),
                "write" => json!({ "path": path, "content": "needle\n" }),
                "glob" => json!({ "pattern": "*.txt", "path": path }),
                "grep" => json!({ "pattern": "needle", "path": path }),
                _ => unreachable!(),
            };
            let result = exec(tool, input).await;
            assert_eq!(code(&result), "invalid_input", "{tool} {path}");
            assert!(
                text(&result).contains("Drive-relative path is not supported"),
                "{tool} {path}: {}",
                text(&result)
            );
        }
    }
    fs::remove_dir_all(&base).unwrap();
}

#[cfg(target_os = "windows")]
#[tokio::test]
async fn bounded_windows_refuses_outside_and_escaping_junctions_uniformly() {
    use dim_agent_capabilities::host_platform::FileToolBoundary;
    use std::os::windows::fs::OpenOptionsExt;

    let base = std::env::temp_dir().join(format!(
        "dim-windows-bounded-roots-{}",
        uuid::Uuid::new_v4()
    ));
    for dir in ["workspace", "home", "outside/temp_target"] {
        fs::create_dir_all(base.join(dir)).unwrap();
    }
    fs::write(base.join("workspace/notes.txt"), b"needle\n").unwrap();
    fs::write(base.join("workspace/locked.txt"), b"needle\n").unwrap();
    fs::write(base.join("outside/secret.txt"), b"outside-secret\n").unwrap();
    fs::write(base.join("outside/locked.txt"), b"outside-locked\n").unwrap();
    let base = base.canonicalize().unwrap();
    let workspace = base.join("workspace");
    let home = base.join("home");
    let outside = base.join("outside");
    let make_junction = |link: &Path, target: &Path| {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(displayed(link))
            .arg(displayed(target))
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed for {}", link.display());
    };
    let junction_out = workspace.join("junction_out");
    let junction_dangling = workspace.join("junction_dangling");
    let temp_target = outside.join("temp_target");
    make_junction(&junction_out, &outside);
    make_junction(&junction_dangling, &temp_target);
    fs::remove_dir(&temp_target).unwrap();

    let tools = FileTools::with_boundary(
        workspace.clone(),
        base.join("outputs"),
        FileToolBoundary {
            workspace: workspace.clone(),
            home,
            write_roots: Vec::new(),
            read_only_roots: Vec::new(),
        },
    );
    let reads = branch();
    let exec = |name: &str, input: Value| {
        let tools = &tools;
        let reads = &reads;
        let name = name.to_owned();
        async move {
            tools
                .execute(
                    &ToolCall {
                        id: "bounded-windows-roots".into(),
                        name,
                        input: input.as_object().unwrap().clone(),
                    },
                    reads,
                    CancellationToken::new(),
                )
                .await
                .unwrap()
        }
    };

    let in_lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(workspace.join("locked.txt"))
        .unwrap();
    let out_lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(outside.join("locked.txt"))
        .unwrap();

    for tool in ["grep", "glob"] {
        let search_input = |path: &str| {
            if tool == "grep" {
                json!({ "pattern": "needle", "path": path })
            } else {
                json!({ "pattern": "*.txt", "path": path })
            }
        };
        let missing = exec(tool, search_input("ghost.txt")).await;
        assert_eq!(code(&missing), "file_not_found", "{tool} ghost.txt");
        assert!(
            !text(&missing).contains(r"\\?\")
                && text(&missing).contains("Searched from: ")
                && text(&missing).contains(&displayed(&workspace)),
            "{tool}: {}",
            text(&missing)
        );
        let locked = exec(tool, search_input("locked.txt")).await;
        assert_eq!(code(&locked), "read_error", "{tool} locked.txt");
        assert!(
            text(&locked).contains("Search path is unreadable:")
                && text(&locked).contains("Searched from:")
                && !text(&locked).contains(r"\\?\"),
            "{tool}: {}",
            text(&locked)
        );
        let wildcard = exec(
            tool,
            search_input(&format!(r"{}\*.txt", displayed(&workspace))),
        )
        .await;
        assert_eq!(code(&wildcard), "invalid_input", "{tool} wildcard");
        assert!(
            text(&wildcard).contains("Search path is not a valid path:")
                && text(&wildcard).contains("Searched from:"),
            "{tool}: {}",
            text(&wildcard)
        );
        for child_path in [
            "notes.txt/child".to_owned(),
            format!(r"{}\notes.txt\child", displayed(&workspace)),
        ] {
            let not_dir = exec(tool, search_input(&child_path)).await;
            assert_eq!(
                code(&not_dir),
                "read_error",
                "{tool} {child_path}: {not_dir:?}"
            );
            assert!(
                text(&not_dir).contains("Search path is unreadable:")
                    && text(&not_dir).contains("Searched from:")
                    && !text(&not_dir).contains(r"\\?\")
                    && !text(&not_dir).contains("outside the configured file roots"),
                "{tool} {child_path}: {}",
                text(&not_dir)
            );
        }
    }

    for child_path in [
        "notes.txt/child".to_owned(),
        format!(r"{}\notes.txt\child", displayed(&workspace)),
    ] {
        for (tool, input) in [
            ("read", json!({ "path": child_path })),
            (
                "edit",
                json!({ "path": child_path, "oldText": "needle", "newText": "changed" }),
            ),
            (
                "write",
                json!({ "path": child_path, "content": "changed\n" }),
            ),
        ] {
            let result = exec(tool, input).await;
            assert_eq!(
                code(&result),
                "invalid_input",
                "{tool} {child_path}: {result:?}"
            );
            assert!(
                text(&result).contains("Failed to resolve")
                    && !text(&result).contains("outside the configured file roots"),
                "{tool} {child_path}: {}",
                text(&result)
            );
        }
    }

    let walk_glob = exec("glob", json!({ "pattern": "*.txt", "path": "." })).await;
    assert_eq!(walk_glob.is_error, None, "{walk_glob:?}");
    assert!(
        text(&walk_glob).contains("notes.txt"),
        "{}",
        text(&walk_glob)
    );
    assert!(
        !text(&walk_glob).contains("secret.txt"),
        "glob must not list files across an escaping junction: {}",
        text(&walk_glob)
    );
    let walk_grep = exec("grep", json!({ "pattern": "outside-secret", "path": "." })).await;
    assert_eq!(walk_grep.is_error, None, "{walk_grep:?}");
    assert!(
        !text(&walk_grep).contains("outside-secret"),
        "grep must not read files across an escaping junction: {}",
        text(&walk_grep)
    );

    let all_five = |path: &str| {
        [
            ("read", json!({ "path": path })),
            (
                "edit",
                json!({ "path": path, "oldText": "outside", "newText": "changed" }),
            ),
            ("write", json!({ "path": path, "content": "changed\n" })),
            ("grep", json!({ "pattern": "outside", "path": path })),
            ("glob", json!({ "pattern": "*.txt", "path": path })),
        ]
    };

    for path in [
        "../outside/secret.txt",
        "../outside/secret.txt/child",
        "../outside/ghost.txt",
        "../outside/locked.txt",
        "../outside/*.txt",
        "junction_out/secret.txt",
        "junction_out/secret.txt/child",
        "junction_out/ghost.txt",
        "junction_out/locked.txt",
        "junction_dangling/file.txt",
    ] {
        let mut messages = Vec::new();
        for (tool, input) in all_five(path) {
            let result = exec(tool, input).await;
            assert_eq!(
                code(&result),
                "outside_file_roots",
                "{tool} {path}: {}",
                text(&result)
            );
            assert!(
                text(&result).starts_with("Path is outside the configured file roots: "),
                "{tool} {path}: {}",
                text(&result)
            );
            messages.push(text(&result).to_owned());
        }
        for message in &messages[1..] {
            assert_eq!(message, &messages[0], "{path}");
        }
    }

    let probe = outside.join("probe.txt");
    let mut probe_messages = Vec::new();
    for state in ["missing", "exists", "locked"] {
        let _guard = match state {
            "missing" => None,
            "exists" => {
                fs::write(&probe, b"outside-probe\n").unwrap();
                None
            }
            "locked" => Some(
                fs::OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(&probe)
                    .unwrap(),
            ),
            _ => unreachable!(),
        };
        for (tool, input) in all_five("../outside/probe.txt") {
            let result = exec(tool, input).await;
            assert_eq!(
                code(&result),
                "outside_file_roots",
                "{state} {tool}: {}",
                text(&result)
            );
            probe_messages.push(text(&result).to_owned());
        }
    }
    for message in &probe_messages[1..] {
        assert_eq!(message, &probe_messages[0]);
    }

    drop(in_lock);
    drop(out_lock);
    let _ = fs::remove_dir(&junction_out);
    let _ = fs::remove_dir(&junction_dangling);
    fs::remove_dir_all(&base).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn unbounded_search_outcomes_follow_the_resolution_table() {
    use std::os::unix::fs::PermissionsExt;
    let workspace = Workspace::new();
    let reads = branch();
    let outside = workspace.root.parent().unwrap().join("outside");
    fs::create_dir_all(outside.join("priv")).unwrap();
    for path in ["sub/leaf.txt", "notes.txt", "priv/a.txt"] {
        workspace.put(path, b"needle\n");
    }
    fs::write(outside.join("secret.txt"), "needle\n").unwrap();
    fs::write(outside.join("priv/a.txt"), "needle\n").unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(workspace.path("fifo"))
            .status()
            .unwrap()
            .success()
    );
    for (from, to) in [
        ("link_out", "../outside"),
        ("loop", "loop"),
        ("link_in_missing", "ghost.txt"),
        ("dir_link_out", "../outside"),
    ] {
        std::os::unix::fs::symlink(to, workspace.path(from)).unwrap();
    }
    std::os::unix::fs::symlink("../work/notes.txt", outside.join("back")).unwrap();
    std::os::unix::fs::symlink("../work/sub", outside.join("back_dir")).unwrap();
    std::os::unix::fs::symlink("../work/ghost.txt", outside.join("dangling_in")).unwrap();
    fs::set_permissions(workspace.path("priv"), fs::Permissions::from_mode(0o000)).unwrap();
    fs::set_permissions(outside.join("priv"), fs::Permissions::from_mode(0o000)).unwrap();
    let cases: &[(&str, Option<&str>)] = &[
        ("notes.txt", None),
        ("sub", None),
        ("gone/mid/leaf.txt", Some("file_not_found")),
        ("priv/a.txt", Some("permission_denied")),
        ("notes.txt/child", Some("read_error")),
        ("fifo", Some("invalid_input")),
        ("/", Some("invalid_input")),
        ("~", Some("file_not_found")),
        ("../outside", None),
        ("../outside/secret.txt", None),
        ("../outside/ghost.txt", Some("file_not_found")),
        ("../outside/priv/a.txt", Some("permission_denied")),
        ("../outside/secret.txt/child", Some("read_error")),
        ("link_out/secret.txt", None),
        ("dir_link_out/../ghost2.txt", Some("file_not_found")),
        ("../outside/back", None),
        ("../outside/back_dir/missing.txt", Some("file_not_found")),
        ("../outside/dangling_in", Some("file_not_found")),
        ("loop", Some("read_error")),
        ("link_in_missing", Some("file_not_found")),
    ];
    for (path, expected) in cases {
        let readable = fs::metadata(workspace.path(path))
            .is_ok_and(|metadata| metadata.is_file() && fs::read(workspace.path(path)).is_ok());
        let expected = match expected {
            Some("permission_denied") if readable => None,
            other => *other,
        };
        let mut texts = Vec::new();
        for tool in ["grep", "glob"] {
            let input = if tool == "grep" {
                json!({ "pattern": "needle", "path": path })
            } else {
                json!({ "pattern": "*.txt", "path": path })
            };
            let result = workspace.call(&reads, tool, input).await;
            match expected {
                Some(expected_code) => {
                    assert_eq!(code(&result), expected_code, "{tool} {path}");
                    texts.push(text(&result).to_owned());
                }
                None => assert_eq!(result.is_error, None, "{tool} {path}: {}", text(&result)),
            }
        }
        if texts.len() == 2 {
            assert_eq!(texts[0], texts[1], "{path}");
        }
    }
    fs::set_permissions(workspace.path("priv"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(outside.join("priv"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir_all(workspace.root.parent().unwrap()).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn bounded_search_and_outside_refusal_follow_the_resolution_table() {
    use dim_agent_capabilities::host_platform::FileToolBoundary;
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("dim-bounded-table-{}", uuid::Uuid::new_v4()));
    for dir in [
        "workspace/sub",
        "workspace/priv",
        "home",
        "read-only/priv",
        "outside/priv",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(root.join("workspace/notes.txt"), "needle\n").unwrap();
    fs::write(root.join("workspace/sub/leaf.txt"), "needle\n").unwrap();
    fs::write(root.join("workspace/denied.txt"), "needle\n").unwrap();
    fs::write(root.join("workspace/priv/a.txt"), "needle\n").unwrap();
    fs::write(root.join("home/marker.txt"), "home-marker\n").unwrap();
    fs::write(root.join("read-only/facts.txt"), "needle\n").unwrap();
    fs::write(root.join("read-only/priv/a.txt"), "needle\n").unwrap();
    fs::write(root.join("outside/secret.txt"), "needle\n").unwrap();
    fs::write(root.join("outside/priv/a.txt"), "needle\n").unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(root.join("workspace/fifo"))
            .status()
            .unwrap()
            .success()
    );
    for (from, to) in [
        ("loop", "loop"),
        ("link_in_ok", "notes.txt"),
        ("link_in_missing", "ghost.txt"),
        ("link_out", "../outside"),
        ("dir_link_out", "../outside"),
        ("link_out_dangling", "../outside/ghost.txt"),
        ("link_bounce", "../outside/bounce_back"),
    ] {
        std::os::unix::fs::symlink(to, root.join("workspace").join(from)).unwrap();
    }
    std::os::unix::fs::symlink("loop", root.join("outside/loop")).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", root.join("outside/link_to_etc")).unwrap();
    std::os::unix::fs::symlink("../workspace/link_bounce", root.join("outside/bounce_back"))
        .unwrap();
    for path in [
        "workspace/denied.txt",
        "workspace/priv",
        "read-only/priv",
        "outside/priv",
    ] {
        fs::set_permissions(root.join(path), fs::Permissions::from_mode(0o000)).unwrap();
    }
    let root = root.canonicalize().unwrap();
    let workspace = root.join("workspace");
    let home = root.join("home");
    let read_only = root.join("read-only");
    let outside = root.join("outside");
    let tools = FileTools::with_boundary(
        workspace.clone(),
        workspace.join("out"),
        FileToolBoundary {
            workspace: workspace.clone(),
            home: home.clone(),
            write_roots: Vec::new(),
            read_only_roots: vec![read_only.clone()],
        },
    );
    let reads = branch();
    let exec = |name: &str, input: Value| {
        let tools = &tools;
        let reads = &reads;
        let name = name.to_owned();
        async move {
            tools
                .execute(
                    &ToolCall {
                        id: "bounded-table".into(),
                        name,
                        input: input.as_object().unwrap().clone(),
                    },
                    reads,
                    CancellationToken::new(),
                )
                .await
                .unwrap()
        }
    };

    let in_root_cases: &[(&str, Option<&str>)] = &[
        ("notes.txt", None),
        ("sub", None),
        ("link_in_ok", None),
        ("ghost.txt", Some("file_not_found")),
        ("gone/mid/leaf.txt", Some("file_not_found")),
        ("link_in_missing", Some("file_not_found")),
        ("denied.txt", Some("permission_denied")),
        ("priv/a.txt", Some("permission_denied")),
        ("notes.txt/child", Some("read_error")),
        ("loop", Some("read_error")),
        ("fifo", Some("invalid_input")),
        ("bad\0name.txt", Some("invalid_input")),
        ("~", Some("invalid_input")),
        ("../read-only/facts.txt", None),
        ("../read-only/missing.txt", Some("file_not_found")),
        ("../read-only/priv/a.txt", Some("permission_denied")),
    ];
    for (path, expected) in in_root_cases {
        let expected = match expected {
            Some("permission_denied") if fs::read(workspace.join(path)).is_ok() => None,
            other => *other,
        };
        let mut texts = Vec::new();
        for tool in ["grep", "glob"] {
            let input = if tool == "grep" {
                json!({ "pattern": "needle", "path": path })
            } else {
                json!({ "pattern": "*.txt", "path": path })
            };
            let result = exec(tool, input).await;
            match expected {
                Some(expected_code) => {
                    assert_eq!(
                        code(&result),
                        expected_code,
                        "{tool} {path}: {}",
                        text(&result)
                    );
                    if *path != "~" {
                        assert!(
                            text(&result)
                                .contains(&format!("Searched from: {}", workspace.display())),
                            "{tool} {path}: {}",
                            text(&result)
                        );
                    }
                    texts.push(text(&result).to_owned());
                }
                None => assert_eq!(result.is_error, None, "{tool} {path}: {}", text(&result)),
            }
        }
        if texts.len() == 2 {
            assert_eq!(texts[0], texts[1], "{path}");
        }
    }

    let all_five = |path: &str| {
        [
            ("read", json!({ "path": path })),
            (
                "edit",
                json!({ "path": path, "oldText": "needle", "newText": "changed" }),
            ),
            ("write", json!({ "path": path, "content": "changed\n" })),
            ("grep", json!({ "pattern": "needle", "path": path })),
            ("glob", json!({ "pattern": "*.txt", "path": path })),
        ]
    };

    for path in [
        "../outside",
        "../outside/secret.txt",
        "../outside/ghost.txt",
        "../outside/priv/a.txt",
        "../outside/secret.txt/child",
        "../outside/loop",
        "../outside/link_to_etc",
        "link_out/secret.txt",
        "link_out/ghost.txt",
        "link_out/priv/a.txt",
        "link_out/secret.txt/child",
        "link_out/loop",
        "link_out_dangling",
        "link_bounce",
        "dir_link_out/../ghost2.txt",
        "/",
    ] {
        let mut messages = Vec::new();
        for (tool, input) in all_five(path) {
            let result = exec(tool, input).await;
            assert_eq!(
                code(&result),
                "outside_file_roots",
                "{tool} {path}: {}",
                text(&result)
            );
            assert!(
                text(&result).starts_with("Path is outside the configured file roots: "),
                "{tool} {path}: {}",
                text(&result)
            );
            assert!(
                !text(&result).contains("/etc/passwd"),
                "{tool} {path} must not leak symlink target outside roots: {}",
                text(&result)
            );
            messages.push(text(&result).to_owned());
        }
        for message in &messages[1..] {
            assert_eq!(message, &messages[0], "{path}");
        }
    }

    let probe = outside.join("probe.txt");
    let mut probe_messages = Vec::new();
    for state in ["missing", "exists", "denied", "symlink_out"] {
        let _ = fs::remove_file(&probe);
        match state {
            "missing" => {}
            "exists" => fs::write(&probe, "needle\n").unwrap(),
            "denied" => {
                fs::write(&probe, "needle\n").unwrap();
                fs::set_permissions(&probe, fs::Permissions::from_mode(0o000)).unwrap();
            }
            "symlink_out" => std::os::unix::fs::symlink("/etc/passwd", &probe).unwrap(),
            _ => unreachable!(),
        }
        for (tool, input) in all_five("../outside/probe.txt") {
            let result = exec(tool, input).await;
            assert_eq!(
                code(&result),
                "outside_file_roots",
                "{state} {tool}: {}",
                text(&result)
            );
            probe_messages.push(text(&result).to_owned());
        }
    }
    for message in &probe_messages[1..] {
        assert_eq!(message, &probe_messages[0]);
    }

    for path in [
        "../read-only/facts.txt",
        "../read-only/missing.txt",
        "../read-only/priv/a.txt",
        "~/marker.txt",
        "~/missing.txt",
    ] {
        for (tool, input) in [
            ("write", json!({ "path": path, "content": "x\n" })),
            (
                "edit",
                json!({ "path": path, "oldText": "needle", "newText": "x" }),
            ),
        ] {
            let result = exec(tool, input).await;
            assert_eq!(
                code(&result),
                "outside_file_roots",
                "{tool} {path}: {}",
                text(&result)
            );
        }
    }

    for path in [
        "workspace/denied.txt",
        "workspace/priv",
        "read-only/priv",
        "outside/priv",
    ] {
        let _ = fs::set_permissions(root.join(path), fs::Permissions::from_mode(0o755));
    }
    fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
mod boundary {
    use super::*;
    use dim_agent_capabilities::host_platform::FileToolBoundary;

    fn boundary_reads() -> FileReads {
        FileReads::new(Arc::new(Timeline::new(
            rutis::Ctx::root().unwrap(),
            TimelineKey {
                session_id: "boundary".into(),
                branch_id: "main".into(),
            },
            Vec::new(),
            Arc::new(MemoryTimelineStore::default()),
        )))
    }

    async fn call(
        tools: &FileTools,
        reads: &FileReads,
        name: &str,
        input: Value,
    ) -> Result<ToolResult, HostError> {
        tools
            .execute(
                &ToolCall {
                    id: "boundary".into(),
                    name: name.into(),
                    input: input.as_object().unwrap().clone(),
                },
                reads,
                CancellationToken::new(),
            )
            .await
    }

    struct Boundary {
        workspace: PathBuf,
        platform_home: PathBuf,
        home: PathBuf,
        outside: PathBuf,
        read_only: PathBuf,
        boundary: FileToolBoundary,
    }

    fn fixture() -> Boundary {
        let root = std::env::temp_dir().join(format!("dim-boundary-{}", uuid::Uuid::new_v4()));
        for dir in [
            "workspace",
            "home/sub",
            "platform-home",
            "read-only",
            "outside",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("workspace/notes.txt"), "workspace-notes").unwrap();
        std::fs::write(root.join("home/marker.txt"), "home-marker").unwrap();
        std::fs::write(root.join("home/sub/marker.txt"), "home-sub-marker").unwrap();
        std::fs::write(root.join("platform-home/marker.txt"), "platform-marker").unwrap();
        std::fs::write(root.join("read-only/facts.txt"), "read-only-facts").unwrap();
        std::fs::write(root.join("outside/secret.txt"), "secret").unwrap();
        let root = root.canonicalize().unwrap();
        let workspace = root.join("workspace");
        let boundary = FileToolBoundary {
            workspace: workspace.clone(),
            home: root.join("home"),
            write_roots: Vec::new(),
            read_only_roots: vec![root.join("read-only")],
        };
        Boundary {
            workspace,
            platform_home: root.join("platform-home"),
            home: root.join("home"),
            outside: root.join("outside"),
            read_only: root.join("read-only"),
            boundary,
        }
    }

    fn tools(fixture: &Boundary) -> (FileTools, FileTools) {
        let output = fixture.workspace.join("out");
        (
            FileTools::with_boundary(
                fixture.workspace.clone(),
                output.clone(),
                fixture.boundary.clone(),
            ),
            FileTools::new(
                fixture.workspace.clone(),
                fixture.platform_home.clone(),
                output,
            ),
        )
    }

    fn assert_refused(result: &ToolResult) {
        assert_eq!(result.is_error, Some(true), "{result:?}");
        assert_eq!(
            result.structured_content.as_ref().unwrap()["code"],
            "outside_file_roots",
            "{result:?}"
        );
    }

    fn text(result: &ToolResult) -> String {
        match &result.content {
            dim_agent_types::ToolContent::Text(text) => text.clone(),
            other => panic!("expected a text result, got {other:?}"),
        }
    }

    fn remove(fixture: &Boundary) {
        std::fs::remove_dir_all(fixture.boundary.workspace.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn read_is_allowed_inside_the_roots() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, _) = tools(&fixture);
        let result = call(&tools, &reads, "read", json!({"path": "notes.txt"}))
            .await
            .unwrap();
        assert!(text(&result).contains("workspace-notes"), "{result:?}");
        let home_read = call(&tools, &reads, "read", json!({"path": "~/marker.txt"}))
            .await
            .unwrap();
        assert!(text(&home_read).contains("home-marker"), "{home_read:?}");
        let root_read = call(
            &tools,
            &reads,
            "read",
            json!({"path": fixture.read_only.join("facts.txt")}),
        )
        .await
        .unwrap();
        assert!(
            text(&root_read).contains("read-only-facts"),
            "{root_read:?}"
        );
        remove(&fixture);
    }

    #[tokio::test]
    async fn read_outside_is_refused_and_allowed_without_a_boundary() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let result = call(
            &tools,
            &reads,
            "read",
            json!({"path": "../outside/secret.txt"}),
        )
        .await
        .unwrap();
        assert_refused(&result);
        let result = call(
            &plain,
            &reads,
            "read",
            json!({"path": "../outside/secret.txt"}),
        )
        .await
        .unwrap();
        assert!(text(&result).contains("secret"), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn read_through_a_symlink_out_is_refused_and_allowed_without_a_boundary() {
        let fixture = fixture();
        std::os::unix::fs::symlink(&fixture.outside, fixture.workspace.join("link")).unwrap();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let result = call(&tools, &reads, "read", json!({"path": "link/secret.txt"}))
            .await
            .unwrap();
        assert_refused(&result);
        let result = call(&plain, &reads, "read", json!({"path": "link/secret.txt"}))
            .await
            .unwrap();
        assert!(text(&result).contains("secret"), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn read_tilde_resolves_to_the_configured_home() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let result = call(&tools, &reads, "read", json!({"path": "~/marker.txt"}))
            .await
            .unwrap();
        assert!(text(&result).contains("home-marker"), "{result:?}");
        let result = call(&plain, &reads, "read", json!({"path": "~/marker.txt"}))
            .await
            .unwrap();
        assert!(text(&result).contains("platform-marker"), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn write_is_allowed_inside_the_workspace() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, _) = tools(&fixture);
        let result = call(
            &tools,
            &reads,
            "write",
            json!({"path": "made.txt", "content": "made\n"}),
        )
        .await
        .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        assert_eq!(
            std::fs::read_to_string(fixture.workspace.join("made.txt")).unwrap(),
            "made\n"
        );
        remove(&fixture);
    }

    #[tokio::test]
    async fn write_outside_is_refused_and_allowed_without_a_boundary() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        for input in [
            json!({"path": "../outside/one.txt", "content": "made\n"}),
            json!({"path": fixture.outside.join("two.txt"), "content": "made\n"}),
        ] {
            let result = call(&tools, &reads, "write", input.clone()).await.unwrap();
            assert_refused(&result);
            let result = call(&plain, &reads, "write", input).await.unwrap();
            assert_ne!(result.is_error, Some(true), "{result:?}");
        }
        for name in ["one.txt", "two.txt"] {
            assert_eq!(
                std::fs::read_to_string(fixture.outside.join(name)).unwrap(),
                "made\n"
            );
        }
        remove(&fixture);
    }

    #[tokio::test]
    async fn write_through_a_symlink_out_is_refused_and_allowed_without_a_boundary() {
        let fixture = fixture();
        std::os::unix::fs::symlink(&fixture.outside, fixture.workspace.join("link")).unwrap();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let result = call(
            &tools,
            &reads,
            "write",
            json!({"path": "link/made.txt", "content": "made\n"}),
        )
        .await
        .unwrap();
        assert_refused(&result);
        let result = call(
            &plain,
            &reads,
            "write",
            json!({"path": "link/made.txt", "content": "made\n"}),
        )
        .await
        .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn write_tilde_resolves_to_the_configured_home_and_is_refused_there() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let result = call(
            &tools,
            &reads,
            "write",
            json!({"path": "~/made.txt", "content": "x\n"}),
        )
        .await
        .unwrap();
        assert_refused(&result);
        assert_eq!(
            result.structured_content.as_ref().unwrap()["path"],
            fixture.home.join("made.txt").to_string_lossy().as_ref(),
            "{result:?}"
        );
        let result = call(
            &plain,
            &reads,
            "write",
            json!({"path": "~/made.txt", "content": "x\n"}),
        )
        .await
        .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        assert_eq!(
            std::fs::read_to_string(fixture.platform_home.join("made.txt")).unwrap(),
            "x\n"
        );
        remove(&fixture);
    }

    #[tokio::test]
    async fn write_to_a_read_only_root_is_refused_and_allowed_without_a_boundary() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let target = fixture.read_only.join("made.txt");
        let result = call(
            &tools,
            &reads,
            "write",
            json!({"path": target, "content": "x\n"}),
        )
        .await
        .unwrap();
        assert_refused(&result);
        let result = call(
            &plain,
            &reads,
            "write",
            json!({"path": target, "content": "x\n"}),
        )
        .await
        .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn edit_is_allowed_inside_the_workspace() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, _) = tools(&fixture);
        let read = call(&tools, &reads, "read", json!({"path": "notes.txt"}))
            .await
            .unwrap();
        assert!(text(&read).contains("workspace-notes"), "{read:?}");
        let result = call(
            &tools,
            &reads,
            "edit",
            json!({"path": "notes.txt", "oldText": "workspace-notes", "newText": "edited"}),
        )
        .await
        .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn edit_outside_is_refused_and_allowed_without_a_boundary() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let outside = fixture.outside.join("secret.txt");
        let result = call(
            &tools,
            &reads,
            "edit",
            json!({"path": outside, "oldText": "secret", "newText": "changed"}),
        )
        .await
        .unwrap();
        assert_refused(&result);
        call(
            &plain,
            &reads,
            "read",
            json!({"path": "../outside/secret.txt"}),
        )
        .await
        .unwrap();
        let result = call(
            &plain,
            &reads,
            "edit",
            json!({"path": outside, "oldText": "secret", "newText": "changed"}),
        )
        .await
        .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn edit_through_a_symlink_out_is_refused_and_allowed_without_a_boundary() {
        let fixture = fixture();
        std::os::unix::fs::symlink(&fixture.outside, fixture.workspace.join("link")).unwrap();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let result = call(
            &tools,
            &reads,
            "edit",
            json!({"path": "link/secret.txt", "oldText": "secret", "newText": "changed"}),
        )
        .await
        .unwrap();
        assert_refused(&result);
        call(&plain, &reads, "read", json!({"path": "link/secret.txt"}))
            .await
            .unwrap();
        let result = call(
            &plain,
            &reads,
            "edit",
            json!({"path": "link/secret.txt", "oldText": "secret", "newText": "changed"}),
        )
        .await
        .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn edit_tilde_resolves_to_the_configured_home_and_is_refused_there() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let result = call(
            &tools,
            &reads,
            "edit",
            json!({"path": "~/marker.txt", "oldText": "home-marker", "newText": "edited"}),
        )
        .await
        .unwrap();
        assert_refused(&result);
        assert_eq!(
            result.structured_content.as_ref().unwrap()["path"],
            fixture.home.join("marker.txt").to_string_lossy().as_ref(),
            "{result:?}"
        );
        call(&plain, &reads, "read", json!({"path": "~/marker.txt"}))
            .await
            .unwrap();
        let result = call(
            &plain,
            &reads,
            "edit",
            json!({"path": "~/marker.txt", "oldText": "platform-marker", "newText": "edited"}),
        )
        .await
        .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn edit_a_read_only_root_is_refused_and_allowed_without_a_boundary() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let target = fixture.read_only.join("facts.txt");
        let result = call(
            &tools,
            &reads,
            "edit",
            json!({"path": target, "oldText": "read-only-facts", "newText": "edited"}),
        )
        .await
        .unwrap();
        assert_refused(&result);
        call(
            &plain,
            &reads,
            "read",
            json!({"path": "../read-only/facts.txt"}),
        )
        .await
        .unwrap();
        let result = call(
            &plain,
            &reads,
            "edit",
            json!({"path": target, "oldText": "read-only-facts", "newText": "edited"}),
        )
        .await
        .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn glob_is_allowed_inside_the_roots() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, _) = tools(&fixture);
        let result = call(
            &tools,
            &reads,
            "glob",
            json!({"pattern": "*.txt", "path": "."}),
        )
        .await
        .unwrap();
        assert!(text(&result).contains("notes.txt"), "{result:?}");
        let result = call(
            &tools,
            &reads,
            "glob",
            json!({"pattern": "*.txt", "path": "~/sub"}),
        )
        .await
        .unwrap();
        assert!(text(&result).contains("marker.txt"), "{result:?}");
        let result = call(
            &tools,
            &reads,
            "glob",
            json!({"pattern": "*.txt", "path": fixture.read_only}),
        )
        .await
        .unwrap();
        assert!(text(&result).contains("facts.txt"), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn glob_outside_is_refused_and_allowed_without_a_boundary() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let result = call(
            &tools,
            &reads,
            "glob",
            json!({"pattern": "*.txt", "path": "../outside"}),
        )
        .await
        .unwrap();
        assert_refused(&result);
        let result = call(
            &plain,
            &reads,
            "glob",
            json!({"pattern": "*.txt", "path": "../outside"}),
        )
        .await
        .unwrap();
        assert!(text(&result).contains("secret.txt"), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn glob_through_a_symlink_out_is_refused_and_allowed_without_a_boundary() {
        let fixture = fixture();
        std::os::unix::fs::symlink(&fixture.outside, fixture.workspace.join("link")).unwrap();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let result = call(
            &tools,
            &reads,
            "glob",
            json!({"pattern": "*.txt", "path": "link"}),
        )
        .await
        .unwrap();
        assert_refused(&result);
        let result = call(
            &plain,
            &reads,
            "glob",
            json!({"pattern": "*.txt", "path": "link"}),
        )
        .await
        .unwrap();
        assert!(text(&result).contains("secret.txt"), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn glob_tilde_resolves_to_the_configured_home() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let result = call(
            &tools,
            &reads,
            "glob",
            json!({"pattern": "*.txt", "path": "~/sub"}),
        )
        .await
        .unwrap();
        assert!(text(&result).contains("marker.txt"), "{result:?}");
        let result = call(
            &plain,
            &reads,
            "glob",
            json!({"pattern": "*.txt", "path": "~/sub"}),
        )
        .await
        .unwrap();
        assert_eq!(
            result
                .structured_content
                .as_ref()
                .and_then(|it| it["code"].as_str()),
            Some("file_not_found"),
            "{result:?}"
        );
        remove(&fixture);
    }

    #[tokio::test]
    async fn grep_is_allowed_inside_the_roots() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, _) = tools(&fixture);
        let result = call(
            &tools,
            &reads,
            "grep",
            json!({"pattern": "workspace-notes", "path": "."}),
        )
        .await
        .unwrap();
        assert!(text(&result).contains("notes.txt"), "{result:?}");
        let result = call(
            &tools,
            &reads,
            "grep",
            json!({"pattern": "home-marker", "path": "~/marker.txt"}),
        )
        .await
        .unwrap();
        assert!(text(&result).contains("marker.txt"), "{result:?}");
        let result = call(
            &tools,
            &reads,
            "grep",
            json!({"pattern": "read-only-facts", "path": fixture.read_only}),
        )
        .await
        .unwrap();
        assert!(text(&result).contains("facts.txt"), "{result:?}");
        remove(&fixture);
    }

    #[tokio::test]
    async fn grep_outside_is_refused_and_allowed_without_a_boundary() {
        let fixture = fixture();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        for input in [
            json!({"pattern": "secret", "path": "../outside"}),
            json!({"pattern": "secret", "path": fixture.outside}),
        ] {
            let result = call(&tools, &reads, "grep", input.clone()).await.unwrap();
            assert_refused(&result);
            let result = call(&plain, &reads, "grep", input).await.unwrap();
            assert!(text(&result).contains("secret"), "{result:?}");
        }
        remove(&fixture);
    }

    #[tokio::test]
    async fn grep_through_a_symlink_out_is_refused_and_allowed_without_a_boundary() {
        let fixture = fixture();
        std::os::unix::fs::symlink(&fixture.outside, fixture.workspace.join("link")).unwrap();
        let reads = boundary_reads();
        let (tools, plain) = tools(&fixture);
        let result = call(
            &tools,
            &reads,
            "grep",
            json!({"pattern": "secret", "path": "link"}),
        )
        .await
        .unwrap();
        assert_refused(&result);
        let result = call(
            &plain,
            &reads,
            "grep",
            json!({"pattern": "secret", "path": "link"}),
        )
        .await
        .unwrap();
        assert!(text(&result).contains("secret"), "{result:?}");
        remove(&fixture);
    }
}

#[cfg(unix)]
mod toolhost {
    use super::*;
    use dim_agent_capabilities::{
        defaults,
        host_platform::{
            ExecShellRuntime, FileToolBoundary, HostFacts, HostPlatform, OutputEncoding,
            ShellEdition, ShellSource, ShellStatus, testing,
        },
        workspace_tools::{self, WorkspaceToolsConfig},
    };
    use dim_agent_runtime::testing::{MinimalHost, chain_events};
    use dim_agent_runtime::*;
    use dim_agent_types::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_bounded_write_resolves_tilde_against_the_configured_home() {
        let root = std::env::temp_dir().join(format!("dim-toolhost-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("workspace")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        let root = root.canonicalize().unwrap();
        let workspace = root.join("workspace");
        let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
            executable_path: "/bin/sh".into(),
            edition: ShellEdition::Sh,
            source: ShellSource::Fallback,
            output_encoding: OutputEncoding::Utf8,
        }))
        .unwrap();
        facts.home = workspace.clone();
        let execution =
            dim_agent_capabilities::host_platform::execution_settings::ExecutionSettings::fixed(
                Default::default(),
            );
        facts.execution = Some(Arc::new(execution));
        let platform = testing::platform_with(facts);
        let mut builder = AgentBuilder::new(AgentConfig::default());
        defaults::mock_model_hosts(&mut builder);
        defaults::install(&mut builder);
        workspace_tools::install(
            &mut builder,
            WorkspaceToolsConfig {
                boundary: Some(FileToolBoundary {
                    workspace: workspace.clone(),
                    home: root.join("home"),
                    write_roots: Vec::new(),
                    read_only_roots: Vec::new(),
                }),
                output_root: root.join("out"),
            },
        );
        let agent = MinimalHost::start_with(&builder, |root, _| {
            root.provide_as::<HostPlatform>(Arc::new(platform))?;
            Ok(())
        })
        .await
        .unwrap();
        let session = agent
            .create_session(
                SessionConfig {
                    cwd: workspace.to_string_lossy().into_owned(),
                    tools: Some(vec!["write".into()]),
                    permission_policy: PermissionPolicy {
                        preset: PermissionPreset::FullAccess,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Default::default(),
            )
            .await
            .unwrap();
        session
            .submit(
                "tool:write {\"path\":\"~/made.txt\",\"content\":\"wrong-home\"}".into(),
                InputMode::Queue,
                "main",
            )
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        let results: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::ToolResult(data) => Some(data),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 1, "one tool call settles once");
        let result = &results[0].results[0].result;
        assert_eq!(result.is_error, Some(true), "{result:?}");
        let structured = result.structured_content.as_ref().unwrap();
        assert_eq!(structured["code"], "outside_file_roots", "{result:?}");
        assert_eq!(
            structured["path"],
            root.join("home/made.txt").to_string_lossy().as_ref(),
            "{result:?}"
        );
        assert!(
            !workspace.join("made.txt").exists(),
            "nothing is created in the workspace"
        );
        assert!(
            !root.join("home/made.txt").exists(),
            "the configured home is read-only"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn session_file_search_uses_the_injected_index_without_host_storage() {
        let root = std::env::temp_dir().join(format!("dim-toolhost-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("workspace")).unwrap();
        let root = root.canonicalize().unwrap();
        let workspace = root.join("workspace");
        std::fs::write(workspace.join("needle-note.txt"), "needle").unwrap();
        let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
            executable_path: "/bin/sh".into(),
            edition: ShellEdition::Sh,
            source: ShellSource::Fallback,
            output_encoding: OutputEncoding::Utf8,
        }))
        .unwrap();
        facts.home = workspace.clone();
        let execution =
            dim_agent_capabilities::host_platform::execution_settings::ExecutionSettings::fixed(
                Default::default(),
            );
        facts.execution = Some(Arc::new(execution));
        let platform = testing::platform_with(facts);
        let mut builder = AgentBuilder::new(AgentConfig::default());
        defaults::mock_model_hosts(&mut builder);
        defaults::install(&mut builder);
        workspace_tools::install(
            &mut builder,
            WorkspaceToolsConfig {
                boundary: None,
                output_root: root.join("out"),
            },
        );
        let agent = MinimalHost::start_with(&builder, |root, _| {
            root.provide_as::<HostPlatform>(Arc::new(platform))?;
            Ok(())
        })
        .await
        .unwrap();
        let session = agent
            .create_session(
                SessionConfig {
                    cwd: workspace.to_string_lossy().into_owned(),
                    tools: Some(vec!["read".into()]),
                    permission_policy: PermissionPolicy {
                        preset: PermissionPreset::FullAccess,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Default::default(),
            )
            .await
            .unwrap();
        let methods = session
            .session_service::<dim_agent_capabilities::methods::SessionMethods>()
            .unwrap();
        let reply = dim_agent_capabilities::methods::SessionMethods::call(
            &methods,
            "session.files.search".into(),
            serde_json::json!({"sessionId": session.id(), "query": "needle-note", "limit": 10}),
            None,
            CancellationToken::new(),
            |_| {},
        )
        .unwrap()
        .reply
        .await
        .expect("the search answers");
        let reply = reply.expect("the injected mention index answers the session search");
        let candidates = reply["candidates"].as_array().expect("candidates");
        assert!(
            candidates.iter().any(|candidate| candidate["relativePath"]
                .as_str()
                .is_some_and(|path| path.contains("needle-note"))),
            "the injected index finds the workspace file: {reply}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn write_tilde_follows_the_fs_host_home_not_the_kernel_boundary_home() {
        let root = std::env::temp_dir().join(format!("dim-tilde-route-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let endpoint_home = root.join("endpoint-home");
        let kernel_home = root.join("kernel-home");
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&endpoint_home).unwrap();
        std::fs::create_dir_all(&kernel_home).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
            executable_path: "/bin/sh".into(),
            edition: ShellEdition::Sh,
            source: ShellSource::Fallback,
            output_encoding: OutputEncoding::Utf8,
        }))
        .unwrap();
        facts.home = kernel_home.clone();
        let execution =
            dim_agent_capabilities::host_platform::execution_settings::ExecutionSettings::fixed(
                Default::default(),
            );
        facts.execution = Some(Arc::new(execution));
        let platform = testing::platform_with(facts);
        let mut builder = AgentBuilder::new(AgentConfig::default());
        defaults::mock_model_hosts(&mut builder);
        defaults::install(&mut builder);
        workspace_tools::install(
            &mut builder,
            WorkspaceToolsConfig {
                boundary: None,
                output_root: root.join("out"),
            },
        );
        {
            let storage_home = endpoint_home.clone();
            let storage_workspace = workspace.clone();
            let storage_root = root.clone();
            builder.plugin(move |_| {
                Ok(Box::new(
                    dim_agent_capabilities::file_storage::FileStoragePlugin::new(vec![
                        storage_root.clone(),
                        storage_home.clone(),
                    ])
                    .workspace_boundary(dim_agent_capabilities::host_platform::FileToolBoundary {
                        workspace: storage_workspace.clone(),
                        home: storage_home.clone(),
                        write_roots: vec![storage_home.clone()],
                        read_only_roots: Vec::new(),
                    })
                    .resolution_home(storage_home.clone()),
                ) as Box<dyn rutis::host::DynPlugin>)
            });
        }
        let probe: std::sync::Arc<std::sync::Mutex<Option<rutis::Ctx>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        {
            let slot = probe.clone();
            builder.require_feature(dim_agent_runtime::Feature::new("TildeProbe").session(
                "TildeProbeSession",
                move |_| {
                    struct Hands {
                        slot: std::sync::Arc<std::sync::Mutex<Option<rutis::Ctx>>>,
                    }
                    impl rutis::host::DynPlugin for Hands {
                        fn name(&self) -> &str {
                            "TildeProbeSession"
                        }
                        fn injects(&self) -> Vec<rutis::host::TypeKey> {
                            Vec::new()
                        }
                        fn apply<'a>(
                            &'a self,
                            ctx: &'a rutis::Ctx,
                        ) -> rutis::host::BoxFuture<'a, rutis::Result<rutis::host::Effect>>
                        {
                            Box::pin(async move {
                                *self.slot.lock().unwrap() = Some(ctx.clone());
                                Ok(rutis::host::Effect::Done)
                            })
                        }
                    }
                    Ok(Box::new(Hands { slot: slot.clone() }) as Box<dyn rutis::host::DynPlugin>)
                },
            ));
        }
        let agent = MinimalHost::start_with(&builder, |root_ctx, _| {
            root_ctx.provide_as::<HostPlatform>(Arc::new(platform))?;
            Ok(())
        })
        .await
        .unwrap();
        let session = agent
            .create_session(
                SessionConfig {
                    cwd: workspace.to_string_lossy().into_owned(),
                    tools: Some(vec!["write".into()]),
                    permission_policy: PermissionPolicy {
                        preset: PermissionPreset::FullAccess,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Default::default(),
            )
            .await
            .unwrap();
        let session_ctx = probe.lock().unwrap().take().expect("the session probe ctx");
        let registry = session
            .session_service::<dim_agent_capabilities::tool_registry::ToolRegistry>()
            .expect("toolRegistry");
        let declarations = registry.declarations();
        let adoption = registry
            .adopt(&session_ctx, declarations.tools, declarations.sources)
            .expect("the tools adopt")
            .adoption;
        let call = dim_agent_types::ToolCall {
            id: "write-tilde".into(),
            name: "write".into(),
            input: serde_json::json!({"path": "~/tilde-target.txt", "content": "tilde-bytes"})
                .as_object()
                .unwrap()
                .clone(),
        };
        let resolved = registry
            .resolve_write(
                dim_agent_capabilities::tool_registry::ResolveWrite {
                    adoption: adoption.clone(),
                    call: call.clone(),
                },
                dim_agent_capabilities::host::cancelled_on(&CancellationToken::new()),
            )
            .await
            .expect("resolve_write answers");
        let rewritten = resolved
            .input
            .get("path")
            .and_then(|path| path.as_str())
            .unwrap_or_default()
            .to_owned();
        assert!(
            rewritten.starts_with(&endpoint_home.to_string_lossy().into_owned()),
            "the write admission path is resolved by the fs host home {endpoint_home:?}, got {rewritten}"
        );
        let ran = registry
            .run(
                dim_agent_capabilities::tool_registry::RunCall {
                    adoption,
                    call: resolved,
                    caller: dim_agent_capabilities::host::ToolExecutionContext {
                        turn_id: "t".into(),
                        request_id: "r".into(),
                        branch_id: "main".into(),
                        env_cwd: None,
                    },
                },
                dim_agent_capabilities::host::cancelled_on(&CancellationToken::new()),
            )
            .await
            .expect("the write runs");
        assert!(
            ran.is_error != Some(true),
            "writing ~/tilde-target.txt inside the fs host home must be admitted: {ran:?}"
        );
        assert!(
            endpoint_home.join("tilde-target.txt").exists(),
            "the bytes land under the fs host home: {ran:?}"
        );
        assert_eq!(
            structured(&ran)["fileChange"]["path"],
            json!(endpoint_home.join("tilde-target.txt"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn tilde_facts_follow_the_fs_host_home_for_workspace_judgement() {
        let root = std::env::temp_dir().join(format!("dim-tilde-facts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let workspace = root.join("workspace");
        let kernel_home = root.join("kernel-home");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&kernel_home).unwrap();
        let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
            executable_path: "/bin/sh".into(),
            edition: ShellEdition::Sh,
            source: ShellSource::Fallback,
            output_encoding: OutputEncoding::Utf8,
        }))
        .unwrap();
        facts.home = kernel_home.clone();
        let execution =
            dim_agent_capabilities::host_platform::execution_settings::ExecutionSettings::fixed(
                Default::default(),
            );
        facts.execution = Some(Arc::new(execution));
        let platform = testing::platform_with(facts);
        struct EmptyGrants;
        impl dim_agent_capabilities::permission::session_grants::ReadSessionGrants for EmptyGrants {
            fn grants(
                &self,
                _: CancellationToken,
            ) -> dim_agent_capabilities::host::HostFuture<
                '_,
                Vec<dim_agent_types::grant::SessionGrant>,
            > {
                Box::pin(async { Ok(Vec::new()) })
            }
        }
        #[derive(Default)]
        struct NoFiles;
        impl dim_agent_capabilities::host::SessionFilesService for NoFiles {
            fn put(
                &self,
                _: String,
                _: String,
                _: Vec<u8>,
                _: CancellationToken,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = std::result::Result<
                                dim_agent_capabilities::host::StoredSessionFile,
                                dim_agent_capabilities::host::SessionFileError,
                            >,
                        > + Send
                        + '_,
                >,
            > {
                Box::pin(async {
                    Err(dim_agent_capabilities::host::SessionFileError {
                        code: dim_agent_capabilities::host::SessionFileErrorCode::NodeUnavailable,
                        message: "the test stores no files".into(),
                    })
                })
            }
            fn register(
                &self,
                _: String,
                _: PathBuf,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = std::result::Result<
                                (),
                                dim_agent_capabilities::host::SessionFileError,
                            >,
                        > + Send
                        + '_,
                >,
            > {
                Box::pin(async { Ok(()) })
            }
            fn owned_paths(
                &self,
                _: String,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = std::result::Result<
                                Vec<PathBuf>,
                                dim_agent_capabilities::host::SessionFileError,
                            >,
                        > + Send
                        + '_,
                >,
            > {
                Box::pin(async { Ok(Vec::new()) })
            }
            fn owns(
                &self,
                _: String,
                _: PathBuf,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = std::result::Result<
                                bool,
                                dim_agent_capabilities::host::SessionFileError,
                            >,
                        > + Send
                        + '_,
                >,
            > {
                Box::pin(async { Ok(false) })
            }
        }
        let mut builder = AgentBuilder::new(AgentConfig::default());
        defaults::mock_model_hosts(&mut builder);
        builder
            .session_value(Arc::new(
                dim_agent_capabilities::permission::session_grants::SessionGrants::new(Arc::new(
                    EmptyGrants,
                )),
            ))
            .process_value(Arc::new(dim_agent_capabilities::host::SessionFiles::new(
                Arc::new(NoFiles),
            )));
        defaults::install(&mut builder);
        dim_agent_capabilities::permission::file_access::install(&mut builder);
        workspace_tools::install(
            &mut builder,
            WorkspaceToolsConfig {
                boundary: None,
                output_root: root.join("out"),
            },
        );
        {
            let storage_home = workspace.clone();
            let storage_workspace = workspace.clone();
            let storage_root = root.clone();
            builder.plugin(move |_| {
                Ok(Box::new(
                    dim_agent_capabilities::file_storage::FileStoragePlugin::new(vec![
                        storage_root.clone(),
                    ])
                    .workspace_boundary(dim_agent_capabilities::host_platform::FileToolBoundary {
                        workspace: storage_workspace.clone(),
                        home: storage_home.clone(),
                        write_roots: vec![storage_home.clone()],
                        read_only_roots: Vec::new(),
                    })
                    .resolution_home(storage_home.clone()),
                ) as Box<dyn rutis::host::DynPlugin>)
            });
        }
        let agent = MinimalHost::start_with(&builder, |root_ctx, _| {
            root_ctx.provide_as::<HostPlatform>(Arc::new(platform))?;
            Ok(())
        })
        .await
        .unwrap();
        let session = agent
            .create_session(
                SessionConfig {
                    cwd: workspace.to_string_lossy().into_owned(),
                    tools: Some(vec!["write".into()]),
                    permission_policy: PermissionPolicy {
                        preset: PermissionPreset::WorkspaceWrite,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Default::default(),
            )
            .await
            .unwrap();
        let input = serde_json::json!({ "path": "~/inside-tilde.txt", "content": "fact-bytes" });
        session
            .submit(format!("tool:write {input}"), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        assert!(
            workspace.join("inside-tilde.txt").exists(),
            "~/inside-tilde.txt resolves into the fs host home (the workspace), so the write needs no approval and lands there"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[tokio::test]
async fn read_names_what_ended_the_window() {
    let workspace = Workspace::new();
    let reads = branch();
    let body: String = (0..2500).map(|i| format!("line {i}\n")).collect();
    workspace.put("big.txt", body.as_bytes());
    let requested = workspace
        .call(
            &reads,
            "read",
            json!({ "path": "big.txt", "offset": 1, "limit": 120 }),
        )
        .await;
    assert!(
        ok(&requested).ends_with(
            "120\tline 119\n\nThe requested limit was reached; a larger limit returns more. Showing lines 1-120 of 2500. Continue with read({ path: \"big.txt\", offset: 121 })."
        ),
        "{}",
        ok(&requested)
    );
    let defaulted = workspace.read(&reads, "big.txt").await;
    assert!(
        ok(&defaulted).ends_with(
            "2000\tline 1999\n\nThe 2000-line default window was reached; a larger limit returns more. Showing lines 1-2000 of 2500. Continue with read({ path: \"big.txt\", offset: 2001 })."
        ),
        "{}",
        ok(&defaulted)
    );
    let wide: String = (0..2000)
        .map(|i| format!("line {i} {}\n", "x".repeat(190)))
        .collect();
    workspace.put("wide.txt", wide.as_bytes());
    let budgeted = workspace.read(&reads, "wide.txt").await;
    assert_eq!(structured(&budgeted)["offloaded"], true);
    let full = fs::read_to_string(structured(&budgeted)["outputPath"].as_str().unwrap()).unwrap();
    assert!(
        full.contains(
            "\n\nFile is larger than the safe read budget for one response. Showing lines 1-"
        ),
        "the budget sentence names the span it showed"
    );
    assert!(
        full.contains("of 2000. Continue with read({ path: \"wide.txt\", offset: "),
        "the budget case keeps the continuation hint"
    );
    let ordered = workspace
        .call(&reads, "read", json!({ "path": "wide.txt", "limit": 2000 }))
        .await;
    let full = fs::read_to_string(structured(&ordered)["outputPath"].as_str().unwrap()).unwrap();
    assert!(
        full.contains("\n\nFile is larger than the safe read budget for one response."),
        "the budget sentence wins over the caller's limit"
    );
    assert!(
        !full.contains("requested limit"),
        "the budget ended the window, not the limit"
    );
    let complete = workspace
        .call(
            &reads,
            "read",
            json!({ "path": "big.txt", "offset": 1, "limit": 2500 }),
        )
        .await;
    assert!(
        !ok(&complete).contains("Continue with read"),
        "{}",
        ok(&complete)
    );
    assert!(!ok(&complete).contains("budget"), "{}", ok(&complete));
}

#[tokio::test]
async fn read_names_the_maximum_limit() {
    let workspace = Workspace::new();
    let reads = branch();
    let body: String = (1..=10_001).map(|i| format!("line {i}\n")).collect();
    workspace.put("max.txt", body.as_bytes());
    let result = workspace
        .call(
            &reads,
            "read",
            json!({ "path": "max.txt", "limit": 10_000 }),
        )
        .await;
    assert_eq!(structured(&result)["offloaded"], true);
    let full = fs::read_to_string(structured(&result)["outputPath"].as_str().unwrap()).unwrap();
    let tail: String = full
        .chars()
        .skip(full.chars().count().saturating_sub(240))
        .collect();
    assert!(
        full.ends_with(
            "\n\nThe maximum limit of 10000 lines was reached. Showing lines 1-10000 of 10001. Continue with read({ path: \"max.txt\", offset: 10001 })."
        ),
        "{tail}"
    );
}

#[tokio::test]
async fn read_clamps_a_limit_above_the_maximum() {
    let workspace = Workspace::new();
    let reads = branch();
    let body: String = (1..=10_002).map(|i| format!("line {i}\n")).collect();
    workspace.put("over.txt", body.as_bytes());
    let result = workspace
        .call(
            &reads,
            "read",
            json!({ "path": "over.txt", "limit": 12_345 }),
        )
        .await;
    assert!(
        !ok(&result).contains("read limit must not exceed"),
        "{}",
        ok(&result)
    );
    assert_eq!(structured(&result)["offloaded"], true);
    let full = fs::read_to_string(structured(&result)["outputPath"].as_str().unwrap()).unwrap();
    assert!(
        full.starts_with("Requested limit 12345 is above the 10000-line maximum; using 10000.\n\n"),
        "{}",
        &full[..200.min(full.len())]
    );
    assert!(
        full.ends_with(
            "\n\nThe maximum limit of 10000 lines was reached. Showing lines 1-10000 of 10002. Continue with read({ path: \"over.txt\", offset: 10001 })."
        )
    );
}

#[tokio::test]
async fn exec_describes_background_execution_and_command_titles() {
    let platform = dim_agent_capabilities::host_platform::testing::platform_with(
        dim_agent_capabilities::host_platform::HostFacts::default(),
    );
    let definition = dim_agent_capabilities::workspace_tools::exec::definition_for(
        &platform.info().await.unwrap(),
    );
    assert!(definition.description.contains(
        "exec refuses POSIX shell background markers such as `&`. Set runInBackground: true"
    ));
    let schema = serde_json::to_value(&definition.input_schema).unwrap();
    assert_eq!(
        schema["properties"]["title"]["description"],
        json!(
            "A 2-5 word noun phrase naming what the command does, such as \"CLI check\" or \"Diff review\", with a capitalized first word; for other languages use a short single-line label, capitalizing the first word where it applies. Shown in the background task list; separate from the command."
        )
    );
}

#[cfg(target_os = "windows")]
use dim_agent_capabilities::permission::approval::{Approval, DecideRequest};
use dim_agent_capabilities::{
    defaults,
    file_storage::FileStoragePlugin,
    host::{
        SessionFileError, SessionFileErrorCode, SessionFiles, SessionFilesService,
        StoredSessionFile,
    },
    host_platform::{
        ExecShellRuntime, FileToolBoundary, HostFacts, HostPlatform, OutputEncoding, ShellEdition,
        ShellSource, ShellStatus, testing,
    },
    permission::session_grants::{ReadSessionGrants, SessionGrants},
    workspace_tools::{self, WorkspaceToolsConfig},
};
use dim_agent_runtime::{
    AgentBuilder, AgentConfig, Session, SessionConfig, SessionLines,
    testing::{MinimalHost, chain_events},
};
#[cfg(target_os = "windows")]
use dim_agent_types::{ApprovalDecision, ApprovalRequestData};
use dim_agent_types::{EventKind, InputMode, PermissionPolicy, PermissionPreset};

struct EmptyGrants;
impl ReadSessionGrants for EmptyGrants {
    fn grants(
        &self,
        _: CancellationToken,
    ) -> dim_agent_capabilities::host::HostFuture<'_, Vec<dim_agent_types::grant::SessionGrant>>
    {
        Box::pin(async { Ok(Vec::new()) })
    }
}

#[derive(Default)]
struct NoFiles;
impl SessionFilesService for NoFiles {
    fn put(
        &self,
        _: String,
        _: String,
        _: Vec<u8>,
        _: CancellationToken,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = std::result::Result<StoredSessionFile, SessionFileError>,
                > + Send
                + '_,
        >,
    > {
        Box::pin(async {
            Err(SessionFileError {
                code: SessionFileErrorCode::NodeUnavailable,
                message: "the test stores no files".into(),
            })
        })
    }
    fn register(
        &self,
        _: String,
        _: PathBuf,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = std::result::Result<(), SessionFileError>> + Send + '_,
        >,
    > {
        Box::pin(async { Ok(()) })
    }
    fn owned_paths(
        &self,
        _: String,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = std::result::Result<Vec<PathBuf>, SessionFileError>>
                + Send
                + '_,
        >,
    > {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn owns(
        &self,
        _: String,
        _: PathBuf,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = std::result::Result<bool, SessionFileError>>
                + Send
                + '_,
        >,
    > {
        Box::pin(async { Ok(false) })
    }
}

fn facts(workspace: &Path) -> HostFacts {
    let mut facts = HostFacts::from_process(ShellStatus::Available(ExecShellRuntime {
        executable_path: "/bin/sh".into(),
        edition: ShellEdition::Sh,
        source: ShellSource::Fallback,
        output_encoding: OutputEncoding::Utf8,
    }))
    .unwrap();
    facts.home = workspace.to_owned();
    let execution =
        dim_agent_capabilities::host_platform::execution_settings::ExecutionSettings::fixed(
            Default::default(),
        );
    facts.execution = Some(Arc::new(execution));
    facts
}

fn fixture(name: &str) -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "dim-session-search-{name}-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(root.join("workspace/priv")).unwrap();
    std::fs::write(root.join("workspace/notes.txt"), "needle").unwrap();
    std::fs::write(root.join("workspace/priv/a.txt"), "needle").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            root.join("workspace/priv"),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        std::os::unix::fs::symlink("loop", root.join("workspace/loop")).unwrap();
    }
    let root = root.canonicalize().unwrap();
    let workspace = root.join("workspace");
    (root, workspace)
}

fn cases(workspace: &Path) -> Vec<(&'static str, &'static str)> {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut cases = vec![("bad\0name", "a path with a NUL byte")];
    #[cfg(unix)]
    {
        if std::fs::read(workspace.join("priv/a.txt")).is_err() {
            cases.push(("priv/a.txt", "a directory without permissions"));
        }
        cases.push(("loop", "a symlink loop"));
    }
    #[cfg(not(unix))]
    let _ = workspace;
    cases
}

async fn agent(
    root: &Path,
    workspace: &Path,
    platform: HostPlatform,
    tools_boundary: Option<FileToolBoundary>,
    storage_boundary: Option<FileToolBoundary>,
) -> MinimalHost {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    defaults::mock_model_hosts(&mut builder);
    builder
        .session_value(Arc::new(SessionGrants::new(Arc::new(EmptyGrants))))
        .process_value(Arc::new(SessionFiles::new(Arc::new(NoFiles))));
    defaults::install(&mut builder);
    dim_agent_capabilities::permission::file_access::install(&mut builder);
    workspace_tools::install(
        &mut builder,
        WorkspaceToolsConfig {
            boundary: tools_boundary.clone(),
            output_root: root.join("out"),
        },
    );
    {
        let home = workspace.to_owned();
        let storage_root = root.to_owned();
        let storage_boundary = storage_boundary.clone();
        builder.plugin(move |_| {
            let mut plugin =
                FileStoragePlugin::new(vec![storage_root.clone()]).resolution_home(home.clone());
            if let Some(boundary) = storage_boundary.clone() {
                plugin = plugin.workspace_boundary(boundary);
            }
            Ok(Box::new(plugin) as Box<dyn rutis::host::DynPlugin>)
        });
    }
    MinimalHost::start_with(&builder, move |ctx, _| {
        ctx.provide_as::<HostPlatform>(Arc::new(platform))?;
        Ok(())
    })
    .await
    .unwrap()
}

async fn results(session: &Session) -> Vec<ToolResult> {
    chain_events(session, "main", ..)
        .await
        .unwrap()
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ToolResult(data) => Some(data.results[0].result.clone()),
            _ => None,
        })
        .collect()
}

fn open_session<'a>(
    agent: &'a MinimalHost,
    workspace: &'a Path,
    preset: PermissionPreset,
) -> impl std::future::Future<Output = dim_agent_runtime::Result<Session>> + 'a {
    agent.create_session(
        SessionConfig {
            cwd: workspace.to_string_lossy().into_owned(),
            tools: Some(vec!["grep".into(), "glob".into()]),
            permission_policy: PermissionPolicy {
                preset,
                ..Default::default()
            },
            ..Default::default()
        },
        Default::default(),
    )
}

fn input(tool: &str, path: &str) -> serde_json::Value {
    if tool == "grep" {
        json!({ "pattern": "needle", "path": path })
    } else {
        json!({ "pattern": "*.txt", "path": path })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_search_failures_keep_the_tool_diagnostics_across_presets() {
    let (root, workspace) = fixture("unbounded");
    let agent = agent(
        &root,
        &workspace,
        testing::platform_with(facts(&workspace)),
        None,
        None,
    )
    .await;
    let cases = cases(&workspace);
    let mut observed: Vec<(String, String)> = Vec::new();
    for preset in [
        PermissionPreset::WorkspaceWrite,
        PermissionPreset::FullAccess,
    ] {
        let session = open_session(&agent, &workspace, preset).await.unwrap();
        for (path, description) in &cases {
            for tool in ["grep", "glob"] {
                let input = input(tool, path);
                let before = results(&session).await.len();
                session
                    .submit(format!("tool:{tool} {input}"), InputMode::Queue, "main")
                    .await
                    .unwrap();
                session.idle("main").await.unwrap();
                let after = results(&session).await;
                assert_eq!(
                    after.len(),
                    before + 1,
                    "{tool} {path} settles exactly one result"
                );
                let result = after.into_iter().last().unwrap();
                let label = format!("{tool} {path} ({description})");
                if preset == PermissionPreset::WorkspaceWrite {
                    assert!(
                        result.structured_content.is_none(),
                        "{label}: the permission denial carries no structured code: {result:?}"
                    );
                } else {
                    assert_eq!(result.is_error, Some(true), "{label}: {result:?}");
                    assert!(
                        result.structured_content.is_some(),
                        "{label}: the tool failure carries its code: {result:?}"
                    );
                    assert!(
                        !text(&result).contains("Failed to resolve"),
                        "{label}: {}",
                        text(&result)
                    );
                }
                observed.push((label, text(&result).to_owned()));
            }
        }
        session.close().await.unwrap();
    }
    let per_preset = cases.len() * 2;
    assert_eq!(
        observed.len(),
        per_preset * 2,
        "both presets report every case"
    );
    for index in 0..per_preset {
        let (label, default) = &observed[index];
        let (_, full) = &observed[per_preset + index];
        assert_eq!(
            default, full,
            "{label} must report the same text under both presets"
        );
        assert!(default.contains("Searched from:"), "{label}: {default}");
        assert!(!default.contains("Failed to resolve"), "{label}: {default}");
        assert!(!default.contains(r"\?\"), "{label}: {default}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            workspace.join("priv"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bounded_sessions_classify_in_root_failures_and_refuse_outside_uniformly() {
    use std::os::unix::fs::PermissionsExt;
    let (root, workspace) = fixture("bounded");
    std::fs::create_dir_all(root.join("outside/priv")).unwrap();
    std::fs::write(root.join("outside/secret.txt"), "needle").unwrap();
    std::fs::write(root.join("outside/priv/a.txt"), "needle").unwrap();
    std::os::unix::fs::symlink("../outside", workspace.join("link_out")).unwrap();
    std::fs::set_permissions(
        root.join("outside/priv"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let boundary = FileToolBoundary {
        workspace: workspace.clone(),
        home: workspace.clone(),
        write_roots: vec![workspace.clone()],
        read_only_roots: Vec::new(),
    };
    let vanish = root.join("vanish");
    let mut with_vanish = boundary.clone();
    with_vanish.read_only_roots.push(vanish.clone());
    let strict = testing::with_strict_boundary(testing::platform_with(facts(&workspace)));
    for (name, platform, tools, storage) in [
        (
            "the App Server assembly",
            strict,
            Some(boundary.clone()),
            Some(boundary.clone()),
        ),
        (
            "a storage-only boundary",
            testing::platform_with(facts(&workspace)),
            None,
            Some(boundary.clone()),
        ),
        (
            "a tools-only boundary",
            testing::platform_with(facts(&workspace)),
            Some(boundary.clone()),
            None,
        ),
        (
            "a storage-only boundary whose pinned root is gone",
            testing::platform_with(facts(&workspace)),
            None,
            Some(with_vanish),
        ),
    ] {
        bounded_session_diagnostics(&root, &workspace, platform, tools, storage, name).await;
    }
    for dir in [workspace.join("priv"), root.join("outside/priv")] {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
async fn bounded_session_diagnostics(
    root: &Path,
    workspace: &Path,
    platform: HostPlatform,
    tools: Option<FileToolBoundary>,
    storage: Option<FileToolBoundary>,
    name: &str,
) {
    std::fs::create_dir_all(root.join("vanish")).unwrap();
    let agent = agent(root, workspace, platform, tools.clone(), storage).await;
    let _ = std::fs::remove_dir_all(root.join("vanish"));
    let cases = cases(workspace);
    let session = open_session(&agent, workspace, PermissionPreset::WorkspaceWrite)
        .await
        .unwrap();
    for (path, description) in &cases {
        for tool in ["grep", "glob"] {
            let input = input(tool, path);
            let before = results(&session).await.len();
            session
                .submit(format!("tool:{tool} {input}"), InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();
            let after = results(&session).await;
            assert_eq!(
                after.len(),
                before + 1,
                "{name}: {tool} {path} settles exactly one result"
            );
            let result = after.into_iter().last().unwrap();
            let label = format!("{name}: {tool} {path} ({description})");
            assert!(
                text(&result).contains("Searched from:"),
                "{label}: {result:?}"
            );
            assert!(
                !text(&result).contains("Failed to resolve"),
                "{label}: {result:?}"
            );
            assert!(result.structured_content.is_none(), "{label}: {result:?}");
        }
    }
    for outside_path in [
        "../outside/secret.txt",
        "../outside/ghost.txt",
        "../outside/priv/a.txt",
        "link_out/secret.txt",
        "link_out/priv/a.txt",
    ] {
        let input = input("grep", outside_path);
        let before = results(&session).await.len();
        session
            .submit(format!("tool:grep {input}"), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let after = results(&session).await;
        assert_eq!(after.len(), before + 1);
        let result = after.into_iter().last().unwrap();
        assert!(
            text(&result).starts_with("Path is outside the configured file roots: "),
            "{name}: grep {outside_path}: {result:?}"
        );
    }
    session.close().await.unwrap();
    if tools.is_some() {
        let full = open_session(&agent, workspace, PermissionPreset::FullAccess)
            .await
            .unwrap();
        for (path, description) in &cases {
            let input = input("grep", path);
            let before = results(&full).await.len();
            full.submit(format!("tool:grep {input}"), InputMode::Queue, "main")
                .await
                .unwrap();
            full.idle("main").await.unwrap();
            let after = results(&full).await;
            assert_eq!(
                after.len(),
                before + 1,
                "{name}: grep {path} settles exactly one result"
            );
            let result = after.into_iter().last().unwrap();
            assert_eq!(
                result.is_error,
                Some(true),
                "{name}: grep {path} ({description}) still fails inside the roots: {result:?}"
            );
            assert!(
                text(&result).contains("Searched from:"),
                "{name}: grep {path} ({description}) classifies in-root failure: {}",
                text(&result)
            );
        }
        full.close().await.unwrap();
    }
}

#[cfg(target_os = "windows")]
async fn next_approval(session: &Session, after: usize) -> ApprovalRequestData {
    let mut published = session
        .publication("main")
        .expect("main is a published line")
        .watch();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let events = chain_events(session, "main", ..).await.unwrap();
            let mut approvals = events.iter().filter_map(|event| match &event.kind {
                EventKind::ApprovalRequest(data) => Some(data.clone()),
                _ => None,
            });
            if let Some(request) = approvals.nth(after) {
                return request;
            }
            if published.changed().await.is_err() {
                panic!("the branch closed before approval {after}");
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("approval {after} was never requested"))
}

#[cfg(target_os = "windows")]
async fn approvals(session: &Session) -> usize {
    chain_events(session, "main", ..)
        .await
        .unwrap()
        .iter()
        .filter(|event| matches!(event.kind, EventKind::ApprovalRequest(_)))
        .count()
}

#[cfg(target_os = "windows")]
async fn submit_and_approve(
    session: &Session,
    approval: &Approval,
    requested: &mut usize,
    tool: &str,
    input: serde_json::Value,
) -> (ApprovalRequestData, ToolResult) {
    let before = results(session).await.len();
    session
        .submit(format!("tool:{tool} {input}"), InputMode::Queue, "main")
        .await
        .unwrap();
    let request = next_approval(session, *requested).await;
    *requested += 1;
    approval
        .decide(DecideRequest::new(
            request.approval_id.clone(),
            ApprovalDecision::Allow,
        ))
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let after = results(session).await;
    assert_eq!(
        after.len(),
        before + 1,
        "{tool} {input} settles exactly one result"
    );
    (request, after.into_iter().last().unwrap())
}

#[cfg(target_os = "windows")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bounded_windows_session_resolves_the_same_target_for_approval_and_execution() {
    let base = std::env::temp_dir().join(format!("dim-windows-bounded-{}", uuid::Uuid::new_v4()));
    for dir in ["workspace", "readonly", "home", "outside"] {
        std::fs::create_dir_all(base.join(dir)).unwrap();
    }
    std::fs::write(base.join("workspace/notes.txt"), "needle").unwrap();
    std::fs::write(base.join("readonly/facts.txt"), "facts").unwrap();
    std::fs::write(base.join("outside/stray.txt"), "stray").unwrap();
    let base = base.canonicalize().unwrap();
    let workspace = base.join("workspace");
    let readonly = base.join("readonly");
    let outside = base.join("outside");
    let canonical = workspace.to_string_lossy().into_owned();
    let stripped = canonical
        .strip_prefix(r"\\?\")
        .expect("the workspace is a verbatim drive path");
    let drive = &stripped[..1];
    let letter = drive.to_ascii_lowercase();
    let tail = stripped[2..].trim_start_matches('\\');
    let stripped_forward = stripped.replace('\\', "/");
    let boundary = FileToolBoundary {
        workspace: workspace.clone(),
        home: base.join("home"),
        write_roots: Vec::new(),
        read_only_roots: vec![readonly.clone()],
    };
    let platform = testing::with_strict_boundary(testing::platform_with(facts(&workspace)));
    let agent = agent(
        &base,
        &workspace,
        platform,
        Some(boundary.clone()),
        Some(boundary),
    )
    .await;
    let session = agent
        .create_session(
            SessionConfig {
                cwd: workspace.to_string_lossy().into_owned(),
                tools: Some(vec!["glob".into(), "read".into()]),
                permission_policy: PermissionPolicy {
                    preset: PermissionPreset::WorkspaceWrite,
                    ..Default::default()
                },
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let approval = session
        .line("main")
        .and_then(|owner| owner.service::<Approval>())
        .unwrap();
    let mut requested = 0;

    let readonly_display = readonly.to_string_lossy().into_owned();
    let (request, result) = submit_and_approve(
        &session,
        &approval,
        &mut requested,
        "glob",
        json!({ "pattern": "*.txt", "path": readonly_display }),
    )
    .await;
    assert!(
        request.reason.contains(&readonly_display),
        "the read-only root approval names its target: {request:?}"
    );
    assert_ne!(result.is_error, Some(true), "{result:?}");
    let listing = text(&result);
    assert!(listing.contains("facts.txt"), "{listing}");
    assert!(!listing.contains("notes.txt"), "{listing}");

    let readonly_file = readonly.join("facts.txt").to_string_lossy().into_owned();
    let (request, read_result) = submit_and_approve(
        &session,
        &approval,
        &mut requested,
        "read",
        json!({ "path": readonly_file }),
    )
    .await;
    assert!(
        request.reason.contains(&readonly_file),
        "the read-only file approval names its target: {request:?}"
    );
    assert_ne!(read_result.is_error, Some(true), "{read_result:?}");
    assert!(
        text(&read_result).contains("facts"),
        "{}",
        text(&read_result)
    );

    for outside_target in [
        outside.to_string_lossy().into_owned(),
        outside.join("ghost.txt").to_string_lossy().into_owned(),
    ] {
        let approvals_before = approvals(&session).await;
        let before = results(&session).await.len();
        session
            .submit(
                format!(
                    "tool:glob {}",
                    json!({ "pattern": "*.txt", "path": outside_target })
                ),
                InputMode::Queue,
                "main",
            )
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        assert_eq!(
            approvals(&session).await,
            approvals_before,
            "a target outside every root is refused without asking"
        );
        let settled = results(&session).await;
        assert_eq!(
            settled.len(),
            before + 1,
            "the refusal settles exactly once"
        );
        let result = settled.into_iter().last().unwrap();
        assert_eq!(
            text(&result),
            format!("Path is outside the configured file roots: {outside_target}")
        );
        assert!(
            result.structured_content.is_none(),
            "the refusal carries no structured tool result: {result:?}"
        );
    }

    for spelling in [
        format!("/cygdrive/{letter}\\{tail}\\notes.txt"),
        format!(r"\\?\{stripped_forward}/notes.txt"),
        format!("/{stripped_forward}/notes.txt"),
    ] {
        for tool in ["read", "glob"] {
            let input = if tool == "read" {
                json!({ "path": spelling })
            } else {
                json!({ "pattern": "*.txt", "path": spelling })
            };
            let approvals_before = approvals(&session).await;
            let before = results(&session).await.len();
            session
                .submit(format!("tool:{tool} {input}"), InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();
            assert_eq!(
                approvals(&session).await,
                approvals_before,
                "{tool} {spelling} resolves inside workspace without asking"
            );
            let settled = results(&session).await;
            assert_eq!(settled.len(), before + 1);
            let result = settled.into_iter().last().unwrap();
            assert_ne!(result.is_error, Some(true), "{tool} {spelling}: {result:?}");
            if tool == "read" {
                assert!(
                    text(&result).contains("needle"),
                    "{spelling}: {}",
                    text(&result)
                );
            } else {
                assert!(
                    text(&result).contains("notes.txt"),
                    "{spelling}: {}",
                    text(&result)
                );
            }
        }
    }

    let child_under_file = format!(r"{stripped}\notes.txt\child");
    for (tool, input) in [
        ("read", json!({ "path": child_under_file })),
        (
            "glob",
            json!({ "pattern": "*.txt", "path": child_under_file }),
        ),
    ] {
        let approvals_before = approvals(&session).await;
        let before = results(&session).await.len();
        session
            .submit(format!("tool:{tool} {input}"), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        assert_eq!(
            approvals(&session).await,
            approvals_before,
            "{tool} {child_under_file} fails without asking"
        );
        let settled = results(&session).await;
        assert_eq!(settled.len(), before + 1);
        let result = settled.into_iter().last().unwrap();
        assert!(
            !text(&result).contains("outside the configured file roots"),
            "{tool} {child_under_file}: {}",
            text(&result)
        );
        if tool == "glob" {
            assert!(
                text(&result).contains("Search path is unreadable:")
                    && text(&result).contains("Searched from:")
                    && !text(&result).contains(r"\\?\"),
                "{tool} {child_under_file}: {}",
                text(&result)
            );
        } else {
            assert!(
                text(&result).contains("Failed to resolve"),
                "{tool} {child_under_file}: {}",
                text(&result)
            );
        }
    }
    session.close().await.unwrap();
    let _ = std::fs::remove_dir_all(&base);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bounded_file_tools_reject_children_of_in_root_files_without_outside_refusal() {
    use dim_agent_capabilities::host_platform::FileToolBoundary;

    let root = std::env::temp_dir().join(format!("dim-bounded-not-dir-{}", uuid::Uuid::new_v4()));
    for dir in ["workspace", "home", "read-only", "outside"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(root.join("workspace/notes.txt"), "needle\n").unwrap();
    fs::write(root.join("read-only/facts.txt"), "needle\n").unwrap();
    fs::write(root.join("outside/secret.txt"), "needle\n").unwrap();
    let root = root.canonicalize().unwrap();
    let workspace = root.join("workspace");
    let home = root.join("home");
    let read_only = root.join("read-only");
    let boundary = FileToolBoundary {
        workspace: workspace.clone(),
        home: home.clone(),
        write_roots: Vec::new(),
        read_only_roots: vec![read_only],
    };
    let tools =
        FileTools::with_boundary(workspace.clone(), workspace.join("out"), boundary.clone());
    let reads = branch();
    let exec = |name: &str, input: Value| {
        let tools = &tools;
        let reads = &reads;
        let name = name.to_owned();
        async move {
            tools
                .execute(
                    &ToolCall {
                        id: "bounded-not-dir".into(),
                        name,
                        input: input.as_object().unwrap().clone(),
                    },
                    reads,
                    CancellationToken::new(),
                )
                .await
                .unwrap()
        }
    };

    for path in ["notes.txt/child", "notes.txt/child/grandchild"] {
        for (tool, input) in [
            ("grep", json!({ "pattern": "needle", "path": path })),
            ("glob", json!({ "pattern": "*.txt", "path": path })),
        ] {
            let result = exec(tool, input).await;
            assert_eq!(code(&result), "read_error", "{tool} {path}: {result:?}");
            assert!(
                text(&result).contains("Search path is unreadable:")
                    && text(&result).contains("Searched from:")
                    && !text(&result).contains("outside the configured file roots"),
                "{tool} {path}: {}",
                text(&result)
            );
        }
        for (tool, input) in [
            ("read", json!({ "path": path })),
            (
                "edit",
                json!({ "path": path, "oldText": "needle", "newText": "changed" }),
            ),
            ("write", json!({ "path": path, "content": "changed\n" })),
        ] {
            let result = exec(tool, input).await;
            assert_eq!(code(&result), "invalid_input", "{tool} {path}: {result:?}");
            assert!(
                text(&result).contains("Failed to resolve")
                    && !text(&result).contains("outside the configured file roots"),
                "{tool} {path}: {}",
                text(&result)
            );
        }
    }

    for (tool, input, expected_code) in [
        (
            "grep",
            json!({ "pattern": "needle", "path": "../read-only/facts.txt/child" }),
            "read_error",
        ),
        (
            "glob",
            json!({ "pattern": "*.txt", "path": "../read-only/facts.txt/child" }),
            "read_error",
        ),
        (
            "read",
            json!({ "path": "../read-only/facts.txt/child" }),
            "invalid_input",
        ),
        (
            "edit",
            json!({ "path": "../read-only/facts.txt/child", "oldText": "needle", "newText": "x" }),
            "outside_file_roots",
        ),
        (
            "write",
            json!({ "path": "../read-only/facts.txt/child", "content": "x\n" }),
            "outside_file_roots",
        ),
    ] {
        let result = exec(tool, input).await;
        assert_eq!(code(&result), expected_code, "{tool}: {result:?}");
    }

    for (tool, input) in [
        (
            "grep",
            json!({ "pattern": "needle", "path": "../outside/secret.txt/child" }),
        ),
        (
            "glob",
            json!({ "pattern": "*.txt", "path": "../outside/secret.txt/child" }),
        ),
        ("read", json!({ "path": "../outside/secret.txt/child" })),
        (
            "edit",
            json!({ "path": "../outside/secret.txt/child", "oldText": "needle", "newText": "x" }),
        ),
        (
            "write",
            json!({ "path": "../outside/secret.txt/child", "content": "x\n" }),
        ),
    ] {
        let result = exec(tool, input).await;
        assert_eq!(code(&result), "outside_file_roots", "{tool}: {result:?}");
    }

    let agent = agent(
        &root,
        &workspace,
        testing::with_strict_boundary(testing::platform_with(facts(&workspace))),
        Some(boundary.clone()),
        Some(boundary),
    )
    .await;
    for preset in [
        PermissionPreset::WorkspaceWrite,
        PermissionPreset::FullAccess,
    ] {
        let session = agent
            .create_session(
                SessionConfig {
                    cwd: workspace.to_string_lossy().into_owned(),
                    tools: Some(vec![
                        "grep".into(),
                        "glob".into(),
                        "read".into(),
                        "edit".into(),
                        "write".into(),
                    ]),
                    permission_policy: PermissionPolicy {
                        preset,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Default::default(),
            )
            .await
            .unwrap();
        for (tool, input) in [
            (
                "grep",
                json!({ "pattern": "needle", "path": "notes.txt/child" }),
            ),
            (
                "glob",
                json!({ "pattern": "*.txt", "path": "notes.txt/child" }),
            ),
            ("read", json!({ "path": "notes.txt/child" })),
            (
                "edit",
                json!({ "path": "notes.txt/child", "oldText": "needle", "newText": "changed" }),
            ),
            (
                "write",
                json!({ "path": "notes.txt/child", "content": "changed\n" }),
            ),
        ] {
            let before = results(&session).await.len();
            session
                .submit(format!("tool:{tool} {input}"), InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();
            let after = results(&session).await;
            assert_eq!(after.len(), before + 1, "{preset:?} {tool}");
            let result = after.into_iter().last().unwrap();
            assert!(
                !text(&result).contains("outside the configured file roots"),
                "{preset:?} {tool}: {}",
                text(&result)
            );
            if matches!(tool, "grep" | "glob") {
                assert!(
                    text(&result).contains("Search path is unreadable:")
                        && text(&result).contains("Searched from:"),
                    "{preset:?} {tool}: {}",
                    text(&result)
                );
                if preset == PermissionPreset::FullAccess {
                    assert_eq!(code(&result), "read_error", "{preset:?} {tool}: {result:?}");
                }
            } else {
                assert!(
                    text(&result).contains("Failed to resolve"),
                    "{preset:?} {tool}: {}",
                    text(&result)
                );
                if preset == PermissionPreset::FullAccess && tool == "read" {
                    assert_eq!(
                        code(&result),
                        "invalid_input",
                        "{preset:?} {tool}: {result:?}"
                    );
                }
            }
        }
        session.close().await.unwrap();
    }

    fs::remove_dir_all(&root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bounded_file_tools_allow_case_variant_in_root_paths_and_refuse_outside_ones() {
    use dim_agent_capabilities::host_platform::FileToolBoundary;

    fn flip_ascii_case(path: &Path) -> PathBuf {
        let text = path.to_string_lossy();
        let stripped = text.strip_prefix(r"\\?\").unwrap_or(&text);
        let flipped: String = stripped
            .chars()
            .map(|ch| {
                if ch.is_ascii_lowercase() {
                    ch.to_ascii_uppercase()
                } else if ch.is_ascii_uppercase() {
                    ch.to_ascii_lowercase()
                } else {
                    ch
                }
            })
            .collect();
        PathBuf::from(flipped)
    }

    let root = std::env::temp_dir().join(format!("dim-bounded-case-{}", uuid::Uuid::new_v4()));
    for dir in ["WorkSpace/SrcDir", "HomeDir", "OutSide"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    fs::write(root.join("WorkSpace/SrcDir/NoteFile.txt"), "needle\n").unwrap();
    fs::write(root.join("OutSide/SecretFile.txt"), "secret\n").unwrap();
    let root = root.canonicalize().unwrap();
    let workspace = root.join("WorkSpace");
    let home = root.join("HomeDir");
    let outside = root.join("OutSide");
    let flipped_workspace = flip_ascii_case(&workspace);
    if fs::symlink_metadata(&flipped_workspace).is_err() {
        fs::remove_dir_all(&root).unwrap();
        return;
    }
    assert_ne!(
        flipped_workspace, workspace,
        "test fixture path must contain ASCII letters so case flipping changes spelling"
    );

    #[cfg(unix)]
    std::os::unix::fs::symlink(
        outside.join("SecretFile.txt"),
        workspace.join("EscapeLink.txt"),
    )
    .unwrap();

    let boundary = FileToolBoundary {
        workspace: workspace.clone(),
        home: home.clone(),
        write_roots: Vec::new(),
        read_only_roots: Vec::new(),
    };
    let tools = FileTools::with_boundary(workspace.clone(), workspace.join("out"), boundary);
    let reads = branch();
    let exec = |name: &str, input: Value| {
        let tools = &tools;
        let reads = &reads;
        let name = name.to_owned();
        async move {
            tools
                .execute(
                    &ToolCall {
                        id: "bounded-case".into(),
                        name,
                        input: input.as_object().unwrap().clone(),
                    },
                    reads,
                    CancellationToken::new(),
                )
                .await
                .unwrap()
        }
    };

    let flipped_dir = flip_ascii_case(&workspace.join("SrcDir"));
    let flipped_file = flip_ascii_case(&workspace.join("SrcDir/NoteFile.txt"));
    let flipped_new_file = flipped_dir.join("NewSub/CreatedFile.txt");
    let flipped_outside_file = flip_ascii_case(&outside.join("SecretFile.txt"));
    let flipped_outside_dir = flip_ascii_case(&outside);

    let read_res = exec("read", json!({ "path": flipped_file })).await;
    assert_ne!(read_res.is_error, Some(true), "read: {read_res:?}");
    assert!(text(&read_res).contains("needle"), "read: {read_res:?}");

    let grep_res = exec("grep", json!({ "pattern": "needle", "path": flipped_dir })).await;
    assert_ne!(grep_res.is_error, Some(true), "grep: {grep_res:?}");
    assert!(
        text(&grep_res).contains("NoteFile.txt"),
        "grep: {grep_res:?}"
    );

    let glob_res = exec("glob", json!({ "pattern": "*.txt", "path": flipped_dir })).await;
    assert_ne!(glob_res.is_error, Some(true), "glob: {glob_res:?}");
    assert!(
        text(&glob_res).contains("NoteFile.txt"),
        "glob: {glob_res:?}"
    );

    let write_res = exec(
        "write",
        json!({ "path": flipped_new_file, "content": "created\n" }),
    )
    .await;
    assert_ne!(write_res.is_error, Some(true), "write: {write_res:?}");
    assert_eq!(
        fs::read_to_string(workspace.join("SrcDir/NewSub/CreatedFile.txt")).unwrap(),
        "created\n"
    );

    let edit_res = exec(
        "edit",
        json!({
            "path": flipped_file,
            "oldText": "needle",
            "newText": "updated"
        }),
    )
    .await;
    assert_ne!(edit_res.is_error, Some(true), "edit: {edit_res:?}");
    assert_eq!(
        fs::read_to_string(workspace.join("SrcDir/NoteFile.txt")).unwrap(),
        "updated\n"
    );

    for (tool, input) in [
        ("read", json!({ "path": flipped_outside_file })),
        (
            "grep",
            json!({ "pattern": "secret", "path": flipped_outside_dir }),
        ),
        (
            "glob",
            json!({ "pattern": "*.txt", "path": flipped_outside_dir }),
        ),
        (
            "write",
            json!({ "path": flipped_outside_dir.join("new.txt"), "content": "nope\n" }),
        ),
        (
            "edit",
            json!({
                "path": flipped_outside_file,
                "oldText": "secret",
                "newText": "nope"
            }),
        ),
    ] {
        let result = exec(tool, input).await;
        assert_eq!(
            code(&result),
            "outside_file_roots",
            "outside {tool}: {result:?}"
        );
    }

    #[cfg(unix)]
    {
        let flipped_escape = flip_ascii_case(&workspace.join("EscapeLink.txt"));
        let escape_res = exec("read", json!({ "path": flipped_escape })).await;
        assert_eq!(
            code(&escape_res),
            "outside_file_roots",
            "escape symlink: {escape_res:?}"
        );
    }

    fs::remove_dir_all(&root).unwrap();
}
