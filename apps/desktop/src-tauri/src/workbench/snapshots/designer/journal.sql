CREATE TABLE IF NOT EXISTS designer_runs (
    seq INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    owner TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    plan TEXT NOT NULL CHECK(length(CAST(plan AS BLOB)) <= 2097152),
    view TEXT NOT NULL CHECK(length(CAST(view AS BLOB)) <= 2097152),
    after_hash TEXT
) STRICT;
CREATE INDEX IF NOT EXISTS designer_latest ON designer_runs(owner,seq DESC);
