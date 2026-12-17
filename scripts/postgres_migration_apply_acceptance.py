"""Exercise migration approval in an installed Debian package against a disposable PostgreSQL target."""

import argparse
from collections import Counter
from contextlib import closing
from copy import deepcopy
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
LINE_ITEMS = "Order Lines"
REPLACED_INDEX = "Line price lookup"
VERIFIED_OBJECTS = ("tracking_note", "packing_slot", "quantity", REPLACED_INDEX, "Packing slot lookup")
PLANNED_OBJECTS = {
    (LINE_ITEMS, "columns", name) for name in VERIFIED_OBJECTS[:3]
} | {
    (LINE_ITEMS, "indexes", name) for name in VERIFIED_OBJECTS[3:]
}
REVIEWED_SQL = """BEGIN;

ALTER TABLE ONLY "dispatch"."Order Lines"
  DROP COLUMN "tracking_note";

ALTER TABLE ONLY "dispatch"."Order Lines"
  ADD COLUMN "packing_slot" pg_catalog.int2;

ALTER TABLE ONLY "dispatch"."Order Lines"
  ALTER COLUMN "quantity" SET DEFAULT 1;

CREATE INDEX "Line price lookup_ds_replacement"
  ON "dispatch"."Order Lines" USING btree ("Order ID", "Unit Price" DESC);

DROP INDEX "dispatch"."Line price lookup";

ALTER INDEX "dispatch"."Line price lookup_ds_replacement"
  RENAME TO "Line price lookup";

CREATE INDEX "Packing slot lookup"
  ON "dispatch"."Order Lines" USING btree ("packing_slot");

COMMIT;"""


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


def digest(capture):
    # The current application fingerprints table-level constraint coverage.
    # Keep the design fixture's earlier fingerprints intact for its own walkthrough.
    return fixture.digest({**capture, "tableConstraints": True})


def planned_catalogs(db):
    reference = observe(db, DEV, READER)
    target = observe(db, STAGE, WRITER)
    for code, value in (("ref", reference), ("target", target)):
        assert fixture.digest(value) == example["captures"][code]["fingerprint"]

    def items(catalog):
        table, = (table for table in catalog["tables"] if table["name"] == LINE_ITEMS)
        return table

    def quantity(table, value):
        column, = (column for column in table["columns"] if column[0] == "quantity")
        column[3] = value

    newer = deepcopy(target)
    quantity(items(newer), "7")
    assert fixture.digest(newer) == example["captures"]["newer"]["fingerprint"]
    verified = deepcopy(newer)
    target_table, reference_table = items(verified), items(reference)
    quantity(target_table, "1")
    packing_slot, = (column for column in reference_table["columns"] if column[0] == "packing_slot")
    target_table["columns"] = [column for column in target_table["columns"] if column[0] != "tracking_note"]
    target_table["columns"].append(deepcopy(packing_slot))
    replacement = [index for index in reference_table["indexes"] if index[0] in VERIFIED_OBJECTS[3:]]
    assert len(replacement) == 2
    target_table["indexes"] = sorted(
        [index for index in target_table["indexes"] if index[0] != REPLACED_INDEX] + deepcopy(replacement)
    )
    return {"ref": reference, "target": target, "newer": newer, "verified": verified}


def capture(code, expected):
    return [
        ["schema-overview", "dispatch"],
        ["press", "Capture snapshot…"],
        ["contains", "Capture schema snapshot"],
        ["press", "Capture snapshot"],
        ["contains", "SHA-256 " + digest(expected[code])[:12] + "…"],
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


def resume(sequence, result, remaining, *, check_observations=False):
    return [
        ["press", "Find a command"],
        ["press", "Saved schema snapshots"],
        *pair(sequence),
        ["press", "Return to apply"],
        ["contains", result],
        *([["verified-objects", *VERIFIED_OBJECTS]] if check_observations else []),
        ["press", "Inspect remaining differences"],
        ["contains", remaining],
    ]


def approval():
    return [
        ["press", "Review and apply…"],
        ["contains", "Apply 7 statements?"],
        ["read-script", "SQL to approve"],
        ["disabled", "Apply to " + PROFILE],
        ["press", "Remove these objects from Staging migration. A dropped column’s values and a dropped definition cannot be recovered from the target."],
    ]


def recipe(expected):
    check = [["press", "Connect to " + PROFILE], ["press", "Check live target"]]
    submit = ["press", "Apply to " + PROFILE]
    return [
        ["saved-reader"],
        *capture("ref", expected),
        ["saved-writer"],
        *capture("target", expected),
        *pair(1),
        ["press", "Prepare apply…"],
        *check,
        *approval(),
        ["checkpoint", "drift"],
        submit,
        ["contains", "Target changed before DDL"],
        ["checkpoint", "stale"],
        ["press", "Review fresh comparison"],
        ["contains", "8 differences"],
        ["press", "Review migration plan"],
        ["press", "Prepare apply…"],
        *check,
        *approval(),
        ["checkpoint", "approved"],
        submit,
        ["contains", "Commit acknowledged"],
        ["checkpoint", "committed"],
        ["press", "Verify on fresh connection"],
        ["contains", "7 changes verified"],
        ["verified-objects", *VERIFIED_OBJECTS],
        ["press", "Inspect remaining differences"],
        ["contains", "delivery_zones"],
        ["screenshot"],
        ["checkpoint", "verified"],
        ["offline"],
        *resume(2, "7 changes verified", "delivery_zones", check_observations=True),
        ["checkpoint", "reopened"],
    ]


def walk(root, db, command, env, password=None):
    observed = {}
    expected = planned_catalogs(db)
    reference = expected["ref"]

    def checkpoint(stage):
        now = observe(db, STAGE, WRITER)
        current = digest(now)
        if stage in ("ref", "target"):
            observed[stage] = reference if stage == "ref" else now
            assert digest(observed[stage]) == digest(expected[stage])
        elif stage in ("drift", "approved"):
            script = (root / "reviewed.sql").read_text()
            assert script == REVIEWED_SQL
            assert (
                current
                == digest(expected["target" if stage == "drift" else "newer"])
            )
            if stage == "drift":
                sql(
                    db,
                    f"ALTER TABLE {TABLE} ALTER COLUMN quantity SET DEFAULT 7",
                    STAGE,
                )
        elif stage == "stale":
            assert current == digest(expected["newer"])
            observed[stage] = now
        else:
            assert stage in ("committed", "verified", "reopened")
            assert current == digest(expected["verified"])
            original = model["differences"](reference, observed["target"])
            remaining = model["differences"](reference, now)
            assert len(original) == 8 and len(remaining) == 3
            assert remaining == {k: v for k, v in original.items() if k not in PLANNED_OBJECTS}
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

    steps = recipe(expected)
    drive_steps(root, steps, command, env, password, checkpoint)
    print(
        f"Passed {len(steps)} installed desktop actions, including drift after approval and reopening the verified receipt.",
        flush=True,
    )
    return observed


def stored(path, observed, export=None, *, phase="committed"):
    known = {digest(v): {**v, "tableConstraints": True} for v in observed.values()}
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        receipts = [
            json.loads(row[0])
            for row in db.execute("SELECT receipt FROM captures ORDER BY seq")
        ]
        assert any(
            r["fingerprint"] == digest(observed["verified"]) for r in receipts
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
            assert script == REVIEWED_SQL.encode("utf-8")
            assert status["sqlHash"] == hashlib.sha256(script).hexdigest()
            if status["phase"] == "stale":
                assert status["completedSteps"] == 0
                assert status["freshTarget"]["fingerprint"] == digest(
                    observed["stale"]
                )
                continue
            assert status["verification"] == "expected" and status["executedSteps"] == 7
            assert status["completedSteps"] == (7 if phase == "committed" else 0)
            assert status["omissionCount"] == 3 and status["unexpectedCount"] == 0
            assert status["freshTarget"]["fingerprint"] == digest(
                observed["verified"]
            )
            kinds = {
                "columns": "column",
                "indexes": "index",
                "keys": "key",
                "table": "table",
            }
            original = model["differences"](observed["ref"], observed["target"])
            expected_rows = Counter()
            for table, section, name in original:
                bucket = "steps" if (table, section, name) in PLANNED_OBJECTS else "omissions"
                expected_rows[(bucket, table, kinds[section], name)] += 1
            replaced = ("steps", LINE_ITEMS, "index", REPLACED_INDEX)
            assert expected_rows[replaced] == 1
            expected_rows[replaced] = 3
            actual_rows, repeated_items = Counter(), set()
            for section, item in db.execute(
                "SELECT section,item FROM migration_observations WHERE run_id=?", (run,)
            ):
                row = json.loads(item)
                assert row["matches"] is True and row["observed"] == row["expected"]
                obj = row["object"]
                key = (section, obj["table"], obj["kind"], obj["name"])
                actual_rows[key] += 1
                if key == replaced:
                    repeated_items.add(item)
            assert actual_rows == expected_rows
            assert len(repeated_items) == 1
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
