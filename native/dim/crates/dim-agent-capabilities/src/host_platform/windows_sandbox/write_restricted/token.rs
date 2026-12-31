use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, GENERIC_ALL, HANDLE, HLOCAL, LUID, LocalFree},
    Security::{
        ACL, AdjustTokenPrivileges,
        Authorization::{
            ConvertStringSidToSidW, EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE,
            SetEntriesInAclW, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
        },
        CopySid, CreateRestrictedToken, CreateWellKnownSid, DISABLE_MAX_PRIVILEGE,
        GetTokenInformation, IsValidSid, LUA_TOKEN, LookupPrivilegeValueW, PSID,
        SE_PRIVILEGE_ENABLED, SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT,
        TOKEN_ADJUST_PRIVILEGES, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL,
        TOKEN_DUPLICATE, TOKEN_GROUPS, TOKEN_LINKED_TOKEN, TOKEN_PRIVILEGES, TOKEN_QUERY,
        TokenDefaultDacl, TokenGroups, TokenLinkedToken, WELL_KNOWN_SID_TYPE, WRITE_RESTRICTED,
        WinRestrictedCodeSid, WinWorldSid,
    },
    System::{
        SystemServices::SE_GROUP_LOGON_ID,
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

const SE_CHANGE_NOTIFY_NAME: &str = "SeChangeNotifyPrivilege";
const MAX_TOKEN_GROUPS_BYTES: usize = 4 * 1024 * 1024;

pub(crate) struct LocalSid {
    psid: PSID,
}

impl LocalSid {
    pub(crate) fn from_string(sid: &str) -> io::Result<Self> {
        let wide: Vec<u16> = sid.encode_utf16().chain(std::iter::once(0)).collect();
        let mut psid: PSID = ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated UTF-16; `psid` is freed with `LocalFree` in `Drop`.
        let ok = unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut psid) };
        if ok == 0 || psid.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { psid })
    }

    pub(crate) fn as_ptr(&self) -> PSID {
        self.psid
    }
}

impl Drop for LocalSid {
    fn drop(&mut self) {
        if !self.psid.is_null() {
            // SAFETY: `self.psid` was allocated by `ConvertStringSidToSidW` and is freed once.
            unsafe { LocalFree(self.psid as HLOCAL) };
        }
    }
}

pub(crate) fn well_known_sid(kind: WELL_KNOWN_SID_TYPE) -> io::Result<Vec<u8>> {
    let mut size: u32 = 0;
    // SAFETY: querying required SID byte size with null destination buffer is valid.
    unsafe {
        CreateWellKnownSid(kind, ptr::null_mut(), ptr::null_mut(), &mut size);
    }
    if size == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0u8; size as usize];
    // SAFETY: `buffer` has length `size` bytes matching the queried SID size.
    let ok =
        unsafe { CreateWellKnownSid(kind, ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut size) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    buffer.truncate(size as usize);
    Ok(buffer)
}

fn open_current_process_token() -> io::Result<OwnedHandle> {
    let desired = TOKEN_DUPLICATE
        | TOKEN_QUERY
        | TOKEN_ASSIGN_PRIMARY
        | TOKEN_ADJUST_DEFAULT
        | TOKEN_ADJUST_SESSIONID
        | TOKEN_ADJUST_PRIVILEGES;
    let mut raw: HANDLE = ptr::null_mut();
    // SAFETY: `GetCurrentProcess` returns the current pseudo-handle and `raw` receives the token.
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), desired, &mut raw) };
    if ok == 0 || raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a newly opened token handle owned exclusively here.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn scan_token_groups_for_logon_sid(token: HANDLE) -> Option<Vec<u8>> {
    let mut needed: u32 = 0;
    // SAFETY: querying required buffer size with null output buffer is valid.
    unsafe {
        GetTokenInformation(token, TokenGroups, ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 || needed as usize > MAX_TOKEN_GROUPS_BYTES {
        return None;
    }
    let mut buffer = vec![0u8; needed as usize];
    // SAFETY: `buffer` has length `needed` bytes and `token` is a live handle.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenGroups,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 || needed as usize > buffer.len() {
        return None;
    }
    let data = &buffer[..needed as usize];
    let groups_offset = std::mem::offset_of!(TOKEN_GROUPS, Groups);
    let stride = std::mem::size_of::<SID_AND_ATTRIBUTES>();
    if data.len() < groups_offset {
        return None;
    }
    // SAFETY: `data.len() >= groups_offset >= size_of::<u32>()`.
    let count = unsafe { ptr::read_unaligned(data.as_ptr().cast::<u32>()) } as usize;
    if count > (data.len() - groups_offset) / stride {
        return None;
    }
    let logon_mask = SE_GROUP_LOGON_ID as u32;
    for index in 0..count {
        // SAFETY: `groups_offset + index * stride + stride <= data.len()`.
        let entry = unsafe {
            ptr::read_unaligned(
                data.as_ptr()
                    .add(groups_offset + index * stride)
                    .cast::<SID_AND_ATTRIBUTES>(),
            )
        };
        if entry.Attributes & logon_mask != logon_mask {
            continue;
        }
        let sid_offset = (entry.Sid as usize).wrapping_sub(data.as_ptr() as usize);
        if sid_offset > data.len().saturating_sub(8) || data[sid_offset] != 1 {
            continue;
        }
        let sid_len = 8 + usize::from(data[sid_offset + 1]) * 4;
        if sid_len > 68 || sid_len > data.len() - sid_offset {
            continue;
        }
        // SAFETY: `entry.Sid` lies within `data` with validated SID header length.
        if unsafe { IsValidSid(entry.Sid) } == 0 {
            continue;
        }
        let mut sid = vec![0u8; sid_len];
        // SAFETY: `sid` has exact length `sid_len` and `entry.Sid` is validated.
        if unsafe { CopySid(sid_len as u32, sid.as_mut_ptr().cast(), entry.Sid) } != 0 {
            return Some(sid);
        }
    }
    None
}

fn logon_sid_bytes(token: HANDLE) -> Option<Vec<u8>> {
    if let Some(sid) = scan_token_groups_for_logon_sid(token) {
        return Some(sid);
    }
    let mut linked = TOKEN_LINKED_TOKEN::default();
    let mut returned: u32 = 0;
    // SAFETY: `linked` is sized for `TokenLinkedToken` and `token` is live.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenLinkedToken,
            (&raw mut linked).cast(),
            std::mem::size_of::<TOKEN_LINKED_TOKEN>() as u32,
            &mut returned,
        )
    };
    if ok == 0 || linked.LinkedToken.is_null() {
        return None;
    }
    // SAFETY: `linked.LinkedToken` is a newly returned handle owned here.
    let linked_handle = unsafe { OwnedHandle::from_raw_handle(linked.LinkedToken) };
    scan_token_groups_for_logon_sid(linked_handle.as_raw_handle() as HANDLE)
}

fn query_default_dacl_buffer(token: HANDLE) -> io::Result<Vec<u8>> {
    let mut needed: u32 = 0;
    // SAFETY: querying required `TokenDefaultDacl` buffer size with null output pointer is valid.
    unsafe {
        GetTokenInformation(token, TokenDefaultDacl, ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 || needed as usize > MAX_TOKEN_GROUPS_BYTES {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u8; needed as usize];
    let mut returned: u32 = 0;
    // SAFETY: `buf` has length `needed` bytes matching the queried `TokenDefaultDacl` size.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenDefaultDacl,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut returned,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buf)
}

fn set_default_dacl(token: HANDLE, logon_sid: &[u8]) -> io::Result<()> {
    let existing_buf = query_default_dacl_buffer(token)?;
    let existing_dacl: *const ACL =
        if existing_buf.len() >= std::mem::size_of::<TOKEN_DEFAULT_DACL>() {
            // SAFETY: `existing_buf` holds a `TOKEN_DEFAULT_DACL` populated by `GetTokenInformation`.
            unsafe {
                ptr::read_unaligned(existing_buf.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl
            }
            .cast_const()
        } else {
            ptr::null()
        };
    let entry = EXPLICIT_ACCESS_W {
        grfAccessPermissions: GENERIC_ALL,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: 0,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: logon_sid.as_ptr().cast_mut().cast(),
        },
    };
    let mut dacl: *mut ACL = ptr::null_mut();
    // SAFETY: `entry` references `logon_sid` and `existing_dacl` points inside `existing_buf` for this call.
    let code = unsafe { SetEntriesInAclW(1, &entry, existing_dacl, &mut dacl) };
    if code != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    let info = TOKEN_DEFAULT_DACL { DefaultDacl: dacl };
    // SAFETY: `token` and `info.DefaultDacl` are live for this call.
    let ok = unsafe {
        SetTokenInformation(
            token,
            TokenDefaultDacl,
            (&raw const info).cast(),
            std::mem::size_of::<TOKEN_DEFAULT_DACL>() as u32,
        )
    };
    let error = (ok == 0).then(io::Error::last_os_error);
    if !dacl.is_null() {
        // SAFETY: `dacl` was allocated by `SetEntriesInAclW` and is freed once.
        unsafe { LocalFree(dacl as HLOCAL) };
    }
    match error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(any(test, feature = "testing"))]
pub(crate) fn restricted_token_default_dacl_preserves_existing_aces() -> io::Result<()> {
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL_SIZE_INFORMATION, AclSizeInformation, EqualSid, GetAce,
        GetAclInformation,
    };
    use windows_sys::Win32::System::SystemServices::ACCESS_ALLOWED_ACE_TYPE;

    let current = open_current_process_token()?;
    let before_buf = query_default_dacl_buffer(current.as_raw_handle() as HANDLE)?;
    // SAFETY: `before_buf` holds `TOKEN_DEFAULT_DACL` from `GetTokenInformation`.
    let before_dacl = unsafe {
        ptr::read_unaligned(before_buf.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl
    };

    let sid = LocalSid::from_string("S-1-5-21-101-202-303-404")?;
    let (restricted, logon_sid) = create_write_restricted_token(&[sid])?;
    let after_buf = query_default_dacl_buffer(restricted.as_raw_handle() as HANDLE)?;
    // SAFETY: `after_buf` holds `TOKEN_DEFAULT_DACL` from `GetTokenInformation`.
    let after_dacl =
        unsafe { ptr::read_unaligned(after_buf.as_ptr().cast::<TOKEN_DEFAULT_DACL>()).DefaultDacl };
    if after_dacl.is_null() {
        return Err(io::Error::other("restricted token default DACL is null"));
    }

    let collect_allowed_sids = |acl: *mut ACL| -> io::Result<Vec<PSID>> {
        if acl.is_null() {
            return Ok(Vec::new());
        }
        let mut info = ACL_SIZE_INFORMATION::default();
        // SAFETY: `acl` is a valid non-null ACL returned by `GetTokenInformation`.
        if unsafe {
            GetAclInformation(
                acl,
                (&raw mut info).cast(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut sids = Vec::new();
        for index in 0..info.AceCount {
            let mut ace_ptr: *mut std::ffi::c_void = ptr::null_mut();
            // SAFETY: `index < info.AceCount` for the live ACL `acl`.
            if unsafe { GetAce(acl, index, &mut ace_ptr) } == 0 || ace_ptr.is_null() {
                continue;
            }
            // SAFETY: every ACE begins with `ACE_HEADER`.
            let header = unsafe { &*ace_ptr.cast::<ACE_HEADER>() };
            if u32::from(header.AceType) == ACCESS_ALLOWED_ACE_TYPE {
                // SAFETY: `ACCESS_ALLOWED_ACE_TYPE` matches `ACCESS_ALLOWED_ACE`.
                let ace = unsafe { &*ace_ptr.cast::<ACCESS_ALLOWED_ACE>() };
                sids.push((&raw const ace.SidStart).cast_mut().cast());
            }
        }
        Ok(sids)
    };

    let before_sids = collect_allowed_sids(before_dacl)?;
    let after_sids = collect_allowed_sids(after_dacl)?;
    for expected in before_sids {
        // SAFETY: both SID pointers point into live `before_buf` / `after_buf`.
        let kept = after_sids
            .iter()
            .any(|candidate| unsafe { EqualSid(*candidate, expected) } != 0);
        if !kept {
            return Err(io::Error::other(
                "restricted token default DACL dropped an existing default ACE",
            ));
        }
    }
    if let Some(logon) = logon_sid {
        let logon_ptr: PSID = logon.as_ptr().cast_mut().cast();
        // SAFETY: `logon_ptr` and every `candidate` are valid SID pointers.
        let has_logon = after_sids
            .iter()
            .any(|candidate| unsafe { EqualSid(*candidate, logon_ptr) } != 0);
        if !has_logon {
            return Err(io::Error::other(
                "restricted token default DACL missing merged logon SID ACE",
            ));
        }
    }
    Ok(())
}

fn enable_change_notify_best_effort(token: HANDLE) {
    let wide: Vec<u16> = SE_CHANGE_NOTIFY_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut luid = LUID::default();
    // SAFETY: `wide` is NUL-terminated UTF-16 and `luid` is writable.
    if unsafe { LookupPrivilegeValueW(ptr::null(), wide.as_ptr(), &mut luid) } == 0 {
        return;
    }
    let mut privileges = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        ..TOKEN_PRIVILEGES::default()
    };
    privileges.Privileges[0].Luid = luid;
    privileges.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
    // SAFETY: `token` is live and `privileges` has 1 initialized entry.
    unsafe {
        let _ = AdjustTokenPrivileges(token, 0, &privileges, 0, ptr::null_mut(), ptr::null_mut());
    }
}

pub(crate) fn create_write_restricted_token(
    capability_sids: &[LocalSid],
) -> io::Result<(OwnedHandle, Option<Vec<u8>>)> {
    if capability_sids.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "write-restricted token requires at least one capability SID",
        ));
    }
    let base = open_current_process_token()?;
    let base_raw = base.as_raw_handle() as HANDLE;
    let logon_sid = logon_sid_bytes(base_raw);
    let everyone_sid = well_known_sid(WinWorldSid)?;
    let restricted_sid = well_known_sid(WinRestrictedCodeSid)?;

    let mut restricting: Vec<SID_AND_ATTRIBUTES> =
        Vec::with_capacity(capability_sids.len() + usize::from(logon_sid.is_some()) + 2);
    for cap in capability_sids {
        restricting.push(SID_AND_ATTRIBUTES {
            Sid: cap.as_ptr(),
            Attributes: 0,
        });
    }
    if let Some(logon) = &logon_sid {
        restricting.push(SID_AND_ATTRIBUTES {
            Sid: logon.as_ptr().cast_mut().cast(),
            Attributes: 0,
        });
    }
    restricting.push(SID_AND_ATTRIBUTES {
        Sid: everyone_sid.as_ptr().cast_mut().cast(),
        Attributes: 0,
    });
    restricting.push(SID_AND_ATTRIBUTES {
        Sid: restricted_sid.as_ptr().cast_mut().cast(),
        Attributes: 0,
    });

    let mut restricted_raw: HANDLE = ptr::null_mut();
    let flags = DISABLE_MAX_PRIVILEGE | LUA_TOKEN | WRITE_RESTRICTED;
    // SAFETY: `base_raw` and every SID pointer inside `restricting` live through this call.
    let ok = unsafe {
        CreateRestrictedToken(
            base_raw,
            flags,
            0,
            ptr::null(),
            0,
            ptr::null(),
            restricting.len() as u32,
            restricting.as_ptr(),
            &mut restricted_raw,
        )
    };
    if ok == 0 || restricted_raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `restricted_raw` is a newly created valid token handle owned here.
    let restricted = unsafe { OwnedHandle::from_raw_handle(restricted_raw) };
    let token_raw = restricted.as_raw_handle() as HANDLE;
    if let Some(logon) = &logon_sid {
        set_default_dacl(token_raw, logon)?;
    }
    enable_change_notify_best_effort(token_raw);
    Ok((restricted, logon_sid))
}

pub(crate) fn probe_restricted_token() -> io::Result<()> {
    let probe_sid = LocalSid::from_string(&super::cap::random_capability_sid())?;
    let (_token, _logon) = create_write_restricted_token(&[probe_sid])?;
    Ok(())
}
