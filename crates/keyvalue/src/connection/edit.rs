use super::{KeyConnection, Session};
use crate::{
    Error, IO_DEADLINE, Inspection, KEY_BYTES, VALUE_BYTES,
    resp::{Header, Wire},
};
use datastratum_core::{KeyObservation, KeyStringPreview};
use std::future::Future;
use tokio::time::{Instant, timeout_at};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StringConflict {
    Missing,
    TypeChanged,
    OriginalChanged,
    OriginalTooLarge,
    Watched,
}

#[derive(Debug, Eq, PartialEq)]
pub enum StringEditOutcome {
    Applied,
    Conflict(StringConflict),
    Rejected(Error),
    Unconfirmed(Error),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Clean,
    Watched,
    Multi,
    Exec,
    Complete,
}

pub(super) async fn expect(
    wire: &mut Wire,
    command: &'static str,
    args: &[&[u8]],
    expected: &[u8],
) -> Result<(), Error> {
    match wire.reply(command, args).await? {
        Header::Text(reply) if reply == expected => Ok(()),
        _ => Err(Error::Protocol),
    }
}

pub(super) fn valid_type(value: &[u8]) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(c))
}

async fn compare(
    wire: &mut Wire,
    key: &[u8],
    original: &[u8],
) -> Result<Option<StringConflict>, Error> {
    match wire.reply("TYPE", &[b"TYPE", key]).await? {
        Header::Text(kind) if kind == b"string" => (),
        Header::Text(kind) if kind == b"none" => return Ok(Some(StringConflict::Missing)),
        Header::Text(kind) if valid_type(&kind) => return Ok(Some(StringConflict::TypeChanged)),
        _ => return Err(Error::Protocol),
    }
    let length = match wire
        .reply("GETRANGE", &[b"GETRANGE", key, b"0", b"4096"])
        .await
    {
        Ok(Header::Bulk(length)) => length,
        Err(Error::Server { code, .. }) if code == "WRONGTYPE" => {
            return Ok(Some(StringConflict::TypeChanged));
        }
        Err(error) => return Err(error),
        Ok(_) => return Err(Error::Protocol),
    };
    let actual = wire.body(length, VALUE_BYTES + 1).await?;
    if actual.len() > VALUE_BYTES {
        Ok(Some(StringConflict::OriginalTooLarge))
    } else if actual != original {
        Ok(Some(StringConflict::OriginalChanged))
    } else {
        Ok(None)
    }
}

pub(super) async fn reset(wire: &mut Wire, phase: Phase, deadline: Instant) -> bool {
    let command = match phase {
        Phase::Clean | Phase::Complete => return true,
        Phase::Watched => "UNWATCH",
        Phase::Multi => "DISCARD",
        // An explicit EXEC error can leave MULTI active. An unread or
        // malformed reply cannot safely be followed by a cleanup command.
        Phase::Exec => return false,
    };
    timeout_at(
        deadline,
        expect(wire, command, &[command.as_bytes()], b"OK"),
    )
    .await
    .is_ok_and(|result| result.is_ok())
}

async fn replace<Fut: Future<Output = bool>>(
    wire: &mut Wire,
    phase: &mut Phase,
    session: &Session,
    key: &[u8],
    original: &[u8],
    replacement: &[u8],
    before_exec: impl FnOnce() -> Fut,
) -> Result<StringEditOutcome, Error> {
    expect(wire, "WATCH", &[b"WATCH", key], b"OK").await?;
    *phase = Phase::Watched;
    if let Some(conflict) = compare(wire, key, original).await? {
        return Ok(StringEditOutcome::Conflict(conflict));
    }
    expect(wire, "MULTI", &[b"MULTI"], b"OK").await?;
    *phase = Phase::Multi;
    expect(
        wire,
        "SET",
        &[b"SET", key, replacement, b"XX", b"KEEPTTL"],
        b"QUEUED",
    )
    .await?;
    if !before_exec().await {
        return Err(Error::EditAdmission);
    }
    if session.0.load(std::sync::atomic::Ordering::Acquire) {
        return Err(Error::SessionEnded);
    }
    // Once an EXEC frame can reach the network, loss of its acknowledgement
    // has a different meaning from losing a WATCH, read or queued SET reply.
    *phase = Phase::Exec;
    let outcome = match wire.reply("EXEC", &[b"EXEC"]).await? {
        Header::NullArray => StringEditOutcome::Conflict(StringConflict::Watched),
        Header::Array(1) => match wire.header().await? {
            Header::Text(reply) if reply == b"OK" => StringEditOutcome::Applied,
            Header::NullBulk => StringEditOutcome::Conflict(StringConflict::Missing),
            Header::Failure(code) => StringEditOutcome::Rejected(Error::Server {
                command: "SET",
                code,
            }),
            _ => return Err(Error::Protocol),
        },
        _ => return Err(Error::Protocol),
    };
    *phase = Phase::Complete;
    Ok(outcome)
}

async fn snapshot(wire: &mut Wire, phase: &mut Phase, key: &[u8]) -> Result<Inspection, Error> {
    expect(wire, "MULTI", &[b"MULTI"], b"OK").await?;
    *phase = Phase::Multi;
    expect(wire, "TYPE", &[b"TYPE", key], b"QUEUED").await?;
    expect(
        wire,
        "GETRANGE",
        &[b"GETRANGE", key, b"0", b"4096"],
        b"QUEUED",
    )
    .await?;
    *phase = Phase::Exec;
    if !matches!(wire.reply("EXEC", &[b"EXEC"]).await?, Header::Array(2)) {
        return Err(Error::Protocol);
    }
    let key_type = match wire.header().await? {
        Header::Text(kind) if valid_type(&kind) => KeyObservation::Value {
            value: String::from_utf8(kind).map_err(|_| Error::Protocol)?,
        },
        Header::Failure(code) => super::observation(Error::Server {
            command: "TYPE",
            code,
        })?,
        _ => return Err(Error::Protocol),
    };
    let is_string = matches!(&key_type, KeyObservation::Value {value} if value == "string");
    let value = match wire.header().await? {
        Header::Bulk(n) => {
            let mut bytes = wire.body(n, VALUE_BYTES + 1).await?;
            if is_string {
                let more = bytes.len() > VALUE_BYTES;
                bytes.truncate(VALUE_BYTES);
                KeyStringPreview::Bytes { bytes, more }
            } else {
                KeyStringPreview::Skipped
            }
        }
        Header::Failure(code) if !is_string && code == "WRONGTYPE" => KeyStringPreview::Skipped,
        Header::Failure(code) if !matches!(code.as_str(), "NOAUTH" | "WRONGPASS") => {
            KeyStringPreview::Error { code }
        }
        Header::Failure(code) => {
            return Err(Error::Server {
                command: "GETRANGE",
                code,
            });
        }
        _ => return Err(Error::Protocol),
    };
    *phase = Phase::Complete;
    // TTL is ancillary evidence. A denied PTTL inside MULTI would poison the
    // entire read transaction, including an otherwise permitted empty string.
    let ttl = match wire.reply("PTTL", &[b"PTTL", key]).await {
        Ok(Header::Integer(ms)) if ms >= -2 => KeyObservation::Value {
            value: ms.to_string(),
        },
        Err(error) => super::observation(error)?,
        _ => return Err(Error::Protocol),
    };
    Ok(Inspection {
        key_type,
        ttl,
        value,
    })
}

impl KeyConnection {
    /// TYPE and bounded string bytes observe one instant, including the
    /// distinction between empty and missing. TTL is observed separately on
    /// the same socket. Ordinary browsing can use inspect() without MULTI/EXEC.
    pub async fn inspect_for_edit(&mut self, key: &[u8]) -> Result<Inspection, Error> {
        if key.len() > KEY_BYTES {
            return Err(Error::InvalidKey);
        }
        let mut flight = self.session.start()?;
        let deadline = Instant::now() + IO_DEADLINE;
        let mut slot = timeout_at(deadline, self.inspector.lock())
            .await
            .map_err(|_| Error::TimedOut)?;
        let mut wire = slot.take().ok_or(Error::SessionEnded)?;
        if self.is_ended() {
            return Err(Error::SessionEnded);
        }
        let mut phase = Phase::Clean;
        let result = timeout_at(deadline, snapshot(&mut wire, &mut phase, key))
            .await
            .unwrap_or(Err(Error::TimedOut));
        if !result.as_ref().is_err_and(|error| error.session_lost())
            && !self.is_ended()
            && reset(&mut wire, phase, deadline).await
        {
            *slot = Some(wire);
            flight.finished = true;
        }
        result
    }

    /// Compare and replace on the original inspection socket. The admission
    /// callback is the host's last chance to fence the pinned profile revision
    /// and durably record its write intent. Dropping the future retires the socket.
    pub async fn guarded_replace<F, Fut>(
        &mut self,
        key: &[u8],
        original: &[u8],
        replacement: &[u8],
        before_exec: F,
    ) -> StringEditOutcome
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = bool>,
    {
        use StringEditOutcome::{Rejected, Unconfirmed};
        if key.len() > KEY_BYTES {
            return Rejected(Error::InvalidKey);
        }
        if original.len() > VALUE_BYTES
            || replacement.len() > VALUE_BYTES
            || original == replacement
        {
            return Rejected(Error::InvalidEdit);
        }
        let mut flight = match self.session.start() {
            Ok(flight) => flight,
            Err(error) => return Rejected(error),
        };
        let deadline = Instant::now() + IO_DEADLINE;
        let Ok(mut slot) = timeout_at(deadline, self.inspector.lock()).await else {
            return Rejected(Error::TimedOut);
        };
        let Some(mut wire) = slot.take() else {
            return Rejected(Error::SessionEnded);
        };
        if self.is_ended() {
            return Rejected(Error::SessionEnded);
        }
        let mut phase = Phase::Clean;
        let result = timeout_at(
            deadline,
            replace(
                &mut wire,
                &mut phase,
                &self.session,
                key,
                original,
                replacement,
                before_exec,
            ),
        )
        .await
        .unwrap_or(Err(Error::TimedOut));
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(error) if phase == Phase::Exec && !matches!(error, Error::Server { .. }) => {
                Unconfirmed(error)
            }
            Err(error) => Rejected(error),
        };
        let lost = matches!(&outcome, Unconfirmed(_))
            || matches!(&outcome, Rejected(error) if error.session_lost());
        if !lost && !self.is_ended() && reset(&mut wire, phase, deadline).await {
            *slot = Some(wire);
            flight.finished = true;
        }
        outcome
    }
}
