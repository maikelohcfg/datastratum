"""Review a migration in the packaged desktop and rehearse its displayed transaction in an isolated copy."""

import json
from runpy import run_path
import secrets

from postgres_comparison_acceptance import DEV, STAGE, READER, LIMITED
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

DESIGN = ROOT / "fixtures/probes/postgres-migration-plan"
model = run_path(str(DESIGN / "fixture_probe.py"))
example = json.loads(
    (DESIGN / "fixture.js")
    .read_text()
    .removeprefix("const migrationExample = ")
    .strip()
    .removesuffix(";")
)
COPY = "orders_rehearsal"
origins = {
    "ref": (DEV, READER),
    "same": (STAGE, READER),
    "target": (STAGE, READER),
    "newer": (STAGE, READER),
    "deferred": (STAGE, READER),
    "limited": (STAGE, LIMITED),
}


def seed(db):
    password = secrets.token_hex(32)
    for role in (READER, LIMITED):
        sql(
            db,
            f"CREATE ROLE {role} LOGIN PASSWORD '{password}'; ALTER ROLE {role} SET default_transaction_read_only = on;",
        )
    for database in (DEV, STAGE, COPY):
        sql(db, "CREATE DATABASE " + database)
        sql(
            db,
            (model["prior"]["BASE"] + model["reference"]).replace("ds_reader", READER),
            database,
        )
        sql(db, f"INSERT INTO dispatch.orders VALUES ({MARKER});", database)
    drift(db, COPY)
    return password


def drift(db, database):
    sql(db, model["prior"]["DRIFT"].replace("ds_reader", READER), database)
    sql(
        db,
        f'INSERT INTO dispatch."Order Lines" ("Order ID","Line No") VALUES ({MARKER}, 1)',
        database,
    )


def observe(db, database, role=READER):
    return json.loads(sql(db, model["observe"](role), database))


def rehearse(db, displayed):
    # Only the approved, static fixture transaction is eligible for the disposable rehearsal.
    if displayed != example["fullSql"]:
        raise AssertionError(
            f"Displayed transaction differs from the approved example: {displayed!r}"
        )
    baseline = observe(db, COPY)
    assert fixture.digest(baseline) == example["captures"]["target"]["fingerprint"]
    sql(db, displayed.removesuffix("COMMIT;") + "ROLLBACK;", COPY)
    assert observe(db, COPY) == baseline
    sql(db, displayed, COPY)
    after = observe(db, COPY)
    desired = observe(db, DEV)
    assert fixture.digest(after) == example["captures"]["deferred"]["fingerprint"]
    before_diff = model["differences"](desired, baseline)
    after_diff = model["differences"](desired, after)
    intended = [(s["table"], s["section"], s["name"]) for s in example["steps"]]
    assert (
        len(before_diff) == 8
        and len(after_diff) == 5
        and after_diff == {k: v for k, v in before_diff.items() if k not in intended}
    )
    sql(
        db,
        f'INSERT INTO dispatch."Order Lines" ("Order ID","Line No") VALUES ({MARKER},2)',
        COPY,
    )
    rows = sql(
        db,
        'SELECT json_agg(json_build_array(quantity, packing_slot) ORDER BY "Line No") FROM dispatch."Order Lines"',
        COPY,
    )
    assert json.loads(rows) == [[2, None], [1, None]]
    assert observe(db, STAGE) == baseline


def recipe():
    def capture(kind, connect=False):
        database, role = origins[kind]
        source = (
            [
                ["connect", database, role],
                ["press", "Browse schemas"],
                ["press", "dispatch"],
            ]
            if connect
            else []
        )
        return [
            *source,
            ["press", "Capture snapshot…" if connect else "Capture again…"],
            ["contains", "Capture schema snapshot"],
            ["press", "Capture snapshot"],
            [
                "contains",
                "SHA-256 " + example["captures"][kind]["fingerprint"][:12] + "…",
            ],
            ["checkpoint", kind],
        ]

    def pair(number, role=READER, reference_database=DEV, reference_number=1):
        return [
            ["press", "Compare captures…"],
            [
                "receipt",
                "Reference capture",
                reference_database,
                READER,
                f"Snapshot {reference_number:02}",
            ],
            ["receipt", "Target capture", STAGE, role, f"Snapshot {number:02}"],
            ["press", "Compare captures"],
        ]

    review = ["press", "Review migration plan"]
    index = ["press", "Step 2 · Create index · Packing slot lookup"]
    return [
        *capture("ref", True),
        *capture("same", True),
        *pair(1),
        review,
        ["contains", "No changes to plan"],
        ["press", "Schema snapshots"],
        *capture("target"),
        *pair(2),
        ["contains", "8 differences"],
        review,
        index,
        ["contains", "Create index"],
        ["contains", "SHARE"],
        ["screenshot"],
        ["press", "Step 1 · Add packing_slot"],
        ["contains", "ADD COLUMN"],
        ["press", "Step 3 · Set default · quantity"],
        ["contains", "SET DEFAULT 1"],
        ["press", "Omitted 5"],
        ["press", "Changed foreign key · shipments_order_id_line_no_fkey"],
        ["contains", "ON DELETE CASCADE"],
        ["press", "View full SQL"],
        ["read-script"],
        ["checkpoint", "rehearsal"],
        ["press", "Close"],
        ["press", "Schema snapshots"],
        *capture("newer"),
        ["press", "Migration plan"],
        ["contains", "A newer target capture differs"],
        ["press", "Review newer comparison"],
        ["contains", "8 differences"],
        review,
        ["press", "View full SQL"],
        ["read-script"],
        ["checkpoint", "replanned"],
        ["press", "Close"],
        ["press", "Schema snapshots"],
        *pair(2, reference_database=STAGE, reference_number=3),
        review,
        ["contains", "A newer target capture differs"],
        ["contains", "The latest target is the selected reference capture"],
        ["press", "Back to comparison"],
        ["contains", "1 difference"],
        ["press", "Schema snapshots"],
        *capture("deferred"),
        *pair(4),
        review,
        ["contains", "No supported steps"],
        *capture("limited", True),
        ["offline"],
        ["press", "Find a command"],
        ["press", "Saved schema snapshots"],
        ["checkpoint", "offline"],
        *pair(1, LIMITED),
        review,
        ["contains", "Planning needs fuller visibility"],
        ["checkpoint", "done"],
    ]


def walk(root, db, command, env, password=None):
    records = []

    def checkpoint(stage):
        if stage in origins:
            database, role = origins[stage]
            actual = observe(db, database, role)
            assert fixture.digest(actual) == example["captures"][stage]["fingerprint"]
            records.append(actual)
            if stage == "same":
                drift(db, STAGE)
        elif stage == "rehearsal":
            rehearse(db, (root / "reviewed.sql").read_text())
            sql(
                db,
                'ALTER TABLE dispatch."Order Lines" ALTER COLUMN quantity SET DEFAULT 7;',
                STAGE,
            )
        elif stage == "replanned":
            # The newer target is selected explicitly. Its generated SQL may have the
            # same statements although the reviewed target fingerprint has changed.
            script = (root / "reviewed.sql").read_text()
            assert script == example["fullSql"]
            assert (
                fixture.digest(observe(db, STAGE))
                == example["captures"]["newer"]["fingerprint"]
            )
            # Seed the omission-only state as the fixture owner, outside the desktop.
            sql(db, example["fullSql"], STAGE)
        elif stage == "offline":
            sql(db, f"ALTER ROLE {READER} NOLOGIN; ALTER ROLE {LIMITED} NOLOGIN;")
            assert (
                sql(
                    db,
                    f"SELECT count(*) FROM pg_stat_activity WHERE usename IN ('{READER}','{LIMITED}')",
                )
                == "0"
            )
        elif stage == "done":
            assert sql(db, 'SELECT quantity FROM dispatch."Order Lines"', STAGE) == "2"
        else:
            raise AssertionError(stage)
        print("Verified independent PostgreSQL checkpoint", stage, flush=True)

    steps = recipe()
    drive_steps(root, steps, command, env, password, checkpoint)
    print(
        f"Passed {len(steps)} installed desktop actions and six capture readbacks. The displayed transaction resolved three differences in the disposable rehearsal copy.",
        flush=True,
    )
    return records


if __name__ == "__main__":
    args = arguments(__doc__)
    exercise_package(
        args.package,
        args.screenshot,
        seed,
        walk,
        lambda path, records: check_storage(path, records, list(origins.values())),
    )
