use crate::{
    Error, IO_DEADLINE, KEY_BYTES, SCAN_BYTES, SCAN_ENTRIES,
    connection::Session,
    resp::{Header, SharedWire, Wire, unsigned},
};
use datastratum_core::KeyScanEnd;
use tokio::time::timeout;

#[derive(Debug, PartialEq, Eq)]
pub struct ScanBatch {
    pub keys: Vec<Vec<u8>>,
    pub end: KeyScanEnd,
}

pub struct KeyScan {
    wire: SharedWire,
    next: Option<Vec<u8>>,
    session: Session,
    shares_inspector: bool,
    hash_key: Option<Vec<u8>>,
    pattern: Option<Vec<u8>>,
}
impl KeyScan {
    pub(super) fn new(wire: Wire, session: Session) -> Self {
        Self {
            wire: std::sync::Arc::new(tokio::sync::Mutex::new(Some(wire))),
            next: Some(b"0".to_vec()),
            session,
            shares_inspector: false,
            hash_key: None,
            pattern: None,
        }
    }
    pub(super) fn shared(wire: SharedWire, session: Session) -> Self {
        Self {
            wire,
            next: Some(b"0".to_vec()),
            session,
            shares_inspector: true,
            hash_key: None,
            pattern: None,
        }
    }
    pub(super) fn for_hash(mut self, key: &[u8]) -> Self {
        self.hash_key = Some(key.to_vec());
        self
    }
    pub fn with_pattern(mut self, pattern: Option<Vec<u8>>) -> Result<Self, Error> {
        if pattern
            .as_ref()
            .is_some_and(|pattern| pattern.len() > KEY_BYTES)
        {
            return Err(Error::InvalidKey);
        }
        self.pattern = pattern;
        Ok(self)
    }
    pub async fn next(&mut self) -> Result<ScanBatch, Error> {
        let Some(cursor) = self.next.take() else {
            return Err(Error::ScanEnded);
        };
        let flight = self.session.start()?;
        let reply = timeout(IO_DEADLINE, async {
            let mut socket = self.wire.lock().await;
            let mut wire = socket.take().ok_or(Error::SessionEnded)?;
            let align = self.shares_inspector && self.hash_key.is_none();
            let result = one(
                &mut wire,
                &cursor,
                self.hash_key.as_deref(),
                self.pattern.as_deref(),
                align,
            )
            .await;
            let reusable = match &result {
                Ok((batch, _)) => {
                    align
                        || batch.end == KeyScanEnd::More
                        || (self.shares_inspector && batch.end == KeyScanEnd::Complete)
                }
                Err(error) => self.shares_inspector && !error.session_lost(),
            };
            if reusable {
                *socket = Some(wire);
            }
            result
        })
        .await
        .unwrap_or(Err(Error::TimedOut));
        let (batch, cursor) = flight.finish(reply)?;
        if batch.end == KeyScanEnd::More {
            self.next = Some(cursor);
        } else if self.shares_inspector
            && self.hash_key.is_some()
            && batch.end != KeyScanEnd::Complete
        {
            // This exact prefix is still displayable. The unread field reply
            // occupied our only authenticated socket, so its handles expire.
            self.session.end();
        }
        // A budget stop may have an unread bulk or array tail. Dropping this
        // dedicated socket immediately preserves inspection on the other socket.
        Ok(batch)
    }
}

async fn one(
    wire: &mut Wire,
    cursor: &[u8],
    hash_key: Option<&[u8]>,
    pattern: Option<&[u8]>,
    align: bool,
) -> Result<(ScanBatch, Vec<u8>), Error> {
    let (command, mut args): (_, Vec<&[u8]>) = match hash_key {
        Some(key) => (
            "HSCAN",
            vec![b"HSCAN", key, cursor, b"COUNT", b"50", b"NOVALUES"],
        ),
        None => ("SCAN", vec![b"SCAN", cursor, b"COUNT", b"50"]),
    };
    if let Some(pattern) = pattern {
        args.extend([b"MATCH".as_slice(), pattern]);
    }
    let header = wire.reply(command, &args).await?;
    if !matches!(header, Header::Array(2)) {
        return Err(Error::Protocol);
    }
    let Header::Bulk(length) = wire.header().await? else {
        return Err(Error::Protocol);
    };
    let next = wire.body(length, 20).await?;
    let number = unsigned(&next)?;
    let Header::Array(entries) = wire.header().await? else {
        return Err(Error::Protocol);
    };
    let mut keys = Vec::with_capacity(entries.min(SCAN_ENTRIES as u64) as usize);
    let mut total = 0;
    let mut end = if number == 0 {
        KeyScanEnd::Complete
    } else {
        KeyScanEnd::More
    };
    for index in 0..entries {
        if keys.len() == SCAN_ENTRIES {
            if align {
                drain(wire, entries - index, None).await?;
            }
            end = KeyScanEnd::EntryLimit;
            break;
        }
        let Header::Bulk(length) = wire.header().await? else {
            return Err(Error::Protocol);
        };
        if length > KEY_BYTES as u64 {
            if align {
                drain(wire, entries - index, Some(length)).await?;
            }
            end = KeyScanEnd::KeyLimit;
            break;
        }
        if total + length as usize > SCAN_BYTES {
            if align {
                drain(wire, entries - index, Some(length)).await?;
            }
            end = KeyScanEnd::ByteLimit;
            break;
        }
        keys.push(wire.body(length, KEY_BYTES).await?);
        total += length as usize;
    }
    Ok((ScanBatch { keys, end }, next))
}

// Only configured-only sessions need the same physical socket for inspecting
// the prefix. Bound both the number of frames and bytes consumed to align it.
async fn drain(wire: &mut Wire, entries: u64, mut pending: Option<u64>) -> Result<(), Error> {
    if entries > SCAN_ENTRIES as u64 {
        return Err(Error::SessionEnded);
    }
    let mut budget = SCAN_BYTES as u64;
    for _ in 0..entries {
        let length = if let Some(length) = pending.take() {
            length
        } else {
            let Header::Bulk(length) = wire.header().await? else {
                return Err(Error::Protocol);
            };
            length
        };
        if length > budget {
            return Err(Error::SessionEnded);
        }
        wire.discard_body(length as usize).await?;
        budget -= length;
    }
    Ok(())
}
