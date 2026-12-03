use super::*;
use crate::private_state::open_authority_store;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

pub(super) struct Activation {
    pub config: Config,
    pub phase: String,
    pub reason: Option<String>,
    pub next: i64,
}
pub(super) struct Ledger {
    db: Connection,
    _lock: crate::private_state::Ownership,
}
fn db<T>(r: rusqlite::Result<T>) -> Result<T> {
    r.map_err(|_| PRIVATE.into())
}
fn encode<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_string(v).map_err(|_| PRIVATE.into())
}
fn decode<T: serde::de::DeserializeOwned>(s: String) -> Result<T> {
    serde_json::from_str(&s).map_err(|_| PRIVATE.into())
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Evidence {
    pub bytes: u64,
    pub sha256: String,
}
pub(super) fn steps() -> Vec<ScheduleStep> {
    ["snapshot", "backup", "verify"]
        .into_iter()
        .map(|id| ScheduleStep {
            id: id.into(),
            phase: "pending".into(),
            detail: None,
            sqlstate: None,
            exit_code: None,
        })
        .collect()
}
pub(super) fn terminal(
    run: &mut ScheduleRun,
    phase: &str,
    reason: Option<String>,
    at: i64,
) -> Result<()> {
    for step in &mut run.steps {
        if step.phase == "running" {
            step.phase = phase.into()
        } else if step.phase == "pending" {
            step.phase = "skipped".into()
        }
    }
    run.phase = phase.into();
    run.reason = reason;
    run.ended_at = Some(timing::iso(at)?);
    Ok(())
}
impl Ledger {
    pub fn open(dir: &Path) -> Result<Self> {
        let (db_, lock) = open_authority_store(&dir.join("schedules"), "jobs.sqlite")?;
        scratch::recover(dir)?;
        db(db_.execute_batch("PRAGMA trusted_schema=off; PRAGMA foreign_keys=on;
          CREATE TABLE IF NOT EXISTS schedules(folder TEXT NOT NULL,job TEXT NOT NULL,activation TEXT NOT NULL,
             config TEXT NOT NULL,phase TEXT NOT NULL,reason TEXT,next_day TEXT NOT NULL,next_ms INTEGER NOT NULL,
             PRIMARY KEY(folder,job));
          CREATE TABLE IF NOT EXISTS schedule_runs(id TEXT PRIMARY KEY,folder TEXT NOT NULL,job TEXT NOT NULL,day TEXT NOT NULL,
             phase TEXT NOT NULL,receipt TEXT NOT NULL,config TEXT NOT NULL,evidence TEXT,observed INTEGER NOT NULL DEFAULT 0, UNIQUE(folder,job,day));
          CREATE TABLE IF NOT EXISTS schedule_snapshot_refs(run TEXT PRIMARY KEY REFERENCES schedule_runs(id) ON DELETE CASCADE, fingerprint TEXT NOT NULL);
          CREATE INDEX IF NOT EXISTS schedule_run_scope ON schedule_runs(folder,job);"))?;
        let ledger = Self {
            db: db_,
            _lock: lock,
        };
        let tx = db(ledger.db.unchecked_transaction())?;
        let mut recovering = Vec::new();
        {
            let mut q = db(tx.prepare(
                "SELECT receipt FROM schedule_runs WHERE phase IN ('running','cancelling')",
            ))?;
            for row in db(q.query_map([], |r| r.get::<_, String>(0)))? {
                recovering.push(decode::<ScheduleRun>(db(row)?)?)
            }
        }
        for mut run in recovering {
            terminal(&mut run,"uncertain",Some("The previous desktop closed before its worker reported the outcome. Check the local output.".into()),now()?)?;
            Self::save_on(&tx, &run)?;
        }
        db(tx.commit())?;
        Ok(ledger)
    }
    pub fn enable(&self, c: &Config, at: i64) -> Result<()> {
        let next = timing::Daily::new(&c.review.cron, &c.review.timezone)?.next(at)?;
        let tx = db(self.db.unchecked_transaction())?;
        let count: i64 = db(tx.query_row(
            "SELECT COUNT(*) FROM schedules WHERE phase='active' AND NOT(folder=? AND job=?)",
            params![c.review.folder_identity, c.review.job_id],
            |r| r.get(0),
        ))?;
        if count >= 128 {
            return Err("The device already has 128 active schedules.".into());
        }
        db(tx.execute("INSERT INTO schedules VALUES(?,?,?,?,'active',NULL,?,?) ON CONFLICT(folder,job) DO UPDATE SET
            activation=excluded.activation,config=excluded.config,phase='active',reason=NULL,next_day=excluded.next_day,next_ms=excluded.next_ms",
            params![c.review.folder_identity,c.review.job_id,c.activation,encode(c)?,next.date.to_string(),next.at]))?;
        db(tx.commit())
    }
    pub fn history_jobs(
        &self,
        folder: &str,
        after: &str,
    ) -> Result<Vec<datastratum_core::PortableJob>> {
        let mut query = db(self.db.prepare(
            "SELECT job,json_extract(config,'$.review.name'),json_extract(config,'$.review.path'),
             json_extract(config,'$.review.reference') FROM schedules
             WHERE folder=? AND job>? ORDER BY job LIMIT 32",
        ))?;
        db(query.query_map(params![folder, after], |row| {
            Ok(datastratum_core::PortableJob {
                id: row.get(0)?,
                name: row.get(1)?,
                path: row.get(2)?,
                reference: row.get(3)?,
            })
        }))?
        .map(db)
        .collect()
    }
    pub fn activation(&self, folder: &str, job: &str) -> Result<Option<Activation>> {
        let row: Option<(String, String, Option<String>, i64)> = db(self
            .db
            .query_row(
                "SELECT config,phase,reason,next_ms FROM schedules WHERE folder=? AND job=?",
                params![folder, job],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional())?;
        row.map(|(c, phase, reason, next)| {
            Ok(Activation {
                config: decode(c)?,
                phase,
                reason,
                next,
            })
        })
        .transpose()
    }
    pub fn deactivate(&self, activation: &str, phase: &str, reason: &str) -> Result<()> {
        if db(self.db.execute("UPDATE schedules SET phase=?,reason=? WHERE activation=? AND phase IN ('active','suspended')",params![phase,reason,activation]))?==1{Ok(())}else{Err(STALE.into())}
    }
    pub fn runs(&self, folder: &str, job: &str) -> Result<Vec<ScheduleRun>> {
        let mut q=db(self.db.prepare("SELECT receipt FROM (SELECT receipt,rowid AS n FROM schedule_runs WHERE folder=? AND job=? ORDER BY (phase IN ('running','cancelling') OR (phase='uncertain' AND observed=0)) DESC,rowid DESC LIMIT 128) ORDER BY n DESC"))?;
        db(q.query_map(params![folder, job], |r| r.get::<_, String>(0)))?
            .map(|r| decode(db(r)?))
            .collect()
    }
    pub fn run(&self, id: &str) -> Result<(Config, ScheduleRun, Option<Evidence>)> {
        let (c, r, e): (String, String, Option<String>) = db(self.db.query_row(
            "SELECT config,receipt,evidence FROM schedule_runs WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ))?;
        Ok((decode(c)?, decode(r)?, e.map(decode).transpose()?))
    }
    fn save_on(conn: &Connection, r: &ScheduleRun) -> Result<()> {
        db(conn.execute(
            "UPDATE schedule_runs SET receipt=?,phase=? WHERE id=?",
            params![encode(r)?, r.phase, r.id],
        ))?;
        Ok(())
    }
    pub fn edit(
        &self,
        id: &str,
        change: impl FnOnce(&mut ScheduleRun) -> Result<()>,
    ) -> Result<()> {
        let mut r = self.run(id)?.1;
        if !matches!(r.phase.as_str(), "running" | "cancelling") {
            return Err("The run has ended.".into());
        }
        change(&mut r)?;
        Self::save_on(&self.db, &r)
    }
    pub fn interrupt(&self, ids: &[String]) -> Result<()> {
        let tx = db(self.db.unchecked_transaction())?;
        for id in ids {
            let mut r = self.run(id)?.1;
            if matches!(r.phase.as_str(), "running" | "cancelling") {
                terminal(&mut r,"uncertain",Some("The desktop closed before the original worker confirmed its outcome. Check the local output.".into()),now()?)?;
                Self::save_on(&tx, &r)?;
            }
        }
        db(tx.commit())
    }
    pub fn snapshot_pending(&self, id: &str, digest: &str) -> Result<()> {
        let count=db(self.db.execute("INSERT INTO schedule_snapshot_refs SELECT id,? FROM schedule_runs WHERE id=? AND phase='running'",params![digest,id]))?;
        if count != 1 {
            return Err(STALE.into());
        }
        Ok(())
    }
    pub fn snapshot_digest(&self, id: &str) -> Result<Option<String>> {
        db(self
            .db
            .query_row(
                "SELECT fingerprint FROM schedule_snapshot_refs WHERE run=?",
                [id],
                |r| r.get(0),
            )
            .optional())
    }
    pub fn publishing(&self, run: &str, e: &Evidence) -> Result<()> {
        if db(self.db.execute(
            "UPDATE schedule_runs SET evidence=? WHERE id=? AND phase='running'",
            params![encode(e)?, run],
        ))? != 1
        {
            return Err(STALE.into());
        }
        Ok(())
    }
    pub fn observe(&self, id: &str, reason: String) -> Result<()> {
        let mut r = self.run(id)?.1;
        if r.phase != "uncertain" {
            return Err("This run has no unresolved output.".into());
        }
        r.reason = Some(reason);
        db(self.db.execute(
            "UPDATE schedule_runs SET receipt=?,observed=1 WHERE id=? AND phase='uncertain'",
            params![encode(&r)?, id],
        ))?;
        Ok(())
    }
    pub fn due(
        &self,
        at: i64,
        started: i64,
        awake: bool,
        jobs: &crate::background_jobs::Jobs,
    ) -> Result<Vec<(Config, String, tokio::sync::OwnedSemaphorePermit)>> {
        let tx = db(self.db.unchecked_transaction())?;
        let mut todo = Vec::new();
        let mut claimed = Vec::new();
        {
            let mut q=db(tx.prepare("SELECT config,next_day FROM schedules WHERE phase='active' AND next_ms<=? ORDER BY next_ms LIMIT 128"))?;
            for row in db(q.query_map([at], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }))? {
                let (c, day) = db(row)?;
                todo.push((
                    decode::<Config>(c)?,
                    day.parse::<Date>().map_err(|_| CLOCK)?,
                ))
            }
        }
        for (c, mut day) in todo {
            let daily = timing::Daily::new(&c.review.cron, &c.review.timezone)?;
            loop {
                let slot = daily.slot(day)?;
                if slot.at > at {
                    db(tx.execute(
                        "UPDATE schedules SET next_day=?,next_ms=? WHERE activation=?",
                        params![day.to_string(), slot.at, c.activation],
                    ))?;
                    break;
                }
                let old = at.saturating_sub(slot.at) > 32 * 86_400_000;
                let blocks:bool=db(tx.query_row("SELECT EXISTS(SELECT 1 FROM schedule_runs WHERE folder=? AND job=? AND (phase IN ('running','cancelling') OR (phase='uncertain' AND observed=0)))",params![c.review.folder_identity,c.review.job_id],|r|r.get(0)))?;
                let mut permit = None;
                let (phase, reason) = if old {
                    (
                        "missed",
                        Some(
                            "Earlier missed daily occurrences were skipped during a long absence.",
                        ),
                    )
                } else if slot.gap {
                    (
                        "missed",
                        Some("The scheduled local time did not exist in this time zone."),
                    )
                } else if slot.at <= started || !awake || at - slot.at > GAP {
                    (
                        "missed",
                        Some(
                            "The desktop was closed, asleep or unavailable at the scheduled time.",
                        ),
                    )
                } else if blocks {
                    (
                        "overlap",
                        Some("An earlier run is active or has an unresolved output."),
                    )
                } else {
                    match jobs.admit() {
                        Ok(slot) => {
                            permit = Some(slot);
                            ("running", None)
                        }
                        Err(_) => (
                            "overlap",
                            Some("All three desktop background jobs are in use."),
                        ),
                    }
                };
                let run = ScheduleRun {
                    id: id(),
                    occurrence: timing::iso(slot.at)?,
                    phase: phase.into(),
                    reason: reason.map(str::to_owned),
                    started_at: if phase == "running" {
                        Some(timing::iso(at)?)
                    } else {
                        None
                    },
                    ended_at: if phase == "running" {
                        None
                    } else {
                        Some(timing::iso(at)?)
                    },
                    archive: None,
                    steps: if phase == "running" {
                        steps()
                    } else {
                        Vec::new()
                    },
                };
                let inserted=db(tx.execute("INSERT INTO schedule_runs(id,folder,job,day,phase,receipt,config) VALUES(?,?,?,?,?,?,?)
                    ON CONFLICT(folder,job,day) DO NOTHING",params![run.id,c.review.folder_identity,c.review.job_id,day.to_string(),phase,encode(&run)?,encode(&c)?]))?;
                if inserted == 1
                    && let Some(slot) = permit
                {
                    claimed.push((c.clone(), run.id, slot))
                }
                day = if old {
                    daily.next(at - 31 * 86_400_000)?.date
                } else {
                    day.tomorrow().map_err(|_| CLOCK)?
                };
            }
            db(tx.execute("DELETE FROM schedule_runs WHERE rowid IN(SELECT rowid FROM schedule_runs WHERE folder=? AND job=?
                AND phase NOT IN('running','cancelling') AND (phase!='uncertain' OR observed=1) ORDER BY rowid DESC LIMIT -1 OFFSET 128)",params![c.review.folder_identity,c.review.job_id]))?;
        }
        db(tx.commit())?;
        Ok(claimed)
    }
}
