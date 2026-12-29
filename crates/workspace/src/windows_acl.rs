//! Validate local state locations and create private files on Windows.
mod package;
mod private_file;
pub use private_file::{create_private_file, create_private_file_at};
const PRIVATE: &str = "Choose a location with private access for the current account.";
type Result<T> = std::result::Result<T, String>;
use std::{
    ffi::c_void,
    os::windows::{
        ffi::OsStrExt,
        fs::MetadataExt,
        io::{FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{addr_of, null_mut},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER,
        Authorization::{ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT},
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetTokenInformation, INHERIT_ONLY_ACE,
        IsValidSid, IsWellKnownSid, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION, PSID,
        TOKEN_QUERY, TOKEN_USER, TokenUser, WinBuiltinAdministratorsSid, WinCreatorOwnerSid,
        WinLocalSystemSid,
    },
    System::{
        SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};
struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn token_user() -> Result<Vec<usize>> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(PRIVATE.into());
    }
    let _token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut size = 0;
    unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &mut size) };
    if !(size_of::<TOKEN_USER>() as u32..=16384).contains(&size) {
        return Err(PRIVATE.into());
    }
    let mut data = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
    if unsafe { GetTokenInformation(token, TokenUser, data.as_mut_ptr().cast(), size, &mut size) }
        == 0
    {
        return Err(PRIVATE.into());
    }
    Ok(data)
}
fn installer(sid: PSID) -> bool {
    // The Windows Modules Installer may own system ancestors of a user's private directory.
    matches_sid(
        sid,
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
    )
}

fn matches_sid(sid: PSID, text: &str) -> bool {
    let mut raw = null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut raw) } == 0 {
        return false;
    }
    let _string = Local(raw.cast());
    text.encode_utf16()
        .chain(Some(0))
        .enumerate()
        .all(|(i, c)| unsafe { *raw.add(i) == c })
}

fn trusted(sid: PSID, user: PSID) -> bool {
    !sid.is_null()
        && unsafe {
            IsValidSid(sid) != 0
                && (EqualSid(sid, user) != 0
                    || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
                    || IsWellKnownSid(sid, WinLocalSystemSid) != 0)
        }
}
fn inspect(path: &Path, user: PSID, private: bool, private_children: bool) -> Result<()> {
    // Follow no reparse points in the verified, canonical hierarchy.
    if std::fs::symlink_metadata(path)
        .map_err(|_| PRIVATE)?
        .file_attributes()
        & 0x400
        != 0
    {
        return Err(PRIVATE.into());
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let (mut owner, mut acl, mut sd) = (null_mut(), null_mut(), null_mut());
    let error = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut sd,
        )
    };
    if error != 0 {
        return Err(PRIVATE.into());
    }
    let _descriptor = Local(sd);
    if acl.is_null() || (!trusted(owner, user) && (private || owner.is_null() || !installer(owner)))
    {
        return Err(PRIVATE.into());
    }
    // Reject other-account access to private files. On ancestors reject rights
    // which could change ownership, the DACL, or replace an existing child.
    const REPLACE: u32 = 0x1000_0000 | 0x4000_0000 | 0x0001_0000 | 0x0004_0000 | 0x0008_0000 | 0x40;
    for i in 0..u32::from(unsafe { (*acl).AceCount }) {
        let mut raw = null_mut();
        if unsafe { GetAce(acl, i, &mut raw) } == 0 || raw.is_null() {
            return Err(PRIVATE.into());
        }
        let header = unsafe { &*raw.cast::<ACE_HEADER>() };
        let inherit_only = u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0;
        let applies_to_child = u32::from(header.AceFlags) & OBJECT_INHERIT_ACE != 0;
        if (inherit_only && !(private_children && applies_to_child))
            || u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE
        {
            continue;
        }
        if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE {
            return Err(PRIVATE.into());
        }
        let ace = unsafe { &*raw.cast::<ACCESS_ALLOWED_ACE>() };
        let sid = addr_of!(ace.SidStart).cast_mut().cast();
        // CREATOR OWNER resolves to the account creating the SQLite sidecar.
        if inherit_only && unsafe { IsWellKnownSid(sid, WinCreatorOwnerSid) } != 0 {
            continue;
        }
        if (private || ace.Mask & REPLACE != 0)
            && !trusted(sid, user)
            && (private || !installer(sid))
        {
            // Only on ancestors. Never confer ownership or relax private
            // directory, file, or inherited SQLite sidecar checks.
            if !private && package::matches_ancestor(path, u32::from(header.AceFlags), sid) {
                continue;
            }
            return Err(PRIVATE.into());
        }
    }
    Ok(())
}
fn check_location(path: &Path, private: bool, private_children: bool) -> Result<()> {
    let token = token_user()?;
    let user = unsafe { (*token.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    inspect(path, user, private, private_children)?;
    if private {
        for ancestor in path.ancestors().skip(1) {
            inspect(ancestor, user, false, false)?;
        }
    }
    Ok(())
}

pub fn check(path: &Path, private: bool) -> Result<()> {
    check_location(path, private, false)
}

/// Require private access to this directory and its newly inherited file permissions.
pub fn check_private_file_directory(path: &Path) -> Result<()> {
    check_location(path, true, true)
}
