//! Host-only payload storage for a reviewed relational transfer.

use crate::{Row, Value};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    sync::{Arc, Mutex, MutexGuard},
};

pub const MOVEMENT_BLOB_INLINE_BYTES: usize = 16 * 1024;
pub const MOVEMENT_BLOB_CHUNK_BYTES: usize = 64 * 1024;
pub const MOVEMENT_BLOB_MAX_BYTES: usize = 64 * 1024 * 1024;
pub const MOVEMENT_BLOB_ROW_BYTES: usize = 128 * 1024 * 1024;
pub const MOVEMENT_INLINE_VALUE_OVERHEAD_BYTES: usize = 16;

/// Size of a decoded inline value for the native transfer budget.
pub fn movement_inline_value_bytes(value: &Value) -> usize {
    let payload = match value {
        Value::Null | Value::Bool(_) => 8,
        Value::Bytes(value) | Value::NativeBinary(value) => value.len(),
        Value::Int64(value)
        | Value::UInt64(value)
        | Value::Decimal(value)
        | Value::Float(value)
        | Value::Text(value)
        | Value::Temporal(value)
        | Value::Uuid(value)
        | Value::Json(value)
        | Value::NativeText(value) => value.len(),
    };
    payload.saturating_add(MOVEMENT_INLINE_VALUE_OVERHEAD_BYTES)
}

/// Totals decoded inline values, returning `None` if their sizes overflow.
pub fn movement_inline_bytes<'a>(values: impl IntoIterator<Item = &'a Value>) -> Option<usize> {
    values.into_iter().try_fold(0usize, |size, value| {
        size.checked_add(movement_inline_value_bytes(value))
    })
}

#[test]
fn movement_inline_budget_counts_decoded_values() {
    let rows = [
        vec![Value::Null, Value::Bool(true), Value::Text("λ水".into())],
        vec![
            Value::NativeText("💾".into()),
            Value::Bytes(vec![0, 255]),
            Value::NativeBinary(vec![127, 128, 255]),
        ],
    ];

    assert_eq!(movement_inline_bytes(&rows[0]), Some(24 + 24 + 21));
    assert_eq!(movement_inline_bytes(&rows[1]), Some(20 + 18 + 19));
    assert_eq!(movement_inline_bytes(rows.iter().flatten()), Some(126));
}

/// Large values have NULL in the inline slot. Only the presence of a descriptor
/// at that position distinguishes them from SQL NULL.
#[derive(Clone, Serialize, Deserialize)]
pub struct MovementRow {
    pub values: Row,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub blobs: BTreeMap<usize, MovementBlob>,
}

impl From<Row> for MovementRow {
    fn from(values: Row) -> Self {
        Self {
            values,
            blobs: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MovementBlobKind {
    Text,
    Bytes,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovementBlob {
    pub kind: MovementBlobKind,
    pub offset: u64,
    pub length: u64,
    pub sha256: [u8; 32],
    pub chars: u64,
    pub utf16_units: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovementBlobDigest {
    pub kind: MovementBlobKind,
    pub length: u64,
    pub sha256: [u8; 32],
}

impl MovementBlob {
    pub fn fingerprint(&self) -> MovementBlobDigest {
        MovementBlobDigest {
            kind: self.kind,
            length: self.length,
            sha256: self.sha256,
        }
    }
}

impl MovementBlobDigest {
    pub fn inline(value: &Value) -> Option<Self> {
        let (kind, data) = match value {
            Value::Text(text) => (MovementBlobKind::Text, text.as_bytes()),
            Value::Bytes(bytes) => (MovementBlobKind::Bytes, bytes.as_slice()),
            _ => return None,
        };
        Some(Self {
            kind,
            length: data.len() as u64,
            sha256: Sha256::digest(data).into(),
        })
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid transfer payload")
}

pub struct MovementBlobHasher {
    kind: MovementBlobKind,
    length: u64,
    filled: u64,
    digest: Sha256,
}

impl MovementBlobHasher {
    pub fn new(kind: MovementBlobKind, length: u64) -> Self {
        Self {
            kind,
            length,
            filled: 0,
            digest: Sha256::new(),
        }
    }

    pub fn push(&mut self, data: &[u8]) -> io::Result<()> {
        if data.len() > MOVEMENT_BLOB_CHUNK_BYTES || data.len() as u64 > self.length - self.filled {
            return Err(invalid());
        }
        self.digest.update(data);
        self.filled += data.len() as u64;
        Ok(())
    }

    pub fn finish(self) -> io::Result<MovementBlobDigest> {
        if self.filled != self.length {
            return Err(invalid());
        }
        Ok(MovementBlobDigest {
            kind: self.kind,
            length: self.length,
            sha256: self.digest.finalize().into(),
        })
    }
}

struct SpoolState {
    file: File,
    payload_bytes: u64,
    used: u64,
    over_budget: bool,
}

/// An execution-owned anonymous private file, supplied by the application.
/// Inline snapshot records and payload bytes share one capacity.
#[derive(Clone)]
pub struct MovementSpool {
    state: Arc<Mutex<SpoolState>>,
    capacity: u64,
}

impl MovementSpool {
    pub fn new(file: File, capacity: u64) -> Self {
        Self {
            state: Arc::new(Mutex::new(SpoolState {
                file,
                payload_bytes: 0,
                used: 0,
                over_budget: false,
            })),
            capacity,
        }
    }

    fn state(&self) -> io::Result<MutexGuard<'_, SpoolState>> {
        self.state.lock().map_err(|_| invalid())
    }

    fn reserve(&self, state: &mut SpoolState, bytes: u64) -> io::Result<()> {
        if bytes > self.capacity - state.used {
            state.over_budget = true;
            return Err(io::Error::other("Private transfer snapshot limit reached"));
        }
        state.used += bytes;
        Ok(())
    }

    pub fn reserve_inline(&self, bytes: u64) -> io::Result<()> {
        self.reserve(&mut *self.state()?, bytes)
    }

    pub fn bytes(&self) -> io::Result<u64> {
        Ok(self.state()?.used)
    }

    pub fn limit_reached(&self) -> bool {
        self.state().is_ok_and(|state| state.over_budget)
    }

    pub fn start(&self, kind: MovementBlobKind, length: u64) -> io::Result<MovementBlobWriter<'_>> {
        if length > MOVEMENT_BLOB_MAX_BYTES as u64 {
            return Err(invalid());
        }
        let mut state = self.state()?;
        self.reserve(&mut state, length)?;
        let offset = state.payload_bytes;
        state.payload_bytes += length;
        Ok(MovementBlobWriter {
            spool: self,
            offset,
            hasher: MovementBlobHasher::new(kind, length),
            tail: Vec::with_capacity(4),
            chars: 0,
            utf16_units: 0,
            invalid: false,
        })
    }

    pub fn read(
        &self,
        blob: &MovementBlob,
        value_offset: u64,
        output: &mut [u8],
    ) -> io::Result<usize> {
        if output.len() > MOVEMENT_BLOB_CHUNK_BYTES || value_offset > blob.length {
            return Err(invalid());
        }
        let mut state = self.state()?;
        if blob
            .offset
            .checked_add(blob.length)
            .is_none_or(|end| end > state.payload_bytes)
        {
            return Err(invalid());
        }
        let bytes = output.len().min((blob.length - value_offset) as usize);
        state
            .file
            .seek(SeekFrom::Start(blob.offset + value_offset))?;
        state.file.read_exact(&mut output[..bytes])?;
        Ok(bytes)
    }
}

pub struct MovementBlobWriter<'a> {
    spool: &'a MovementSpool,
    offset: u64,
    hasher: MovementBlobHasher,
    tail: Vec<u8>,
    chars: u64,
    utf16_units: u64,
    invalid: bool,
}

impl MovementBlobWriter<'_> {
    pub fn push(&mut self, data: &[u8]) -> io::Result<()> {
        if self.invalid {
            return Err(invalid());
        }
        let result = self.write_chunk(data);
        self.invalid = result.is_err();
        result
    }

    fn write_chunk(&mut self, mut data: &[u8]) -> io::Result<()> {
        let at = self.offset + self.hasher.filled;
        self.hasher.push(data)?;
        {
            let mut state = self.spool.state()?;
            state.file.seek(SeekFrom::Start(at))?;
            state.file.write_all(data)?;
        }
        if self.hasher.kind == MovementBlobKind::Text {
            if !self.tail.is_empty() {
                let width = match self.tail[0] {
                    0xc2..=0xdf => 2,
                    0xe0..=0xef => 3,
                    0xf0..=0xf4 => 4,
                    _ => return Err(invalid()),
                };
                let take = (width - self.tail.len()).min(data.len());
                self.tail.extend_from_slice(&data[..take]);
                data = &data[take..];
                if self.tail.len() < width {
                    return Ok(());
                }
                std::str::from_utf8(&self.tail).map_err(|_| invalid())?;
                self.chars += 1;
                self.utf16_units += if width == 4 { 2 } else { 1 };
                self.tail.clear();
            }
            let text = match std::str::from_utf8(data) {
                Ok(text) => text,
                Err(error) if error.error_len().is_none() => {
                    let (text, tail) = data.split_at(error.valid_up_to());
                    self.tail.extend_from_slice(tail);
                    std::str::from_utf8(text).map_err(|_| invalid())?
                }
                Err(_) => return Err(invalid()),
            };
            for ch in text.chars() {
                self.chars += 1;
                self.utf16_units += ch.len_utf16() as u64;
            }
        }
        Ok(())
    }

    pub fn finish(self) -> io::Result<MovementBlob> {
        if self.invalid || !self.tail.is_empty() {
            return Err(invalid());
        }
        let digest = self.hasher.finish()?;
        Ok(MovementBlob {
            kind: digest.kind,
            offset: self.offset,
            length: digest.length,
            sha256: digest.sha256,
            chars: self.chars,
            utf16_units: self.utf16_units,
        })
    }
}
