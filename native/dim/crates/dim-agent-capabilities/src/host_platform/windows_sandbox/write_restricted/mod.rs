pub(crate) mod acl;
pub(crate) mod cap;
pub(crate) mod desktop;
pub(crate) mod process;
pub(crate) mod token;

use super::{WindowsBackend, WindowsSandboxPlan, normalize_path_key, strip_verbatim_prefix};
use crate::host_platform::{
    ProcessSpec, ProcessTree, SpawnStdin, WRITE_ONLY_NETWORK_OFF_UNSUPPORTED,
    WRITE_ONLY_STRICT_UNSUPPORTED, native,
};
#[cfg(feature = "pty")]
use crate::host_platform::{PtyProcessTree, PtySize};
use std::{
    io,
    os::windows::{fs::MetadataExt, io::OwnedHandle},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

const WRITE_RESTRICTED_PROBE_FAILED: &str =
    "The legacy Windows write-only sandbox could not initialize a restricted token on this host";

pub(crate) fn probe_host() -> WindowsBackend {
    match token::probe_restricted_token() {
        Ok(()) => WindowsBackend::WriteRestricted,
        Err(_) => WindowsBackend::Unavailable(WRITE_RESTRICTED_PROBE_FAILED),
    }
}

struct PreparedWriteRestricted {
    token: OwnedHandle,
    desktop: desktop::LaunchDesktop,
    job: native::Job,
}

fn prepare_launch(plan: &WindowsSandboxPlan) -> io::Result<PreparedWriteRestricted> {
    if !plan.network {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            WRITE_ONLY_NETWORK_OFF_UNSUPPORTED,
        ));
    }
    if plan.strict {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            WRITE_ONLY_STRICT_UNSUPPORTED,
        ));
    }

    let temp_key = normalize_path_key(&plan.temp_dir);
    let mut persistent_targets: Vec<(PathBuf, bool)> = Vec::new();
    let mut push_target = |path: &Path, is_dir: bool| {
        let key = normalize_path_key(path);
        if key == temp_key {
            return;
        }
        if !persistent_targets
            .iter()
            .any(|(existing, _)| normalize_path_key(existing) == key)
        {
            persistent_targets.push((path.to_path_buf(), is_dir));
        }
    };
    for (_, src) in plan.writable_dirs.iter().chain(&plan.inner_writable_dirs) {
        push_target(src, true);
    }
    for (_, src) in plan.writable_files.iter().chain(&plan.inner_writable_files) {
        push_target(src, false);
    }

    let persistent_paths: Vec<PathBuf> = persistent_targets
        .iter()
        .map(|(path, _)| path.clone())
        .collect();
    let persisted_sids = cap::capability_sids_for_roots(&plan.product_home, &persistent_paths)?;
    let mut capability_sids = Vec::with_capacity(persisted_sids.len() + 1);

    for ((target, is_dir), (_, sid_str)) in persistent_targets.iter().zip(&persisted_sids) {
        let sid = token::LocalSid::from_string(sid_str)?;
        acl::ensure_allow_write_ace(target, sid.as_ptr(), *is_dir)?;
        capability_sids.push(sid);
    }

    let temp_sid_str = plan
        .temp_capability_sid
        .clone()
        .unwrap_or_else(cap::random_capability_sid);
    let temp_sid = token::LocalSid::from_string(&temp_sid_str)?;
    acl::ensure_allow_write_ace(&plan.temp_dir, temp_sid.as_ptr(), true)?;
    capability_sids.push(temp_sid);

    let (restricted_token, logon_sid) = token::create_write_restricted_token(&capability_sids)?;
    if let Some(sid) = capability_sids.first() {
        acl::allow_null_device_best_effort(sid.as_ptr());
    }
    let launch_desktop = desktop::LaunchDesktop::create(logon_sid.as_deref())?;
    let job = native::Job::new()?;
    job.restrict_ui()?;

    Ok(PreparedWriteRestricted {
        token: restricted_token,
        desktop: launch_desktop,
        job,
    })
}

pub(crate) fn spawn_tree(
    spec: ProcessSpec,
    plan: WindowsSandboxPlan,
    stdin: SpawnStdin,
) -> io::Result<ProcessTree> {
    let prepared = prepare_launch(&plan)?;
    let (sandboxed, job) =
        process::spawn_pipe(spec, &prepared.token, prepared.job, prepared.desktop, stdin)?;
    Ok(ProcessTree::from_windows_sandboxed(sandboxed, job))
}

#[cfg(feature = "pty")]
pub(crate) fn spawn_pty(
    spec: ProcessSpec,
    plan: WindowsSandboxPlan,
    size: PtySize,
) -> io::Result<PtyProcessTree> {
    let prepared = prepare_launch(&plan)?;
    let (conpty, reader, writer, job) =
        process::spawn_conpty(spec, &prepared.token, prepared.job, prepared.desktop, size)?;
    Ok(PtyProcessTree::from_windows_sandboxed(
        conpty, reader, writer, job,
    ))
}

fn prune_missing_root_sid(product_home: &Path, root: &Path) -> io::Result<bool> {
    let key_path = crate::host_platform::canonical_prefix(root.to_path_buf())
        .unwrap_or_else(|_| root.to_path_buf());
    let _ = cap::remove_sid_for_root(product_home, &strip_verbatim_prefix(&key_path))?;
    Ok(false)
}

pub(crate) fn revoke_write_root_ace(product_home: &Path, root: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(root) {
        Ok(meta) => {
            if meta.file_type().is_symlink()
                || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "refusing to modify ACL on reparse point",
                ));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return prune_missing_root_sid(product_home, root);
        }
        Err(error) => return Err(error),
    }
    let canonical = match std::fs::canonicalize(root) {
        Ok(path) => strip_verbatim_prefix(&path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return prune_missing_root_sid(product_home, root);
        }
        Err(error) => return Err(error),
    };
    let Some(sid_str) = cap::lookup_sid_for_root(product_home, &canonical)? else {
        return Ok(false);
    };
    let sid = token::LocalSid::from_string(&sid_str)?;
    let revoked = match acl::revoke_allow_ace(&canonical, sid.as_ptr()) {
        Ok(revoked) => revoked,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error),
    };
    let _ = cap::remove_sid_for_root(product_home, &canonical)?;
    Ok(revoked)
}
