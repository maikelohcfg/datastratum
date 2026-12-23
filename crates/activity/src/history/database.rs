use crate::private_db::{OpenError, PrivateDatabase};
use crate::{Error, Journal};
use rusqlite::{Connection, params};
use std::time::Duration;

const DATABASE: PrivateDatabase = PrivateDatabase {
    file: "query-history.sqlite",
    application_id: 0x44534849, // DSHI
    version: 1,
    schema: SCHEMA,
    // History is optional: its capture runs inside a query's audit admission, and
    // the query runs without it, with a warning, when the file is busy. A longer
    // wait would hold the run and every other journal task back.
    busy: Duration::from_millis(350),
};

const SCHEMA: &str = "
    CREATE TABLE policy (
        connection TEXT NOT NULL, revision INTEGER NOT NULL,
        enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
        days INTEGER NOT NULL CHECK(days IN (1,7,30)), generation TEXT NOT NULL,
        last_position INTEGER NOT NULL DEFAULT 0 CHECK(last_position>=0),
        PRIMARY KEY(connection,revision)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE entry (
        id TEXT PRIMARY KEY, connection TEXT NOT NULL, revision INTEGER NOT NULL,
        session TEXT NOT NULL, queued_seq INTEGER NOT NULL, accepted_ms INTEGER NOT NULL,
        position INTEGER NOT NULL CHECK(position>0),
        scope TEXT NOT NULL CHECK(scope IN ('statement','selection','all')),
        ordinal INTEGER NOT NULL, statement_count INTEGER NOT NULL, kind TEXT NOT NULL,
        body_bytes INTEGER NOT NULL CHECK(body_bytes BETWEEN 0 AND 16384),
        CHECK(statement_count BETWEEN 1 AND 128 AND ordinal BETWEEN 1 AND statement_count),
        FOREIGN KEY(connection,revision) REFERENCES policy(connection,revision)
    ) STRICT;
    CREATE INDEX entry_scope ON entry(connection,revision,accepted_ms DESC,position DESC);
    CREATE INDEX entry_age ON entry(accepted_ms,queued_seq,id);
    CREATE TABLE template (
        id TEXT PRIMARY KEY REFERENCES entry(id) ON DELETE CASCADE, body TEXT NOT NULL
    ) STRICT;
";

pub(super) fn open(
    journal: &Journal,
    write: bool,
    create: bool,
) -> Result<Option<Connection>, Error> {
    DATABASE
        .open(journal, write, create)
        .map_err(|error| match error {
            OpenError::Unavailable => Error::HistoryUnavailable,
            OpenError::Io(error) => Error::Open(error),
            OpenError::Storage(error) => Error::Storage(error),
        })
}

pub(super) fn expire(db: &Connection) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM entry WHERE EXISTS(
           SELECT 1 FROM policy p WHERE p.connection=entry.connection AND p.revision=entry.revision
           AND (p.enabled=0 OR entry.accepted_ms <= CAST(unixepoch('subsec')*1000 AS INTEGER)-p.days*86400000))",
        [],
    )?;
    Ok(())
}

pub(super) fn bound(db: &Connection, connection: &str, revision: u32) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM entry WHERE id IN (SELECT id FROM entry WHERE connection=?1 AND revision=?2
         ORDER BY accepted_ms DESC,queued_seq DESC,id DESC LIMIT -1 OFFSET 1000)",
        params![connection, revision],
    )?;
    let (count, bytes): (i64, i64) = db.query_row(
        "SELECT count(*),coalesce(sum(body_bytes),0) FROM entry",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if count > 4096 || bytes > 8 * 1024 * 1024 {
        db.execute_batch(
            "DELETE FROM entry WHERE id IN (
             SELECT id FROM (
               SELECT id,row_number() OVER newest AS pos,sum(body_bytes) OVER newest AS total
               FROM entry WINDOW newest AS (ORDER BY accepted_ms DESC,queued_seq DESC,id DESC)
             ) WHERE pos>4096 OR total>8388608)",
        )?;
    }
    Ok(())
}
