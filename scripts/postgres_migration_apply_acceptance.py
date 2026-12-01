"""Exercise migration approval in an installed Debian package against a disposable PostgreSQL target."""

import argparse
from contextlib import closing
import hashlib
import json
from pathlib import Path
import shutil
import sqlite3

from postgres_migration_plan_acceptance import (
    DEV,
    STAGE,
    READER,
    MARKER,
    drift,
    drive_steps,
    example,
    exercise_package,
    fixture,
    model,
    observe,
    seed as seed_plan,
    sql,
)
from postgres_snapshot_acceptance import check_storage

WRITER = "ds_migrator"
TABLE = 'dispatch."Order Lines"'
PROFILE = "Staging migration"


def seed(db):
    password = seed_plan(db)
    drift(db, STAGE)
    sql(
        db,
        f"CREATE ROLE {WRITER} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE PASSWORD '{password}'",
    )
    sql(
        db,
        f"GRANT USAGE,CREATE ON SCHEMA dispatch TO {WRITER}; GRANT SELECT ON ALL TABLES IN SCHEMA dispatch TO {WRITER}; ALTER TABLE {TABLE} OWNER TO {WRITER};",
        STAGE,
    )
    return password


def capture(code):
    return [
        ["press", "Browse schemas"],
        ["press", "dispatch"],
        ["press", "Capture snapshot…"],
        ["contains", "Capture schema snapshot"],
        ["press", "Capture snapshot"],
        ["contains", "SHA-256 " + example["captures"][code]["fingerprint"][:12] + "…"],
        ["checkpoint", code],
    ]


def pair(sequence):
    return [
        ["press", "Compare captures…"],
        ["receipt", "Reference capture", DEV, READER, "Snapshot 01"],
        ["receipt", "Target capture", STAGE, WRITER, f"Snapshot {sequence:02d}"],
        ["press", "Compare captures"],
        ["press", "Review migration plan"],
    ]


def resume(sequence, result="3 changes verified"):
    return [
        ["press", "Saved schema snapshots"],
        *pair(sequence),
        ["press", "Return to apply"],
        ["contains", result],
        ["press", "Inspect remaining differences"],
        ["contains", "tracking_note"],
    ]


def recipe():
    check = [["press", "Connect to " + PROFILE], ["press", "Check live target"]]
    approve = [
        ["press", "Review and apply…"],
        ["contains", "Apply 3 statements?"],
        ["read-script", "SQL to approve"],
    ]
    submit = ["press", "Apply to " + PROFILE]
    return [
        ["connect", DEV, READER],
        *capture("ref"),
        ["saved-writer"],
        *capture("target"),
        *pair(1),
        ["press", "Prepare apply…"],
        *check,
        *approve,
        ["checkpoint", "drift"],
        submit,
        ["contains", "Target changed before DDL"],
        ["checkpoint", "stale"],
        ["press", "Review fresh comparison"],
        ["contains", "8 differences"],
        ["press", "Review migration plan"],
        ["press", "Prepare apply…"],
        *check,
        *approve,
        ["checkpoint", "approved"],
        submit,
        ["contains", "Commit acknowledged"],
        ["checkpoint", "committed"],
        ["press", "Verify on fresh connection"],
        ["contains", "3 changes verified"],
        ["press", "Inspect remaining differences"],
        ["contains", "tracking_note"],
        ["screenshot"],
        ["checkpoint", "verified"],
        ["offline"],
        *resume(2),
        ["checkpoint", "reopened"],
    ]


def walk(root, db, command, env, password=None):
    observed = {}
    reference = observe(db, DEV, READER)
    sums = example["captures"]

    def checkpoint(stage):
        now = observe(db, STAGE, WRITER)
        current = fixture.digest(now)
        if stage in ("ref", "target"):
            observed[stage] = reference if stage == "ref" else now
            assert fixture.digest(observed[stage]) == sums[stage]["fingerprint"]
        elif stage in ("drift", "approved"):
            script = (root / "reviewed.sql").read_text()
            assert script == example["fullSql"]
            assert (
                current
                == sums["target" if stage == "drift" else "newer"]["fingerprint"]
            )
            if stage == "drift":
                sql(
                    db,
                    f"ALTER TABLE {TABLE} ALTER COLUMN quantity SET DEFAULT 7",
                    STAGE,
                )
        elif stage == "stale":
            assert current == sums["newer"]["fingerprint"]
            observed[stage] = now
        else:
            assert stage in ("committed", "verified", "reopened")
            assert current == sums["deferred"]["fingerprint"]
            original = model["differences"](reference, observed["target"])
            remaining = model["differences"](reference, now)
            resolved = {(s["table"], s["section"], s["name"]) for s in example["steps"]}
            assert len(original) == 8 and len(remaining) == 5
            assert remaining == {k: v for k, v in original.items() if k not in resolved}
            if stage == "committed":
                sql(
                    db,
                    f'INSERT INTO {TABLE} ("Order ID","Line No") VALUES ({MARKER},2)',
                    STAGE,
                )
            values = sql(
                db,
                f'SELECT json_agg(json_build_array(quantity,packing_slot) ORDER BY "Line No") FROM {TABLE}',
                STAGE,
            )
            assert json.loads(values) == [[2, None], [1, None]]
            observed["verified"] = now
        print("Independent PostgreSQL apply checkpoint", stage, flush=True)

    steps = recipe()
    drive_steps(root, steps, command, env, password, checkpoint)
    print(
        f"Passed {len(steps)} installed desktop actions, including drift after approval and reopening the verified receipt.",
        flush=True,
    )
    return observed


def stored(path, observed, export=None, *, phase="committed"):
    known = {fixture.digest(v): v for v in observed.values()}
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        receipts = [
            json.loads(row[0])
            for row in db.execute("SELECT receipt FROM captures ORDER BY seq")
        ]
        assert any(
            r["fingerprint"] == fixture.digest(observed["verified"]) for r in receipts
        )
        for r in receipts:
            assert (r["database"], r["role"]) in ((DEV, READER), (STAGE, WRITER))
        runs = db.execute(
            "SELECT id,reference_id,target_id,plan_hash,script,status,open_scope "
            "FROM migration_runs ORDER BY rowid"
        ).fetchall()
        expected_phases = (
            ["stale", "committed"] if phase == "committed" else ["unknown"]
        )
        assert [json.loads(row[5])["phase"] for row in runs] == expected_phases
        for run, reference, target, plan, script, raw, pending in runs:
            status = json.loads(raw)
            assert pending == 0
            assert (status["runId"], status["referenceId"], status["targetId"]) == (
                run,
                reference,
                target,
            )
            assert status["planFingerprint"] == plan
            assert script == example["fullSql"].encode("utf-8")
            assert status["sqlHash"] == hashlib.sha256(script).hexdigest()
            if status["phase"] == "stale":
                assert status["completedSteps"] == 0
                assert status["freshTarget"]["fingerprint"] == fixture.digest(
                    observed["stale"]
                )
                continue
            assert (
                status["verification"] == "expected" and status["completedSteps"] == 3
            )
            assert status["omissionCount"] == 5 and status["unexpectedCount"] == 0
            assert status["freshTarget"]["fingerprint"] == fixture.digest(
                observed["verified"]
            )
            kinds = {
                "columns": "column",
                "indexes": "index",
                "keys": "key",
                "table": "table",
            }
            expected_objects = {
                (section, r["table"], kinds[r["section"]], r["name"])
                for section in ("steps", "omissions")
                for r in example[section]
            }
            for section, item in db.execute(
                "SELECT section,item FROM migration_observations WHERE run_id=?", (run,)
            ):
                row = json.loads(item)
                assert row["matches"] is True and row["observed"] == row["expected"]
                obj = row["object"]
                expected_objects.remove(
                    (section, obj["table"], obj["kind"], obj["name"])
                )
            assert not expected_objects
    check_storage(
        path,
        [known[r["fingerprint"]] for r in receipts],
        [(r["database"], r["role"]) for r in receipts],
    )
    print(
        f"Verified {len(runs)} durable run receipts, exact SQL bytes and all eight fresh object observations.",
        flush=True,
    )
    if export:
        # Only the local synthetic observation/receipt database is portable to the offline UI test.
        export.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, export)
        export.chmod(0o600)
        print(
            "Disposable recovery fixture SHA-256",
            hashlib.sha256(export.read_bytes()).hexdigest(),
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    parser.add_argument("--recovery-fixture", type=Path)
    args = parser.parse_args()
    if args.package.suffix != ".deb":
        parser.error(
            "This walkthrough uses the installed Debian desktop and its process-scoped test CA."
        )
    exercise_package(
        args.package,
        args.screenshot,
        seed,
        walk,
        lambda p, r: stored(p, r, args.recovery_fixture),
    )
