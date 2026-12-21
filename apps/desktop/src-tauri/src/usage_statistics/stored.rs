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
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(&mut file, self)?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|error| error.error)?;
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
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The file's ID as written, read without going through `Stored`.
    fn id_in_file(file: &Path) -> Option<String> {
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        value["id"].as_str().map(str::to_owned)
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
