//! Stream two independent, pinned observations in signed primary-key order.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

const MAX_ROWS: u32 = 1_000_000;
const MAX_CHUNKS: usize = 4096;
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Chunk {
    pub first: i64,
    pub last: i64,
    pub rows: u32,
    pub digest: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Plan {
    pub oid: u32,
    pub source_auth: String,
    pub destination_auth: String,
    pub pg_identity: String,
    pub mysql_identity: String,
    pub server: String,
    pub chunks: Vec<Chunk>,
    pub extra_hash: String,
    pub extras: u32,
}
#[derive(Default)]
pub(super) struct Compared {
    pub matched: u32,
    pub present: u32,
}
pub(super) struct Scan {
    pub chunks: Vec<Chunk>,
    pub values: String,
    pub keys: String,
    pub rows: u32,
    pub existing: u32,
    pub extra_hash: String,
    pub proof: TransferProof,
    pub ranges: Vec<Compared>,
    pub sample: Option<TransferCustomer>,
}
struct DestScan<'a> {
    db: &'a mut MysqlConnection,
    target: &'a my::Target,
    buffer: VecDeque<TransferCustomer>,
    after: Option<i64>,
    ended: bool,
    read: u32,
}
impl DestScan<'_> {
    async fn peek(&mut self) -> Result<Option<i64>> {
        if self.buffer.is_empty() && !self.ended {
            let rows = my::page(self.db, self.target, self.after)
                .await
                .map_err(db_error)?;
            self.ended = rows.is_empty();
            self.read += rows.len() as u32;
            if self.read > MAX_ROWS {
                return Err(
                    "The destination exceeds the 1,000,000-row limit for this transfer revision."
                        .into(),
                );
            }
            self.after = rows.last().map(|r| r.id);
            self.buffer = rows.into();
        }
        Ok(self.buffer.front().map(|r| r.id))
    }
    fn take(&mut self) -> TransferCustomer {
        self.buffer.pop_front().expect("peeked destination row")
    }
}
pub(super) fn field(row: &TransferCustomer, name: &str) -> String {
    let s = match name {
        "id" => return row.id.to_string(),
        "name" => Some(&row.name),
        "email" => Some(&row.email),
        "credit_limit" => Some(&row.credit_limit),
        "joined_at" => Some(&row.joined_at),
        "notes" => row.notes.as_ref(),
        "phone" => row.phone.as_ref(),
        _ => None,
    };
    match s {
        None => "NULL".to_owned(),
        Some(s) => {
            let mut chars = s.chars();
            let value: String = chars.by_ref().take(120).collect();
            let quoted = serde_json::to_string(&value).expect("a string is serializable");
            if chars.next().is_none() {
                quoted
            } else {
                format!(
                    "{quoted}… ({} bytes, SHA-256 {:x})",
                    s.len(),
                    Sha256::digest(s.as_bytes())
                )
            }
        }
    }
}
pub(super) fn difference(
    row: &TransferCustomer,
    actual: &TransferCustomer,
) -> Option<TransferDifference> {
    let col = row.first_difference(actual)?;
    Some(TransferDifference {
        key: row.id.to_string(),
        column: col.into(),
        expected: field(row, col),
        observed: field(actual, col),
    })
}
pub(super) fn chunk(rows: &[TransferCustomer]) -> Result<Chunk> {
    let mut hash = Sha256::new();
    let mut bytes = 0;
    for row in rows {
        let canonical = row.canonical_bytes();
        bytes += canonical.len();
        hash.update(canonical);
    }
    if rows.is_empty()
        || rows.len() > TRANSFER_MAX_CHUNK_ROWS
        || bytes > TRANSFER_MAX_CHUNK_BYTES
        || rows.windows(2).any(|r| r[0].id >= r[1].id)
    {
        return Err("The source did not return a bounded ordered customer chunk.".into());
    }
    Ok(Chunk {
        first: rows[0].id,
        last: rows.last().unwrap().id,
        rows: rows.len() as u32,
        digest: format!("{:x}", hash.finalize()),
    })
}
pub(super) async fn scan(
    source: &mut Pinned,
    dest: &mut MysqlConnection,
    target: &my::Target,
) -> Result<Scan> {
    my::begin_read(dest, target).await.map_err(db_error)?;
    let result = merge(
        source,
        DestScan {
            db: dest,
            target,
            buffer: Default::default(),
            after: None,
            ended: false,
            read: 0,
        },
    )
    .await;
    let closed = my::end_read(dest).await.map_err(db_error);
    result.and_then(|r| closed.map(|()| r))
}
async fn merge(source: &mut Pinned, mut dest: DestScan<'_>) -> Result<Scan> {
    let (mut keys, mut values, mut actual_keys, mut actual_values, mut extras) = (
        Sha256::new(),
        Sha256::new(),
        Sha256::new(),
        Sha256::new(),
        Sha256::new(),
    );
    let mut s = Scan {
        chunks: vec![],
        values: String::new(),
        keys: String::new(),
        rows: 0,
        existing: 0,
        extra_hash: String::new(),
        proof: TransferProof::default(),
        ranges: vec![],
        sample: None,
    };
    let mut after = None;
    loop {
        let entries = pg::page(&mut source.live.session, &source.native, after)
            .await
            .map_err(pg_error)?;
        if entries.is_empty() {
            break;
        }
        let c = chunk(&entries)?;
        if after.is_some_and(|a| c.first <= a)
            || s.rows + c.rows > MAX_ROWS
            || s.chunks.len() >= MAX_CHUNKS
        {
            return Err(
                "The source exceeds the supported transfer scope or no longer has an ordered key."
                    .into(),
            );
        }
        after = Some(c.last);
        s.rows += c.rows;
        s.chunks.push(c);
        if s.sample.is_none() {
            s.sample = entries.first().cloned()
        }
        let mut range = Compared::default();
        for row in entries {
            keys.update(row.id.to_be_bytes());
            values.update(row.canonical_bytes());
            s.proof.source_null_notes += u32::from(row.notes.is_none());
            s.proof.source_empty_notes += u32::from(row.notes.as_deref() == Some(""));
            s.proof.source_null_phones += u32::from(row.phone.is_none());
            while dest.peek().await?.is_some_and(|key| key < row.id) {
                extras.update(dest.take().canonical_bytes());
                s.proof.destination_only += 1;
            }
            if dest.peek().await? == Some(row.id) {
                let actual = dest.take();
                actual_keys.update(actual.id.to_be_bytes());
                actual_values.update(actual.canonical_bytes());
                range.present += 1;
                s.proof.target_null_notes += u32::from(actual.notes.is_none());
                s.proof.target_empty_notes += u32::from(actual.notes.as_deref() == Some(""));
                s.proof.target_null_phones += u32::from(actual.phone.is_none());
                if let Some(d) = difference(&row, &actual) {
                    s.proof.different += 1;
                    if s.proof.differences.len() < 16 {
                        s.proof.differences.push(d)
                    }
                } else {
                    range.matched += 1;
                    s.proof.matched += 1
                }
            } else {
                s.proof.missing += 1;
                if s.proof.differences.len() < 16 {
                    s.proof.differences.push(TransferDifference {
                        key: row.id.to_string(),
                        column: "id".into(),
                        expected: row.id.to_string(),
                        observed: "Missing".into(),
                    })
                }
            }
        }
        s.ranges.push(range);
    }
    while dest.peek().await?.is_some() {
        extras.update(dest.take().canonical_bytes());
        s.proof.destination_only += 1
    }
    if s.rows + s.proof.destination_only > MAX_ROWS {
        return Err(
            "The projected destination would exceed the 1,000,000-row reconciliation limit.".into(),
        );
    }
    s.existing = dest.read;
    s.keys = format!("{:x}", keys.finalize());
    s.values = format!("{:x}", values.finalize());
    s.extra_hash = format!("{:x}", extras.finalize());
    s.proof.key_hash = Some(format!("{:x}", actual_keys.finalize()));
    s.proof.value_hash = Some(format!("{:x}", actual_values.finalize()));
    Ok(s)
}
pub(super) fn same_source(status: &TransferStatus, plan: &Plan, s: &Scan) -> bool {
    status.manifest.as_ref() == Some(&s.values)
        && status.key_hash.as_ref() == Some(&s.keys)
        && plan.chunks == s.chunks
}
