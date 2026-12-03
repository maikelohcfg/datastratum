use super::{Local, token_user};
use std::{
    ffi::CStr,
    fs::File,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_CREATE, FILE_DELETE_ON_CLOSE, FILE_NON_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT,
            FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
        },
    },
    Win32::{
        Foundation::{OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING},
        Security::{
            Authorization::{
                ConvertSidToStringSidA, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            TOKEN_USER,
        },
        Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetVolumeInformationByHandleW,
        },
        System::{IO::IO_STATUS_BLOCK, SystemServices::FILE_PERSISTENT_ACLS},
    },
};

fn owner_descriptor() -> io::Result<Local> {
    let token = token_user().map_err(io::Error::other)?;
    let user = unsafe { (*token.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut sid = null_mut();
    if unsafe { ConvertSidToStringSidA(user, &mut sid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _sid_buffer = Local(sid.cast());
    // The API returns a NUL-terminated ASCII SID. Name both the owner and the
    // grantee explicitly, including when an elevated token has a group default owner.
    let sid = unsafe { CStr::from_ptr(sid.cast()) }
        .to_str()
        .map_err(io::Error::other)?;
    let sddl: Vec<_> = format!("O:{sid}D:P(A;;FA;;;{sid})")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut descriptor = null_mut();
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(Local(descriptor))
}

/// Create a new file with a protected owner-only DACL from its first open.
pub fn create_private_file(path: &Path, delete_on_close: bool) -> io::Result<File> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let dir = cap_primitives::fs::open_ambient_dir(parent, cap_primitives::ambient_authority())?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    create_private_file_at(&dir, Path::new(name), delete_on_close)
}

/// Anchor the new file to the caller's open directory, including across directory renames.
pub fn create_private_file_at(dir: &File, name: &Path, delete_on_close: bool) -> io::Result<File> {
    let mut wide: Vec<_> = name.as_os_str().encode_wide().collect();
    if name.file_name() != Some(name.as_os_str())
        || wide.iter().any(|c| matches!(*c, 0 | 47 | 58 | 92))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let len = u16::try_from(wide.len() * 2).map_err(io::Error::other)?;
    let mut flags = 0;
    if unsafe {
        GetVolumeInformationByHandleW(
            dir.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if flags & FILE_PERSISTENT_ACLS == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Private staging requires persistent file ACLs.",
        ));
    }
    let descriptor = owner_descriptor()?;
    let leaf = UNICODE_STRING {
        Length: len,
        MaximumLength: len,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: dir.as_raw_handle(),
        ObjectName: &leaf,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: descriptor.0.cast(),
        ..Default::default()
    };
    let mut access = FILE_GENERIC_READ | FILE_GENERIC_WRITE;
    let mut options =
        FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    if delete_on_close {
        access |= DELETE;
        options |= FILE_DELETE_ON_CLOSE;
    }
    let mut handle = null_mut();
    // All buffers and the directory handle outlive the synchronous create.
    // FILE_CREATE rejects existing entries, including links and reparse points.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &attributes,
            &mut IO_STATUS_BLOCK::default(),
            null(),
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_CREATE,
            options,
            null(),
            0,
        )
    };
    if status < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ));
    }
    Ok(unsafe { File::from_raw_handle(handle) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE,
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetSecurityDescriptorControl,
        OWNER_SECURITY_INFORMATION, SE_DACL_PROTECTED,
    };

    #[test]
    fn staging_file_in_a_shared_folder_starts_with_a_protected_current_user_dacl() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        // Give Everyone inheritable read access to this disposable folder.
        let granted = std::process::Command::new("icacls.exe")
            .arg(&shared)
            .args(["/grant", "*S-1-1-0:(OI)(CI)R"])
            .output()
            .unwrap();
        assert!(
            granted.status.success(),
            "failed to configure the test folder"
        );
        let path = shared.join("private.partial");
        let file = create_private_file(&path, false).unwrap();
        let (mut owner, mut acl, mut sd) = (null_mut(), null_mut(), null_mut());
        assert_eq!(
            unsafe {
                GetSecurityInfo(
                    file.as_raw_handle(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION,
                    &mut owner,
                    null_mut(),
                    &mut acl,
                    null_mut(),
                    &mut sd,
                )
            },
            0
        );
        let _sd = Local(sd);
        let (mut flags, mut revision) = (0, 0);
        assert_ne!(
            unsafe { GetSecurityDescriptorControl(sd, &mut flags, &mut revision) },
            0
        );
        assert_ne!(flags & SE_DACL_PROTECTED, 0);
        let token = token_user().unwrap();
        let user = unsafe { (*token.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        assert_ne!(unsafe { EqualSid(owner, user) }, 0);
        assert!(!acl.is_null());
        assert_eq!(unsafe { (*acl).AceCount }, 1);
        let mut raw = null_mut();
        assert_ne!(unsafe { GetAce(acl, 0, &mut raw) }, 0);
        let ace = unsafe { &*raw.cast::<ACCESS_ALLOWED_ACE>() };
        assert_eq!(
            ace.Header.AceType,
            windows_sys::Win32::System::SystemServices::ACCESS_ALLOWED_ACE_TYPE as u8
        );
        assert_ne!(
            unsafe { EqualSid((&raw const ace.SidStart).cast_mut().cast(), user) },
            0
        );
        assert_eq!(
            create_private_file(&path, false).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
    }

    #[test]
    fn delete_on_close_file_expires_after_the_last_handle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credential");
        let file = create_private_file(&path, true).unwrap();
        let reader = File::open(&path).unwrap();
        drop(file);
        drop(reader);
        assert!(!path.exists());
    }
}
