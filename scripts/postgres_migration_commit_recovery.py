"""Close the installed desktop during a real PostgreSQL synchronous commit wait and verify the same run after restart."""

import argparse
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import time

from postgres_migration_apply_acceptance import (
    DEV,
    STAGE,
    READER,
    WRITER,
    PROFILE,
    capture,
    pair,
    observe,
    seed,
    stored,
    example,
    fixture,
    sql,
    drive_steps,
    exercise_package,
)


def wait_for(db, query, expected):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if sql(db, query) == expected:
            return
        time.sleep(0.1)
    raise RuntimeError("PostgreSQL did not reach the fixture barrier")


def synchronous_wait(db, enabled):
    # This cluster is disposable, has no standby, and is isolated on its own Docker network.
    # A locally committed writer cannot send its acknowledgement until the barrier is released.
    sql(
        db,
        "ALTER SYSTEM SET synchronous_standby_names TO 'ds_fixture_barrier'"
        if enabled
        else "ALTER SYSTEM RESET synchronous_standby_names",
    )
    sql(db, "SELECT pg_reload_conf()")
    wait_for(
        db, "SHOW synchronous_standby_names", "ds_fixture_barrier" if enabled else ""
    )


def walk(root, db, command, env, password=None):
    observed = {}
    steps = [
        ["connect", DEV, READER],
        *capture("ref"),
        ["saved-writer"],
        *capture("target"),
        *pair(1),
        ["press", "Prepare apply…"],
        ["press", "Connect to " + PROFILE],
        ["press", "Check live target"],
        ["press", "Review and apply…"],
        ["read-script", "SQL to approve"],
        ["checkpoint", "arm"],
        ["press", "Apply to " + PROFILE],
        ["contains", "Waiting for commit acknowledgement"],
        ["checkpoint", "waiting"],
        ["offline"],
        ["checkpoint", "release"],
        ["reattach-writer"],
        ["press", "Saved schema snapshots"],
        *pair(1),
        ["press", "Return to apply"],
        ["contains", "Commit outcome unknown"],
        ["press", "Verify on fresh connection"],
        ["contains", "Planned changes observed"],
        ["contains", "The original commit outcome remains unknown"],
        ["press", "Inspect remaining differences"],
        ["contains", "tracking_note"],
        ["screenshot"],
        ["checkpoint", "verified"],
    ]

    def checkpoint(stage):
        if stage == "arm":
            assert (root / "reviewed.sql").read_text() == example["fullSql"]
            synchronous_wait(db, True)
        elif stage == "waiting":
            wait_for(
                db,
                "SELECT count(*) FROM pg_stat_activity WHERE usename='ds_migrator' AND datname='orders_staging' AND wait_event='SyncRep' AND upper(rtrim(query,'; '))='COMMIT'",
                "1",
            )
        elif stage == "release":
            synchronous_wait(db, False)
            wait_for(
                db,
                "SELECT count(*) FROM pg_stat_activity WHERE usename='ds_migrator' AND datname='orders_staging'",
                "0",
            )
        else:
            assert stage in ("ref", "target", "verified")
            now = (
                observe(db, DEV, READER)
                if stage == "ref"
                else observe(db, STAGE, WRITER)
            )
            assert (
                fixture.digest(now)
                == example["captures"]["deferred" if stage == "verified" else stage][
                    "fingerprint"
                ]
            )
            observed[stage] = now
        print("Independent COMMIT recovery checkpoint", stage, flush=True)

    drive_steps(root, steps, command, env, password, checkpoint)
    print(
        f"Passed {len(steps)} installed desktop actions with an unread PostgreSQL commit acknowledgement.",
        flush=True,
    )
    return observed


def check(path, observed, export):
    stored(path, observed, export)
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as store:
        rows = store.execute("SELECT status,open_scope FROM migration_runs").fetchall()
        assert len(rows) == 1
        status = json.loads(rows[0][0])
        assert (
            rows[0][1] == 0
            and status["phase"] == "unknown"
            and status["verification"] == "expected"
        )
        assert (
            status["completedSteps"] == 3
            and status["omissionCount"] == 5
            and status["unexpectedCount"] == 0
        )
        assert (
            status["freshTarget"]["fingerprint"]
            == example["captures"]["deferred"]["fingerprint"]
        )
    print(
        "The durable receipt retained one run and preserved the missing acknowledgement after fresh verification."
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    parser.add_argument("--recovery-fixture", type=Path)
    args = parser.parse_args()
    if args.package.suffix != ".deb":
        parser.error("Supply the disposable Debian package.")
    exercise_package(
        args.package,
        args.screenshot,
        seed,
        walk,
        lambda p, r: check(p, r, args.recovery_fixture),
    )
