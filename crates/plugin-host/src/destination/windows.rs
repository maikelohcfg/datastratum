use std::{
    fs::File,
    io::{self, Write},
    mem::{offset_of, size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Path, PathBuf},
};
use uuid::Uuid;
use windows_sys::{
    Wdk::Storage::FileSystem::{
        FILE_RENAME_INFORMATION, FileRenameInformation, NtSetInformationFile,
    },
    Win32::{
        Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE, RtlNtStatusToDosError},
        Storage::FileSystem::{
            DELETE, FILE_DISPOSITION_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo,
            ReOpenFile, SetFileInformationByHandle,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

fn rename_unused(file: &File, parent: &File, name: &Path) -> io::Result<()> {
    let wide: Vec<_> = name.as_os_str().encode_wide().collect();
    if name.file_name() != Some(name.as_os_str())
        || wide.iter().any(|c| matches!(*c, 0 | 47 | 58 | 92))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let bytes = u32::try_from(size_of_val(wide.as_slice())).map_err(io::Error::other)?;
    let size = (offset_of!(FILE_RENAME_INFORMATION, FileName) + bytes as usize)
        .max(size_of::<FILE_RENAME_INFORMATION>());
    let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
    let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    // The aligned buffer includes the complete leaf name. ReplaceIfExists remains false.
    // Both ends of the rename are held handles, independent of changes to other directory entries.
    let status = unsafe {
        (*info).RootDirectory = parent.as_raw_handle();
        (*info).FileNameLength = bytes;
        std::ptr::copy_nonoverlapping(
            wide.as_ptr(),
            (&raw mut (*info).FileName).cast(),
            wide.len(),
        );
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut IO_STATUS_BLOCK::default(),
            info.cast(),
            size as u32,
            FileRenameInformation,
        )
    };
    if status < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ));
    }
    Ok(())
}

pub(super) fn publish(parent: &File, name: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = PathBuf::from(format!(".datastratum-plugin-{}.partial", Uuid::new_v4()));
    let file = datastratum_workspace::windows_acl::create_private_file_at(parent, &temp, false)?;
    publish_file(file, parent, name, bytes)
}

fn publish_file(file: File, parent: &File, name: &Path, bytes: &[u8]) -> io::Result<()> {
    // ReOpenFile refers to the same object. Request DELETE for rename and cleanup,
    // and deny delete sharing through publication.
    let handle = unsafe {
        ReOpenFile(
            file.as_raw_handle(),
            GENERIC_WRITE | DELETE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            0,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let mut pinned = unsafe { File::from_raw_handle(handle) };
    drop(file);
    let result = pinned
        .write_all(bytes)
        .and_then(|()| pinned.sync_all())
        .and_then(|()| rename_unused(&pinned, parent, name));
    if result.is_err() {
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // Delete only our own staging object, including if another application moved it.
        unsafe {
            SetFileInformationByHandle(
                pinned.as_raw_handle(),
                FileDispositionInfo,
                (&raw const info).cast(),
                size_of_val(&info) as u32,
            )
        };
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn publication_tracks_the_original_object_after_a_staging_rename() {
        let folder = tempfile::tempdir().unwrap();
        let dir = cap_primitives::fs::open_ambient_dir(
            folder.path(),
            cap_primitives::ambient_authority(),
        )
        .unwrap();
        let name = Path::new("staged.partial");
        let held =
            datastratum_workspace::windows_acl::create_private_file_at(&dir, name, false).unwrap();
        let original = folder.path().join(name);
        let moved = folder.path().join("moved.partial");
        std::fs::rename(&original, &moved).unwrap();
        std::fs::write(&original, b"separate file").unwrap();
        publish_file(held, &dir, Path::new("result.txt"), b"reviewed output").unwrap();
        assert_eq!(
            std::fs::read(folder.path().join("result.txt")).unwrap(),
            b"reviewed output"
        );
        assert_eq!(std::fs::read(original).unwrap(), b"separate file");
        assert!(!moved.exists());
    }
}
