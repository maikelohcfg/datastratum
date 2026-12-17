"""Verify two one-sided columns and a changed ordinary default to stored generation in the installed app."""

import json
import secrets

from postgres_snapshot_acceptance import (
    arguments,
    check_storage,
    drive_steps,
    exercise_package,
    fixture,
    sql,
)

DEV = "orders_dev"
STAGE = "orders_staging"
ROLE = "ds_shell_reader"
ORIGINS = [(DEV, ROLE), (STAGE, ROLE)]
IDENTITY = "GENERATED ALWAYS AS IDENTITY"
GENERATED = "GENERATED ALWAYS AS ((qty + 1)) STORED"
READ = """
SELECT json_agg(json_build_array(column_name, data_type, is_nullable = 'YES',
  CASE WHEN is_identity='YES' THEN 'GENERATED ' || identity_generation || ' AS IDENTITY'
       WHEN is_generated='ALWAYS' THEN 'GENERATED ALWAYS AS (' || generation_expression || ') STORED'
       ELSE column_default END) ORDER BY ordinal_position)
FROM information_schema.columns WHERE table_schema='dispatch' AND table_name='items';
"""


def records(db):
    results = []
    for database, _ in ORIGINS:
        columns = json.loads(sql(db, "SET ROLE ds_shell_reader; " + READ, database))
        results.append(
            {
                "schema": "dispatch",
                "formatVersion": 1,
                "coverage": "Captured scope",
                "tables": [
                    {"name": "items", "columns": columns, "keys": [], "indexes": []}
                ],
            }
        )
    before, after = [r["tables"][0]["columns"] for r in results]
    assert before == [
        ["qty", "integer", True, None],
        ["shared", "integer", False, "0"],
        ["id", "bigint", False, IDENTITY],
    ], before
    assert after == [
        ["qty", "integer", True, None],
        ["shared", "integer", False, GENERATED],
        ["calc", "integer", True, GENERATED],
    ], after
    return results


def setup(db):
    password = secrets.token_hex(32)
    sql(
        db,
        f"CREATE ROLE {ROLE} LOGIN PASSWORD '{password}'; ALTER ROLE {ROLE} SET default_transaction_read_only=on;",
    )
    for database, extra in [
        (
            DEV,
            "shared integer NOT NULL DEFAULT 0, id bigint GENERATED ALWAYS AS IDENTITY",
        ),
        (
            STAGE,
            "shared integer NOT NULL GENERATED ALWAYS AS (qty + 1) STORED, calc integer GENERATED ALWAYS AS (qty + 1) STORED",
        ),
    ]:
        sql(db, "CREATE DATABASE " + database)
        sql(
            db,
            "CREATE SCHEMA dispatch; CREATE TABLE dispatch.items (qty integer, "
            + extra
            + ");"
            "GRANT USAGE ON SCHEMA dispatch TO ds_shell_reader; GRANT SELECT ON dispatch.items TO ds_shell_reader;",
            database,
        )
    return password


def walk(root, db, command, env, password=None):
    expected = records(db)
    steps = []
    for (database, role), record in zip(ORIGINS, expected, strict=True):
        steps += [
            ["connect", database, role],
            ["press", "Browse schemas"],
            ["press", "dispatch"],
            ["press", "Capture snapshot…"],
            ["contains", "Capture schema snapshot"],
            ["press", "Capture snapshot"],
            ["contains", "SHA-256 " + fixture.digest(record)[:12] + "…"],
        ]
    steps += [
        ["offline"],
        ["press", "Find a command"],
        ["press", "Saved schema snapshots"],
        ["checkpoint", "disconnected"],
        ["press", "Compare captures…"],
        ["receipt", "Reference capture", DEV, ROLE, "Snapshot 01"],
        ["receipt", "Target capture", STAGE, ROLE, "Snapshot 01"],
        ["press", "Compare captures"],
        ["contains", "3 differences"],
        ["press", "items.shared · Changed"],
        ["contains", "Column expression"],
        ["evidence", "Reference evidence", "0"],
        ["evidence", "Target evidence", GENERATED],
        ["press", "items.id · Reference only"],
        ["evidence", "Reference evidence", "Generation"],
        ["evidence", "Reference evidence", IDENTITY],
        ["evidence", "Reference evidence", "bigint"],
        ["evidence", "Reference evidence", "Position"],
        ["evidence", "Target evidence", "Absent from captured scope"],
        ["press", "items.calc · Target only"],
        ["evidence", "Target evidence", "Generation"],
        ["evidence", "Target evidence", GENERATED],
        ["evidence", "Target evidence", "integer"],
        ["evidence", "Reference evidence", "Absent from captured scope"],
        ["checkpoint", "compared"],
    ]

    def check(stage):
        if stage == "disconnected":
            sql(db, "ALTER ROLE ds_shell_reader NOLOGIN;")
        assert (
            sql(
                db,
                "SELECT count(*) FROM pg_stat_activity WHERE usename='ds_shell_reader';",
            )
            == "0"
        )
        assert records(db) == expected
        print(
            "Independently verified native identity, generated expressions and disconnected role:",
            stage,
            flush=True,
        )

    drive_steps(root, steps, command, env, password, check)
    print(
        f"Passed {len(steps)} installed desktop actions, three differences and native identity and stored-generation evidence.",
        flush=True,
    )
    return expected


if __name__ == "__main__":
    args = arguments(__doc__)
    exercise_package(
        args.package,
        args.screenshot,
        setup,
        walk,
        lambda p, rows: check_storage(p, rows, ORIGINS),
    )
