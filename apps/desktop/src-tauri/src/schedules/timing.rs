//! Daily wall-clock schedules use the first occurrence in a fold. A gap has
//! a journal instant after the jump, but is never eligible for execution.
use super::*;
use jiff::{
    Timestamp,
    civil::Date,
    tz::{AmbiguousOffset, TimeZone},
};

#[derive(Clone)]
pub(super) struct Daily {
    zone: TimeZone,
    hour: i8,
    minute: i8,
}
pub(super) struct Slot {
    pub date: Date,
    pub at: i64,
    pub gap: bool,
}
impl Daily {
    pub fn new(cron: &str, timezone: &str) -> Result<Self> {
        let fields: Vec<_> = cron.split_ascii_whitespace().collect();
        if fields.len() != 5 || fields[2..] != ["*", "*", "*"] {
            return Err("Choose a daily five-field schedule.".into());
        }
        let parse = |s: &str, max: i8| {
            s.parse::<i8>()
                .ok()
                .filter(|n| (0..=max).contains(n) && s.bytes().all(|b| b.is_ascii_digit()))
                .ok_or("Invalid scheduled time.")
        };
        Ok(Self {
            zone: TimeZone::get(timezone).map_err(|_| "The IANA time zone is unavailable.")?,
            hour: parse(fields[1], 23)?,
            minute: parse(fields[0], 59)?,
        })
    }
    pub fn slot(&self, date: Date) -> Result<Slot> {
        let dt = date.at(self.hour, self.minute, 0, 0);
        let choice = self.zone.to_ambiguous_timestamp(dt);
        let gap = matches!(choice.offset(), AmbiguousOffset::Gap { .. });
        let instant = if gap {
            choice.later()
        } else {
            choice.earlier()
        }
        .map_err(|_| "Invalid time zone transition.")?;
        Ok(Slot {
            date,
            at: instant.as_millisecond(),
            gap,
        })
    }
    pub fn next(&self, after: i64) -> Result<Slot> {
        let date = Timestamp::from_millisecond(after)
            .map_err(|_| CLOCK)?
            .to_zoned(self.zone.clone())
            .date();
        let at = self.slot(date)?;
        if at.at > after {
            return Ok(at);
        }
        self.slot(date.tomorrow().map_err(|_| CLOCK)?)
    }
}
pub(super) fn iso(ms: i64) -> Result<String> {
    Timestamp::from_millisecond(ms)
        .map(|t| t.to_string())
        .map_err(|_| CLOCK.into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dst_gap_and_fold_keep_one_local_date() {
        let zone = "America/New_York";
        let daily = Daily::new("30 2 * * *", zone).unwrap();
        assert!(daily.slot("2025-03-09".parse().unwrap()).unwrap().gap);
        let repeat = Daily::new("30 1 * * *", zone).unwrap();
        let slot = repeat.slot("2025-11-02".parse().unwrap()).unwrap();
        assert!(!slot.gap);
        assert_eq!(iso(slot.at).unwrap(), "2025-11-02T05:30:00Z");
        assert_eq!(repeat.next(slot.at).unwrap().date.to_string(), "2025-11-03");
    }
}
