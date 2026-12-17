"""Compare saved observations from two PostgreSQL databases in a packaged, disconnected desktop."""

import json
from runpy import run_path
import secrets

from postgres_snapshot_acceptance import (
    ROOT,
    MARKER,
    arguments,
    check_storage,
    drive_steps,
    exercise_package,
    fixture,
    sql,
)

DESIGN = ROOT / "fixtures/probes/postgres-schema-comparison"
model = run_path(str(DESIGN / "fixture_probe.py"))
examples = json.loads(
    (DESIGN / "fixture.js")
    .read_text()
    .removeprefix("const catalogExamples = ")
    .strip()
    .removesuffix(";")
)
READER = "ds_shell_reader"
LIMITED = "ds_limited"
DEV = "orders_dev"
STAGE = "orders_staging"
ORIGINS = [(DEV, READER), (STAGE, READER), (STAGE, READER), (STAGE, LIMITED)]


def set_up(db):
    password = secrets.token_hex(32)
    for role in (READER, LIMITED):
        sql(
            db,
            f"CREATE ROLE {role} LOGIN PASSWORD '{password}'; ALTER ROLE {role} SET default_transaction_read_only = on;",
        )
    for database in (DEV, STAGE):
        sql(db, "CREATE DATABASE " + database)
        sql(
            db,
            (model["BASE"] + model["REFERENCE"]).replace("ds_reader", READER),
            database,
        )
        sql(db, f"INSERT INTO dispatch.orders VALUES ({MARKER});", database)
    return password


def recipe():
    def capture(key, database=None, user=READER):
        start = (
            [
                ["connect", database, user],
                ["press", "Browse schemas"],
                ["press", "dispatch"],
            ]
            if database
            else []
        )
        return [
            *start,
            ["press", "Capture snapshot…" if database else "Capture again…"],
            ["contains", "Capture schema snapshot"],
            ["press", "Capture snapshot"],
            ["contains", "SHA-256 " + examples[key]["fingerprint"][:12] + "…"],
            ["checkpoint", key],
        ]

    def choose(side, database, sequence, role=READER):
        return ["receipt", side + " capture", database, role, f"Snapshot {sequence:02}"]

    quantity = '"Order Lines".quantity · Changed'
    index = '"Order Lines"."Line price lookup" · Changed'
    key = "shipments.shipments_order_id_line_no_fkey"
    return [
        *capture("dev", DEV),
        *capture("same", STAGE),
        *capture("stage"),
        *capture("limited", STAGE, LIMITED),
        ["offline"],
        ["press", "Find a command"],
        ["press", "Saved schema snapshots"],
        ["checkpoint", "disconnected"],
        ["press", "Compare captures…"],
        choose("Reference", DEV, 1),
        choose("Target", STAGE, 2),
        ["press", "Compare captures"],
        ["contains", "7 differences"],
        ["press", quantity],
        ["evidence", "Reference evidence", "1"],
        ["evidence", "Target evidence", "2"],
        ["screenshot"],
        ["checkpoint", "forward"],
        ["press", index],
        ["contains", '"Unit Price" DESC)'],
        ["press", key + " · Changed"],
        ["contains", "ON DELETE CASCADE"],
        ["select", "Filter differences", "Reference only"],
        ["press", "package_tags · Reference only"],
        ["contains", "label"],
        ["contains", "Absent from captured scope"],
        ["press", "Change captures…"],
        ["press", "Swap reference and target"],
        ["press", "Compare captures"],
        ["press", quantity],
        ["evidence", "Reference evidence", "2"],
        ["evidence", "Target evidence", "1"],
        ["press", "Change captures…"],
        choose("Reference", DEV, 1),
        choose("Target", STAGE, 1),
        ["press", "Compare captures"],
        ["contains", "Captured definitions match"],
        ["press", "Change captures…"],
        choose("Target", STAGE, 1, LIMITED),
        ["press", "Compare captures"],
        ["contains", "0 differences · 4 uncertain"],
        ["press", key + " · Uncertain"],
        ["evidence", "Target evidence", "Definition unavailable for this login"],
        ["checkpoint", "compared"],
    ]


def walk(root, db, command, env, password=None):
    observed = []

    def checkpoint(key):
        if key in examples:
            database, role = ORIGINS[len(observed)]
            native = json.loads(sql(db, model["observe"](role), database))
            assert (
                native == examples[key]["content"]
                and fixture.digest(native) == examples[key]["fingerprint"]
            )
            observed.append(native)
            if key == "same":
                sql(db, model["DRIFT"].replace("ds_reader", READER), STAGE)
        elif key == "disconnected":
            sql(db, f"ALTER ROLE {READER} NOLOGIN; ALTER ROLE {LIMITED} NOLOGIN;")
            assert (
                sql(
                    db,
                    f"SELECT count(*) FROM pg_stat_activity WHERE usename IN ('{READER}','{LIMITED}')",
                )
                == "0"
            )
        else:
            model["confirm"](observed)
            for database in (DEV, STAGE):
                assert sql(db, "SELECT id FROM dispatch.orders", database) == MARKER
        print("Verified independently:", key, flush=True)

    steps = recipe()
    drive_steps(root, steps, command, env, password, checkpoint)
    print(
        f"Passed {len(steps)} installed desktop actions. Both application logins were disabled for the offline comparison.",
        flush=True,
    )
    return observed


if __name__ == "__main__":
    args = arguments(__doc__)
    exercise_package(
        args.package,
        args.screenshot,
        set_up,
        walk,
        lambda path, records: check_storage(path, records, ORIGINS),
    )
