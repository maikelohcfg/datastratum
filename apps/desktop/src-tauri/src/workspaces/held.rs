//! What one connection state machine holds, readable without waiting on its I/O.
//!
//! Each state machine keeps its state behind an async lock that it may hold across
//! network I/O. Registry-wide questions (which workspace issued a session, whether a
//! saved profile is open elsewhere) must not wait on another workspace's network, so
//! every state machine also publishes a [`Held`] record whenever its state may have
//! changed. The record describes the last committed state: a connection that is being
//! opened is not yet held, and one that is being closed stays held until its close
//! has finished.
use std::sync::Mutex;
use uuid::Uuid;

/// The occupancy of one state machine as of its last committed state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Held {
    /// A connection, or a launch that will connect, occupies the state machine.
    pub(crate) active: bool,
    /// The native session the current connection issued.
    pub(crate) session: Option<String>,
    /// The saved profile, or launcher identity, and revision of the current connection.
    pub(crate) profile: Option<(String, u32)>,
    /// Current database of a saved relational session.
    pub(crate) database: Option<String>,
    /// Whether that connection was opened from a saved profile rather than a launcher.
    pub(crate) saved: bool,
}

impl Held {
    /// A connection opened for `profile` at `revision` with native `session`.
    pub(crate) fn connection(profile: String, revision: u32, session: String, saved: bool) -> Self {
        Self {
            active: true,
            session: Some(session),
            profile: Some((profile, revision)),
            database: None,
            saved,
        }
    }

    pub(crate) fn in_database(mut self, database: &str) -> Self {
        self.database = Some(database.into());
        self
    }

    /// A local file or analytical session, which holds no saved profile.
    pub(crate) fn local(session: String) -> Self {
        Self {
            active: true,
            session: Some(session),
            ..Self::default()
        }
    }

    /// A launcher connection that has not connected yet.
    pub(crate) fn launching() -> Self {
        Self {
            active: true,
            ..Self::default()
        }
    }

    /// Whether a connection (with `None`) or this saved profile is held.
    pub(crate) fn has_active(&self, profile: Option<Uuid>) -> bool {
        self.active
            && profile.is_none_or(|id| {
                self.profile
                    .as_ref()
                    .is_some_and(|(held, _)| *held == id.to_string())
            })
    }

    pub(crate) fn owns(&self, session: &str) -> bool {
        !session.is_empty() && self.session.as_deref() == Some(session)
    }

    /// Whether this saved profile is held at exactly this revision.
    pub(crate) fn holds(&self, profile: Uuid, revision: u32) -> bool {
        self.saved
            && self
                .profile
                .as_ref()
                .is_some_and(|(held, at)| *held == profile.to_string() && *at == revision)
    }
}

/// The published [`Held`] record of one state machine.
#[derive(Default)]
pub(crate) struct Ledger(Mutex<Held>);

impl Ledger {
    pub(crate) fn get(&self) -> Held {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(crate) fn set(&self, held: Held) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = held;
    }
}
