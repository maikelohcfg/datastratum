//! The decision and the installation ID, kept in `usage-statistics.json` in the private
//! state directory. The ID exists only while the decision is on: it is made from the
//! operating system's random source when sharing is turned on, replaced on reset and
//! deleted when sharing is turned off. Nothing about this computer or person goes into it.

use datastratum_core::UsageDecision;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub(super) const FILE: &str = "usage-statistics.json";
const VERSION: u8 = 2;
/// The name prefix of the temporary files written on the way to `FILE`. Only regular files
/// with this prefix are ever removed from the state folder: a crash between writing and
/// renaming leaves one behind, and it may hold an ID.
const TEMPORARY: &str = ".usage-statistics-";

#[cfg(test)]
thread_local! {
    /// Makes `save` fail on this thread, to test what a failed save leaves behind.
    pub(super) static FAIL_SAVES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Makes removing the file fail on this thread as well.
    pub(super) static FAIL_REMOVES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stored {
    version: u8,
    decision: UsageDecision,
    /// The random installation ID, present exactly while the decision is on.
    id: Option<Uuid>,
}

/// Debug output never shows the ID, so a log line or a failed assertion cannot carry it.
impl std::fmt::Debug for Stored {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stored")
            .field("version", &self.version)
            .field("decision", &self.decision)
            .field("id", &self.id.map(|_| "<installation id>"))
            .finish()
    }
}

impl Default for Stored {
    fn default() -> Self {
        Self {
            version: VERSION,
            decision: UsageDecision::Undecided,
            id: None,
        }
    }
}

/// The operating system's random source could not be read; nothing changed.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct NoRandom;

/// A new installation ID: a version 4 UUID whose 122 random bits come straight from the
/// operating system's random source, never from anything about this computer or person.
fn new_id() -> Result<Uuid, NoRandom> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| NoRandom)?;
    Ok(uuid::Builder::from_random_bytes(bytes).into_uuid())
}

impl Stored {
    /// Reads the file. A missing, unreadable or unknown file, or one whose ID does not
    /// match its decision, is undecided, so the first-launch question returns rather than
    /// anything being sent.
    pub fn load(path: &Path) -> Self {
        if let Some(directory) = path.parent() {
            remove_leftovers(directory);
        }
        std::fs::read(path)
            .ok()
            .filter(|bytes| bytes.len() <= 4 * 1024)
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .filter(|stored| stored.version == VERSION && stored.consistent())
            .unwrap_or_default()
    }

    fn consistent(&self) -> bool {
        match self.decision {
            UsageDecision::On => self.id.is_some_and(|id| id.get_version_num() == 4),
            UsageDecision::Undecided | UsageDecision::Off => self.id.is_none(),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        #[cfg(test)]
        if FAIL_SAVES.with(std::cell::Cell::get) {
            return Err(std::io::Error::other("save failed for the test"));
        }
        let directory = path
            .parent()
            .ok_or_else(|| std::io::Error::other("no parent"))?;
        crate::private_state::private_dir(directory)?;
        remove_leftovers(directory);
        let mut file = tempfile::Builder::new()
            .prefix(TEMPORARY)
            .suffix(".tmp")
            .tempfile_in(directory)?;
        serde_json::to_writer(&mut file, self)?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|error| error.error)?;
        sync_directory(directory);
        Ok(())
    }

    /// Removes the file, so the next launch is undecided and asks again. A file that is
    /// already gone counts as removed.
    pub fn forget(path: &Path) -> std::io::Result<()> {
        #[cfg(test)]
        if FAIL_REMOVES.with(std::cell::Cell::get) {
            return Err(std::io::Error::other("removal failed for the test"));
        }
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        if let Some(directory) = path.parent() {
            remove_leftovers(directory);
            sync_directory(directory);
        }
        Ok(())
    }

    pub fn decision(&self) -> UsageDecision {
        self.decision
    }

    pub fn id(&self) -> Option<Uuid> {
        self.id
    }

    /// Records the decision. Turning on makes a new ID unless one is in use; anything
    /// else deletes it. Returns whether a new ID was made.
    pub fn decide(&mut self, decision: UsageDecision) -> Result<bool, NoRandom> {
        if decision != UsageDecision::On {
            self.decision = decision;
            self.id = None;
            return Ok(false);
        }
        if self.decision == UsageDecision::On && self.id.is_some() {
            return Ok(false);
        }
        self.id = Some(new_id()?);
        self.decision = decision;
        Ok(true)
    }

    /// Replaces the ID with a new, unrelated one. Only while on.
    pub fn reset(&mut self) -> Result<bool, NoRandom> {
        if self.decision != UsageDecision::On {
            return Ok(false);
        }
        self.id = Some(new_id()?);
        Ok(true)
    }
}

pub(super) fn path(directory: &Path) -> PathBuf {
    directory.join(FILE)
}

/// Removes temporary files a crash left between writing and renaming. Only regular files
/// named with this module's own prefix are touched; nothing else in the folder is read.
fn remove_leftovers(directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(TEMPORARY))
            && entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Makes a rename or removal durable on Unix, so a power loss cannot bring back an earlier
/// file. Elsewhere the system offers no portable way to sync a folder.
fn sync_directory(directory: &Path) {
    #[cfg(unix)]
    if let Ok(folder) = std::fs::File::open(directory) {
        let _ = folder.sync_all();
    }
    #[cfg(not(unix))]
    let _ = directory;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file's ID as written, read without going through `Stored`.
    fn id_in_file(file: &Path) -> Option<String> {
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        value["id"].as_str().map(str::to_owned)
    }

    /// Every file in the folder whose bytes contain `id`.
    fn copies(directory: &Path, id: &str) -> Vec<String> {
        std::fs::read_dir(directory)
            .unwrap()
            .flatten()
            .filter(|entry| {
                std::fs::read(entry.path())
                    .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(id))
            })
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    }

    /// A temporary file a crash left between writing and renaming may hold an old ID. The
    /// next load, save or removal deletes it; files this module did not create are kept.
    #[test]
    fn leftover_temporary_files_are_removed() {
        let directory = tempfile::tempdir().unwrap();
        let file = path(directory.path());
        let leftover = directory.path().join(".usage-statistics-crashed.tmp");
        let other = directory.path().join(".tmpOther1");
        let neighbour = directory.path().join("usage-statistics-notes.tmp");
        let plant = || {
            std::fs::write(
                &leftover,
                r#"{"id":"6f1c2a52-6a77-4b7e-9d0e-2f7c1b9d3a10"}"#,
            )
            .unwrap()
        };
        std::fs::write(&other, "kept").unwrap();
        std::fs::write(&neighbour, "kept").unwrap();
        plant();
        assert_eq!(Stored::load(&file), Stored::default());
        assert!(!leftover.exists(), "load removes it");
        plant();
        Stored::default().save(&file).unwrap();
        assert!(!leftover.exists(), "save removes it");
        plant();
        Stored::forget(&file).unwrap();
        assert!(!leftover.exists(), "removal removes it");
        assert!(other.exists() && neighbour.exists());
    }

    /// After Off or a reset, no file in the state folder holds the old ID, even when a
    /// crash had left a temporary copy of it.
    #[test]
    fn off_and_reset_leave_no_copy_of_the_old_id() {
        for reset in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let file = path(directory.path());
            let mut stored = Stored::default();
            stored.decide(UsageDecision::On).unwrap();
            stored.save(&file).unwrap();
            let old = id_in_file(&file).unwrap();
            // What a crash between writing and renaming leaves behind.
            std::fs::write(
                directory.path().join(".usage-statistics-a1B2c3.tmp"),
                std::fs::read(&file).unwrap(),
            )
            .unwrap();
            if reset {
                stored.reset().unwrap();
            } else {
                stored.decide(UsageDecision::Off).unwrap();
            }
            stored.save(&file).unwrap();
            assert_eq!(
                copies(directory.path(), &old),
                Vec::<String>::new(),
                "reset: {reset}"
            );
        }
    }

    #[test]
    fn debug_output_never_shows_the_id() {
        let mut stored = Stored::default();
        stored.decide(UsageDecision::On).unwrap();
        let id = stored.id().unwrap().to_string();
        let shown = format!("{stored:?}");
        assert!(!shown.contains(&id) && shown.contains("<installation id>"));
    }

    #[test]
    fn a_missing_or_foreign_file_is_undecided() {
        let directory = tempfile::tempdir().unwrap();
        let file = path(directory.path());
        assert_eq!(Stored::load(&file), Stored::default());
        for foreign in [
            r#"{"version":2,"decision":"on","id":null}"#,
            r#"{"version":2,"decision":"off","id":"6f1c2a52-6a77-4b7e-9d0e-2f7c1b9d3a10"}"#,
            // A time-based ID is refused: only random version 4 IDs are kept.
            r#"{"version":2,"decision":"on","id":"6f1c2a52-6a77-1b7e-9d0e-2f7c1b9d3a10"}"#,
            r#"{"version":2,"decision":"on","id":"6f1c2a52-6a77-4b7e-9d0e-2f7c1b9d3a10","extra":1}"#,
            r#"{"version":1,"decision":"on","first_seen":null,"active_days":[],"sent_week":null,"sent_month":null}"#,
            "not json",
        ] {
            std::fs::write(&file, foreign).unwrap();
            assert_eq!(Stored::load(&file), Stored::default(), "{foreign}");
        }
    }

    #[test]
    fn the_decision_and_id_survive_a_restart_in_a_private_file() {
        let directory = tempfile::tempdir().unwrap();
        let file = path(directory.path());
        let mut stored = Stored::default();
        stored.decide(UsageDecision::On).unwrap();
        stored.save(&file).unwrap();
        let loaded = Stored::load(&file);
        assert_eq!(loaded, stored);
        assert_eq!(loaded.id().unwrap().get_version_num(), 4);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
    }

    /// The ID's whole life, as the file shows it: absent while undecided and off, made on
    /// On, kept while on, replaced on reset, deleted on Off, and new and unrelated after
    /// Off and On again.
    #[test]
    fn the_installation_id_exists_only_while_sharing_is_on() {
        let directory = tempfile::tempdir().unwrap();
        let file = path(directory.path());
        let mut stored = Stored::default();
        stored.save(&file).unwrap();
        assert_eq!(id_in_file(&file), None, "undecided");
        assert!(!stored.reset().unwrap(), "no reset while undecided");
        stored.decide(UsageDecision::Off).unwrap();
        stored.save(&file).unwrap();
        assert_eq!(id_in_file(&file), None, "off");
        assert!(!stored.reset().unwrap(), "no reset while off");

        assert!(stored.decide(UsageDecision::On).unwrap());
        stored.save(&file).unwrap();
        let first = id_in_file(&file).expect("made on On");
        assert!(
            !stored.decide(UsageDecision::On).unwrap(),
            "on again keeps the ID"
        );
        stored.save(&file).unwrap();
        assert_eq!(id_in_file(&file).as_ref(), Some(&first));

        assert!(stored.reset().unwrap());
        stored.save(&file).unwrap();
        let reset = id_in_file(&file).expect("replaced on reset");
        assert_ne!(reset, first);

        stored.decide(UsageDecision::Off).unwrap();
        stored.save(&file).unwrap();
        assert_eq!(id_in_file(&file), None, "deleted on Off");
        let bytes = std::fs::read_to_string(&file).unwrap();
        assert!(
            !bytes.contains(&first) && !bytes.contains(&reset),
            "{bytes}"
        );

        let mut seen = vec![first, reset];
        for _ in 0..8 {
            stored.decide(UsageDecision::On).unwrap();
            stored.save(&file).unwrap();
            let again = id_in_file(&file).unwrap();
            assert!(!seen.contains(&again), "an ID came back after Off and On");
            assert_eq!(Uuid::parse_str(&again).unwrap().get_version_num(), 4);
            seen.push(again);
            stored.decide(UsageDecision::Off).unwrap();
        }
    }
}
