use super::{Result, adapter::Relational, adapter::Table};
use datastratum_core::{
    DiagramObjectRef, MovementBlobDigest, MovementDestinationObservation, MovementEngine,
    MovementRow, MovementVerificationTarget, MovementWriteMode, Row, Value,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub(super) const UNAVAILABLE: &str =
    "This receipt has no retained destination check for the uncertain write.";
pub(super) const CHANGED: &str =
    "The connection or table does not match the destination bound to this receipt.";
pub(super) const LEGACY_POSTGRES: &str = "This receipt identifies the PostgreSQL table by the server start time, as earlier DataStratum versions did, so it cannot be matched to the destination. Check the destination table directly before making a new write decision.";
pub(super) const EVIDENCE_BYTES: usize = 128 * 1024;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Evidence {
    pub(super) engine: MovementEngine,
    pub(super) database: String,
    authority: Option<String>,
    pub(super) object: DiagramObjectRef,
    physical: String,
    revision: String,
    pub(crate) match_columns: Vec<String>,
    pub(crate) columns: Vec<String>,
    pub(crate) keys: Vec<Row>,
    native_key_positions: Vec<usize>,
    expected: Vec<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    blob_positions: Vec<Vec<usize>>,
}

impl Evidence {
    #[cfg(test)]
    pub(super) fn capture(
        endpoint: &dyn Relational,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        mode: MovementWriteMode,
    ) -> Option<Self> {
        let rows = rows
            .iter()
            .cloned()
            .map(MovementRow::from)
            .collect::<Vec<_>>();
        Self::capture_rows(endpoint, table, match_columns, columns, &rows, mode)
    }

    pub(super) fn capture_rows(
        endpoint: &dyn Relational,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[MovementRow],
        mode: MovementWriteMode,
    ) -> Option<Self> {
        if !endpoint.can_observe_destination()
            || table.physical_identity.is_empty()
            || table.revision.is_empty()
            || match_columns.is_empty()
            || !(1..=super::adapter::PAGE_ROWS).contains(&rows.len())
            || rows.iter().any(|row| row.values.len() != columns.len())
        {
            return None;
        }
        let positions = match_columns
            .iter()
            .map(|key| columns.iter().position(|column| column == key))
            .collect::<Option<Vec<_>>>()?;
        let native_key_positions = if mode == MovementWriteMode::Append {
            vec![]
        } else {
            positions.clone()
        };
        let mut keys = Vec::with_capacity(rows.len());
        let mut expected = Vec::with_capacity(rows.len());
        let mut blob_positions = Vec::new();
        let retain_blobs = rows.iter().any(|row| !row.blobs.is_empty());
        for row in rows {
            let key = positions
                .iter()
                .map(|&index| {
                    row.values
                        .get(index)
                        .cloned()
                        .filter(|value| value != &Value::Null)
                })
                .collect::<Option<Row>>()?;
            keys.push(key);
            let blobs = row
                .blobs
                .iter()
                .map(|(&index, blob)| (index, blob.fingerprint()))
                .collect::<BTreeMap<_, _>>();
            let positions: Vec<_> = blobs.keys().copied().collect();
            expected.push(row_digest(
                &row.values,
                &native_key_positions,
                &positions,
                &blobs,
            )?);
            if retain_blobs {
                blob_positions.push(positions);
            }
        }
        let identity = endpoint.endpoint();
        let evidence = Self {
            engine: identity.engine,
            database: identity.database.clone(),
            authority: endpoint.verification_authority(),
            object: table.object.clone(),
            physical: table.physical_identity.clone(),
            revision: table.revision.clone(),
            match_columns: match_columns.to_vec(),
            columns: columns.to_vec(),
            keys,
            native_key_positions,
            expected,
            blob_positions,
        };
        (serde_json::to_vec(&evidence).ok()?.len() <= EVIDENCE_BYTES).then_some(evidence)
    }

    pub(super) fn target(&self) -> MovementVerificationTarget {
        MovementVerificationTarget {
            engine: self.engine,
            database: self.database.clone(),
            object: self.object.clone(),
        }
    }

    pub(super) async fn check(
        &self,
        endpoint: &dyn Relational,
    ) -> Result<MovementDestinationObservation> {
        if !(1..=super::adapter::PAGE_ROWS).contains(&self.keys.len())
            || self.keys.len() != self.expected.len()
            || self.match_columns.is_empty()
            || self
                .keys
                .iter()
                .any(|key| key.len() != self.match_columns.len() || key.contains(&Value::Null))
        {
            return Err(UNAVAILABLE.into());
        }
        let identity = endpoint.endpoint();
        if !endpoint.can_observe_destination()
            || identity.engine != self.engine
            || identity.database != self.database
            || endpoint.verification_authority() != self.authority
        {
            return Err(CHANGED.into());
        }
        endpoint.check_current().await?;
        let table = endpoint.inspect(&self.object).await?.ok_or(CHANGED)?;
        if super::adapter::legacy_postgres_identity(
            self.engine,
            &self.physical,
            &table.physical_identity,
        ) {
            return Err(LEGACY_POSTGRES.into());
        }
        if self.physical != table.physical_identity || self.revision != table.revision {
            return Err(CHANGED.into());
        }
        let count = endpoint.observe_destination(&table, self).await?;
        endpoint.check_current().await?;
        if count.matched + count.different + count.missing != self.keys.len() as u32 {
            return Err("The destination check did not observe every retained key.".into());
        }
        Ok(MovementDestinationObservation {
            matched: count.matched,
            different: count.different,
            missing: count.missing,
            observed_at: OffsetDateTime::now_utc()
                .format(&Rfc3339)
                .map_err(|_| super::journal::ERROR)?,
        })
    }

    pub(crate) fn observe(&self, counts: &mut Counts, row: Option<Row>) {
        self.observe_blobs(counts, row, &BTreeMap::new());
    }

    pub(crate) fn has_blobs(&self) -> bool {
        !self.blob_positions.is_empty()
    }

    pub(crate) fn blob_positions(&self, index: usize) -> &[usize] {
        self.blob_positions.get(index).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn observe_blobs(
        &self,
        counts: &mut Counts,
        row: Option<Row>,
        blobs: &BTreeMap<usize, MovementBlobDigest>,
    ) {
        let index = (counts.matched + counts.different + counts.missing) as usize;
        let positions = self.blob_positions(index);
        match row {
            None => counts.missing += 1,
            Some(row)
                if row.len() == self.columns.len()
                    && blobs.keys().all(|position| positions.contains(position))
                    && row_digest(&row, &self.native_key_positions, positions, blobs)
                        .is_some_and(|digest| self.expected.get(index) == Some(&digest)) =>
            {
                counts.matched += 1
            }
            Some(_) => counts.different += 1,
        }
    }
}

#[derive(Default)]
pub(crate) struct Counts {
    matched: u32,
    different: u32,
    missing: u32,
}

pub(crate) fn authority_digest(authority: impl Serialize) -> String {
    let encoded = serde_json::to_vec(&authority).expect("portable endpoint identity");
    format!("{:x}", Sha256::digest(encoded))
}

fn row_digest(
    row: &[Value],
    native_key_positions: &[usize],
    blob_positions: &[usize],
    blobs: &BTreeMap<usize, MovementBlobDigest>,
) -> Option<[u8; 32]> {
    let mut hash = Sha256::new();
    for (position, value) in row.iter().enumerate() {
        // A keyed update leaves its existing key fields untouched. The native
        // unique lookup establishes their equality under the reviewed key.
        if native_key_positions.contains(&position) {
            continue;
        }
        if blob_positions.contains(&position) {
            let fingerprint = blobs
                .get(&position)
                .cloned()
                .or_else(|| MovementBlobDigest::inline(value))?;
            let encoded = serde_json::to_vec(&fingerprint).ok()?;
            hash.update((encoded.len() as u64).to_be_bytes());
            hash.update(encoded);
            continue;
        }
        let canonical = match value {
            Value::Decimal(text) => Value::Decimal(decimal(text)),
            Value::Temporal(text) => Value::Temporal(temporal(text)),
            Value::Uuid(text) => Value::Uuid(text.to_ascii_lowercase()),
            Value::Float(text) => Value::Float(text.parse::<f64>().map_or_else(
                |_| text.clone(),
                |value| format!("{:016x}", value.to_bits()),
            )),
            other => other.clone(),
        };
        let encoded = serde_json::to_vec(&canonical).expect("portable movement values");
        hash.update((encoded.len() as u64).to_be_bytes());
        hash.update(encoded);
    }
    Some(hash.finalize().into())
}

fn decimal(text: &str) -> String {
    let unsigned = text.trim_start_matches(['-', '+']);
    let (whole, fractional) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let whole = whole.trim_start_matches('0');
    let fractional = fractional.trim_end_matches('0');
    let sign = if text.starts_with('-') && !(whole.is_empty() && fractional.is_empty()) {
        "-"
    } else {
        ""
    };
    format!("{sign}{whole}.{fractional}")
}

fn temporal(text: &str) -> String {
    let text = text.replace(' ', "T");
    // Engines spell a zero offset as Z, +00:00, +00 or -00:00. A suffix only
    // counts as an offset after a time of day.
    let text = ["+00:00", "-00:00", "+00", "-00"]
        .iter()
        .find_map(|zero| text.strip_suffix(zero).filter(|time| time.contains(':')))
        .map_or_else(|| text.clone(), |utc| format!("{utc}Z"));
    let Some((whole, trailing)) = text.split_once('.') else {
        return text;
    };
    let suffix = trailing
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(trailing.len());
    let fractional = trailing[..suffix].trim_end_matches('0');
    if fractional.is_empty() {
        format!("{whole}{}", &trailing[suffix..])
    } else {
        format!("{whole}.{fractional}{}", &trailing[suffix..])
    }
}

#[cfg(test)]
mod tests {
    use super::temporal;

    #[test]
    fn zero_offsets_compare_as_utc() {
        for spelling in [
            "2026-03-01 10:15:30.25Z",
            "2026-03-01T10:15:30.250+00:00",
            "2026-03-01 10:15:30.25+00",
            "2026-03-01T10:15:30.2500-00:00",
            "2026-03-01T10:15:30.25-00",
        ] {
            assert_eq!(temporal(spelling), "2026-03-01T10:15:30.25Z", "{spelling}");
        }
        assert_eq!(temporal("10:15:30+00"), "10:15:30Z");
        // Other offsets and plain dates stay as written.
        assert_eq!(
            temporal("2026-03-01T10:15:30+01:00"),
            "2026-03-01T10:15:30+01:00"
        );
        assert_eq!(temporal("2026-03-01"), "2026-03-01");
    }
}
