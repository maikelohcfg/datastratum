//! Keep assistant trust out of backups. A restored copy taken before a revocation would
//! bring the revoked trust back, and a whole-account restore would also bring back the
//! client's matching tokens. Left out of the backup, a restore loses trust instead: the
//! assistant signs in again.
use std::{io, path::Path};

/// Exclude `path` from Time Machine through Core Foundation's
/// `kCFURLIsExcludedFromBackupKey`. The exclusion is stored with the item, so it
/// follows the directory if it moves.
#[cfg(target_os = "macos")]
pub(super) fn exclude(path: &Path) -> io::Result<()> {
    use std::{ffi::c_void, os::unix::ffi::OsStrExt, ptr};
    type CFTypeRef = *const c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFURLIsExcludedFromBackupKey: CFTypeRef;
        static kCFBooleanTrue: CFTypeRef;
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: CFTypeRef,
            buffer: *const u8,
            length: isize,
            directory: u8,
        ) -> CFTypeRef;
        fn CFURLSetResourcePropertyForKey(
            url: CFTypeRef,
            key: CFTypeRef,
            value: CFTypeRef,
            error: *mut CFTypeRef,
        ) -> u8;
        fn CFRelease(object: CFTypeRef);
    }
    let bytes = path.as_os_str().as_bytes();
    let length = isize::try_from(bytes.len()).map_err(io::Error::other)?;
    // SAFETY: the buffer outlives the call; every object created here is released once,
    // and the error is released only when Core Foundation returned one.
    let excluded = unsafe {
        let url = CFURLCreateFromFileSystemRepresentation(ptr::null(), bytes.as_ptr(), length, 1);
        if url.is_null() {
            return Err(io::Error::other("The path could not be represented."));
        }
        let mut error: CFTypeRef = ptr::null();
        let done = CFURLSetResourcePropertyForKey(
            url,
            kCFURLIsExcludedFromBackupKey,
            kCFBooleanTrue,
            &mut error,
        );
        if !error.is_null() {
            CFRelease(error);
        }
        CFRelease(url);
        done != 0
    };
    if excluded {
        Ok(())
    } else {
        Err(io::Error::other("The backup exclusion was refused."))
    }
}

/// No system-wide backup exclusion exists here; ADR 0027 tells the operator.
#[cfg(not(target_os = "macos"))]
pub(super) fn exclude(_path: &Path) -> io::Result<()> {
    Ok(())
}
