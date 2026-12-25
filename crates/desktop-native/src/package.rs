//! Whether the desktop runs as a packaged (MSIX, Microsoft Store) app.

/// The package family name of the running process, or `None` when it has no
/// package identity: every macOS and Linux build, and the NSIS install on
/// Windows. The family name, unlike the full name, does not change with the
/// package version.
pub fn family_name() -> Option<String> {
    #[cfg(windows)]
    {
        static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        NAME.get_or_init(windows::family_name).clone()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::{
        Foundation::{APPMODEL_ERROR_NO_PACKAGE, ERROR_SUCCESS},
        Storage::Packaging::Appx::{GetCurrentPackageFamilyName, PACKAGE_FAMILY_NAME_MAX_LENGTH},
    };

    pub(super) fn family_name() -> Option<String> {
        // The maximum length excludes the terminating null.
        let mut buffer = [0u16; PACKAGE_FAMILY_NAME_MAX_LENGTH as usize + 1];
        let mut length = buffer.len() as u32;
        let status = unsafe { GetCurrentPackageFamilyName(&mut length, buffer.as_mut_ptr()) };
        match status {
            ERROR_SUCCESS => {
                // `length` counts the terminating null.
                let name = buffer.get(..(length as usize).checked_sub(1)?)?;
                String::from_utf16(name).ok()
            }
            APPMODEL_ERROR_NO_PACKAGE => None,
            // No other error is documented. Answering "no package" keeps the
            // behaviour of the unpackaged install: a working but versioned path.
            _ => None,
        }
    }

    #[test]
    fn a_test_process_has_no_package() {
        assert_eq!(family_name(), None);
    }
}
