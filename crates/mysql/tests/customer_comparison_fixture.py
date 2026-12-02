"""Verified-TLS native comparison readers with real concurrent writers and dropped sessions."""

from contextlib import contextmanager
import importlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
fixture = importlib.import_module("fixtures.customer_transfer")
MYSQL_DB = fixture.MYSQL_DB


def seed(f):
    f.source(f"""
        REVOKE EXECUTE ON FUNCTION pg_catalog.pg_control_system() FROM PUBLIC;
        CREATE ROLE ds_compare LOGIN PASSWORD '{f.password}';
        CREATE ROLE ds_partial LOGIN PASSWORD '{f.password}';
        CREATE ROLE ds_empty LOGIN PASSWORD '{f.password}';
        GRANT SELECT(id,name,email,credit_limit,joined_at,notes,phone) ON customers TO ds_compare;
        GRANT SELECT(id) ON customers TO ds_partial;
        GRANT SELECT ON customers TO ds_empty;
        ALTER TABLE customers ENABLE ROW LEVEL SECURITY;
        CREATE POLICY comparison_visible ON customers FOR SELECT TO ds_compare USING (
          id<>2 AND statement_timestamp() < transaction_timestamp() + interval '3 seconds');
        UPDATE customers SET notes=repeat('b',2000);
        INSERT INTO customers VALUES
          (-9223372036854775808,'東京 🍐','min@example.invalid',-9999999999999999.99999999,
             '2024-03-10 00:00:00.123456-05',NULL,''),
          (9223372036854775807,'Max','max@example.invalid',1,'2024-01-01',NULL,NULL);
    """)
    f.target(f"""
        USE {MYSQL_DB};
        CREATE TABLE guest_customers LIKE customers;
        INSERT INTO guest_customers SELECT * FROM customers;
        CREATE TABLE unsigned_customers LIKE customers;
        ALTER TABLE unsigned_customers MODIFY id BIGINT UNSIGNED NOT NULL;
        CREATE USER 'ds_compare'@'%' IDENTIFIED BY '{f.password}' REQUIRE SSL;
        CREATE USER 'ds_partial'@'%' IDENTIFIED BY '{f.password}' REQUIRE SSL;
        CREATE USER ''@'%' IDENTIFIED BY '{f.password}' REQUIRE SSL;
        GRANT SELECT ON {MYSQL_DB}.guest_customers TO ''@'%';
        GRANT SELECT ON {MYSQL_DB}.* TO 'ds_compare'@'%';
        GRANT SELECT(id) ON {MYSQL_DB}.customers TO 'ds_partial'@'%';
        DELETE FROM customers;
        SET SESSION cte_max_recursion_depth=2000;
        INSERT INTO customers WITH RECURSIVE n(i) AS
          (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<1500)
          SELECT i,'name',CONCAT(i,'@example.invalid'),5,'2024-01-01',REPEAT('b',2000),NULL FROM n;
        INSERT INTO customers VALUES
          (-9223372036854775808,'東京 🍐','min@example.invalid',-9999999999999999.99999999,
           '2024-03-10 05:00:00.123456',NULL,''),
          (9223372036854775807,'Max','max@example.invalid',1,'2024-01-01',NULL,NULL);
    """)


def wait_request(p, temp, name):
    deadline = time.monotonic() + 180
    while not (temp / name).exists():
        if p.poll() is not None:
            raise RuntimeError(f"Native reader exited before {name} ({p.returncode})")
        if time.monotonic() > deadline:
            raise TimeoutError(name)
        time.sleep(0.05)


@contextmanager
def sql_session(command):
    with subprocess.Popen(
        command,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
    ) as process:

        def send(statement):
            process.stdin.write(statement + "\n")
            process.stdin.flush()

        try:
            yield send, process.stdout
        finally:
            process.stdin.close()
            if process.poll() is None:
                process.terminate()


def wait_database(condition):
    deadline = time.monotonic() + 4
    while not condition():
        if time.monotonic() > deadline:
            raise RuntimeError("Reader did not reach the queued relation lock")
        time.sleep(0.025)


def queued_postgres_ddl(f, temp, reader, name, ddl):
    wait_request(reader, temp, name)
    with sql_session(
        [
            "docker",
            "exec",
            "-i",
            f.pg,
            "psql",
            "-XqAt",
            "-v",
            "ON_ERROR_STOP=1",
            "-U",
            "postgres",
        ]
    ) as (send, output):
        send(
            "BEGIN; LOCK TABLE ONLY customers IN ACCESS EXCLUSIVE MODE; SELECT 'locked';"
        )
        assert output.readline().strip() == "locked"
        (temp / f"{name}.done").touch()
        wait_database(
            lambda: (
                f.source(
                    "SELECT count(*) FROM pg_locks WHERE NOT granted "
                    "AND relation='public.customers'::regclass "
                    "AND mode='AccessShareLock'"
                )
                == "1"
            )
        )
        send(f"{ddl}; COMMIT; SELECT 'done';")
        assert output.readline().strip() == "done"


def queued_mysql_rename(f, temp, reader):
    wait_request(reader, temp, "rename")
    f.target(
        f"USE {MYSQL_DB}; CREATE TABLE replacement LIKE customers; "
        "INSERT INTO replacement VALUES (76,'replacement','replacement@example.invalid',1,'2024-01-01',NULL,NULL)"
    )
    command = [
        "docker",
        "exec",
        "-i",
        f.mysql,
        "sh",
        "-ec",
        'export MYSQL_PWD="$(cat /run/ds/owner)"; exec mysql --protocol=socket '
        "--batch --quick --unbuffered --skip-column-names -uroot",
    ]
    with (
        sql_session(command) as (block, blocker),
        sql_session(command) as (rename, writer),
    ):
        block(f"USE {MYSQL_DB}; BEGIN; SELECT 1 FROM customers LIMIT 1;")
        assert blocker.readline().strip() == "1"
        rename(
            f"USE {MYSQL_DB}; RENAME TABLE customers TO previous, replacement TO customers; SELECT 'done';"
        )

        def pending(account):
            return (
                f.target(
                    "SELECT count(*) FROM information_schema.processlist "
                    f"WHERE user='{account}' AND state='Waiting for table metadata lock'"
                )
                == "1"
            )

        wait_database(lambda: pending("root"))
        (temp / "rename.done").touch()
        wait_database(lambda: pending("ds_compare"))
        # The replacement already exists when the reader starts. Only a view pinned
        # after its MDL wait can see this commit to the replacement's existing key.
        f.target(
            f"SET SESSION lock_wait_timeout=2; USE {MYSQL_DB}; UPDATE replacement SET id=77 WHERE id=76"
        )
        block("ROLLBACK; SELECT 'released';")
        assert blocker.readline().strip() == "released"
        assert writer.readline().strip() == "done"


def owner(f, temp, p):
    wait_request(p, temp, "mutate")
    f.source("UPDATE customers SET name='Later' WHERE id=-9223372036854775808")
    f.target(
        f"USE {MYSQL_DB}; UPDATE customers SET name='Later' WHERE id=-9223372036854775808"
    )
    (temp / "mutate.done").touch()

    wait_request(p, temp, "disconnect")
    assert (
        f.source(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename='ds_compare'"
        )
        == "t"
    )
    thread = f.target(
        "SELECT id FROM information_schema.processlist WHERE user='ds_compare'"
    )
    assert thread.isdecimal()
    f.target("KILL CONNECTION " + thread)
    (temp / "disconnect.done").touch()

    wait_request(p, temp, "bounds")
    deadline = time.monotonic() + 10
    while (
        f.source("SELECT count(*) FROM pg_stat_activity WHERE usename='ds_compare'")
        != "0"
        or f.target(
            "SELECT count(*) FROM information_schema.processlist WHERE user='ds_compare'"
        )
        != "0"
    ):
        if time.monotonic() > deadline:
            raise RuntimeError("Dropping a native snapshot retained its connection")
        time.sleep(0.05)
    f.source(
        "ALTER TABLE customers DISABLE ROW LEVEL SECURITY; "
        "UPDATE customers SET name=repeat('x',1000000) WHERE id=-9223372036854775808"
    )
    f.target(
        f"USE {MYSQL_DB}; SET sql_mode='ALLOW_INVALID_DATES'; "
        "UPDATE customers SET joined_at='2024-02-31' WHERE id=-9223372036854775808"
    )
    (temp / "bounds.done").touch()
    wait_request(p, temp, "column")
    f.source(
        "ALTER TABLE customers DROP COLUMN phone, ADD COLUMN phone text; "
        "GRANT SELECT(phone) ON customers TO ds_compare"
    )
    (temp / "column.done").touch()
    wait_request(p, temp, "key")
    f.source(
        "ALTER TABLE customers DROP CONSTRAINT customers_pkey, ADD PRIMARY KEY(id)"
    )
    (temp / "key.done").touch()
    queued_postgres_ddl(
        f,
        temp,
        p,
        "queued-column",
        "ALTER TABLE customers DROP COLUMN phone, ADD COLUMN phone text; GRANT SELECT(phone) ON customers TO ds_compare",
    )
    queued_postgres_ddl(
        f,
        temp,
        p,
        "queued-key",
        "ALTER TABLE customers DROP CONSTRAINT customers_pkey, ADD PRIMARY KEY(id)",
    )
    queued_postgres_ddl(
        f,
        temp,
        p,
        "truncate",
        "TRUNCATE customers; INSERT INTO customers VALUES "
        "(1,'replacement','replacement@example.invalid',1,'2024-01-01',NULL,NULL)",
    )
    queued_mysql_rename(f, temp, p)


def main():
    test = [
        "cargo",
        "test",
        "--offline",
        "--locked",
        "-p",
        "datastratum-mysql",
        "--test",
        "customer_comparison",
    ]
    build = subprocess.run(
        [*test, "--no-run", "--message-format=json-render-diagnostics"],
        cwd=ROOT,
        check=True,
        stdout=subprocess.PIPE,
        text=True,
    )
    executable = next(
        item["executable"]
        for line in build.stdout.splitlines()
        if (item := json.loads(line)).get("target", {}).get("name")
        == "customer_comparison"
        and item.get("executable")
    )
    with tempfile.TemporaryDirectory(prefix="ds-compare-native-") as directory:
        temp = Path(directory).resolve()
        with fixture.start(temp, linux=False, size=1500) as f:
            seed(f)
            secret = temp / "reader.secret"
            secret.touch(mode=0o600)
            secret.write_text(f.password)
            env = {
                **os.environ,
                "DS_COMPARE_TEST_DIR": str(temp),
                "DS_COMPARE_PG_PORT": str(fixture.tls.published_port(f.pg, 5432)),
                "DS_COMPARE_MY_PORT": str(fixture.tls.published_port(f.mysql, 3306)),
                "DS_COMPARE_OID": f.source("SELECT 'public.customers'::regclass::oid"),
            }
            with subprocess.Popen([executable, "--ignored"], cwd=ROOT, env=env) as p:
                try:
                    owner(f, temp, p)
                    if p.wait(timeout=60):
                        raise RuntimeError("Native comparison regression failed")
                finally:
                    if p.poll() is None:
                        p.terminate()


if __name__ == "__main__":
    main()
