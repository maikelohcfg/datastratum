"""Apply a reviewed column and named UNIQUE constraint in the installed PostgreSQL table designer."""

from contextlib import closing
import importlib.util
import json
import secrets
import sqlite3

from postgres_desktop_fixture import ROOT
from postgres_snapshot_acceptance import arguments, drive_steps, exercise_package, sql

spec = importlib.util.spec_from_file_location(
    "designer_fixture", ROOT / "fixtures/probes/postgres-table-designer/fixture_probe.py"
)
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)
COLUMN = "Carrier ref"
UNIQUE = "shipment_carrier_ref_key"


def setup(db):
    password = secrets.token_hex(32)
    body = fixture.BASE.split("\\connect fixture_db", 1)[1].replace(
        "ds_designer", "ds_shell_reader"
    )
    sql(
        db,
        f"CREATE ROLE ds_shell_reader LOGIN PASSWORD '{password}';\n"
        "CREATE ROLE ds_reader;\n"
        "ALTER ROLE ds_shell_reader SET search_path=dispatch;\n" + body,
    )
    return password


def catalog(db):
    return json.loads(sql(db, "SET search_path=pg_catalog;\n" + fixture.OBS))


def prove_change(db, before):
    after = catalog(db)
    assert after["columns"].pop(COLUMN) == ["text", False, "", None]
    assert after["constraints"].pop(UNIQUE) == 'UNIQUE ("Carrier ref")'
    added = after["indexes"].pop(UNIQUE)
    assert "CREATE UNIQUE INDEX" in added and '"Carrier ref"' in added
    assert after == before, "An existing column, constraint, index or comment changed"
    assert (
        sql(
            db,
            """SELECT i.indisunique AND i.indisvalid AND i.indisready
             FROM pg_index i WHERE i.indexrelid='dispatch.shipment_carrier_ref_key'::regclass""",
        )
        == "t"
    )
    assert (
        sql(
            db,
            'SELECT item_id, line_total, "Carrier ref" IS NULL FROM dispatch."Shipment Items" ORDER BY item_id',
        )
        == "1|22.50|t\n2|0.50|t"
    )


def open_steps():
    return [["press", "Shipment Items"], ["press", "Open table designer"]]


def review_steps():
    return [
        *open_steps(),
        ["contains", "Add a column"],
        ["field", "Column name", COLUMN],
        ["press", "Add a UNIQUE constraint"],
        ["field", "Constraint name", UNIQUE],
        ["contains", 'ADD CONSTRAINT "shipment_carrier_ref_key"'],
        ["press", "Review SQL…"],
        ["contains", "Review the exact statements and their target before opening the confirmation."],
        ["contains", 'UNIQUE ("Carrier ref");'],
        ["press", "Review and apply…"],
        ["contains", "Apply this table change?"],
    ]


def walk(root, db, command, env, password=None):
    before = catalog(db)

    def checkpoint(stage):
        if stage in ("preview", "cancelled"):
            assert catalog(db) == before, "DDL arrived before the explicit confirmation"
        elif stage == "applied" or stage == "verified":
            prove_change(db, before)
        else:
            raise ValueError(stage)
        print("Independent PostgreSQL catalog and row checkpoint", stage, flush=True)

    drive_steps(
        root,
        [
            *review_steps(),
            ["checkpoint", "preview"],
            ["press", "Cancel"],
            ["checkpoint", "cancelled"],
            ["press", "Review and apply…"],
            ["press", "Apply reviewed DDL"],
            ["contains", "Commit acknowledged"],
            ["checkpoint", "applied"],
            ["press", "Verify from fresh session"],
            ["contains", "Reviewed table shape observed"],
            ["contains", "original columns and captured native definitions matched"],
            ["checkpoint", "verified"],
            ["screenshot"],
        ],
        command,
        env,
        password,
        checkpoint,
    )


def check_storage(path, _result):
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as database:
        rows = database.execute(
            "SELECT id,view,after_hash FROM designer_runs"
        ).fetchall()
    assert len(rows) == 1
    run, body, fingerprint = rows[0]
    receipt = json.loads(body)
    assert receipt["phase"] == "committed" and receipt["verification"] == "expected"
    assert (
        receipt["reviewId"] == run and receipt["observed"]["fingerprint"] == fingerprint
    )
    assert receipt["draft"] == {
        "column": COLUMN,
        "dataType": "text",
        "uniqueName": UNIQUE,
        "length": None,
        "precision": None,
        "scale": None,
        "default": None,
        "create": None,
    }
    assert len(receipt["sql"]) == 2
    print(
        "Verified one durable, committed designer receipt with a matching fresh catalog observation.",
        flush=True,
    )


if __name__ == "__main__":
    args = arguments(__doc__)
    exercise_package(args.package, args.screenshot, setup, walk, check_storage)
