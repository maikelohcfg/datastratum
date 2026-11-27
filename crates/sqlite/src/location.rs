use crate::platform::{self, Id};
use crate::{Error, Failure, Intent};
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

pub(crate) struct Location {
    pub display: PathBuf,
    pub target: PathBuf,
    pub parent: File,
    parent_id: Id,
    state: PathBuf,
    #[cfg(windows)]
    _ancestors: Vec<File>,
}

fn resolved_state(path: &Path) -> Result<PathBuf, Error> {
    match fs::canonicalize(path) {
        Ok(path) => Ok(path),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let parent = path.parent().ok_or(Failure::Unavailable)?;
            Ok(resolved_state(parent)?.join(path.file_name().ok_or(Failure::Unavailable)?))
        }
        Err(e) => Err(e.into()),
    }
}

// Journals and private session entries can disappear between enumeration and
// inspection. Only absence is optional; other filesystem failures propagate.
fn if_present<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        #[cfg(windows)]
        Err(e)
            if e.raw_os_error()
                == Some(windows_sys::Win32::Foundation::ERROR_DELETE_PENDING as i32) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

// A link outside the protected tree can still identify a private database,
// journal, or other state. Only multiply-linked files need a tree walk.
fn private_id(root: &Path, id: Id) -> Result<bool, Error> {
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        let Some(entries) = if_present(fs::read_dir(dir))? else {
            continue;
        };
        for entry in entries {
            let Some(entry) = if_present(entry)? else {
                continue;
            };
            let Some(ty) = if_present(entry.file_type())? else {
                continue;
            };
            if ty.is_dir() {
                dirs.push(entry.path());
            }
            if ty.is_file()
                && if_present(platform::at_path(&entry.path()))?.is_some_and(|file| file.id == id)
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

const SIDECARS: [&str; 3] = ["-journal", "-wal", "-shm"];

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_owned();
    value.push(suffix);
    PathBuf::from(value)
}

// Private stores live at the root of the state directory. If one of those
// entries is a symlink, its resolved database and SQLite sidecars are private too.
fn private_target(state: &Path, path: &Path) -> Result<bool, Error> {
    let Some(entries) = if_present(fs::read_dir(state))? else {
        return Ok(false);
    };
    for entry in entries {
        let Some(entry) = if_present(entry)? else {
            continue;
        };
        if !if_present(entry.file_type())?.is_some_and(|ty| ty.is_symlink()) {
            continue;
        }
        let target = match fs::canonicalize(entry.path()) {
            Ok(target) => target,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        if path.starts_with(&target)
            || SIDECARS
                .iter()
                .any(|suffix| with_suffix(&target, suffix) == path)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn protect(path: &Path, state: &Path) -> Result<(), Error> {
    if path.starts_with(state) {
        return Err(Failure::Protected.into());
    }
    let root = match platform::at_path(state) {
        Ok(root) => root,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if private_target(state, path)? {
        return Err(Failure::Protected.into());
    }
    // Also catches case aliases and alternative names for the state directory.
    for ancestor in path.ancestors().skip(1) {
        if platform::at_path(ancestor)?.id == root.id {
            return Err(Failure::Protected.into());
        }
    }
    match platform::at_path(path) {
        Ok(file) if file.id == root.id || (file.links > 1 && private_id(state, file.id)?) => {
            Err(Failure::Protected.into())
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

impl Location {
    pub fn capture(display: &Path, state: &Path, intent: Intent) -> Result<Self, Error> {
        if !display.is_absolute() || !state.is_absolute() {
            return Err(Failure::Invalid.into());
        }
        let filename = display.file_name().ok_or(Failure::Invalid)?;
        #[cfg(windows)]
        if display.to_str().is_none() || filename.to_string_lossy().contains(':') {
            return Err(Failure::Invalid.into());
        }
        let parent = fs::canonicalize(display.parent().ok_or(Failure::Invalid)?)?;
        let state_now = resolved_state(state)?;
        protect(display, &state_now)?;
        let target = match intent {
            Intent::Open => fs::canonicalize(display)?,
            Intent::Create => parent.join(filename),
        };
        #[cfg(windows)]
        if target.to_str().is_none() {
            return Err(Failure::Invalid.into());
        }
        protect(&target, &state_now)?;
        let parent_path = target.parent().ok_or(Failure::Invalid)?;
        #[cfg(windows)]
        let ancestors = parent_path
            .ancestors()
            .skip(1)
            .map(platform::directory)
            .collect::<std::io::Result<Vec<_>>>()?;
        let parent = platform::directory(parent_path)?;
        let parent_id = platform::at_file(&parent)?.id;
        let loc = Self {
            display: display.to_owned(),
            target,
            parent,
            parent_id,
            state: state.to_owned(),
            #[cfg(windows)]
            _ancestors: ancestors,
        };
        loc.verify(intent)?;
        Ok(loc)
    }

    pub fn verify(&self, intent: Intent) -> Result<(), Error> {
        let actual_parent = self.target.parent().ok_or(Failure::Changed)?;
        if platform::at_path(actual_parent)?.id != self.parent_id {
            return Err(Failure::Changed.into());
        }
        let state = resolved_state(&self.state)?;
        protect(&self.target, &state)?;
        match intent {
            Intent::Create => {
                let displayed_parent = self.display.parent().ok_or(Failure::Changed)?;
                if platform::at_path(displayed_parent)?.id != self.parent_id {
                    return Err(Failure::Changed.into());
                }
                match fs::symlink_metadata(&self.target) {
                    Ok(_) => return Err(Failure::Occupied.into()),
                    Err(e) if e.kind() == ErrorKind::NotFound => (),
                    Err(e) => return Err(e.into()),
                }
            }
            Intent::Open => {
                if fs::canonicalize(&self.display)? != self.target {
                    return Err(Failure::Changed.into());
                }
                if platform::at_path(&self.target)?.links > 1 {
                    return Err(Failure::MultipleLinks.into());
                }
                if !fs::metadata(&self.target)?.is_file() {
                    return Err(Failure::Invalid.into());
                }
            }
        }
        for suffix in SIDECARS {
            let name = with_suffix(&self.target, suffix);
            let sidecar = name.as_path();
            let Some(regular_single_link) = if_present(platform::regular_single_link(sidecar))?
            else {
                continue;
            };
            // The main file's parent was already checked. A sidecar can still
            // be the target of a symlink from private storage or a linked file.
            if !regular_single_link || private_target(&state, sidecar)? {
                return Err(Failure::Protected.into());
            }
            if intent == Intent::Create {
                return Err(Failure::Occupied.into());
            }
        }
        Ok(())
    }
}
