use std::ffi::{OsStr, c_void};
use std::io;
use std::mem::{size_of, size_of_val};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
    GetTokenInformation, IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser, WinBuiltinAdministratorsSid,
    WinCreatorOwnerSid, WinLocalSystemSid,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

pub(crate) fn wide(path: &OsStr) -> io::Result<Vec<u16>> {
    let mut encoded: Vec<_> = path.encode_wide().collect();
    if encoded.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL"));
    }
    encoded.push(0);
    Ok(encoded)
}

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // Win32 allocated this buffer with LocalAlloc.
            unsafe { LocalFree(self.0) };
        }
    }
}

struct CurrentUser(Vec<usize>);

impl CurrentUser {
    fn load() -> io::Result<Self> {
        let mut token = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut size = 0;
        unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut size) };
        if (size as usize) < size_of::<TOKEN_USER>() {
            return Err(io::Error::last_os_error());
        }
        // TOKEN_USER contains pointers into this buffer and needs native alignment.
        let mut data = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                data.as_mut_ptr().cast(),
                size_of_val(data.as_slice()) as u32,
                &mut size,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(data))
    }

    fn sid(&self) -> PSID {
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    fn trusts(&self, sid: PSID) -> bool {
        !sid.is_null()
            && unsafe {
                EqualSid(sid, self.sid()) != 0
                    || IsWellKnownSid(sid, WinLocalSystemSid) != 0
                    || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
            }
    }
}

/// Explicit access list for files and the one-client IPC pipes. Setting
/// protection at creation avoids inheriting broad access from a shared folder.
pub(crate) struct PrivateSecurity(LocalAllocation);

impl PrivateSecurity {
    pub(crate) fn new(inherit_to_children: bool) -> io::Result<Self> {
        let user = CurrentUser::load()?;
        let mut name = null_mut();
        if unsafe { ConvertSidToStringSidW(user.sid(), &mut name) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _name_allocation = LocalAllocation(name.cast());
        // A SID string is NUL-terminated and contains only ASCII numbers,
        // hyphens and the initial S.
        let length = (0..).find(|&i| unsafe { *name.add(i) == 0 }).unwrap();
        let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(name, length) });
        let flags = if inherit_to_children { "OICI" } else { "" };
        let sddl = format!("D:P(A;{flags};FA;;;{name})(A;{flags};FA;;;SY)\0");
        let encoded: Vec<_> = sddl.encode_utf16().collect();
        let mut descriptor = null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                encoded.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(LocalAllocation(descriptor)))
    }

    pub(crate) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0.0 as PSECURITY_DESCRIPTOR,
            bInheritHandle: 0,
        }
    }
}

/// Reject access lists which grant access (including inheritable access) to
/// principals outside the current user's account and system administrators.
pub(crate) fn verify_private(handle: RawHandle) -> io::Result<()> {
    let user = CurrentUser::load()?;
    let mut owner = null_mut();
    let mut acl = null_mut::<ACL>();
    let mut descriptor = null_mut();
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let _descriptor = LocalAllocation(descriptor);
    let denied = || io::Error::new(io::ErrorKind::PermissionDenied, "artifact is not private");
    if acl.is_null() || !user.trusts(owner) {
        return Err(denied());
    }
    for index in 0..u32::from(unsafe { (*acl).AceCount }) {
        let mut ace = null_mut();
        if unsafe { GetAce(acl, index, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // Ordinary allow/deny ACEs are sufficient for our own files. Refuse
        // unknown grant mechanisms rather than assuming they are harmless.
        match unsafe { (*ace.cast::<ACE_HEADER>()).AceType } {
            0 => {
                let allowed = ace.cast::<ACCESS_ALLOWED_ACE>();
                let sid = unsafe { std::ptr::addr_of_mut!((*allowed).SidStart).cast() };
                if !user.trusts(sid) && unsafe { IsWellKnownSid(sid, WinCreatorOwnerSid) } == 0 {
                    return Err(denied());
                }
            }
            1 => {}
            _ => return Err(denied()),
        }
    }
    Ok(())
}
