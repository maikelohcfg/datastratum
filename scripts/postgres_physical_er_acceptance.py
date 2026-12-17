"""Open real saved PostgreSQL snapshots in the installed physical diagram, including offline."""

import json
import runpy
import secrets
import sqlite3
from contextlib import closing

from postgres_snapshot_acceptance import (
    ROOT,
    arguments,
    check_storage,
    drive_steps,
    exercise_package,
    fixture,
    read_catalog,
    sql,
)

DESIGN = runpy.run_path(
    str(ROOT / "fixtures/probes/postgres-physical-er/fixture_probe.py")
)
CARRIER = (
    "ALTER TABLE dispatch.orders DROP CONSTRAINT orders_carrier_fk; "
    "ALTER TABLE dispatch.orders ADD CONSTRAINT orders_carrier_fk "
    "FOREIGN KEY (carrier_code) REFERENCES freight.carriers(code)"
)


def setup(db):
    password = secrets.token_hex(32)
    ddl = (
        DESIGN["SETUP"]
        .split("\\connect fixture_db", 1)[1]
        .replace("ds_reader", "ds_shell_reader")
    )
    sql(
        db,
        ddl
        + f"""
        ALTER ROLE ds_shell_reader LOGIN PASSWORD '{password}';
        ALTER ROLE ds_shell_reader SET default_transaction_read_only=on;
        ALTER ROLE ds_shell_reader SET search_path=public;
    """,
    )
    return password


def capture(hash_prefix, first=False):
    return [
        ["press", "Capture snapshot…" if first else "Capture again…"],
        ["contains", "Capture schema snapshot"],
        ["press", "Capture snapshot"],
        ["contains", "SHA-256 " + hash_prefix + "…"],
        ["press", "orders"],
        ["press", "Open physical diagram"],
        ["contains", "Physical ER diagram"],
    ]


def walk(root, db, command, env, password=None):
    # The real server creates each observation. The fixed expectations pin the
    # independent conkey/confkey oracle, quoted pair order and incoming direction.
    expected_pairs = [
        ["line_order_fk", "order_lines", "dispatch", "orders", [["order_id", "id"]]],
        [
            "orders_carrier_fk",
            "orders",
            "freight",
            "carriers",
            [["carrier_code", "code"]],
        ],
        [
            "orders_customer_fk",
            "orders",
            "dispatch",
            "Customer Accounts",
            [["region", "Region"], ["customer_no", "Account, no"]],
        ],
    ]
    dense_keys = [pair[0] for pair in expected_pairs] + [
        f"scan_{n:02}_order_id_fkey" for n in range(1, 9)
    ]
    observations = []
    version = sql(db, "SHOW server_version")

    def checkpoint(stage):
        if stage == "offline":
            assert (
                sql(
                    db,
                    "SELECT count(*) FROM pg_stat_activity WHERE usename='ds_shell_reader'",
                )
                == "0"
            )
            return
        native = read_catalog(db)
        observations.append(native)
        raw = sql(
            db,
            "BEGIN READ ONLY; SET LOCAL ROLE ds_shell_reader; SET LOCAL search_path=pg_catalog; "
            + DESIGN["PAIRS"]
            + " COMMIT;",
        )
        pairs = json.loads(raw) if raw else []
        print(
            f"{stage} observed {len(native['tables'])} tables and {len(pairs)} visible keys, SHA-256 {fixture.digest(native)}",
            flush=True,
        )
        if stage == "full":
            assert pairs == expected_pairs and len(native["tables"]) == 4
            sql(db, CARRIER + " DEFERRABLE INITIALLY DEFERRED NOT VALID")
        elif stage == "definition":
            assert pairs == expected_pairs
            sql(
                db,
                CARRIER + ";" + DESIGN["DENSE"].replace("ds_reader", "ds_shell_reader"),
            )
        elif stage == "dense":
            assert [pair[0] for pair in pairs] == dense_keys and len(
                native["tables"]
            ) == 12
            sql(
                db,
                "REVOKE SELECT ON ALL TABLES IN SCHEMA dispatch,freight FROM ds_shell_reader; GRANT SELECT ON dispatch.orders TO ds_shell_reader;",
            )
        elif stage == "limited":
            assert not pairs and [t["name"] for t in native["tables"]] == ["orders"]
            keys = [k for k in native["tables"][0]["keys"] if k[1] == "Foreign key"]
            assert len(keys) == 2 and all(k[2] is None for k in keys)
        else:
            raise ValueError(stage)

    steps = [
        ["press", "Browse schemas"],
        ["press", "dispatch"],
        *capture("048e12818770", first=True),
        # The macOS accessibility tree exposes this inline header field.
        # On GTK the saved screenshot records the version; both runs also
        # check each persisted native receipt against the server's own value.
        *([["contains", "PostgreSQL " + version]] if password is None else []),
        ["press", "Relationships"],
        ["press", "orders_customer_fk"],
        ["contains", "Ordered column pairs"],
        ["contains", "Account, no"],
        ["press", "Diagram"],
        ["contains", "Table neighborhood"],
        ["screenshot"],
        ["press", "Relationships"],
        ["press", "orders_carrier_fk"],
        [
            "contains",
            "The referenced table is outside this capture. Its columns and constraints require a separate observation.",
        ],
        ["press", "line_order_fk"],
        ["contains", "order_id"],
        ["checkpoint", "full"],
        ["press", "Schema snapshots"],
        *capture("336af0b21950"),
        ["press", "Relationships"],
        ["press", "orders_carrier_fk"],
        [
            "contains",
            "This saved definition has no diagram mapping. Inspect its native text below.",
        ],
        ["checkpoint", "definition"],
        ["press", "Schema snapshots"],
        *capture("da8415edaab1"),
        ["press", "Relationships"],
        *[["contains", name] for name in dense_keys[:4]],
        ["press", "Next"],
        *[["contains", name] for name in dense_keys[4:8]],
        ["press", "Next"],
        *[["contains", name] for name in dense_keys[8:]],
        ["checkpoint", "dense"],
        ["press", "Schema snapshots"],
        *capture("953f478f1c11"),
        ["press", "Relationships"],
        ["press", "orders_customer_fk"],
        ["contains", "Unavailable in snapshot"],
        ["checkpoint", "limited"],
        ["offline"],
        ["press", "Find a command"],
        ["press", "Saved schema snapshots"],
        ["contains", "Limited visibility"],
        ["press", "Open physical diagram"],
        ["press", "Relationships"],
        ["press", "orders_customer_fk"],
        [
            "contains",
            "The snapshot stores the foreign key name. Its target and column pairs are unavailable to this capture.",
        ],
        ["checkpoint", "offline"],
    ]
    drive_steps(root, steps, command, env, password, checkpoint)
    return observations, version


def check_captures(path, result):
    observations, version = result
    check_storage(path, observations)
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        versions = [
            row[0]
            for row in db.execute(
                "SELECT json_extract(receipt, '$.serverVersion') FROM captures ORDER BY seq"
            )
        ]
    assert versions == [version] * len(observations), versions
    print(
        f"All {len(versions)} saved receipts preserve PostgreSQL {version}.", flush=True
    )


if __name__ == "__main__":
    args = arguments(__doc__)
    exercise_package(args.package, args.screenshot, setup, walk, check_captures)
