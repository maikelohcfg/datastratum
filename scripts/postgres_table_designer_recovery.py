"""Interrupt the packaged desktop at PostgreSQL COMMIT, then verify the same table designer receipt after restart."""

from contextlib import closing
import json
import re
import sqlite3
import subprocess

from postgres_migration_commit_recovery import synchronous_wait, wait_for
from postgres_snapshot_acceptance import arguments, drive_steps, exercise_package, sql
from postgres_table_designer_acceptance import (
    COLUMN,
    UNIQUE,
    catalog,
    open_steps,
    prove_change,
    review_steps,
    setup,
)

WRITER = "ds_shell_reader"
WAITING = """SELECT count(*) FROM pg_stat_activity
    WHERE datname=current_database() AND usename='ds_shell_reader'
      AND wait_event='SyncRep' AND upper(rtrim(query,'; '))='COMMIT'"""


def setup_recovery(db):
    secret = setup(db)
    # Log only DDL from the project-owned fixture writer. This records attempts, including
    # any replay that PostgreSQL would reject for duplicate column or constraint names.
    sql(db, "ALTER ROLE ds_shell_reader SET log_statement='ddl';")
    return secret


def assert_single_attempt(db):
    logs = subprocess.run(
        ["docker", "logs", db],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        check=True,
        timeout=20,
    ).stdout.decode("utf-8")
    relation = r'ALTER TABLE ONLY\s+"?dispatch"?\."Shipment Items"\s+ADD\s+'
    column = relation + r'COLUMN\s+"Carrier ref"'
    constraint = relation + r'CONSTRAINT\s+"shipment_carrier_ref_key"'
    counts = [len(re.findall(pattern, logs)) for pattern in [column, constraint]]
    assert counts == [1, 1], (
        f"Expected one execution of each reviewed DDL statement, saw {counts}"
    )


def walk(root, db, command, env, password=None):
    before = catalog(db)
    steps = [
        ["connect", "postgres", WRITER],
        *review_steps(),
        ["checkpoint", "arm"],
        ["press", "Apply reviewed DDL"],
        ["checkpoint", "waiting"],
        ["offline"],
        ["checkpoint", "release"],
        ["connect", "postgres", WRITER],
        *open_steps(),
        ["contains", "Commit outcome unknown"],
        ["press", "Verify from fresh session"],
        ["contains", "Reviewed table shape observed"],
        ["contains", "The original commit acknowledgement remains unknown"],
        ["screenshot"],
        ["checkpoint", "verified"],
    ]
    armed = False

    def checkpoint(stage):
        nonlocal armed
        if stage == "arm":
            assert catalog(db) == before
            synchronous_wait(db, True)
            armed = True
        elif stage == "waiting":
            wait_for(db, WAITING, "1")
        elif stage == "release":
            # The fixture desktop has exited and launched offline while PostgreSQL was
            # waiting for its acknowledgement. Release the local-only synthetic barrier.
            synchronous_wait(db, False)
            armed = False
            wait_for(
                db,
                "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND usename='ds_shell_reader'",
                "0",
            )
            prove_change(db, before)
        elif stage == "verified":
            prove_change(db, before)
            assert_single_attempt(db)
        else:
            raise AssertionError(stage)
        print("Independent table designer recovery checkpoint", stage, flush=True)

    try:
        drive_steps(root, steps, command, env, password, checkpoint)
    finally:
        if armed:
            synchronous_wait(db, False)


def stored(path, _):
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as conn:
        records = conn.execute(
            "SELECT id, view, after_hash FROM designer_runs"
        ).fetchall()
        assert len(records) == 1
        review, raw, after = records[0]
        v = json.loads(raw)
        assert (
            v["reviewId"] == review
            and v["phase"] == "unknown"
            and v["verification"] == "expected"
        )
        assert isinstance(after, str) and len(after) == 64
        assert v["draft"]["column"] == COLUMN and v["draft"]["uniqueName"] == UNIQUE
        assert v["baseline"]["role"] == WRITER and v["observed"]["role"] == WRITER
    print(
        "One private designer run retained its unknown COMMIT and fresh expected-shape verification; the server executed each reviewed DDL statement exactly once."
    )


if __name__ == "__main__":
    args = arguments(__doc__)
    exercise_package(args.package, args.screenshot, setup_recovery, walk, stored)
