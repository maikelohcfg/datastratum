//! A standalone Redis and Valkey browser with bounded reads and a guarded
//! replacement for an existing string. Every socket is pinned to its logical database.
mod connection;
mod resp;
mod scan;
#[cfg(test)]
mod tests;

pub use connection::{
    CatalogKeyspace, DatabaseIndexes, GridChange, GridOutcome, GridRequest, HashValue,
    KeyConnection, KeyImage, KeyMovement, KeyMovementOutcome, KeyMovementReader, KeyPayload,
    StringConflict, StringEditOutcome, Transport,
};
use datastratum_core::{KeyObservation, KeyStringPreview};
pub use scan::{KeyScan, ScanBatch};

const KEY_BYTES: usize = 4096;
const VALUE_BYTES: usize = 4096;
const SCAN_ENTRIES: usize = 256;
const SCAN_BYTES: usize = 128 * 1024;
const IO_DEADLINE: std::time::Duration = std::time::Duration::from_secs(8);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyEngine {
    Redis,
    Valkey,
}

impl KeyEngine {
    pub fn label(self) -> &'static str {
        match self {
            Self::Redis => "Redis",
            Self::Valkey => "Valkey",
        }
    }
}

#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("The native key browser setting {0} is missing or invalid.")]
    Setting(&'static str),
    #[error("The key browser could not verify the TLS endpoint and its certificate authorities.")]
    Tls,
    #[error("The connection to the key server ended.")]
    Connection,
    #[error("The key server did not respond within the time limit.")]
    TimedOut,
    #[error("The key server returned an invalid or unbounded reply.")]
    Protocol,
    #[error("The server identified a different engine from the selected connection.")]
    EngineMismatch,
    #[error("The server identity changed since this key session opened.")]
    IdentityChanged,
    #[error("The key browser session ended. Open a new session.")]
    SessionEnded,
    #[error("This scan has ended. Start a new scan.")]
    ScanEnded,
    #[error("The selected key exceeds the 4 KiB inspection limit.")]
    InvalidKey,
    #[error("A guarded string edit requires changed bytes within the 4 KiB limit.")]
    InvalidEdit,
    #[error("The guarded string edit was stopped before EXEC.")]
    EditAdmission,
    #[error(
        "The keys or fields changed or do not meet the reviewed operation's existence requirement."
    )]
    GridConflict,
    #[error("This selection exceeds the guarded key or hash field limits.")]
    GridLimit,
    #[error("This hash field has its own expiry. Changing its value would clear that expiry.")]
    HashFieldExpiry,
    #[error("Key movement requires a verified standalone Redis or Valkey identity.")]
    MovementIdentity,
    #[error("A key, native image or batch exceeds the key movement size limit.")]
    MovementLimit,
    #[error("A key expired or changed while its native image was captured.")]
    MovementChanged,
    #[error("The key has a module-defined or unsupported native type.")]
    MovementType,
    #[error("The destination requires a no-eviction memory policy for key movement.")]
    MovementEviction,
    #[error("The destination does not permit the native key movement commands.")]
    MovementPermission,
    #[error("The destination already contains a key in the batch.")]
    MovementExists,
    #[error("The source expiry has elapsed at the destination.")]
    MovementExpired,
    #[error("The destination rejected the native payload ({0}).")]
    MovementRestore(String),
    #[error("The destination could not reproduce the exact native image and expiry.")]
    MovementRoundTrip,
    #[error("The destination did not confirm rollback of the native key batch.")]
    MovementRollback,
    #[error("{command} returned {code}.")]
    Server { command: &'static str, code: String },
}

impl Error {
    pub fn session_lost(&self) -> bool {
        match self {
            Self::Tls
            | Self::Connection
            | Self::TimedOut
            | Self::Protocol
            | Self::EngineMismatch
            | Self::IdentityChanged
            | Self::SessionEnded => true,
            Self::Server { code, .. } => matches!(code.as_str(), "NOAUTH" | "WRONGPASS"),
            _ => false,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Inspection {
    pub key_type: KeyObservation,
    pub ttl: KeyObservation,
    pub value: KeyStringPreview,
}
