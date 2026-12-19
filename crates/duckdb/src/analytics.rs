//! A workspace for explicitly copied, typed local datasets. With analytics resources
//! configured it is a DuckDB file in a private folder, removed when the workspace closes;
//! otherwise it is held in memory.
use crate::{
    Column, Engine, Error, Kind, Preview, Result, Session, SourceKind, Table, identifier, literal,
    preview, resources,
};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

/// The joined rows shown from a join. The join itself has no row limit.
pub const JOIN_ROWS: usize = 1_000;
pub const JOIN_BYTES: usize = 512 * 1024;
/// Free disk a copy or join leaves for the rest of the machine, where the platform
/// reports free disk. A copy measures the folder before every chunk of up to 2,048 rows.
pub const DISK_RESERVE_BYTES: u64 = 2 << 30;

#[derive(Clone, Debug)]
pub struct Dataset {
    pub kind: SourceKind,
    pub alias: String,
    pub columns: Vec<Column>,
    pub rows: u64,
    /// Growth of the workspace folder from the copy, when the workspace is on disk.
    pub stored_bytes: Option<u64>,
}

/// What a copy of one source is expected to take, from the source's metadata only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SourceSize {
    pub rows: Option<u64>,
    pub bytes: Option<u64>,
}

/// Disk used and allowed for one on-disk workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    pub used: u64,
    pub budget: u64,
    pub free: Option<u64>,
    /// The workspace's memory limit: at most this much of a copy is held in memory,
    /// where the folder does not count it yet, and written at once.
    pub memory: u64,
    /// Bytes in the spill folder, which the folder already counts.
    pub spill: u64,
    /// What DuckDB holds in memory now, up to the memory limit: a running copy, and a
    /// copy that is committed but still only in the log.
    pub held: u64,
}
impl Space {
    /// The budget left, and no more than the free disk less the reserve. A join's
    /// temporary files may use all of it.
    pub fn left(&self) -> u64 {
        let left = self.budget.saturating_sub(self.used);
        self.free.map_or(left, |free| {
            left.min(free.saturating_sub(DISK_RESERVE_BYTES))
        })
    }
    /// The largest copy that fits by the copy's own rule, [`pending`]. A copy of `n`
    /// bytes holds up to the smaller of `n` and the memory limit in memory and spills
    /// the rest, which the folder counts; at COMMIT both are written to the log once
    /// more.
    ///
    /// What DuckDB already holds counts as part of the copy, since the copy's checks
    /// count all of it: the largest total `t` that fits, less what is held now.
    pub fn available(&self) -> u64 {
        let room = self.left().saturating_sub(pending(self.spill));
        let memory = self.memory;
        // t <= memory: pending(t) <= room. t > memory: (t - memory) + pending(t) <= room.
        let total = if room <= pending(memory) {
            room / 9 * 8
        } else {
            room.saturating_add(memory) / 17 * 8
        };
        total.saturating_sub(self.held)
    }
}
#[derive(Clone, Debug)]
pub struct JoinSpec {
    pub left_key: String,
    pub right_key: String,
    pub group: String,
    pub measure: String,
}
#[derive(Debug, Clone)]
pub struct Joined {
    /// The first joined rows in order. `limited` is set when more rows matched.
    pub joined: Preview,
    pub chart: Preview,
    /// Every row the join matched.
    pub matched: u64,
    /// The joined rows stop before a row holding a value too large to show.
    pub value_too_large: bool,
    pub joined_sql: String,
    pub chart_sql: String,
}

/// Why the last copy or join stopped with `Kind::Limit`, when DataStratum stopped it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The workspace reached its disk budget.
    Budget,
    /// Free disk would fall under the reserve. `needed` is the free disk the copy or
    /// join needed: the reserve, and what DuckDB could still write.
    FreeDisk { needed: u64 },
    /// The chart has more than 1,000 groups or 512 KiB of data.
    ChartSize,
    /// A chart value is too large to show.
    ChartValue,
}

/// The private folder of an on-disk workspace, its disk budget and its memory limit.
struct Disk {
    dir: PathBuf,
    budget: u64,
    memory: u64,
}

pub struct Workspace {
    pub(crate) engine: Engine,
    datasets: Vec<Dataset>,
    /// The copies committed but not yet written into the database file.
    in_log: Vec<usize>,
    disk: Option<Disk>,
    copied: Arc<AtomicU64>,
    refusal: Cell<Option<Refusal>>,
    #[cfg(test)]
    pub(crate) checkpoint: &'static str,
    #[cfg(test)]
    pub(crate) after_chunk: Option<Box<dyn Fn() + Send>>,
    /// Test builds only: the free disk the workspace sees, in place of the real figure.
    #[cfg(test)]
    pub(crate) free_disk: Option<u64>,
    /// Test builds only: the statement that ends a copy's transaction.
    #[cfg(test)]
    pub(crate) commit: &'static str,
    /// Test builds only: when set, every check records in `reserved` the most it let
    /// the folder reach: the folder, what DuckDB holds and the spilled bytes.
    #[cfg(test)]
    pub(crate) record_reserved: bool,
    #[cfg(test)]
    pub(crate) reserved: Cell<u64>,
    /// Test builds only: the folder and log size the last checkpoint decision saw.
    #[cfg(test)]
    pub(crate) checkpoint_reserved: Cell<u64>,
}

/// The workspace log's size.
fn log_bytes(dir: &Path) -> u64 {
    std::fs::symlink_metadata(dir.join("workspace.duckdb.wal")).map_or(0, |m| m.len())
}

/// What DuckDB can still write for a copy that holds `held` bytes in memory and the
/// spill folder: the log COMMIT writes. On 1 KiB text rows the log was measured at about
/// 1% above the buffers it serializes; an eighth is allowed. That is a margin on one
/// measured shape, not a proof.
fn pending(held: u64) -> u64 {
    held.saturating_add(held / 8)
}

// The type declaration is inserted into generated DDL. Only canonical built-in scalar
// names are admitted. No user-defined type, collation or catalog expression is replayed.
fn decimal(ty: &str) -> bool {
    let Some((p, s)) = ty
        .strip_prefix("DECIMAL(")
        .and_then(|v| v.strip_suffix(')'))
        .and_then(|v| v.split_once(','))
    else {
        return false;
    };
    let (Ok(precision), Ok(scale)) = (p.parse::<u8>(), s.parse::<u8>()) else {
        return false;
    };
    (1..=38).contains(&precision)
        && scale <= precision
        && p == precision.to_string()
        && s == scale.to_string()
}
fn exact_measure(ty: &str) -> bool {
    matches!(
        ty,
        "TINYINT"
            | "SMALLINT"
            | "INTEGER"
            | "BIGINT"
            | "HUGEINT"
            | "UTINYINT"
            | "USMALLINT"
            | "UINTEGER"
            | "UBIGINT"
    ) || decimal(ty)
}
fn admitted(ty: &str) -> bool {
    exact_measure(ty)
        || matches!(
            ty,
            "BOOLEAN"
                | "UHUGEINT"
                | "FLOAT"
                | "DOUBLE"
                | "VARCHAR"
                | "BLOB"
                | "DATE"
                | "TIME"
                | "TIME_NS"
                | "TIME WITH TIME ZONE"
                | "TIMESTAMP"
                | "TIMESTAMP_S"
                | "TIMESTAMP_MS"
                | "TIMESTAMP_NS"
                | "TIMESTAMP WITH TIME ZONE"
                | "INTERVAL"
                | "JSON"
                | "UUID"
                | "BIT"
        )
}
fn valid_alias(alias: &str) -> bool {
    let bytes = alias.as_bytes();
    (1..=32).contains(&bytes.len())
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}
fn active(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(Error {
            kind: Kind::Limit,
            native_type: Some("DUCKDB_ERROR_INTERRUPT".into()),
        });
    }
    Ok(())
}

impl Session {
    fn analytics_status(&self) -> Result<()> {
        self.status()?;
        if self.kind() == SourceKind::Database {
            self.selection.file.same_contents()?;
        }
        Ok(())
    }
    fn analytics_relation(&self, table: Option<&Table>) -> Result<(String, Vec<Column>)> {
        let source = self.resolve_relation(&self.engine, table)?;
        if source.limited || source.columns.iter().any(|c| !admitted(&c.native_type)) {
            return Err(Kind::Limit.into());
        }
        Ok((source.from, source.columns))
    }
    /// Rows and disk a copy of this source is expected to take, from metadata only.
    /// A Parquet file reports its uncompressed column sizes. A DuckDB table reports its
    /// share, by estimated rows, of the blocks its database file uses.
    pub fn analytics_size(&self, table: Option<&Table>) -> Result<SourceSize> {
        self.analytics_status()?;
        let result = self.engine.read(|| {
            let sql = match table {
                None => {
                    self.selection.file.check_parquet()?;
                    let path = literal(self.native_path.path.to_str().ok_or(Kind::Invalid)?);
                    format!(
                        "SELECT (SELECT SUM(num_rows) FROM system.main.parquet_file_metadata({path}))::VARCHAR,
                                (SELECT SUM(total_uncompressed_size) FROM system.main.parquet_metadata({path}))::VARCHAR"
                    )
                }
                Some(table) => {
                    self.resolve_relation(&self.engine, Some(table))?;
                    format!(
                        "WITH t AS (SELECT estimated_size AS n, database_name AS db FROM system.main.duckdb_tables()
                                    WHERE database_oid={} AND schema_oid={} AND table_oid={}),
                              all_rows AS (SELECT SUM(estimated_size) AS n FROM system.main.duckdb_tables()
                                    WHERE database_oid={}),
                              size AS (SELECT used_blocks * block_size AS bytes FROM system.main.pragma_database_size()
                                    WHERE database_name=(SELECT db FROM t))
                         SELECT (SELECT n FROM t)::VARCHAR,
                                (SELECT CASE WHEN all_rows.n > 0 THEN (size.bytes * (SELECT n FROM t) / all_rows.n)::BIGINT END
                                 FROM all_rows, size)::VARCHAR",
                        table.database_id, table.schema_id, table.id, table.database_id
                    )
                }
            };
            let (rows, _) = self.engine.strings(&sql, 2, 1, 64)?;
            let value = |i: usize| {
                rows.first()
                    .and_then(|r| r.get(i))
                    .and_then(|v| v.as_deref())
                    .and_then(|v| v.parse::<u64>().ok())
            };
            Ok(SourceSize {
                rows: value(0),
                bytes: value(1),
            })
        });
        self.analytics_status()?;
        result
    }
    /// Inspect the read-only source schema ahead of an explicit copy.
    pub fn analytics_columns(&self, table: Option<&Table>) -> Result<Vec<Column>> {
        self.analytics_status()?;
        let result = self
            .engine
            .read(|| self.analytics_relation(table).map(|(_, cols)| cols));
        self.analytics_status()?;
        result
    }
}

impl Workspace {
    #[cfg(test)]
    pub(crate) fn engine(&self) -> &Engine {
        &self.engine
    }
    /// Opens a workspace on disk when analytics resources are configured, else in memory.
    pub fn new() -> Result<Self> {
        match resources::analytics() {
            Some(analytics) => Self::on_disk(&analytics),
            None => Self::with(Engine::open(None)?, None),
        }
    }
    /// Opens a workspace in a fresh private folder under `analytics.root`.
    pub fn on_disk(analytics: &resources::Analytics) -> Result<Self> {
        let engine = Engine::open_workspace(analytics)?;
        let dir = engine
            .folder()
            .map(Path::to_path_buf)
            .ok_or(Kind::Unavailable)?;
        Self::with(
            engine,
            Some(Disk {
                dir,
                budget: analytics.disk_budget_bytes,
                memory: analytics.memory_bytes,
            }),
        )
    }
    fn with(engine: Engine, disk: Option<Disk>) -> Result<Self> {
        // DuckDB refuses to turn external access back on while the database runs. The
        // configuration stays unlocked so each join can set its own spill limit; only
        // SQL generated here runs in the workspace.
        engine.execute("SET enable_external_access=false")?;
        // Only the copy's own checkpoint runs, after it checks the room for it: DuckDB's
        // automatic one could write a large log into the file at any COMMIT.
        engine.execute("SET checkpoint_threshold='1000TB'")?;
        // Closing would otherwise write a copy left in the log into the file, unchecked;
        // the folder is removed at close, so that write is only cost.
        engine.execute("PRAGMA disable_checkpoint_on_shutdown")?;
        Ok(Self {
            engine,
            datasets: vec![],
            in_log: vec![],
            disk,
            copied: Arc::default(),
            refusal: Cell::new(None),
            #[cfg(test)]
            checkpoint: "CHECKPOINT",
            #[cfg(test)]
            after_chunk: None,
            #[cfg(test)]
            free_disk: None,
            #[cfg(test)]
            commit: "COMMIT",
            #[cfg(test)]
            record_reserved: false,
            #[cfg(test)]
            reserved: Cell::new(0),
            #[cfg(test)]
            checkpoint_reserved: Cell::new(0),
        })
    }
    pub fn version(&self) -> &str {
        Engine::version()
    }
    /// The private folder of an on-disk workspace. It is removed when the workspace drops.
    pub fn folder(&self) -> Option<&Path> {
        self.disk.as_ref().map(|disk| disk.dir.as_path())
    }
    /// Why the last copy or join stopped with `Kind::Limit`, when DataStratum stopped it
    /// rather than DuckDB.
    pub fn refusal(&self) -> Option<Refusal> {
        self.refusal.get()
    }
    fn refuse(&self, refusal: Refusal) -> Error {
        self.refusal.set(Some(refusal));
        Kind::Limit.into()
    }
    /// Disk used and allowed, for an on-disk workspace: every file in its folder. A
    /// discarded copy's blocks stay in the database file until the workspace closes.
    pub fn space(&self) -> Option<Space> {
        self.disk.as_ref().map(|disk| {
            #[cfg(not(test))]
            let free = resources::free_disk_bytes(&disk.dir);
            #[cfg(test)]
            let free = self
                .free_disk
                .or_else(|| resources::free_disk_bytes(&disk.dir));
            Space {
                used: resources::folder_bytes(&disk.dir),
                budget: disk.budget,
                free,
                memory: disk.memory,
                spill: resources::folder_bytes(&disk.dir.join("spill")),
                // Unreadable counts as the whole limit, the cautious figure.
                held: self.buffered().map_or(disk.memory, |b| b.min(disk.memory)),
            }
        })
    }
    /// Whether the folder can take a checkpoint: it writes up to the log's size into the
    /// database file before it removes the log.
    fn checkpoint_fits(&self) -> bool {
        let (Some(disk), Some(space)) = (&self.disk, self.space()) else {
            return false;
        };
        let log = log_bytes(&disk.dir);
        let needed = space.used.saturating_add(log);
        #[cfg(test)]
        self.checkpoint_reserved.set(needed);
        needed <= space.budget
            && space
                .free
                .is_none_or(|free| free >= DISK_RESERVE_BYTES.saturating_add(log))
    }
    /// Runs the checkpoint for the copies still only in the log, when the folder can
    /// take it. It writes them into the file before it removes the log, so each copy's
    /// stored size becomes its log bytes plus its share of the folder's change.
    fn checkpoint_kept(&mut self) {
        if self.in_log.is_empty() || !self.checkpoint_fits() {
            return;
        }
        let Some(before) = self.space().map(|s| s.used) else {
            return;
        };
        #[cfg(not(test))]
        let checkpoint = "CHECKPOINT";
        #[cfg(test)]
        let checkpoint = self.checkpoint;
        let _ = self.engine.execute(checkpoint);
        let (Some(disk), Some(after)) = (&self.disk, self.space().map(|s| s.used)) else {
            return;
        };
        if log_bytes(&disk.dir) > 0 {
            // The checkpoint failed or did not run: the copies stay in the log.
            return;
        }
        let change = i128::from(after) - i128::from(before);
        let kept: Vec<usize> = std::mem::take(&mut self.in_log);
        let logged: i128 = kept
            .iter()
            .filter_map(|&i| self.datasets[i].stored_bytes)
            .map(i128::from)
            .sum();
        for i in kept {
            if let Some(bytes) = self.datasets[i].stored_bytes.as_mut()
                && logged > 0
            {
                let own = i128::from(*bytes);
                *bytes = u64::try_from((own + change * own / logged).max(0)).unwrap_or(0);
            }
        }
    }
    /// The copies made so far, with their stored size as of now: a later checkpoint
    /// corrects the size of a copy that had stayed in the log.
    pub fn datasets(&self) -> &[Dataset] {
        &self.datasets
    }
    /// What DuckDB's buffer manager holds now, which includes what a running copy has
    /// appended and not yet written to the file.
    pub(crate) fn buffered(&self) -> Result<u64> {
        let (rows, _) = self.engine.strings(
            "SELECT COALESCE(SUM(memory_usage_bytes), 0)::UBIGINT::VARCHAR FROM system.main.duckdb_memory()",
            1,
            1,
            32,
        )?;
        rows.first()
            .and_then(|row| row.first().cloned().flatten())
            .and_then(|text| text.parse().ok())
            .ok_or(Kind::Invalid.into())
    }
    /// Rows the running or last copy has appended. Readable from any thread.
    pub fn copied_rows(&self) -> Arc<AtomicU64> {
        self.copied.clone()
    }
    /// Whether a copy may append another chunk. DuckDB writes a row group into the file
    /// in one step once it is full, and at COMMIT. What it writes is buffered in memory,
    /// within the memory limit, and in the spill folder, which the folder already
    /// counts: while the spilled copy still exists, the folder can briefly hold both.
    /// At COMMIT it writes the whole copy into the log while the spilled blocks remain.
    /// So the folder plus what DuckDB holds in memory plus the spilled bytes, and an
    /// eighth more ([`pending`]), must stay within the budget, and free disk less the
    /// same amount above the reserve. What
    /// DuckDB holds is at most the memory limit; only when that much would not fit is
    /// the buffer manager asked, so a small copy is not refused for a limit it never uses.
    fn within_budget(&self) -> Result<()> {
        let Some(space) = self.space() else {
            return Ok(());
        };
        let refusal = |held: u64| {
            let next = pending(held.saturating_add(space.spill));
            if space.used.saturating_add(next) > space.budget {
                return Some(Refusal::Budget);
            }
            let needed = DISK_RESERVE_BYTES.saturating_add(next);
            space
                .free
                .filter(|free| *free < needed)
                .map(|_| Refusal::FreeDisk { needed })
        };
        #[cfg(test)]
        if self.record_reserved {
            let reserved = space
                .used
                .saturating_add(pending(space.held.saturating_add(space.spill)));
            self.reserved.set(self.reserved.get().max(reserved));
        }
        let Some(_) = refusal(space.memory) else {
            return Ok(());
        };
        match refusal(space.held) {
            Some(refused) => Err(self.refuse(refused)),
            None => Ok(()),
        }
    }
    /// Limits DuckDB's temporary files for the next statements to the space the
    /// workspace has left: its budget less what it uses, and no more than free disk less
    /// the reserve. Refuses when nothing is left.
    fn limit_spill(&self) -> Result<()> {
        let Some(space) = self.space() else {
            return Ok(());
        };
        let left = space.left();
        if left == 0 {
            return Err(self.refuse(if space.used >= space.budget {
                Refusal::Budget
            } else {
                Refusal::FreeDisk {
                    needed: DISK_RESERVE_BYTES,
                }
            }));
        }
        self.engine
            .execute(&format!("SET max_temp_directory_size='{left}B'"))
    }
    /// Ends the workspace's transaction. An interrupt that lands just before cannot leave
    /// the transaction open: DuckDB 1.4.2 does not carry it into the next statement, and
    /// an interrupted ROLLBACK is tried once more.
    fn rollback(&self) -> Result<()> {
        match self.engine.execute("ROLLBACK") {
            Err(e) if e.native_type.as_deref() == Some("DUCKDB_ERROR_INTERRUPT") => {
                self.engine.execute("ROLLBACK")
            }
            result => result,
        }
    }
    /// Copies every row of the source into a new table. Rows stream in chunks with no
    /// row or time limit; the copy stops at the disk budget, when free disk falls to the
    /// reserve, or when `cancel` is set. Nothing is kept unless every row was copied.
    pub fn copy(
        &mut self,
        source: &Session,
        table: Option<&Table>,
        alias: &str,
        expected: &[Column],
        cancel: &AtomicBool,
    ) -> Result<Dataset> {
        if !valid_alias(alias)
            || self
                .datasets
                .iter()
                .any(|d| d.kind == source.kind() || d.alias.eq_ignore_ascii_case(alias))
        {
            return Err(Kind::Invalid.into());
        }
        self.refusal.set(None);
        active(cancel)?;
        source.analytics_status()?;
        // An earlier copy left in the log is written into the file now if that fits, so
        // the memory it holds does not count against this copy.
        self.checkpoint_kept();
        self.within_budget()?;
        self.limit_spill()?;
        self.copied.store(0, Ordering::Release);
        let before = self.space().map(|s| s.used);
        self.engine.execute("BEGIN TRANSACTION")?;
        // Before every chunk: a chunk is at most 2,048 rows, and measuring the folder is a
        // few metadata reads.
        let check = || {
            active(cancel)?;
            self.within_budget()?;
            source.analytics_status()
        };
        let transfer = || -> Result<Dataset> {
            let (from, columns) = source.analytics_relation(table)?;
            if columns != expected {
                return Err(Kind::Stale.into());
            }
            let sql = copy_select(&columns, &from);
            let ddl = columns
                .iter()
                .map(|col| format!("{} {}", identifier(&col.name), col.native_type))
                .collect::<Vec<_>>()
                .join(", ");
            self.engine
                .execute(&format!("CREATE TABLE main.{} ({ddl})", identifier(alias)))?;
            let rows = self.engine.transfer(
                &source.engine,
                &sql,
                alias,
                columns.len(),
                &self.copied,
                check,
                #[cfg(test)]
                self.after_chunk.as_deref(),
            )?;
            Ok(Dataset {
                kind: source.kind(),
                alias: alias.into(),
                columns,
                rows,
                stored_bytes: None,
            })
        };
        let read = || source.engine.read_cancellable(cancel, transfer);
        let staged = self.engine.interruptible(cancel, read);
        // The source's read transaction and both interrupt monitors have settled before
        // COMMIT. A late cancellation cannot turn a completed copy into an interrupted one.
        let committing = Cell::new(false);
        let published = staged.and_then(|dataset| {
            check()?;
            self.within_budget()?;
            committing.set(true);
            #[cfg(not(test))]
            let commit = "COMMIT";
            #[cfg(test)]
            let commit = self.commit;
            self.engine.execute(commit)?;
            Ok(dataset)
        });
        match published {
            Ok(mut dataset) => {
                // The copy is committed, and its growth so far is its log. A checkpoint
                // moves it into the database file, so the measured size becomes the size
                // the copy keeps; if the checkpoint does not fit or fails, the log holds
                // it and the dataset is kept all the same.
                dataset.stored_bytes = before
                    .zip(self.space())
                    .map(|(before, after)| after.used.saturating_sub(before));
                self.datasets.push(dataset);
                if self.disk.is_some() {
                    self.in_log.push(self.datasets.len() - 1);
                }
                self.checkpoint_kept();
                Ok(self.datasets.last().expect("the copy just kept").clone())
            }
            Err(error) => {
                // A COMMIT that fails, on a full disk for example, can end the
                // transaction itself; the ROLLBACK then finds none. Report the COMMIT's
                // error, not that one.
                let rolled_back = self.rollback();
                if !committing.get() {
                    rolled_back?;
                }
                source.analytics_status()?;
                Err(error)
            }
        }
    }

    pub fn join(&mut self, spec: &JoinSpec, cancel: &AtomicBool) -> Result<Joined> {
        self.refusal.set(None);
        active(cancel)?;
        self.limit_spill()?;
        let left = self
            .datasets
            .iter()
            .find(|d| d.kind == SourceKind::Parquet)
            .ok_or(Kind::Stale)?;
        let right = self
            .datasets
            .iter()
            .find(|d| d.kind == SourceKind::Database)
            .ok_or(Kind::Stale)?;
        let plans = JoinQueries::new(left, right, spec)?;
        self.engine.read_cancellable(cancel, || {
            active(cancel)?;
            // The count covers the whole join. Only the first rows are returned.
            let count = format!(
                "SELECT COUNT(*)::VARCHAR FROM (SELECT 1 {}) AS matches",
                plans.from
            );
            let (rows, _) = self.engine.strings(&count, 1, 1, 32)?;
            let matched = rows
                .first()
                .and_then(|r| r.first())
                .and_then(|s| s.as_ref())
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or(Kind::Invalid)?;
            active(cancel)?;
            // The projection contains each admitted left column plus the group from
            // the right. A full-width input legitimately produces one extra column.
            // DuckDB reads the first rows in order without sorting the whole join.
            let joined = preview::bounded_projection(
                &self.engine,
                &plans.joined,
                plans.joined_columns,
                JOIN_ROWS,
                JOIN_BYTES,
            )?;
            active(cancel)?;
            // DuckDB supplies the native SUM type, including its decimal scale.
            let chart =
                preview::bounded_query_result(&self.engine, &plans.chart, JOIN_ROWS, JOIN_BYTES)?;
            if chart.limited {
                return Err(self.refuse(if chart.oversized {
                    Refusal::ChartValue
                } else {
                    Refusal::ChartSize
                }));
            }
            Ok(Joined {
                value_too_large: joined.oversized,
                joined,
                chart,
                matched,
                joined_sql: plans.joined + ";",
                chart_sql: plans.chart + ";",
            })
        })
    }
}

fn copy_select(columns: &[Column], from: &str) -> String {
    let fields = columns
        .iter()
        .map(|column| format!("s.{}", identifier(&column.name)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("SELECT {fields} FROM {from} AS s")
}

struct JoinQueries {
    from: String,
    joined: String,
    joined_columns: Vec<Column>,
    chart: String,
}
impl JoinQueries {
    fn new(left: &Dataset, right: &Dataset, spec: &JoinSpec) -> Result<Self> {
        fn column<'a>(d: &'a Dataset, name: &str) -> Result<&'a Column> {
            d.columns
                .iter()
                .find(|c| c.name == name)
                .ok_or_else(|| Kind::Invalid.into())
        }
        let lk = column(left, &spec.left_key)?;
        let rk = column(right, &spec.right_key)?;
        let group = column(right, &spec.group)?;
        let metric = column(left, &spec.measure)?;
        if lk.native_type != rk.native_type || !exact_measure(&metric.native_type) {
            return Err(Kind::Invalid.into());
        }
        let from = format!(
            "FROM main.{} AS s\nINNER JOIN main.{} AS r\n  ON s.{} = r.{}",
            identifier(&left.alias),
            identifier(&right.alias),
            identifier(&lk.name),
            identifier(&rk.name)
        );
        let category = format!("r.{}", identifier(&group.name));
        let mut group_name = group.name.clone();
        let mut fallback_number = 0;
        while left
            .columns
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(&group_name))
            || group_name.eq_ignore_ascii_case("total")
        {
            if fallback_number > 0
                || group_name.len() + "matched_".len() > preview::COLUMN_NAME_BYTES
            {
                fallback_number += 1;
                group_name = format!("matched_group_{fallback_number}");
            } else {
                group_name.insert_str(0, "matched_");
            }
        }
        let label = format!("{category} AS {}", identifier(&group_name));
        let mut fields = left
            .columns
            .iter()
            .map(|c| format!("s.{}", identifier(&c.name)))
            .collect::<Vec<_>>();
        let group_index = 2.min(fields.len());
        fields.insert(group_index, label.clone());
        let mut joined_columns = left.columns.clone();
        joined_columns.insert(
            group_index,
            Column {
                name: group_name,
                native_type: group.native_type.clone(),
            },
        );
        let joined = format!(
            "SELECT {}\n{from}\nORDER BY s.{}, {category}",
            fields.join(", "),
            identifier(&lk.name)
        );
        let chart = format!(
            "SELECT {label}, system.main.sum(s.{}) AS total\n{from}\nGROUP BY {category}\nORDER BY {category}",
            identifier(&metric.name)
        );
        Ok(Self {
            from,
            joined,
            joined_columns,
            chart,
        })
    }
}
