use super::{Result, adapter::Relational, adapter::Table};
use datastratum_core::{
    DiagramObjectRef, MovementDestinationObservation, MovementEngine, MovementVerificationTarget,
    MovementWriteMode, Row, Value,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub(super) const UNAVAILABLE: &str =
    "This receipt has no retained destination check for the uncertain write.";
pub(super) const CHANGED: &str =
    "The connection or table does not match the destination bound to this receipt.";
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
}

impl Evidence {
    pub(super) fn capture(
        endpoint: &dyn Relational,
        table: &Table,
        match_columns: &[String],
        columns: &[String],
        rows: &[Row],
        mode: MovementWriteMode,
    ) -> Option<Self> {
        if !endpoint.can_observe_destination()
            || table.physical_identity.is_empty()
            || table.revision.is_empty()
            || match_columns.is_empty()
            || !(1..=super::adapter::PAGE_ROWS).contains(&rows.len())
            || rows.iter().any(|row| row.len() != columns.len())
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
        for row in rows {
            let key = positions
                .iter()
                .map(|&index| {
                    row.get(index)
                        .cloned()
                        .filter(|value| value != &Value::Null)
                })
                .collect::<Option<Row>>()?;
            keys.push(key);
            expected.push(row_digest(row, &native_key_positions));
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
        let index = (counts.matched + counts.different + counts.missing) as usize;
        match row {
            None => counts.missing += 1,
            Some(row)
                if row.len() == self.columns.len()
                    && self.expected.get(index)
                        == Some(&row_digest(&row, &self.native_key_positions)) =>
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

fn row_digest(row: &[Value], native_key_positions: &[usize]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for (position, value) in row.iter().enumerate() {
        // A keyed update leaves its existing key fields untouched. The native
        // unique lookup establishes their equality under the reviewed key.
        if native_key_positions.contains(&position) {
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
    hash.finalize().into()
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
    let text = text
        .strip_suffix("+00:00")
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
