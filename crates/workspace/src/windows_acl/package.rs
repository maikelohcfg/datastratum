//! The package-specific capability on Windows' virtualized app data folders.
use super::matches_sid;
use std::path::Path;
use windows_sys::Win32::Security::{INHERITED_ACE, PSID};

// Virtualized LocalAppData inherits a full-control ACE for the package's own
// capability (S-1-15-3 plus the seven package-family subauthorities). Derive
// the exact value from Windows' process identity, never from a path or the ACL.
fn package_capability(family: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    if family.is_empty() || !family.is_ascii() {
        return None;
    }
    let utf16 = family
        .to_ascii_lowercase()
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let mut sid = String::from("S-1-15-3");
    for word in Sha256::digest(utf16).chunks_exact(4).take(7) {
        write!(sid, "-{}", u32::from_le_bytes(word.try_into().ok()?)).ok()?;
    }
    Some(sid)
}

fn current_package_capability() -> Option<&'static str> {
    use std::sync::OnceLock;
    use windows_sys::Win32::Storage::Packaging::Appx::{
        GetCurrentPackageFamilyName, PACKAGE_FAMILY_NAME_MAX_LENGTH,
    };
    static CAPABILITY: OnceLock<Option<String>> = OnceLock::new();
    CAPABILITY
        .get_or_init(|| {
            let mut name = [0u16; PACKAGE_FAMILY_NAME_MAX_LENGTH as usize + 1];
            let mut len = name.len() as u32;
            if unsafe { GetCurrentPackageFamilyName(&mut len, name.as_mut_ptr()) } != 0 {
                return None;
            }
            let family = name.get(..len as usize)?.strip_suffix(&[0])?;
            package_capability(&String::from_utf16(family).ok()?)
        })
        .as_deref()
}

pub(super) fn matches_ancestor(path: &Path, flags: u32, sid: PSID) -> bool {
    package_ancestor(path, flags, sid, current_package_capability())
}

fn package_ancestor(path: &Path, flags: u32, sid: PSID, capability: Option<&str>) -> bool {
    if !capability.is_some_and(|expected| matches_sid(sid, expected)) {
        return false;
    }
    // Resolve known folders via Windows, as Tauri does. Restrict the package
    // grant to the current user's virtualized AppData boundary. Never trust
    // the same SID on a different directory or the parent of a redirected root.
    let Some(local) = dirs::data_local_dir() else {
        return false;
    };
    let target = match flags {
        INHERITED_ACE => local,
        0 => {
            let Some(home) = dirs::home_dir() else {
                return false;
            };
            let parent = home.join("AppData");
            if local != parent.join("Local") {
                return false;
            }
            parent
        }
        _ => return false,
    };
    // TEMP can use a short spelling of the account directory. Both spellings
    // must resolve to the same folder. The caller still rejects reparse points.
    path == target
        || target.canonicalize().is_ok_and(|canonical| {
            path == canonical
                || path
                    .canonicalize()
                    .is_ok_and(|resolved| resolved == canonical)
        })
}

#[cfg(test)]
mod tests {
    use super::super::Local;
    use super::*;
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;

    #[test]
    fn only_the_installed_family_at_the_users_app_data_boundary_matches() {
        // The inherited capability observed on the registered Windows package.
        let family = "MaikelOrtegaHernndez.DataStratum_9d6gfxdkfvwf4";
        let observed =
            "S-1-15-3-3692294779-1845255367-3945717579-1538557636-4191839540-172198395-1862717987";
        let capability = package_capability(family);
        let expected = capability.as_deref();
        assert_eq!(expected, Some(observed));
        let encoded: Vec<u16> = observed.encode_utf16().chain(Some(0)).collect();
        let mut sid = std::ptr::null_mut();
        assert_ne!(
            unsafe { ConvertStringSidToSidW(encoded.as_ptr(), &mut sid) },
            0
        );
        let _allocation = Local(sid);
        let local = dirs::data_local_dir().unwrap();
        let unrelated = tempfile::tempdir().unwrap();
        assert!(package_ancestor(&local, INHERITED_ACE, sid, expected));
        assert!(package_ancestor(
            &local.canonicalize().unwrap(),
            INHERITED_ACE,
            sid,
            expected
        ));
        assert!(!package_ancestor(
            unrelated.path(),
            INHERITED_ACE,
            sid,
            expected
        ));
        assert!(!package_ancestor(&local, 0, sid, expected));
        assert!(!package_ancestor(unrelated.path(), 0, sid, expected));
        let parent = dirs::home_dir().unwrap().join("AppData");
        if local == parent.join("Local") {
            assert!(package_ancestor(&parent, 0, sid, expected));
            assert!(!package_ancestor(&parent, INHERITED_ACE, sid, expected));
            assert!(!package_ancestor(&parent, 0, sid, None));
        }
        assert!(!package_ancestor(&local, INHERITED_ACE, sid, None));
        let other = package_capability("AnotherFamily_9d6gfxdkfvwf4");
        assert!(!package_ancestor(
            &local,
            INHERITED_ACE,
            sid,
            other.as_deref()
        ));
    }
}
