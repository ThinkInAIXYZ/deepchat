use super::token::well_known_sid;
use std::{io, ptr};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree},
    Security::{
        ACL,
        Authorization::{
            EXPLICIT_ACCESS_W, GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SE_WINDOW_OBJECT,
            SetEntriesInAclW, SetSecurityInfo, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
        },
        DACL_SECURITY_INFORMATION, WinWorldSid,
    },
    System::StationsAndDesktops::{
        CloseDesktop, CreateDesktopW, DESKTOP_CREATEMENU, DESKTOP_CREATEWINDOW, DESKTOP_DELETE,
        DESKTOP_ENUMERATE, DESKTOP_HOOKCONTROL, DESKTOP_JOURNALPLAYBACK, DESKTOP_JOURNALRECORD,
        DESKTOP_READ_CONTROL, DESKTOP_READOBJECTS, DESKTOP_SWITCHDESKTOP, DESKTOP_WRITE_DAC,
        DESKTOP_WRITE_OWNER, DESKTOP_WRITEOBJECTS, GetProcessWindowStation,
        GetUserObjectInformationW, HDESK, UOI_NAME,
    },
};

const DESKTOP_ALL_ACCESS: u32 = DESKTOP_READOBJECTS
    | DESKTOP_CREATEWINDOW
    | DESKTOP_CREATEMENU
    | DESKTOP_HOOKCONTROL
    | DESKTOP_JOURNALRECORD
    | DESKTOP_JOURNALPLAYBACK
    | DESKTOP_ENUMERATE
    | DESKTOP_WRITEOBJECTS
    | DESKTOP_SWITCHDESKTOP
    | DESKTOP_DELETE
    | DESKTOP_READ_CONTROL
    | DESKTOP_WRITE_DAC
    | DESKTOP_WRITE_OWNER;

const DESKTOP_PARTICIPANT_ACCESS: u32 =
    DESKTOP_ALL_ACCESS & !(DESKTOP_WRITE_DAC | DESKTOP_WRITE_OWNER | DESKTOP_DELETE);

pub(crate) struct LaunchDesktop {
    handle: HDESK,
    startup_name: Vec<u16>,
}

// SAFETY: `HDESK` is an opaque Win32 handle used read-only after creation and closed once in `Drop`.
unsafe impl Send for LaunchDesktop {}
// SAFETY: `LaunchDesktop` exposes only an immutable UTF-16 pointer after creation.
unsafe impl Sync for LaunchDesktop {}

impl LaunchDesktop {
    pub(crate) fn create(logon_sid: Option<&[u8]>) -> io::Result<Self> {
        let name = format!("DimSandboxDesktop-{}", uuid::Uuid::new_v4().simple());
        let name_wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `name_wide` is NUL-terminated UTF-16; returned handle is owned and closed in `Drop`.
        let handle = unsafe {
            CreateDesktopW(
                name_wide.as_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                DESKTOP_ALL_ACCESS,
                ptr::null(),
            )
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut startup_name = match current_window_station_name() {
            Ok(winsta) => winsta,
            Err(error) => {
                // SAFETY: `handle` is a live desktop handle owned here.
                unsafe { CloseDesktop(handle) };
                return Err(error);
            }
        };
        startup_name.push(u16::from(b'\\'));
        startup_name.extend(name.encode_utf16());
        startup_name.push(0);

        let desktop = Self {
            handle,
            startup_name,
        };
        match logon_sid {
            Some(sid) => grant_desktop_access(desktop.handle, sid, DESKTOP_ALL_ACCESS)?,
            None => {
                let everyone = well_known_sid(WinWorldSid)?;
                grant_desktop_access(desktop.handle, &everyone, DESKTOP_PARTICIPANT_ACCESS)?;
            }
        }
        Ok(desktop)
    }

    pub(crate) fn startup_info_desktop(&self) -> *mut u16 {
        self.startup_name.as_ptr().cast_mut()
    }
}

impl Drop for LaunchDesktop {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` was returned by `CreateDesktopW` and is closed once.
            unsafe {
                let _ = CloseDesktop(self.handle);
            }
        }
    }
}

fn current_window_station_name() -> io::Result<Vec<u16>> {
    // SAFETY: returns the process's current window station handle (must not be closed).
    let winsta = unsafe { GetProcessWindowStation() };
    if winsta.is_null() {
        return Err(io::Error::last_os_error());
    }
    let mut bytes: u32 = 0;
    // SAFETY: querying required byte length with null output buffer is valid.
    unsafe {
        GetUserObjectInformationW(winsta, UOI_NAME, ptr::null_mut(), 0, &mut bytes);
    }
    if bytes == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut name = vec![0u16; (bytes as usize).div_ceil(std::mem::size_of::<u16>())];
    // SAFETY: `name` has byte capacity >= `bytes` and `winsta` is live.
    let ok = unsafe {
        GetUserObjectInformationW(
            winsta,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            bytes,
            &mut bytes,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if name.pop() != Some(0) || name.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid window station name",
        ));
    }
    Ok(name)
}

fn grant_desktop_access(desktop: HDESK, sid: &[u8], access: u32) -> io::Result<()> {
    let explicit = EXPLICIT_ACCESS_W {
        grfAccessPermissions: access,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: 0,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.as_ptr().cast_mut().cast(),
        },
    };
    let mut dacl: *mut ACL = ptr::null_mut();
    // SAFETY: `explicit` points to live `sid` bytes; `dacl` is freed below with `LocalFree`.
    let code = unsafe { SetEntriesInAclW(1, &explicit, ptr::null(), &mut dacl) };
    if code != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    // SAFETY: `desktop` and `dacl` are valid for this call.
    let set_code = unsafe {
        SetSecurityInfo(
            desktop as HANDLE,
            SE_WINDOW_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null(),
        )
    };
    if !dacl.is_null() {
        // SAFETY: `dacl` was allocated by `SetEntriesInAclW` and is freed once.
        unsafe { LocalFree(dacl as HLOCAL) };
    }
    if set_code != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(set_code as i32));
    }
    Ok(())
}
