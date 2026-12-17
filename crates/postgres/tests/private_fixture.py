"""Verify production transformations against the approved recipe using column-only TLS readers."""

import importlib
import json
import os
from pathlib import Path
import runpy
import secrets
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
fixture = importlib.import_module("postgres_desktop_fixture")
sql = importlib.import_module("postgres_snapshot_acceptance").sql
design = runpy.run_path(
    str(ROOT / "fixtures/probes/private-customer-order-fixture/fixture_probe.py")
)


def main():
    build = subprocess.run(
        [
            "cargo",
            "test",
            "--offline",
            "--locked",
            "-p",
            "datastratum-postgres",
            "--test",
            "private_fixture",
            "--no-run",
            "--message-format=json-render-diagnostics",
        ],
        cwd=ROOT,
        check=True,
        stdout=subprocess.PIPE,
        text=True,
    )
    executable = next(
        item["executable"]
        for line in build.stdout.splitlines()
        if (item := json.loads(line)).get("target", {}).get("name") == "private_fixture"
        and item.get("executable")
    )
    with tempfile.TemporaryDirectory(prefix="ds-fixture-recipe-") as root:
        temp = Path(root)
        with fixture.database_fixture(temp, False) as (db, _):
            password = secrets.token_urlsafe(32)
            pw = temp / "pw"
            pw.touch(mode=0o600)
            pw.write_text(password)
            sql(
                db,
                f"""
                REVOKE EXECUTE ON FUNCTION pg_control_system() FROM PUBLIC;
                CREATE TABLE customers(id bigint PRIMARY KEY, notes text);
                CREATE TABLE orders(id bigint PRIMARY KEY, customer_id bigint NOT NULL REFERENCES customers(id), notes text);
                CREATE ROLE recipe_reader LOGIN PASSWORD '{password}';
                CREATE ROLE recipe_partial LOGIN PASSWORD '{password}';
                GRANT SELECT(id) ON customers TO recipe_reader,recipe_partial;
                GRANT SELECT(id,customer_id) ON orders TO recipe_reader;
                GRANT SELECT(id) ON orders TO recipe_partial;
                INSERT INTO customers SELECT i,'private-note' FROM unnest(ARRAY[-12,0,11,19,27,77,9007199254740993,9007199254740994,9007199254740995]::bigint[]) i;
                INSERT INTO orders SELECT n*100+row_number() OVER(PARTITION BY n ORDER BY id),id,'private-order'
                    FROM customers CROSS JOIN generate_series(1,3) n;
                UPDATE orders SET id=-12 WHERE id=101;
                ALTER TABLE customers ENABLE ROW LEVEL SECURITY;
                ALTER TABLE orders ENABLE ROW LEVEL SECURITY;
                CREATE POLICY customer_scope ON customers TO recipe_reader USING (id<>0);
                CREATE POLICY order_scope ON orders TO recipe_reader USING (id<>104);
            """,
            )
            expected = json.loads(
                sql(db, "SET ROLE recipe_reader; " + design["SOURCE"])
            )
            customers, orders = design["project"](expected, b"!" * 32)
            (temp / "expected.json").write_text(
                json.dumps(
                    {
                        "customers": [
                            dict(zip(("reference", "displayName", "email"), c))
                            for c in customers
                        ],
                        "orders": [
                            dict(
                                zip(
                                    (
                                        "reference",
                                        "customerReference",
                                        "orderDate",
                                        "totalCents",
                                    ),
                                    o,
                                )
                            )
                            for o in orders
                        ],
                        "moreCustomers": True,
                        "moreOrders": True,
                    }
                )
            )
            print("PostgreSQL", sql(db, "SHOW server_version"), flush=True)
            env = dict(
                os.environ,
                DS_FIXTURE_RECIPE_DIR=str(temp),
                DS_FIXTURE_RECIPE_PORT=str(fixture.tls.published_port(db, 5432)),
            )
            with subprocess.Popen(
                [executable, "--ignored"],
                cwd=ROOT,
                env=env,
            ) as p:
                try:
                    for name, statement in [
                        ("change-data", "UPDATE customers SET notes='new value'"),
                        (
                            "change-policy",
                            "ALTER POLICY customer_scope ON customers USING (false)",
                        ),
                        (
                            "drop-fk",
                            "ALTER TABLE orders DROP CONSTRAINT orders_customer_id_fkey",
                        ),
                    ]:
                        deadline = time.monotonic() + 45
                        while not (temp / name).exists():
                            if p.poll() is not None or time.monotonic() > deadline:
                                raise RuntimeError(
                                    f"Fixture reader did not reach {name}"
                                )
                            time.sleep(0.05)
                        sql(db, statement)
                        (temp / (name + "-done")).touch()
                    if p.wait(timeout=30):
                        raise RuntimeError("Native fixture regression failed")
                finally:
                    if p.poll() is None:
                        p.terminate()


if __name__ == "__main__":
    main()
