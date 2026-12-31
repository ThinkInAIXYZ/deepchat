use super::super::normalize_path_key;
use std::{
    ffi::c_void,
    io,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        Authorization::{
            EXPLICIT_ACCESS_W, GetSecurityInfo, NO_MULTIPLE_TRUSTEE, REVOKE_ACCESS, SE_FILE_OBJECT,
            SE_KERNEL_OBJECT, SET_ACCESS, SetEntriesInAclW, SetSecurityInfo, TRUSTEE_IS_SID,
            TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
        },
        CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GENERIC_MAPPING, GetAce,
        GetAclInformation, INHERIT_ONLY_ACE, INHERITED_ACE, MapGenericMask, OBJECT_INHERIT_ACE,
        PSECURITY_DESCRIPTOR, PSID,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_NORMAL,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
        GetFileInformationByHandle, GetFileType, GetFinalPathNameByHandleW, OPEN_EXISTING,
        READ_CONTROL, VOLUME_NAME_DOS, WRITE_DAC,
    },
    System::SystemServices::ACCESS_ALLOWED_ACE_TYPE,
};

const WRITE_ALLOW_MASK: u32 =
    FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE;

struct LocalAllocGuard(*mut c_void);

impl Drop for LocalAllocGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: pointer was returned by Win32 security allocation APIs and is freed once.
            unsafe { LocalFree(self.0 as HLOCAL) };
        }
    }
}

fn to_wide(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn final_path(handle: HANDLE) -> io::Result<PathBuf> {
    // SAFETY: querying required length with null buffer and zero capacity is valid per Win32 docs.
    let needed = unsafe { GetFinalPathNameByHandleW(handle, ptr::null_mut(), 0, VOLUME_NAME_DOS) };
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0u16; needed as usize + 1];
    // SAFETY: `buffer` has capacity `buffer.len()` u16 units and `handle` is live.
    let written = unsafe {
        GetFinalPathNameByHandleW(
            handle,
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            VOLUME_NAME_DOS,
        )
    };
    if written == 0 || written as usize >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(std::ffi::OsString::from_wide(
        &buffer[..written as usize],
    )))
}

fn open_no_reparse(path: &Path, desired_access: u32) -> io::Result<OwnedHandle> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("ACL target must be absolute: {}", path.display()),
        ));
    }
    let wide = to_wide(path);
    // SAFETY: `wide` is NUL-terminated UTF-16; returned handle is validated before wrapping.
    let raw = unsafe {
        CreateFileW(
            wide.as_ptr(),
            desired_access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a newly opened valid handle owned exclusively by this guard.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let raw_handle = handle.as_raw_handle() as HANDLE;
    // SAFETY: `raw_handle` is a live file handle owned by `handle`.
    if unsafe { GetFileType(raw_handle) } != FILE_TYPE_DISK {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing non-disk ACL target: {}", path.display()),
        ));
    }
    // SAFETY: `BY_HANDLE_FILE_INFORMATION` is a plain-old-data Win32 struct.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `raw_handle` is live and `info` is valid for writes.
    if unsafe { GetFileInformationByHandle(raw_handle, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing reparse-point ACL target: {}", path.display()),
        ));
    }
    let resolved = final_path(raw_handle)?;
    if normalize_path_key(&resolved) != normalize_path_key(path) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "refusing redirected ACL target: {} resolved to {}",
                path.display(),
                resolved.display()
            ),
        ));
    }
    Ok(handle)
}

fn fetch_dacl(handle: HANDLE) -> io::Result<(*mut ACL, LocalAllocGuard)> {
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `handle` is live; `sd` is released by `LocalAllocGuard`.
    let code = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    if code != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    Ok((dacl, LocalAllocGuard(sd)))
}

fn dacl_has_required_write_allow(dacl: *const ACL, sid: PSID, is_dir: bool) -> bool {
    if dacl.is_null() {
        return true;
    }
    let mut info = ACL_SIZE_INFORMATION::default();
    // SAFETY: `dacl` is a valid non-null ACL pointer from `GetSecurityInfo`.
    let ok = unsafe {
        GetAclInformation(
            dacl,
            (&raw mut info).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    if ok == 0 {
        return false;
    }
    let mapping = GENERIC_MAPPING {
        GenericRead: FILE_GENERIC_READ,
        GenericWrite: FILE_GENERIC_WRITE,
        GenericExecute: FILE_GENERIC_EXECUTE,
        GenericAll: FILE_ALL_ACCESS,
    };
    let required_inheritance = if is_dir {
        (CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE) as u8
    } else {
        0
    };
    let mut has_allow = false;
    for index in 0..info.AceCount {
        let mut ace_ptr: *mut c_void = ptr::null_mut();
        // SAFETY: `index < info.AceCount` for the live ACL `dacl`.
        if unsafe { GetAce(dacl, index, &mut ace_ptr) } == 0 || ace_ptr.is_null() {
            continue;
        }
        // SAFETY: every ACE starts with `ACE_HEADER`.
        let header = unsafe { &*ace_ptr.cast::<ACE_HEADER>() };
        if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE {
            continue;
        }
        if header.AceFlags & INHERIT_ONLY_ACE as u8 != 0 {
            continue;
        }
        // SAFETY: `ACCESS_ALLOWED_ACE_TYPE` guarantees `ACCESS_ALLOWED_ACE` layout.
        let ace = unsafe { &*ace_ptr.cast::<ACCESS_ALLOWED_ACE>() };
        let ace_sid = (&raw const ace.SidStart).cast_mut().cast();
        // SAFETY: `ace_sid` is an in-ACE SID and `sid` is a valid caller SID.
        if unsafe { EqualSid(ace_sid, sid) } == 0 {
            continue;
        }
        let mut mask = ace.Mask;
        // SAFETY: `mask` and `mapping` are valid pointers.
        unsafe { MapGenericMask(&mut mask, &mapping) };
        if header.AceFlags & INHERITED_ACE as u8 == 0 && (mask & FILE_DELETE_CHILD) != 0 {
            return false;
        }
        if (mask & WRITE_ALLOW_MASK) == WRITE_ALLOW_MASK
            && (header.AceFlags & required_inheritance) == required_inheritance
        {
            has_allow = true;
        }
    }
    has_allow
}

pub(crate) fn ensure_allow_write_ace(path: &Path, sid: PSID, is_dir: bool) -> io::Result<bool> {
    let read_handle = open_no_reparse(path, READ_CONTROL)?;
    let (existing_dacl, _sd_guard) = fetch_dacl(read_handle.as_raw_handle() as HANDLE)?;
    if existing_dacl.is_null() || dacl_has_required_write_allow(existing_dacl, sid, is_dir) {
        return Ok(false);
    }
    drop(_sd_guard);
    drop(read_handle);

    let write_handle = open_no_reparse(path, READ_CONTROL | WRITE_DAC)?;
    let raw_handle = write_handle.as_raw_handle() as HANDLE;
    let (dacl, _sd_guard) = fetch_dacl(raw_handle)?;
    if dacl.is_null() || dacl_has_required_write_allow(dacl, sid, is_dir) {
        return Ok(false);
    }
    let explicit = EXPLICIT_ACCESS_W {
        grfAccessPermissions: WRITE_ALLOW_MASK,
        grfAccessMode: SET_ACCESS,
        grfInheritance: if is_dir {
            CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE
        } else {
            0
        },
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.cast(),
        },
    };
    let mut new_dacl: *mut ACL = ptr::null_mut();
    // SAFETY: `explicit` references a valid SID and `dacl` is alive for this call.
    let merge_code = unsafe { SetEntriesInAclW(1, &explicit, dacl, &mut new_dacl) };
    if merge_code != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(merge_code as i32));
    }
    let _new_dacl_guard = LocalAllocGuard(new_dacl.cast());
    // SAFETY: `raw_handle` and `new_dacl` are valid; `DACL_SECURITY_INFORMATION` alone preserves `SE_DACL_PROTECTED`.
    let set_code = unsafe {
        SetSecurityInfo(
            raw_handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            new_dacl,
            ptr::null(),
        )
    };
    if set_code != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(set_code as i32));
    }
    Ok(true)
}

pub(crate) fn revoke_allow_ace(path: &Path, sid: PSID) -> io::Result<bool> {
    let write_handle = open_no_reparse(path, READ_CONTROL | WRITE_DAC)?;
    let raw_handle = write_handle.as_raw_handle() as HANDLE;
    let (dacl, _sd_guard) = fetch_dacl(raw_handle)?;
    if dacl.is_null() {
        return Ok(false);
    }
    let explicit = EXPLICIT_ACCESS_W {
        grfAccessPermissions: 0,
        grfAccessMode: REVOKE_ACCESS,
        grfInheritance: CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.cast(),
        },
    };
    let mut new_dacl: *mut ACL = ptr::null_mut();
    // SAFETY: `explicit` references a valid SID and `dacl` is alive for this call.
    let code = unsafe { SetEntriesInAclW(1, &explicit, dacl, &mut new_dacl) };
    if code != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    let _new_dacl_guard = LocalAllocGuard(new_dacl.cast());
    // SAFETY: both `dacl` and `new_dacl` are valid non-null ACL pointers.
    let unchanged = unsafe { (*new_dacl).AceCount == (*dacl).AceCount };
    if unchanged {
        return Ok(false);
    }
    // SAFETY: `raw_handle` and `new_dacl` are valid; `DACL_SECURITY_INFORMATION` alone preserves `SE_DACL_PROTECTED`.
    let set_code = unsafe {
        SetSecurityInfo(
            raw_handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            new_dacl,
            ptr::null(),
        )
    };
    if set_code != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(set_code as i32));
    }
    Ok(true)
}

pub(crate) fn allow_null_device_best_effort(sid: PSID) {
    let nul_path: Vec<u16> = r"\\.\NUL"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `nul_path` is NUL-terminated UTF-16.
    let raw = unsafe {
        CreateFileW(
            nul_path.as_ptr(),
            READ_CONTROL | WRITE_DAC,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return;
    }
    // SAFETY: `raw` is a valid owned handle.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let raw_handle = handle.as_raw_handle() as HANDLE;
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `raw_handle` is live; `sd` is guarded by `LocalAllocGuard`.
    let code = unsafe {
        GetSecurityInfo(
            raw_handle,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    if code != ERROR_SUCCESS {
        return;
    }
    let _sd_guard = LocalAllocGuard(sd);
    if dacl.is_null() {
        return;
    }
    let explicit = EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE,
        grfAccessMode: SET_ACCESS,
        grfInheritance: 0,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.cast(),
        },
    };
    let mut new_dacl: *mut ACL = ptr::null_mut();
    // SAFETY: `explicit` and `dacl` are valid for this call.
    if unsafe { SetEntriesInAclW(1, &explicit, dacl, &mut new_dacl) } != ERROR_SUCCESS {
        return;
    }
    let _new_dacl_guard = LocalAllocGuard(new_dacl.cast());
    // SAFETY: `raw_handle` and `new_dacl` are valid.
    unsafe {
        let _ = SetSecurityInfo(
            raw_handle,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            new_dacl,
            ptr::null(),
        );
    }
}
