//! The Codex executable DataStratum may start. It is found natively, in standard installation
//! locations and on the application's PATH, or chosen by the operator in the native file dialog.
//! Either way it must be a regular executable that no other account can replace: the file, its
//! folder and the folders above them are checked. On Windows the npm launcher `codex.cmd` is
//! resolved to the Codex executable it would run, which is then started directly, never through
//! `cmd.exe`. Only metadata is read, plus at most 8 KiB of an npm launcher.
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The executable that is started.
pub(super) const EXECUTABLE: &str = if cfg!(windows) { "codex.exe" } else { "codex" };
/// The npm launcher on Windows, resolved to the executable it runs.
const NPM_LAUNCHER: &str = "codex.cmd";
/// npm's platform package and Rust target for the Codex executable on this architecture.
const NPM_PLATFORM: (&str, &str) = if cfg!(target_arch = "aarch64") {
    ("codex-win32-arm64", "aarch64-pc-windows-msvc")
} else {
    ("codex-win32-x64", "x86_64-pc-windows-msvc")
};
const LAUNCHER_LIMIT: u64 = 8 * 1024;

/// Why a candidate cannot be started.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Problem {
    /// Nothing usable at this path.
    Absent,
    /// A Codex installation that DataStratum refuses, with the reason shown to the operator.
    Refused(String),
}

impl Problem {
    pub(super) fn message(self) -> String {
        match self {
            Problem::Absent => format!(
                "Choose the Codex executable, a regular file named {}.",
                if cfg!(windows) {
                    "codex.exe or codex.cmd"
                } else {
                    "codex that you may run"
                }
            ),
            Problem::Refused(message) => message,
        }
    }
}

/// Where Codex is looked for.
pub(super) struct Places {
    pub home: Option<PathBuf>,
    /// `%APPDATA%`, where npm puts global launchers on Windows.
    pub app_data: Option<PathBuf>,
    pub path: Option<OsString>,
}

impl Places {
    pub(super) fn current() -> Self {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        Self {
            home: home.map(PathBuf::from),
            app_data: std::env::var_os("APPDATA")
                .filter(|_| cfg!(windows))
                .map(PathBuf::from),
            path: std::env::var_os("PATH"),
        }
    }

    fn directories(&self) -> Vec<PathBuf> {
        let mut directories = vec![];
        if let Some(home) = &self.home {
            directories.push(home.join(".local").join("bin"));
            directories.push(home.join(".cargo").join("bin"));
        }
        if let Some(app_data) = &self.app_data {
            directories.push(app_data.join("npm"));
        }
        #[cfg(unix)]
        directories.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
        if let Some(path) = &self.path {
            directories.extend(std::env::split_paths(path).filter(|p| p.is_absolute()));
        }
        directories
    }
}

/// A Codex executable that passed the checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Launch {
    /// The path as found or chosen, which a saved provider names. It stays the same when an
    /// update moves the release a link points to.
    pub path: PathBuf,
    /// The canonical file that was checked, which is what is started. Swapping a symbolic link
    /// on the way after the check cannot change it.
    pub start: PathBuf,
}

/// The detected executable, and why an earlier candidate was refused.
pub(super) struct Found {
    pub executable: Option<Launch>,
    pub refusal: Option<String>,
}

pub(super) fn find(places: &Places) -> Found {
    let names: &[&str] = if cfg!(windows) {
        &[EXECUTABLE, NPM_LAUNCHER]
    } else {
        &[EXECUTABLE]
    };
    let mut refusal = None;
    for directory in places.directories() {
        for name in names {
            match launchable(&directory.join(name)) {
                Ok(executable) => {
                    return Found {
                        executable: Some(executable),
                        refusal,
                    };
                }
                Err(Problem::Refused(message)) => {
                    refusal.get_or_insert(message);
                }
                Err(Problem::Absent) => {}
            }
        }
    }
    Found {
        executable: None,
        refusal,
    }
}

/// The executable to start for a Codex file that detection or the operator named.
pub(super) fn launchable(path: &Path) -> Result<Launch, Problem> {
    launchable_for(path, cfg!(windows))
}

fn launchable_for(path: &Path, windows: bool) -> Result<Launch, Problem> {
    let name = path.file_name().and_then(OsStr::to_str);
    let executable_name = if windows { "codex.exe" } else { "codex" };
    if !path.is_absolute() {
        return Err(Problem::Absent);
    }
    let executable = match name {
        Some(n) if n == executable_name => path.to_owned(),
        Some(NPM_LAUNCHER) if windows => npm_executable(path)?,
        _ => return Err(Problem::Absent),
    };
    if executable.file_name().and_then(OsStr::to_str) != Some(executable_name)
        || !runnable(&executable)
    {
        return Err(Problem::Absent);
    }
    let start = std::fs::canonicalize(&executable).map_err(|_| Problem::Absent)?;
    if !runnable(&start) {
        return Err(Problem::Absent);
    }
    for named in [path, executable.as_path(), start.as_path()] {
        if let Some(open) = exposed(named) {
            return Err(Problem::Refused(format!(
                "DataStratum did not use the Codex CLI at {} because another account can change {}. Remove write access for other users and groups, or choose a Codex executable in a protected location.",
                path.display(),
                open.display()
            )));
        }
    }
    Ok(Launch {
        path: executable,
        start,
    })
}

/// A regular file the user may execute.
fn runnable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    let executable = std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o111 != 0;
    #[cfg(not(unix))]
    let executable = true;
    metadata.is_file() && executable
}

/// The Codex executable an npm `codex.cmd` launcher runs. npm writes the launcher next to its
/// `node_modules` folder; it starts Node with `@openai/codex/bin/codex.js`, which runs the
/// executable from the platform package. DataStratum starts that executable itself.
pub(super) fn npm_executable(launcher: &Path) -> Result<PathBuf, Problem> {
    let refused = || {
        Problem::Refused(format!(
            "{} is not an npm Codex launcher DataStratum can resolve. Choose codex.exe from the Codex installation instead.",
            launcher.display()
        ))
    };
    let metadata = std::fs::metadata(launcher).map_err(|_| Problem::Absent)?;
    if !metadata.is_file() {
        return Err(Problem::Absent);
    }
    if metadata.len() > LAUNCHER_LIMIT {
        return Err(refused());
    }
    let text = std::fs::read(launcher).map_err(|_| Problem::Absent)?;
    let text = String::from_utf8_lossy(&text).to_ascii_lowercase();
    if !text.contains(r#""%dp0%\node_modules\@openai\codex\bin\codex.js""#) {
        return Err(refused());
    }
    let directory = launcher.parent().ok_or_else(refused)?;
    let modules = directory.join("node_modules").join("@openai");
    let package = modules.join("codex");
    let (platform, target) = NPM_PLATFORM;
    let vendor = |root: PathBuf| {
        root.join("vendor")
            .join(target)
            .join("bin")
            .join("codex.exe")
    };
    [
        vendor(package.join("node_modules").join("@openai").join(platform)),
        vendor(modules.join(platform)),
        vendor(package.clone()),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .ok_or_else(|| {
        Problem::Refused(format!(
            "The npm Codex launcher at {} has no Codex executable for this computer. Reinstall Codex with npm, or choose codex.exe.",
            launcher.display()
        ))
    })
}

/// The first of this file, its folder and the folders above them, after symbolic links are
/// resolved, that an account other than the user, an administrator or the system can change.
/// `Some(path)` also when the location cannot be checked.
fn exposed(path: &Path) -> Option<PathBuf> {
    let canonical = match std::fs::canonicalize(path) {
        Ok(canonical) => canonical,
        Err(_) => return Some(path.to_owned()),
    };
    if let Some(open) = platform::exposed(&canonical) {
        return Some(open);
    }
    // A link in another folder is replaced by changing that folder.
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        let parent = path.parent().and_then(|p| std::fs::canonicalize(p).ok());
        let Some(parent) = parent else {
            return Some(path.to_owned());
        };
        return platform::exposed(&parent);
    }
    None
}

#[cfg(unix)]
mod platform {
    use std::ffi::CStr;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    /// Each element of a canonical path must belong to the user or root and be writable by no
    /// one else. A shared folder with the sticky bit above the executable's own folder is
    /// accepted: others cannot replace entries in it, and the next element's owner is checked.
    pub(super) fn exposed(canonical: &Path) -> Option<PathBuf> {
        // SAFETY: geteuid has no preconditions.
        let user = unsafe { libc::geteuid() };
        for (depth, element) in canonical.ancestors().enumerate() {
            let Ok(metadata) = std::fs::metadata(element) else {
                return Some(element.to_owned());
            };
            let mode = metadata.mode();
            let shared = mode & 0o002 != 0
                || (mode & 0o020 != 0
                    && !administrators(metadata.gid())
                    && !private_group(metadata.gid(), user));
            // Codex itself never lives directly in a shared folder such as /tmp.
            let sticky = depth > 1 && mode & 0o1000 != 0;
            if (metadata.uid() != 0 && metadata.uid() != user) || (shared && !sticky) {
                return Some(element.to_owned());
            }
        }
        None
    }

    /// Root's group (gid 0, `wheel` or `root`), and on macOS `admin` (gid 80), whose members can
    /// already replace the root-owned files this check trusts. Homebrew's folders on Apple
    /// Silicon are group-writable by `admin`. Gid 0 is assumed to hold no member but root.
    fn administrators(gid: libc::gid_t) -> bool {
        gid == 0 || (cfg!(target_os = "macos") && gid == 80)
    }

    /// A user private group: named after the user and with no other members.
    fn private_group(gid: libc::gid_t, uid: libc::uid_t) -> bool {
        let mut buffer = vec![0 as libc::c_char; 16 * 1024];
        // SAFETY: the reentrant lookups write into `buffer`, which outlives every pointer read.
        unsafe {
            let mut user: libc::passwd = std::mem::zeroed();
            let mut found = std::ptr::null_mut();
            if libc::getpwuid_r(
                uid,
                &mut user,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            ) != 0
                || found.is_null()
                || user.pw_name.is_null()
            {
                return false;
            }
            let name = CStr::from_ptr(user.pw_name).to_bytes().to_vec();
            let mut group: libc::group = std::mem::zeroed();
            let mut found = std::ptr::null_mut();
            let mut members = vec![0 as libc::c_char; 64 * 1024];
            if libc::getgrgid_r(
                gid,
                &mut group,
                members.as_mut_ptr(),
                members.len(),
                &mut found,
            ) != 0
                || found.is_null()
                || group.gr_name.is_null()
                || CStr::from_ptr(group.gr_name).to_bytes() != name
            {
                return false;
            }
            let mut member = group.gr_mem;
            while !member.is_null() && !(*member).is_null() {
                if CStr::from_ptr(*member).to_bytes() != name {
                    return false;
                }
                member = member.add(1);
            }
            true
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{addr_of, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetTokenInformation, INHERIT_ONLY_ACE, IsValidSid, IsWellKnownSid,
        OWNER_SECURITY_INFORMATION, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser,
        WinBuiltinAdministratorsSid, WinLocalSystemSid,
    };
    use windows_sys::Win32::System::SystemServices::{
        ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// Rights that replace an object or change who may: generic all and write, delete, change
    /// the DACL or owner, and delete a child.
    const REPLACE: u32 = 0x1000_0000 | 0x4000_0000 | 0x0001_0000 | 0x0004_0000 | 0x0008_0000 | 0x40;
    /// For the executable and its folder, also writing the file or adding a file or folder,
    /// such as a DLL Windows would load beside the executable.
    const WRITE: u32 = REPLACE | 0x2 | 0x4;
    const TRUSTED_INSTALLER: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

    /// The executable and its folder may grant no write access, and the folders above them no
    /// replacement rights, to anyone but the user, administrators, the system and the Windows
    /// installer, and each must be owned by one of them.
    pub(super) fn exposed(canonical: &Path) -> Option<PathBuf> {
        let Some(token) = token_user() else {
            return Some(canonical.to_owned());
        };
        // SAFETY: `token` holds a TOKEN_USER whose SID lives as long as `token`.
        let user = unsafe { (*token.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        canonical
            .ancestors()
            .enumerate()
            .find(|(depth, element)| !safe(element, user, if *depth < 2 { WRITE } else { REPLACE }))
            .map(|(_, element)| element.to_owned())
    }

    struct Local(*mut core::ffi::c_void);
    impl Drop for Local {
        fn drop(&mut self) {
            // SAFETY: the pointer was allocated by the Win32 call that returned it.
            unsafe {
                LocalFree(self.0);
            }
        }
    }

    fn token_user() -> Option<Vec<usize>> {
        // SAFETY: plain Win32 calls; the token handle is closed before returning.
        unsafe {
            let mut token = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let mut size = 0;
            GetTokenInformation(token, TokenUser, null_mut(), 0, &mut size);
            let mut data = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
            let ok = (size_of::<TOKEN_USER>() as u32..=16384).contains(&size)
                && GetTokenInformation(token, TokenUser, data.as_mut_ptr().cast(), size, &mut size)
                    != 0;
            CloseHandle(token);
            ok.then_some(data)
        }
    }

    fn trusted(sid: PSID, user: PSID) -> bool {
        // SAFETY: the SIDs come from a security descriptor or token that is still alive.
        !sid.is_null()
            && unsafe {
                IsValidSid(sid) != 0
                    && (EqualSid(sid, user) != 0
                        || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
                        || IsWellKnownSid(sid, WinLocalSystemSid) != 0
                        || installer(sid))
            }
    }

    fn installer(sid: PSID) -> bool {
        let mut raw = null_mut();
        // SAFETY: `raw` is freed by `Local` and read only up to its terminating NUL.
        unsafe {
            if ConvertSidToStringSidW(sid, &mut raw) == 0 {
                return false;
            }
            let _string = Local(raw.cast());
            TRUSTED_INSTALLER
                .encode_utf16()
                .chain(Some(0))
                .enumerate()
                .all(|(i, c)| *raw.add(i) == c)
        }
    }

    fn safe(path: &Path, user: PSID, rights: u32) -> bool {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let (mut owner, mut acl, mut descriptor) = (null_mut(), null_mut(), null_mut());
        // SAFETY: the descriptor is freed by `Local`; owner and DACL point into it.
        unsafe {
            if GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut descriptor,
            ) != 0
            {
                return false;
            }
            let _descriptor = Local(descriptor);
            // A missing DACL grants everyone full access.
            if acl.is_null() || !trusted(owner, user) {
                return false;
            }
            for i in 0..u32::from((*acl).AceCount) {
                let mut raw = null_mut();
                if GetAce(acl, i, &mut raw) == 0 || raw.is_null() {
                    return false;
                }
                let header = &*raw.cast::<ACE_HEADER>();
                if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0
                    || u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE
                {
                    continue;
                }
                if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE {
                    return false;
                }
                let ace = &*raw.cast::<ACCESS_ALLOWED_ACE>();
                let sid = addr_of!(ace.SidStart).cast_mut().cast();
                if ace.Mask & rights != 0 && !trusted(sid, user) {
                    return false;
                }
            }
            true
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use std::path::{Path, PathBuf};

    pub(super) fn exposed(canonical: &Path) -> Option<PathBuf> {
        Some(canonical.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(tempfile::TempDir);
    impl Scratch {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
                    .unwrap();
            }
            Self(directory)
        }
        fn path(&self) -> PathBuf {
            std::fs::canonicalize(self.0.path()).unwrap()
        }
    }

    fn file(path: &Path, contents: &str) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path.to_owned()
    }

    /// The launcher npm 10 writes for `npm install --global @openai/codex`.
    const NPM_CMD: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";

    fn vendor(root: &Path) -> PathBuf {
        let (_, target) = NPM_PLATFORM;
        root.join("vendor")
            .join(target)
            .join("bin")
            .join("codex.exe")
    }

    #[test]
    fn npm_launchers_resolve_to_the_codex_executable_they_run() {
        let scratch = Scratch::new();
        let npm = scratch.path().join("npm");
        let launcher = file(&npm.join("codex.cmd"), NPM_CMD);
        let package = npm.join("node_modules").join("@openai").join("codex");
        let (platform, _) = NPM_PLATFORM;
        // No executable yet: refused with a reason, never started through the launcher.
        assert!(matches!(
            npm_executable(&launcher),
            Err(Problem::Refused(_))
        ));
        // The package's own vendor folder, then a hoisted and a nested platform package.
        let own = file(&vendor(&package), "");
        assert_eq!(npm_executable(&launcher).unwrap(), own);
        let hoisted = file(
            &vendor(&npm.join("node_modules").join("@openai").join(platform)),
            "",
        );
        assert_eq!(npm_executable(&launcher).unwrap(), hoisted);
        let nested = file(
            &vendor(&package.join("node_modules").join("@openai").join(platform)),
            "",
        );
        assert_eq!(npm_executable(&launcher).unwrap(), nested);
        // Started directly: the resolved executable is what detection reports.
        assert_eq!(launchable_for(&launcher, true).unwrap().start, nested);
        assert_eq!(launchable_for(&nested, true).unwrap().start, nested);
        // Off Windows a launcher is not a Codex executable.
        assert_eq!(launchable_for(&launcher, false), Err(Problem::Absent));
    }

    #[test]
    fn other_batch_files_are_not_npm_codex_launchers() {
        let scratch = Scratch::new();
        let npm = scratch.path().join("npm");
        file(
            &vendor(&npm.join("node_modules").join("@openai").join("codex")),
            "",
        );
        for text in [
            "@echo off\r\ncalc.exe\r\n",
            // Another package's launcher, and a look-alike path outside the launcher's folder.
            "\"%dp0%\\node_modules\\@openai\\codex-evil\\bin\\codex.js\" %*",
            "\"C:\\elsewhere\\node_modules\\@openai\\codex\\bin\\codex.js\" %*",
        ] {
            let launcher = file(&npm.join("codex.cmd"), text);
            assert!(
                matches!(npm_executable(&launcher), Err(Problem::Refused(_))),
                "{text}"
            );
        }
        let oversized = format!("{NPM_CMD}{}", "REM\r\n".repeat(2000));
        let launcher = file(&npm.join("codex.cmd"), &oversized);
        assert!(matches!(
            npm_executable(&launcher),
            Err(Problem::Refused(_))
        ));
        // Upper-case drive and folder names in the launcher are the same reference.
        let launcher = file(
            &npm.join("codex.cmd"),
            &NPM_CMD.replace("@openai\\codex", "@OpenAI\\Codex"),
        );
        assert!(npm_executable(&launcher).is_ok());
        assert_eq!(
            npm_executable(&npm.join("missing.cmd")),
            Err(Problem::Absent)
        );
    }

    #[test]
    fn only_codex_named_regular_executables_are_launchable() {
        let scratch = Scratch::new();
        let codex = file(&scratch.path().join(EXECUTABLE), "");
        assert_eq!(launchable(&codex).unwrap().start, codex);
        let other = file(&scratch.path().join("not-codex"), "");
        assert_eq!(launchable(&other), Err(Problem::Absent));
        assert_eq!(launchable(Path::new(EXECUTABLE)), Err(Problem::Absent));
        let folder = scratch.path().join("folder").join(EXECUTABLE);
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(launchable(&folder), Err(Problem::Absent));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let plain = file(&scratch.path().join("plain").join("codex"), "");
            std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert_eq!(launchable(&plain), Err(Problem::Absent));
        }
    }

    #[cfg(unix)]
    #[test]
    fn codex_that_other_accounts_can_replace_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let set = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let scratch = Scratch::new();
        let bin = scratch.path().join("bin");
        let codex = file(&bin.join("codex"), "");
        assert_eq!(launchable(&codex).unwrap().start, codex);
        let refused = |reason: &Path| {
            let Err(Problem::Refused(message)) = launchable(&codex) else {
                panic!("not refused");
            };
            assert!(message.contains(&reason.display().to_string()), "{message}");
            assert!(message.contains("choose a Codex executable"), "{message}");
        };
        // The file, its folder or a folder above it, writable by other users.
        set(&codex, 0o757);
        refused(&codex);
        set(&codex, 0o755);
        set(&bin, 0o777);
        refused(&bin);
        set(&bin, 0o755);
        set(&scratch.path(), 0o777);
        refused(&scratch.path());
        // A sticky shared folder above, like /tmp, is accepted: others cannot replace our entry.
        set(&scratch.path(), 0o1777);
        assert_eq!(launchable(&codex).unwrap().start, codex);
        // A sticky folder holding the executable itself is not.
        set(&scratch.path(), 0o700);
        set(&bin, 0o1777);
        refused(&bin);
        set(&bin, 0o755);
        // A link is judged by its target and by the folder holding the link.
        let links = scratch.path().join("links");
        std::fs::create_dir(&links).unwrap();
        set(&links, 0o700);
        let link = links.join("codex");
        std::os::unix::fs::symlink(&codex, &link).unwrap();
        assert_eq!(
            launchable(&link).unwrap(),
            Launch {
                path: link.clone(),
                start: codex.clone()
            }
        );
        set(&links, 0o777);
        let Err(Problem::Refused(message)) = launchable(&link) else {
            panic!("link folder not checked");
        };
        assert!(message.contains(&links.display().to_string()));
        set(&links, 0o700);
        set(&bin, 0o777);
        assert!(matches!(launchable(&link), Err(Problem::Refused(_))));
        set(&bin, 0o755);
    }

    #[cfg(unix)]
    #[test]
    fn detection_skips_a_refused_codex_and_reports_why() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new();
        let open = scratch.path().join("open");
        let safe = scratch.path().join("safe");
        file(&open.join("codex"), "");
        let expected = file(&safe.join("codex"), "");
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        let places = |path: &[&Path]| Places {
            home: Some(scratch.path().join("home")),
            app_data: None,
            path: Some(std::env::join_paths(path).unwrap()),
        };
        // Standard locations come first; use a PATH that only names the scratch folders.
        let found = find(&places(&[&open, &safe]));
        if found.executable.as_ref().map(|l| l.path.as_path()) == Some(expected.as_path()) {
            assert!(found.refusal.unwrap().contains(&open.display().to_string()));
        } else {
            // A Codex in a standard location on this machine was found first.
            assert!(found.executable.is_some());
        }
        let found = find(&places(&[&open]));
        if found.executable.is_none() {
            assert!(
                found
                    .refusal
                    .unwrap()
                    .contains("another account can change")
            );
        }
        // Relative PATH entries are ignored.
        assert!(
            !places(&[Path::new("relative")])
                .directories()
                .contains(&PathBuf::from("relative"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_checked_canonical_file_is_started_not_a_link_on_the_way() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let scratch = Scratch::new();
        let real = file(&scratch.path().join("real").join("codex"), "");
        let open = scratch.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        // A folder link inside a folder anyone can change: open/sub -> real.
        symlink(real.parent().unwrap(), open.join("sub")).unwrap();
        let through = open.join("sub").join("codex");
        let launch = launchable(&through).unwrap();
        assert_eq!((launch.path, launch.start), (through, real.clone()));
        // A chain through such a folder: safe/codex -> open/hop -> real/codex.
        let safe = scratch.path().join("safe");
        std::fs::create_dir(&safe).unwrap();
        symlink(&real, open.join("hop")).unwrap();
        symlink(open.join("hop"), safe.join("codex")).unwrap();
        let launch = launchable(&safe.join("codex")).unwrap();
        assert_eq!(launch.start, real);
        // What is started has no link left to swap.
        assert_eq!(std::fs::canonicalize(&launch.start).unwrap(), launch.start);
    }

    #[cfg(unix)]
    #[test]
    fn folders_writable_by_root_or_administrator_groups_are_accepted() {
        use std::os::unix::fs::{PermissionsExt, chown};
        let scratch = Scratch::new();
        let bin = scratch.path().join("bin");
        let codex = file(&bin.join("codex"), "");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o775)).unwrap();
        // Homebrew on Apple Silicon: `drwxrwxr-x <user>:admin`. Elsewhere, root's group.
        let administrators = if cfg!(target_os = "macos") { 80 } else { 0 };
        // A group that is neither: `staff` on macOS, `daemon` on Linux.
        let other = if cfg!(target_os = "macos") { 20 } else { 1 };
        match chown(&bin, None, Some(other)) {
            Ok(()) => assert!(matches!(launchable(&codex), Err(Problem::Refused(_)))),
            Err(e) => eprintln!("skipped the other-group case: {e}"),
        }
        match chown(&bin, None, Some(administrators)) {
            Ok(()) => assert_eq!(launchable(&codex).unwrap().start, codex),
            Err(e) => eprintln!("skipped the administrator-group case: {e}"),
        }
    }
}
