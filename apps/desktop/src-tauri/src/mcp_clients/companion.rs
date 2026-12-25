//! The companion path that DataStratum gives assistants.
//!
//! An unpackaged install gives the companion beside the desktop executable,
//! as before. A packaged (Microsoft Store) install lives in
//! `C:\Program Files\WindowsApps\<package>_<version>_…`, a folder that changes
//! with every update, so it gives the package's execution alias instead.
//! The path is only shown or written for the operator: it never identifies,
//! recognises or trusts a client.

use std::path::{Path, PathBuf};

/// The alias name declared in `scripts/release/msix.py`.
const ALIAS: &str = "datastratum-mcp.exe";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) path: PathBuf,
    /// An execution alias is a reparse point that opening it cannot follow,
    /// so its presence is read without following it.
    alias: bool,
}

impl Candidate {
    fn present(&self) -> bool {
        if self.alias {
            self.path
                .symlink_metadata()
                .is_ok_and(|info| info.is_file())
        } else {
            self.path.is_file()
        }
    }
}

/// Where the companion may be, most specific first.
///
/// `package` is the package family name, `None` when the desktop is not
/// packaged. `local` is `%LOCALAPPDATA%`. Windows keeps each package's aliases
/// in `Microsoft\WindowsApps\<family name>`, and also puts the alias directly
/// in `Microsoft\WindowsApps`, which is on `PATH`.
pub(super) fn candidates(
    installed: &Path,
    package: Option<&str>,
    local: Option<&Path>,
) -> Vec<Candidate> {
    let Some(family) = package else {
        let name = format!("datastratum-mcp{}", std::env::consts::EXE_SUFFIX);
        return vec![Candidate {
            path: installed.join(name),
            alias: false,
        }];
    };
    let family_is_one_name = !family.is_empty()
        && family != "."
        && family != ".."
        && family
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    let Some(aliases) = local
        .filter(|local| local.is_absolute())
        .map(|local| local.join("Microsoft").join("WindowsApps"))
    else {
        // A packaged desktop never gives the versioned install folder.
        return Vec::new();
    };
    let mut found = Vec::new();
    if family_is_one_name {
        found.push(Candidate {
            path: aliases.join(family).join(ALIAS),
            alias: true,
        });
    }
    found.push(Candidate {
        path: aliases.join(ALIAS),
        alias: true,
    });
    found
}

/// The installed companion for this process, if one is present.
pub(super) fn installed() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    candidates(
        exe.parent()?,
        datastratum_desktop_native::package::family_name().as_deref(),
        local.as_deref(),
    )
    .into_iter()
    .find(Candidate::present)
    .map(|candidate| candidate.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAMILY: &str = "Example.DataStratum_0123456789abc";

    /// An absolute path on every platform: `/x` has no drive on Windows.
    fn absolute(path: &str) -> PathBuf {
        std::env::temp_dir().join(path)
    }

    fn paths(found: Vec<Candidate>) -> Vec<PathBuf> {
        found.into_iter().map(|c| c.path).collect()
    }

    #[test]
    fn an_unpackaged_install_gives_the_companion_beside_the_desktop() {
        let installed = &absolute("datastratum");
        let local = &absolute("Local");
        let name = format!("datastratum-mcp{}", std::env::consts::EXE_SUFFIX);
        for local in [None, Some(local.as_path())] {
            assert_eq!(
                candidates(installed, None, local),
                [Candidate {
                    path: installed.join(&name),
                    alias: false
                }]
            );
        }
    }

    #[test]
    fn a_packaged_install_gives_its_aliases_and_never_the_versioned_folder() {
        let installed = &absolute("WindowsApps/Example.DataStratum_1.1.0.0_x64__0123456789abc");
        let local = &absolute("Local");
        let aliases = local.join("Microsoft").join("WindowsApps");
        let found = candidates(installed, Some(FAMILY), Some(local));
        assert!(
            found
                .iter()
                .all(|c| c.alias && !c.path.starts_with(installed))
        );
        assert_eq!(
            paths(found),
            [aliases.join(FAMILY).join(ALIAS), aliases.join(ALIAS)]
        );
    }

    #[test]
    fn a_family_name_that_is_not_one_path_name_is_not_joined() {
        let local = &absolute("Local");
        let shared = local.join("Microsoft").join("WindowsApps").join(ALIAS);
        for family in ["", ".", "..", "a/b", r"a\b", "../x", "a b", "a:b"] {
            assert_eq!(
                paths(candidates(Path::new("/i"), Some(family), Some(local))),
                std::slice::from_ref(&shared),
                "{family:?}"
            );
        }
    }

    #[test]
    fn a_packaged_install_without_an_absolute_local_folder_gives_nothing() {
        for local in [None, Some(Path::new("relative/Local"))] {
            assert_eq!(candidates(Path::new("/i"), Some(FAMILY), local), []);
        }
    }

    #[test]
    fn the_first_present_candidate_is_given() {
        let root = tempfile::tempdir().unwrap();
        let aliases = root.path().join("Microsoft").join("WindowsApps");
        std::fs::create_dir_all(aliases.join(FAMILY)).unwrap();
        let find = || {
            candidates(root.path(), Some(FAMILY), Some(root.path()))
                .into_iter()
                .find(Candidate::present)
                .map(|c| c.path)
        };
        assert_eq!(find(), None);
        std::fs::write(aliases.join(ALIAS), b"").unwrap();
        assert_eq!(find(), Some(aliases.join(ALIAS)));
        std::fs::write(aliases.join(FAMILY).join(ALIAS), b"").unwrap();
        assert_eq!(find(), Some(aliases.join(FAMILY).join(ALIAS)));
        // A folder of that name is not a companion.
        std::fs::remove_file(aliases.join(FAMILY).join(ALIAS)).unwrap();
        std::fs::create_dir(aliases.join(FAMILY).join(ALIAS)).unwrap();
        assert_eq!(find(), Some(aliases.join(ALIAS)));
    }
}
