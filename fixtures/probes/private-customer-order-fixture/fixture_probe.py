"""Read only synthetic keys from PostgreSQL; publish and audit an independent SQLite dev fixture."""

import contextlib
import datetime
import hashlib
import hmac
import json
import os
from pathlib import Path
import runpy
import secrets
import sqlite3
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
TOOL = runpy.run_path(
    str(HERE.parent / "postgres-mysql-transfer" / "fixture_probe.py")
)
ROOT = HERE.parents[2]
CREATE = """
PRAGMA foreign_keys=ON;
CREATE TABLE customers (
  customer_ref TEXT PRIMARY KEY NOT NULL, display_name TEXT NOT NULL,
  email TEXT NOT NULL UNIQUE
) STRICT, WITHOUT ROWID;
CREATE TABLE orders (
  order_ref TEXT PRIMARY KEY NOT NULL,
  customer_ref TEXT NOT NULL REFERENCES customers(customer_ref),
  placed_on TEXT NOT NULL, total_cents INTEGER NOT NULL CHECK (total_cents BETWEEN 100 AND 250000)
) STRICT, WITHOUT ROWID;
"""
MARK = "private-source-sentinel-5f7"
PARENT = 6
CHILD = 12
SOURCE = """
WITH parents AS MATERIALIZED (SELECT id FROM public.customers ORDER BY id LIMIT 6),
     orders AS MATERIALIZED (SELECT o.id,o.customer_id FROM public.orders o JOIN parents p ON p.id=o.customer_id ORDER BY o.id LIMIT 13)
SELECT json_build_object('parents',(SELECT json_agg(id::text ORDER BY id) FROM parents),
'orders',(SELECT json_agg(json_build_array(id::text,customer_id::text) ORDER BY id) FROM orders),
'moreParents',EXISTS(SELECT 1 FROM public.customers ORDER BY id OFFSET 6 LIMIT 1));
"""


def token(key, domain, pk):
    subject = (
        b"ds/private-fixture/v1\x00"
        + domain.encode("ascii")
        + b"\x00"
        + int(pk).to_bytes(8, "big", signed=True)
    )
    return hmac.digest(key, subject, "sha256")


def project(source, key):
    customers = []
    for cid in source["parents"]:
        ref = token(key, "customer", cid).hex()
        customers.append((ref, "Customer " + ref[:8], ref + "@example.invalid"))
    orders = []
    for oid, cid in source["orders"][:CHILD]:
        value = int.from_bytes(token(key, "order-total", oid)[:8], "big")
        days = int.from_bytes(token(key, "order-date", oid)[:8], "big") % 366
        placed = datetime.date(2024, 1, 1) + datetime.timedelta(days=days)
        orders.append(
            (
                token(key, "order", oid).hex(),
                token(key, "customer", cid).hex(),
                placed.isoformat(),
                100 + value % 249901,
            )
        )
    return customers, orders


def read_fixture(file):
    with (
        contextlib.closing(sqlite3.connect(file.as_uri() + "?mode=ro", uri=True)) as db,
        contextlib.closing(sqlite3.connect(":memory:")) as expected,
    ):
        expected.executescript(CREATE)
        schema = "SELECT type,name,tbl_name,sql FROM sqlite_schema ORDER BY type,name"
        assert db.execute(schema).fetchall() == expected.execute(schema).fetchall()
        assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
        assert db.execute("PRAGMA foreign_key_check").fetchall() == []
        assert db.execute("PRAGMA foreign_key_list(orders)").fetchone()[2:5] == (
            "customers",
            "customer_ref",
            "customer_ref",
        )
        assert [
            t[0]
            for t in db.execute(
                "SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name"
            )
        ] == ["customers", "orders"]
        return [
            db.execute("SELECT * FROM customers ORDER BY customer_ref").fetchall(),
            db.execute("SELECT * FROM orders ORDER BY order_ref").fetchall(),
        ]


def digest(rows):
    return hashlib.sha256(
        json.dumps(rows, ensure_ascii=False, separators=(",", ":")).encode()
    ).hexdigest()


def publish(root, file, rows, cancel=False):
    with tempfile.TemporaryDirectory(dir=root) as scratch:
        partial = Path(scratch) / "private.sqlite"
        fd = os.open(partial, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
        os.close(fd)
        with contextlib.closing(sqlite3.connect(partial)) as db:
            db.executescript(CREATE)
            with db:
                db.executemany("INSERT INTO customers VALUES(?,?,?)", rows[0])
                if cancel:
                    return
                db.executemany("INSERT INTO orders VALUES(?,?,?,?)", rows[1])
        assert read_fixture(partial) == [sorted(rows[0]), sorted(rows[1])]
        os.link(partial, file)


def reject_constraints(file):
    with contextlib.closing(sqlite3.connect(file)) as db:
        db.execute("PRAGMA foreign_keys=ON")
        first = db.execute("SELECT * FROM customers LIMIT 1").fetchone()
        tests = [
            ("INSERT INTO customers VALUES(?,?,?)", first),
            ("INSERT INTO customers VALUES(?,?,?)", ("new", "Other", first[2])),
            (
                "INSERT INTO orders VALUES(?,?,?,?)",
                ("new", "missing", "2024-01-01", 100),
            ),
            ("INSERT INTO orders VALUES(?,?,?,?)", ("new", first[0], "2024-01-01", 0)),
        ]
        for statement, params in tests:
            try:
                db.execute(statement, params)
            except sqlite3.IntegrityError:
                db.rollback()
            else:
                raise AssertionError("Expected generated schema constraint")


def run():
    seed = (ROOT / "fixtures/postgres/seed.sql").read_text()

    def part(a, b):
        return seed[seed.index(a) : seed.index(b, seed.index(a))]

    tables = part("CREATE TABLE customers", "CREATE TABLE products") + part(
        "CREATE TABLE orders", "CREATE TABLE order_items"
    )
    with (
        TOOL["engine"](
            TOOL["PG"],
            "POSTGRES_HOST_AUTH_METHOD=trust",
            [],
            "/var/lib/postgresql/data",
            ["pg_isready", "-U", "postgres"],
        ) as cid,
        tempfile.TemporaryDirectory() as tmp,
    ):
        def owner(q):
            return TOOL["pg"](cid, q)

        owner(
            tables
            + """
        ALTER TABLE customers ADD COLUMN phone text;
        INSERT INTO customers SELECT id,'PRIVATE_MARK','PRIVATE_MARK'||id||'@example.invalid',10.00000001,now(),'PRIVATE_MARK','PRIVATE_MARK'
        FROM unnest(ARRAY[-12,11,19,27,77,9007199254740993,9007199254740994,9007199254740995]::bigint[]) id;
        INSERT INTO orders SELECT (s.n*100+row_number() OVER(PARTITION BY s.n ORDER BY c.id))::bigint,c.id,'paid',now(),17.14,1 FROM customers c CROSS JOIN generate_series(1,3) s(n);
        CREATE ROLE ds_fixture_reader LOGIN; GRANT USAGE ON SCHEMA public TO ds_fixture_reader;
        GRANT SELECT(id) ON customers TO ds_fixture_reader; GRANT SELECT(id,customer_id) ON orders TO ds_fixture_reader;
        CREATE ROLE ds_incomplete LOGIN; GRANT SELECT(id) ON customers,orders TO ds_incomplete;
        """.replace("PRIVATE_MARK", MARK)
        )
        # Force the first child's key to equal a parent ID; entity-domain tokens must remain distinct.
        owner("UPDATE public.orders SET id=-12 WHERE id=101;")
        q = (
            "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SET LOCAL search_path TO pg_catalog; "
            + SOURCE
            + " COMMIT;"
        )
        source = json.loads(TOOL["pg"](cid, q, "ds_fixture_reader"))
        assert (
            source["moreParents"]
            and len(source["orders"]) == 13
            and len(source["parents"]) == 6
            and "9007199254740993" in source["parents"]
        )
        assert len(source["orders"][:CHILD]) == 12 and {
            v[1] for v in source["orders"][:CHILD]
        } == set(source["parents"])
        for role, statement in [
            ("ds_incomplete", q),
            ("ds_fixture_reader", "SELECT notes FROM public.customers"),
        ]:
            cmd = [
                "docker",
                "exec",
                "-i",
                cid,
                "psql",
                "-XqAt",
                "-v",
                "ON_ERROR_STOP=1",
                "-U",
                role,
                "postgres",
            ]
            failure = subprocess.run(
                cmd,
                input="\\set VERBOSITY verbose\n" + statement,
                text=True,
                capture_output=True,
            )
            assert failure.returncode and "42501" in failure.stderr
        root = Path(tmp)
        key = secrets.token_bytes(32)
        first = project(source, key)
        same = project(json.loads(TOOL["pg"](cid, q, "ds_fixture_reader")), key)
        different = project(source, secrets.token_bytes(32))
        assert first == same and not {r[0] for r in first[0]} & {
            r[0] for r in different[0]
        }
        assert not {r[0] for r in first[1]} & {r[0] for r in different[1]}
        assert token(key, "customer", -12) != token(key, "order", -12)
        for name, rows in [("one", first), ("two", same), ("other", different)]:
            publish(root, root / name, rows)
        assert (
            digest(read_fixture(root / "one"))
            == digest(read_fixture(root / "two"))
            != digest(read_fixture(root / "other"))
        )
        assert MARK.encode() not in (root / "one").read_bytes()
        assert key not in (root / "one").read_bytes()
        # An independently readable file can contain the same rows with a different schema.
        with contextlib.closing(sqlite3.connect(root / "mismatch")) as mismatch:
            mismatch.executescript(CREATE.replace(" NOT NULL UNIQUE", " NOT NULL"))
            with mismatch:
                mismatch.executemany("INSERT INTO customers VALUES(?,?,?)", first[0])
                mismatch.executemany("INSERT INTO orders VALUES(?,?,?,?)", first[1])
        try:
            read_fixture(root / "mismatch")
        except AssertionError:
            pass
        else:
            raise AssertionError("Unreviewed output schema was accepted")
        reject_constraints(root / "one")
        original = (root / "one").read_bytes()
        try:
            publish(root, root / "one", different)
        except FileExistsError:
            pass
        else:
            raise AssertionError("Existing file was replaced")
        assert (root / "one").read_bytes() == original
        publish(root, root / "cancelled", first, cancel=True)
        assert not (root / "cancelled").exists()
        print(owner("SELECT version();"))
        print(
            "SQLite",
            sqlite3.sqlite_version,
            "· 6 customer rows, 12 child rows, 6 parents referenced, 0 orphan children.",
        )
        print(
            "Two reads with one private key matched logically. Rotation changed every primary token. PK, UNIQUE, FK and CHECK violations were rejected; raw sentinel/key absent; no-clobber and pre-publication cancellation passed."
        )
        print(
            "Reader had only source-key SELECT; accessing notes and missing child relation permission returned 42501."
        )


if __name__ == "__main__":
    run()
