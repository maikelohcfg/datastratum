"""Cross-engine independent read-only snapshots of the synthetic transfer customer contract."""

from collections import Counter
from contextlib import ExitStack
from pathlib import Path
import runpy
import subprocess

BASE = Path(__file__).resolve().parents[1]
tool = runpy.run_path(str(BASE / "postgres-mysql-transfer" / "fixture_probe.py"))
pg, my, engine = tool["pg"], tool["my"], tool["engine"]
FIELDS = ["id", "name", "email", "credit_limit", "joined_at", "notes", "phone"]
MYSQL_SEED = """
SET SESSION cte_max_recursion_depth=100010;
INSERT INTO customers
WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<100000)
SELECT IF(i=100000,9007199254740993,i),CONCAT('Customer ',i),CONCAT('customer',i,'@example.invalid'),
  CAST(1000.00000001 AS DECIMAL(24,8))+i/100,
  DATE_ADD('2024-01-01 00:00:00',INTERVAL i MINUTE),
  CASE MOD(i,3) WHEN 0 THEN '' WHEN 1 THEN 'fixture' END,
  IF(MOD(i,2)=0,CONCAT('+1-555-',LPAD(i,7,'0')),NULL) FROM n;
DELETE FROM customers WHERE id IN (81,913);
INSERT INTO customers VALUES
  (-1,'Existing','existing@example.invalid',0,'2020-01-01',NULL,NULL),
  (9007199254740995,'Extra','extra@example.invalid',0,'2020-01-01',NULL,NULL);
UPDATE customers SET credit_limit=credit_limit+0.00000001,notes='' WHERE id=17;
UPDATE customers SET name='customer 42' WHERE id=42;
UPDATE customers SET joined_at=joined_at+INTERVAL 1 MICROSECOND WHERE id=7111;
UPDATE customers SET phone=NULL WHERE id=9007199254740993;
"""


def child(stack, args):
    p = subprocess.Popen(
        args,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
        encoding="utf-8",
    )

    def close():
        p.stdin.close()
        if p.poll() is None:
            p.terminate()
        p.wait(timeout=10)

    stack.callback(close)
    return p


def send(p, statement):
    p.stdin.write(statement + "\n")
    p.stdin.flush()


def nextrow(p):
    line = p.stdout.readline()
    if not line:
        raise RuntimeError("Reader exited before completing its snapshot")
    if line.rstrip("\n") == "COMPLETE":
        return None
    v = line.rstrip("\n").split("\t")
    assert len(v) == 7
    return int(v[0]), v[1:]


def main():
    with ExitStack() as stack:
        p = stack.enter_context(
            engine(
                tool["PG"],
                "POSTGRES_HOST_AUTH_METHOD=trust",
                [],
                "/var/lib/postgresql/data",
                ["pg_isready", "-U", "postgres"],
            )
        )
        m = stack.enter_context(
            engine(
                tool["MYSQL"],
                "MYSQL_ALLOW_EMPTY_PASSWORD=yes",
                ["--skip-networking"],
                "/var/lib/mysql",
                ["mysqladmin", "--protocol=socket", "-uroot", "ping"],
            )
        )
        seed = (tool["ROOT"] / "fixtures/postgres/seed.sql").read_text()

        def part(a, b):
            return seed[seed.index(a) : seed.index(b, seed.index(a))]

        pg(
            p,
            part("CREATE TABLE customers", "CREATE TABLE products")
            + part("INSERT INTO customers", "INSERT INTO products").replace(
                ":customers", "100000"
            )
            + part(
                "ALTER TABLE customers ADD COLUMN phone",
                "ALTER TABLE orders ADD CONSTRAINT",
            )
            + "UPDATE customers SET id=9007199254740993 WHERE id=100000; CREATE ROLE ds_reader LOGIN; GRANT SELECT ON customers TO ds_reader;",
        )
        use = "USE datastratum_fixture; SET SESSION time_zone='+00:00'; "
        my(
            m,
            "CREATE DATABASE datastratum_fixture; "
            + use
            + tool["SCHEMA"]
            + "; "
            + MYSQL_SEED
            + "CREATE USER ds_compare@localhost; GRANT SELECT ON datastratum_fixture.customers TO ds_compare@localhost; CREATE USER ds_partial@localhost; GRANT SELECT(id) ON datastratum_fixture.customers TO ds_partial@localhost;",
        )
        try:
            my(m, use + "SELECT id,credit_limit FROM customers LIMIT 1;", "ds_partial")
        except subprocess.CalledProcessError as e:
            assert b"1143 (42000)" in e.stderr
        else:
            raise AssertionError("Missing column grant was accepted")
        pgreader = child(
            stack,
            [
                "docker",
                "exec",
                "-i",
                p,
                "psql",
                "-XqAt",
                "-F",
                "\t",
                "-v",
                "ON_ERROR_STOP=1",
                "-U",
                "ds_reader",
                "postgres",
            ],
        )
        myreader = child(
            stack,
            [
                "docker",
                "exec",
                "-i",
                m,
                "mysql",
                "-n",
                "--quick",
                "--protocol=socket",
                "--default-character-set=utf8mb4",
                "--batch",
                "--raw",
                "--skip-column-names",
                "-uds_compare",
            ],
        )
        send(
            pgreader,
            "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SELECT name FROM customers WHERE id=1;",
        )
        assert pgreader.stdout.readline().strip() == "Customer 1"
        send(
            myreader,
            use
            + "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ; START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY; SELECT name FROM customers WHERE id=1;",
        )
        assert myreader.stdout.readline().strip() == "Customer 1"
        my(m, use + "UPDATE customers SET name='Later observation' WHERE id=1;")
        send(pgreader, tool["SOURCE"] + "; SELECT 'COMPLETE'; ROLLBACK;")
        send(myreader, tool["DEST"] + " ORDER BY id; SELECT 'COMPLETE'; ROLLBACK;")
        a, b = nextrow(pgreader), nextrow(myreader)
        totals = Counter()
        diffs = {}
        prev = None
        while a or b:
            if b is None or a and a[0] < b[0]:
                key = a[0]
                kind = "source"
                a = nextrow(pgreader)
            elif a is None or b[0] < a[0]:
                key = b[0]
                kind = "target"
                b = nextrow(myreader)
            else:
                key = a[0]
                changed = {
                    f: (x, y) for f, x, y in zip(FIELDS[1:], a[1], b[1]) if x != y
                }
                kind = "changed" if changed else "equal"
                if changed:
                    diffs[key] = changed
                a, b = nextrow(pgreader), nextrow(myreader)
            if kind in {"source", "target"}:
                diffs[key] = kind
            assert prev is None or key > prev
            prev = key
            totals[kind] += 1
        assert totals == {"source": 2, "target": 2, "changed": 4, "equal": 99994}, (
            totals
        )
        assert (
            diffs[-1] == diffs[9007199254740995] == "target"
            and diffs[81] == diffs[913] == "source"
        )
        assert diffs[17] == {
            "credit_limit": ("1000.17000001", "1000.17000002"),
            "notes": ("-", ""),
        }
        assert diffs[42] == {
            "name": ("Customer 42".encode().hex(), "customer 42".encode().hex())
        }
        assert diffs[7111] == {
            "joined_at": ("2024-01-05 22:31:00.000000", "2024-01-05 22:31:00.000001")
        }
        assert diffs[9007199254740993] == {
            "phone": ("+1-555-0100000".encode().hex(), "-")
        }
        assert (
            my(m, use + "SELECT name FROM customers WHERE id=1;", "ds_compare")
            == "Later observation"
        )
        print(pg(p, "SELECT version();"))
        print("MySQL " + my(m, "SELECT VERSION();"))
        print(
            "100000 source + 100000 target; 100002 distinct keys; 99994 equal, 4 changed (5 fields), 2 source only, 2 target only."
        )
        print(
            "Exact signed keys beyond 2^53, one decimal unit, one microsecond, NULL/empty and UTF-8 case verified. Concurrent committed edit remained absent from the pinned reads and appeared in a fresh target session. Partial role returned 1143 / 42000."
        )


if __name__ == "__main__":
    main()
