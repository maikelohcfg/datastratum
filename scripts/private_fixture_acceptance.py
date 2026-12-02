"""Run the saved-profile Tauri fixture workflow on a disposable TLS PostgreSQL database."""

import os
from pathlib import Path
import secrets
import sqlite3
import subprocess
import tempfile

from postgres_desktop_fixture import ROOT, database_fixture, tls
from postgres_snapshot_acceptance import sql

SOURCE_MARKER = "source-private-93f7ce80"


def seed(db):
    ddl = (ROOT / "fixtures/postgres/seed.sql").read_text()
    customers = ddl[ddl.index("CREATE TABLE customers"):ddl.index("CREATE TABLE products")]
    orders = ddl[ddl.index("CREATE TABLE orders"):ddl.index("CREATE TABLE order_items")]
    password = secrets.token_hex(32)
    sql(db, customers + orders + f"""
        INSERT INTO customers SELECT id,'{SOURCE_MARKER}',id::text||'@private.invalid',91.125,
            '2025-11-10 04:15:00Z','{SOURCE_MARKER}'
            FROM unnest(ARRAY[-12,11,19,27,77,9007199254740993,9007199254740994,9007199254740995]::bigint[]) id;
        INSERT INTO orders SELECT s.i*100 + row_number() OVER(PARTITION BY s.i ORDER BY c.id),
            c.id,'{SOURCE_MARKER}','2025-11-10 05:00:00Z',787.99,1
            FROM customers c CROSS JOIN generate_series(1,3) s(i);
        UPDATE orders SET id=-12 WHERE id=101;
        CREATE ROLE ds_shell_reader LOGIN PASSWORD '{password}';
        GRANT SELECT(id) ON customers TO ds_shell_reader;
        GRANT SELECT(id,customer_id) ON orders TO ds_shell_reader;
    """)
    return password


def source_hash(db):
    return sql(db, """
        SELECT md5(jsonb_agg(to_jsonb(c) ORDER BY id)::text) FROM public.customers c;
        SELECT md5(jsonb_agg(to_jsonb(o) ORDER BY id)::text) FROM public.orders o;
    """)


def inspect_output(path, counts=(6, 12)):
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
        assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
        assert db.execute("PRAGMA foreign_key_check").fetchall() == []
        rows = db.execute("SELECT customer_ref,display_name,email FROM customers ORDER BY 1").fetchall()
        orders = db.execute("SELECT order_ref,customer_ref,placed_on,total_cents FROM orders ORDER BY 1").fetchall()
        assert (len(rows), len(orders)) == counts
        parents = {r[0] for r in rows}
        assert all(len(r) == 64 and int(r, 16) >= 0 and name == "Customer " + r[:8]
                   and mail == r + "@example.invalid" for r, name, mail in rows)
        assert all(len(r) == 64 and parent in parents and date.startswith("2024-")
                   and 100 <= cents <= 250000 for r, parent, date, cents in orders)
        assert not parents.intersection(o[0] for o in orders)
    assert SOURCE_MARKER.encode() not in path.read_bytes()
    return rows, orders


def main():
    case = "private_fixture_integration::saved_profile_private_fixture_workflow"
    with tempfile.TemporaryDirectory(prefix="ds-private-fixture-") as tmp:
        root = Path(tmp).resolve()
        with database_fixture(root, False) as (db, _):
            password = seed(db)
            before = source_hash(db)
            env = dict(os.environ, DS_PRIVATE_FIXTURE_ROOT=str(root), DS_PROFILE_READER_PASSWORD=password,
                       DS_TLS_FIXTURE_PORT=str(tls.published_port(db, 5432)), DS_TLS_FIXTURE_CA=str(root / "ca.crt"))
            print("PostgreSQL " + sql(db, "SHOW server_version"), flush=True)
            run = subprocess.run(
                ["cargo", "test", "--locked", "--offline", "-p", "datastratum-desktop", "--features", "fixtures",
                 case, "--", "--ignored", "--exact"], cwd=ROOT, env=env, stdout=subprocess.PIPE, text=True)
            print(run.stdout, end="")
            run.check_returncode()
            assert "1 passed" in run.stdout
            assert source_hash(db) == before
            inspect_output(root / "output" / "accepted.sqlite")
            state = root / "state"
            for path in state.rglob("*"):
                if path.is_file():
                    assert SOURCE_MARKER.encode() not in path.read_bytes()
                    assert password.encode() not in path.read_bytes()
            print("Independent PostgreSQL reads matched both original tables. SQLite contained six parents and twelve "
                  "linked orders. The source marker and password were absent from durable app state.")


if __name__ == "__main__":
    main()
