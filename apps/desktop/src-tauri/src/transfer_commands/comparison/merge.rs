//! Merge two ordered snapshots using native signed keys and lossless mapped values.
use datastratum_core::{
    CustomerCompareExample as Example, CustomerCompareKind as Kind, CustomerCompareResult,
    CustomerCompareValues, TransferCustomer,
};
use std::cmp::Ordering;

const EXAMPLE_LIMIT: usize = 128;
const EXAMPLE_BYTES: usize = 512 * 1024;

#[derive(Default)]
pub(super) struct Counts {
    equal: u64,
    changed: u64,
    source_only: u64,
    target_only: u64,
    bytes: usize,
    limited: bool,
    examples: Vec<Example>,
}
fn values(row: TransferCustomer) -> CustomerCompareValues {
    CustomerCompareValues {
        name: row.name,
        email: row.email,
        credit_limit: row.credit_limit,
        joined_at: row.joined_at,
        notes: row.notes,
        phone: row.phone,
    }
}
impl Counts {
    pub fn consume(&mut self, a: Option<TransferCustomer>, b: Option<TransferCustomer>) {
        let (kind, id) = match (&a, &b) {
            (Some(x), Some(y)) if x == y => {
                self.equal += 1;
                return;
            }
            (Some(x), Some(_)) => {
                self.changed += 1;
                (Kind::Changed, x.id)
            }
            (Some(x), None) => {
                self.source_only += 1;
                (Kind::SourceOnly, x.id)
            }
            (None, Some(y)) => {
                self.target_only += 1;
                (Kind::TargetOnly, y.id)
            }
            (None, None) => return,
        };
        if self.limited || self.examples.len() == EXAMPLE_LIMIT {
            self.limited = true;
            return;
        }
        let example = Example {
            key: id.to_string(),
            kind,
            source: a.map(values),
            target: b.map(values),
        };
        // Count the actual serialized bytes, including JSON escaping and array separators.
        let bytes = serde_json::to_vec(&example)
            .expect("string-only customer example")
            .len()
            + 1;
        if self.bytes + bytes + 2 > EXAMPLE_BYTES {
            self.limited = true;
            return;
        }
        self.bytes += bytes;
        self.examples.push(example);
    }
    pub fn observed(&self) -> (u64, u64) {
        (
            self.equal + self.changed + self.source_only,
            self.equal + self.changed + self.target_only,
        )
    }
    pub fn finish(self) -> CustomerCompareResult {
        CustomerCompareResult {
            equal: self.equal.to_string(),
            changed: self.changed.to_string(),
            source_only: self.source_only.to_string(),
            target_only: self.target_only.to_string(),
            examples_limited: self.limited,
            example_limit: EXAMPLE_LIMIT as u32,
            example_byte_limit: EXAMPLE_BYTES as u32,
            examples: self.examples,
        }
    }
}

// Empty cursors here mean the driver reached EOF, never just a page boundary.
pub(super) fn next_sides(
    a: Option<&TransferCustomer>,
    b: Option<&TransferCustomer>,
) -> (bool, bool) {
    match (a, b) {
        (Some(a), Some(b)) => match a.id.cmp(&b.id) {
            Ordering::Less => (true, false),
            Ordering::Equal => (true, true),
            Ordering::Greater => (false, true),
        },
        (a, b) => (a.is_some(), b.is_some()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn customer(id: i64, name: &str) -> TransferCustomer {
        TransferCustomer {
            id,
            name: name.into(),
            email: "fixture@example.invalid".into(),
            credit_limit: "0.00000001".into(),
            joined_at: "2025-11-01 01:22:33.000001".into(),
            notes: None,
            phone: None,
        }
    }
    #[test]
    fn retained_prefix_is_bounded_without_losing_late_differences() {
        let mut c = Counts::default();
        c.consume(None, Some(customer(i64::MIN, "first")));
        for id in 0..200 {
            c.consume(Some(customer(id, "Case")), Some(customer(id, "case")));
        }
        c.consume(
            Some(customer(i64::MAX, "equal")),
            Some(customer(i64::MAX, "equal")),
        );
        assert_eq!(c.observed(), (201, 202));
        let r = c.finish();
        assert_eq!(r.equal, "1");
        assert_eq!(r.changed, "200");
        assert_eq!(r.target_only, "1");
        assert!(r.examples_limited);
        assert_eq!(r.examples.len(), EXAMPLE_LIMIT);
        assert_eq!(r.examples[0].key, i64::MIN.to_string());
        assert!(r.examples[0].source.is_none());
    }
    #[test]
    fn escaped_bytes_count_toward_retention_without_truncating_a_value() {
        let mut c = Counts::default();
        c.consume(Some(customer(-10, "first")), None);
        c.consume(Some(customer(-1, &"\u{0001}".repeat(100000))), None);
        c.consume(Some(customer(1, "last")), None);
        let r = c.finish();
        assert_eq!(r.source_only, "3");
        assert!(r.examples_limited);
        assert_eq!(r.examples.len(), 1);
        assert_eq!(r.examples[0].key, "-10");
    }
}
