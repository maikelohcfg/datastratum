//! Binary-safe reviewed key and hash-field mutations.
use super::{
    Error, Header, IO_DEADLINE, KEY_BYTES, KeyConnection, Session, VALUE_BYTES, Wire,
    edit::{Phase, expect, reset, valid_type},
    timeout,
};
use datastratum_core::KeyGridItem;
use std::{collections::HashSet, future::Future, sync::atomic::Ordering};
use tokio::time::{Instant, timeout_at};

const MAX_ITEMS: usize = 24;
const DUMP_BYTES: usize = 32 * 1024;
const DRAIN_BYTES: u64 = 1024 * 1024;

pub enum GridRequest {
    DeleteKeys(Vec<Vec<u8>>),
    InsertString {
        key: Vec<u8>,
        value: Vec<u8>,
    },
    Hash {
        key: Vec<u8>,
        fields: Vec<(Vec<u8>, Option<Vec<u8>>)>,
        insert: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
struct KeyState {
    kind: String,
    expiry: i64,
    value: Option<Vec<u8>>,
}

#[derive(Debug, PartialEq, Eq)]
enum Snapshot {
    Keys(Vec<KeyState>),
    Hash {
        expiry: i64,
        fields: Vec<Option<Vec<u8>>>,
    },
}

pub struct GridChange {
    request: GridRequest,
    snapshot: Snapshot,
    check_field_expiry: bool,
}

#[derive(Debug)]
pub enum GridOutcome {
    Applied(u32),
    Conflict,
    Rejected(Error),
    Unknown(Error),
}

impl GridRequest {
    fn keys(&self) -> Vec<&[u8]> {
        match self {
            Self::DeleteKeys(keys) => keys.iter().map(Vec::as_slice).collect(),
            Self::InsertString { key, .. } | Self::Hash { key, .. } => vec![key],
        }
    }

    fn valid(&self) -> bool {
        let keys = self.keys();
        if keys.is_empty()
            || keys.len() > MAX_ITEMS
            || keys.iter().any(|key| key.len() > KEY_BYTES)
            || keys.iter().collect::<HashSet<_>>().len() != keys.len()
        {
            return false;
        }
        match self {
            Self::DeleteKeys(_) => true,
            Self::InsertString { value, .. } => value.len() <= VALUE_BYTES,
            Self::Hash { fields, insert, .. } => {
                !fields.is_empty()
                    && fields.len() <= MAX_ITEMS
                    && (!insert || fields.len() == 1 && fields[0].1.is_some())
                    && fields.iter().all(|(field, value)| {
                        field.len() <= KEY_BYTES
                            && value
                                .as_ref()
                                .is_none_or(|value| value.len() <= VALUE_BYTES)
                            && value.is_some() == fields[0].1.is_some()
                    })
                    && fields
                        .iter()
                        .map(|(field, _)| field)
                        .collect::<HashSet<_>>()
                        .len()
                        == fields.len()
            }
        }
    }

    fn command(&self) -> (&'static str, Vec<&[u8]>, u32, i64) {
        match self {
            Self::DeleteKeys(keys) => {
                let mut args = vec![b"DEL".as_slice()];
                args.extend(keys.iter().map(Vec::as_slice));
                ("DEL", args, keys.len() as u32, keys.len() as i64)
            }
            Self::InsertString { key, value } => ("SET", vec![b"SET", key, value, b"NX"], 1, 1),
            Self::Hash {
                key,
                fields,
                insert,
            } => {
                let label = if fields[0].1.is_some() {
                    "HSET"
                } else {
                    "HDEL"
                };
                let mut args = vec![label.as_bytes(), key.as_slice()];
                for (field, value) in fields {
                    args.push(field);
                    if let Some(value) = value {
                        args.push(value);
                    }
                }
                let expected = if label == "HDEL" {
                    fields.len() as i64
                } else {
                    i64::from(*insert)
                };
                (label, args, fields.len() as u32, expected)
            }
        }
    }
}

fn expires_at(expiry: i64) -> Option<String> {
    (expiry >= 0).then(|| expiry.to_string())
}

impl GridChange {
    pub fn items(&self) -> Vec<KeyGridItem> {
        match (&self.request, &self.snapshot) {
            (GridRequest::DeleteKeys(keys), Snapshot::Keys(states)) => keys
                .iter()
                .zip(states)
                .map(|(key, state)| KeyGridItem {
                    key: key.clone(),
                    field: None,
                    native_type: state.kind.clone(),
                    expires_at: expires_at(state.expiry),
                    original: None,
                    proposed: None,
                })
                .collect(),
            (GridRequest::InsertString { key, value }, _) => vec![KeyGridItem {
                key: key.clone(),
                field: None,
                native_type: "string".into(),
                expires_at: None,
                original: None,
                proposed: Some(value.clone()),
            }],
            (
                GridRequest::Hash { key, fields, .. },
                Snapshot::Hash {
                    expiry,
                    fields: originals,
                },
            ) => fields
                .iter()
                .zip(originals)
                .map(|((field, proposed), original)| KeyGridItem {
                    key: key.clone(),
                    field: Some(field.clone()),
                    native_type: "hash".into(),
                    expires_at: expires_at(*expiry),
                    original: original.clone(),
                    proposed: proposed.clone(),
                })
                .collect(),
            _ => unreachable!("grid request and observation match"),
        }
    }

    fn eligible(&self) -> bool {
        match (&self.request, &self.snapshot) {
            (GridRequest::DeleteKeys(_), Snapshot::Keys(states)) => states
                .iter()
                .all(|s| s.kind != "none" && s.expiry >= -1 && s.value.is_some()),
            (GridRequest::InsertString { .. }, Snapshot::Keys(states)) => {
                states.iter().all(|s| s.kind == "none" && s.expiry == -2)
            }
            (
                GridRequest::Hash { fields, insert, .. },
                Snapshot::Hash {
                    expiry,
                    fields: originals,
                },
            ) => {
                *expiry >= -1
                    && fields
                        .iter()
                        .zip(originals)
                        .all(|((_, proposal), original)| {
                            original.is_none() == *insert && proposal != original
                        })
            }
            _ => false,
        }
    }
}

pub(super) async fn key_type(wire: &mut Wire, key: &[u8]) -> Result<String, Error> {
    match wire.reply("TYPE", &[b"TYPE", key]).await? {
        Header::Text(kind) if valid_type(&kind) => {
            String::from_utf8(kind).map_err(|_| Error::Protocol)
        }
        _ => Err(Error::Protocol),
    }
}

async fn expiry(wire: &mut Wire, key: &[u8]) -> Result<i64, Error> {
    match wire.reply("PEXPIRETIME", &[b"PEXPIRETIME", key]).await? {
        Header::Integer(expiry) if expiry >= -2 => Ok(expiry),
        _ => Err(Error::Protocol),
    }
}

async fn bytes(
    wire: &mut Wire,
    command: &'static str,
    args: &[&[u8]],
    limit: usize,
) -> Result<Option<Vec<u8>>, Error> {
    match wire.reply(command, args).await? {
        Header::NullBulk => Ok(None),
        Header::Bulk(length) if length <= limit as u64 => Ok(Some(wire.body(length, limit).await?)),
        Header::Bulk(length) if length <= DRAIN_BYTES => {
            wire.discard_body(length as usize).await?;
            Err(Error::GridLimit)
        }
        _ => Err(Error::Protocol),
    }
}

async fn observe(
    wire: &mut Wire,
    request: &GridRequest,
    check_field_expiry: bool,
) -> Result<Snapshot, Error> {
    if let GridRequest::Hash { key, fields, .. } = request {
        let kind = key_type(wire, key).await?;
        let expiry = expiry(wire, key).await?;
        let mut values = Vec::with_capacity(fields.len());
        if kind != "hash" {
            return Ok(Snapshot::Hash {
                expiry: -2,
                fields: values,
            });
        }
        if check_field_expiry {
            let count = fields.len().to_string();
            let mut args = vec![
                b"HPEXPIRETIME".as_slice(),
                key.as_slice(),
                b"FIELDS",
                count.as_bytes(),
            ];
            args.extend(fields.iter().map(|(field, _)| field.as_slice()));
            let Header::Array(length) = wire.reply("HPEXPIRETIME", &args).await? else {
                return Err(Error::Protocol);
            };
            if length == 0 {
                return Ok(Snapshot::Hash {
                    expiry: -2,
                    fields: values,
                });
            }
            if length != fields.len() as u64 {
                return Err(Error::Protocol);
            }
            let mut expiring = false;
            for _ in 0..length {
                match wire.header().await? {
                    Header::Integer(expiry) if expiry >= -2 => expiring |= expiry >= 0,
                    _ => return Err(Error::Protocol),
                }
            }
            if expiring {
                return Err(Error::HashFieldExpiry);
            }
        }
        for (field, _) in fields {
            values.push(bytes(wire, "HGET", &[b"HGET", key, field], VALUE_BYTES).await?);
        }
        return Ok(Snapshot::Hash {
            expiry,
            fields: values,
        });
    }
    let mut states = Vec::new();
    for key in request.keys() {
        let kind = key_type(wire, key).await?;
        let expiry = expiry(wire, key).await?;
        let value = if kind != "none" && matches!(request, GridRequest::DeleteKeys(_)) {
            bytes(wire, "DUMP", &[b"DUMP", key], DUMP_BYTES).await?
        } else if kind == "string" && matches!(request, GridRequest::InsertString { .. }) {
            match wire
                .reply("GETRANGE", &[b"GETRANGE", key, b"0", b"4096"])
                .await?
            {
                Header::Bulk(length) => {
                    let value = wire.body(length, VALUE_BYTES + 1).await?;
                    (value.len() <= VALUE_BYTES).then_some(value)
                }
                _ => return Err(Error::Protocol),
            }
        } else {
            None
        };
        states.push(KeyState {
            kind,
            expiry,
            value,
        });
    }
    Ok(Snapshot::Keys(states))
}

async fn watch(wire: &mut Wire, request: &GridRequest, phase: &mut Phase) -> Result<(), Error> {
    let mut args = vec![b"WATCH".as_slice()];
    args.extend(request.keys());
    expect(wire, "WATCH", &args, b"OK").await?;
    *phase = Phase::Watched;
    Ok(())
}

async fn coherent(
    wire: &mut Wire,
    request: &GridRequest,
    phase: &mut Phase,
    check_field_expiry: bool,
) -> Result<Snapshot, Error> {
    watch(wire, request, phase).await?;
    let snapshot = observe(wire, request, check_field_expiry).await?;
    expect(wire, "MULTI", &[b"MULTI"], b"OK").await?;
    *phase = Phase::Multi;
    expect(wire, "TYPE", &[b"TYPE", request.keys()[0]], b"QUEUED").await?;
    *phase = Phase::Exec;
    let match_observation = match wire.reply("EXEC", &[b"EXEC"]).await? {
        Header::NullArray => false,
        Header::Array(1) => match wire.header().await? {
            Header::Text(kind) if valid_type(&kind) => true,
            Header::Failure(code) => {
                return Err(Error::Server {
                    command: "TYPE",
                    code,
                });
            }
            _ => return Err(Error::Protocol),
        },
        _ => return Err(Error::Protocol),
    };
    *phase = Phase::Complete;
    if match_observation {
        Ok(snapshot)
    } else {
        Err(Error::GridConflict)
    }
}

async fn execute<Fut: Future<Output = bool>>(
    wire: &mut Wire,
    phase: &mut Phase,
    session: &Session,
    change: &GridChange,
    before_exec: impl FnOnce() -> Fut,
) -> Result<GridOutcome, Error> {
    watch(wire, &change.request, phase).await?;
    if observe(wire, &change.request, change.check_field_expiry).await? != change.snapshot {
        return Ok(GridOutcome::Conflict);
    }
    expect(wire, "MULTI", &[b"MULTI"], b"OK").await?;
    *phase = Phase::Multi;
    let (command, args, affected, expected) = change.request.command();
    expect(wire, command, &args, b"QUEUED").await?;
    if !before_exec().await || session.0.load(Ordering::Acquire) {
        return Err(Error::EditAdmission);
    }
    *phase = Phase::Exec;
    let outcome = match wire.reply("EXEC", &[b"EXEC"]).await? {
        Header::NullArray => GridOutcome::Conflict,
        Header::Array(1) => match wire.header().await? {
            Header::Text(status) if command == "SET" && status == b"OK" => {
                GridOutcome::Applied(affected)
            }
            Header::NullBulk if command == "SET" => GridOutcome::Conflict,
            Header::Integer(count) if command != "SET" && count == expected => {
                GridOutcome::Applied(affected)
            }
            Header::Failure(code) => GridOutcome::Rejected(Error::Server { command, code }),
            _ => return Err(Error::Protocol),
        },
        _ => return Err(Error::Protocol),
    };
    *phase = Phase::Complete;
    Ok(outcome)
}

impl KeyConnection {
    pub(super) async fn grid_wire<T>(
        &self,
        read: impl AsyncFnOnce(&mut Wire) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let flight = self.session.start()?;
        let result = timeout(IO_DEADLINE, async {
            let mut socket = self.inspector.lock().await;
            let mut wire = socket.take().ok_or(Error::SessionEnded)?;
            let result = read(&mut wire).await;
            if !result.as_ref().is_err_and(|e| e.session_lost()) {
                *socket = Some(wire);
            }
            result
        })
        .await
        .unwrap_or(Err(Error::TimedOut));
        flight.finish(result)
    }

    pub async fn grid_exact(&self, key: &[u8], field: Option<&[u8]>) -> Result<bool, Error> {
        if key.len() > KEY_BYTES || field.is_some_and(|f| f.len() > KEY_BYTES) {
            return Err(Error::InvalidKey);
        }
        self.grid_wire(async |wire| {
            let reply = match field {
                Some(field) => wire.reply("HEXISTS", &[b"HEXISTS", key, field]).await?,
                None => wire.reply("EXISTS", &[b"EXISTS", key]).await?,
            };
            match reply {
                Header::Integer(0) => Ok(false),
                Header::Integer(1) => Ok(true),
                _ => Err(Error::Protocol),
            }
        })
        .await
    }

    async fn grid_snapshot(
        &self,
        request: &GridRequest,
        check_field_expiry: bool,
    ) -> Result<Snapshot, Error> {
        self.grid_wire(async |wire| {
            let deadline = Instant::now() + IO_DEADLINE;
            let mut phase = Phase::Clean;
            let response = coherent(wire, request, &mut phase, check_field_expiry).await;
            if !response.as_ref().is_err_and(|e| e.session_lost())
                && !reset(wire, phase, deadline).await
            {
                return Err(Error::SessionEnded);
            }
            response
        })
        .await
    }

    pub async fn grid_capture(&self, request: GridRequest) -> Result<GridChange, Error> {
        if !request.valid() {
            return Err(Error::GridLimit);
        }
        let check_field_expiry = matches!(&request, GridRequest::Hash { fields, insert: false, .. } if fields[0].1.is_some())
            && self
                .version()
                .and_then(|version| {
                    let mut parts = version.split('.');
                    Some((
                        parts.next()?.parse::<u32>().ok()?,
                        parts.next()?.parse::<u32>().ok()?,
                    ))
                })
                .is_none_or(|version| match self.engine() {
                    crate::KeyEngine::Redis => version >= (7, 4),
                    crate::KeyEngine::Valkey => version >= (9, 0),
                });
        let snapshot = self.grid_snapshot(&request, check_field_expiry).await?;
        let change = GridChange {
            request,
            snapshot,
            check_field_expiry,
        };
        if !change.eligible() {
            return Err(Error::GridConflict);
        }
        Ok(change)
    }

    pub async fn grid_apply<Fut: Future<Output = bool>>(
        &mut self,
        change: &GridChange,
        before_exec: impl FnOnce() -> Fut,
    ) -> GridOutcome {
        let mut flight = match self.session.start() {
            Ok(flight) => flight,
            Err(error) => return GridOutcome::Rejected(error),
        };
        let deadline = Instant::now() + IO_DEADLINE;
        let Ok(mut socket) = timeout_at(deadline, self.inspector.lock()).await else {
            return GridOutcome::Rejected(Error::TimedOut);
        };
        let Some(mut wire) = socket.take() else {
            return GridOutcome::Rejected(Error::SessionEnded);
        };
        let mut phase = Phase::Clean;
        let response = timeout_at(
            deadline,
            execute(&mut wire, &mut phase, &self.session, change, before_exec),
        )
        .await
        .unwrap_or(Err(Error::TimedOut));
        let outcome = match response {
            Ok(outcome) => outcome,
            Err(Error::Server { code, .. }) if phase == Phase::Exec && code == "EXECABORT" => {
                phase = Phase::Complete;
                GridOutcome::Rejected(Error::Server {
                    command: "EXEC",
                    code,
                })
            }
            Err(Error::HashFieldExpiry) if phase == Phase::Watched => GridOutcome::Conflict,
            Err(error) if phase == Phase::Exec => GridOutcome::Unknown(error),
            Err(error @ Error::Server { .. })
                if phase == Phase::Watched
                    && matches!(&error, Error::Server { code, .. } if code == "WRONGTYPE") =>
            {
                GridOutcome::Conflict
            }
            Err(error) => GridOutcome::Rejected(error),
        };
        if !matches!(&outcome, GridOutcome::Unknown(_))
            && !matches!(&outcome, GridOutcome::Rejected(cause) if cause.session_lost())
            && !self.is_ended()
            && reset(&mut wire, phase, deadline).await
        {
            *socket = Some(wire);
            flight.finished = true;
        }
        outcome
    }

    pub async fn grid_verify(&self, change: &GridChange) -> Result<Vec<String>, Error> {
        let snapshot = self.grid_snapshot(&change.request, false).await?;
        if snapshot == change.snapshot {
            return Ok(vec!["The original state is present.".into()]);
        }
        let results = match (&change.request, snapshot) {
            (GridRequest::DeleteKeys(_), Snapshot::Keys(states)) => states
                .into_iter()
                .map(|state| {
                    if state.kind == "none" {
                        "Key absent"
                    } else {
                        "Key present"
                    }
                })
                .collect(),
            (GridRequest::InsertString { value, .. }, Snapshot::Keys(states)) => {
                vec![if states.first().is_some_and(|state| {
                    state.kind == "string" && state.value.as_ref() == Some(value)
                }) {
                    "Proposed bytes observed"
                } else {
                    "Different key state"
                }]
            }
            (
                GridRequest::Hash { fields, .. },
                Snapshot::Hash {
                    fields: observed, ..
                },
            ) => fields
                .iter()
                .enumerate()
                .map(|(i, (_, proposed))| {
                    if observed.get(i).is_none_or(Option::is_none) {
                        "Field absent"
                    } else if observed.get(i) == Some(proposed) {
                        "Proposed bytes observed"
                    } else {
                        "Different field value"
                    }
                })
                .collect(),
            _ => unreachable!("grid request and observation match"),
        };
        Ok(results.into_iter().map(str::to_owned).collect())
    }
}
