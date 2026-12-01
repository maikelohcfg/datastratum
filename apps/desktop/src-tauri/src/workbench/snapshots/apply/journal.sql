ALTER TABLE captures ADD COLUMN schema_oid INTEGER CHECK (schema_oid BETWEEN 1 AND 4294967295);

CREATE TABLE migration_runs (
    id TEXT PRIMARY KEY,
    reference_id TEXT NOT NULL REFERENCES captures(id),
    target_id TEXT NOT NULL REFERENCES captures(id),
    plan_hash TEXT NOT NULL UNIQUE,
    physical_scope TEXT NOT NULL,
    open_scope INTEGER NOT NULL CHECK (open_scope IN (0, 1)),
    status TEXT NOT NULL CHECK (length(CAST(status AS BLOB)) <= 16384),
    outcome_message TEXT,
    writer TEXT NOT NULL CHECK (length(CAST(writer AS BLOB)) <= 1024),
    script BLOB NOT NULL CHECK (length(script) BETWEEN 1 AND 8388608),
    plan TEXT NOT NULL CHECK (length(CAST(plan AS BLOB)) <= 67108864),
    UNIQUE (reference_id, target_id)
) STRICT;
CREATE UNIQUE INDEX migration_writer_scope ON migration_runs(physical_scope) WHERE open_scope=1;

CREATE TABLE migration_observations (
    run_id TEXT NOT NULL REFERENCES migration_runs(id),
    section TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    item TEXT NOT NULL CHECK (length(CAST(item AS BLOB)) <= 524288),
    PRIMARY KEY (run_id, section, ordinal)
) STRICT;
