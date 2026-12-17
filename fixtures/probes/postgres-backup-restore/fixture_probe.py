"""Rehearse a custom archive restore using only a disposable project container."""

import hashlib
import json
import re
import subprocess
import tempfile
import time
from pathlib import Path

IMAGE = "postgres:16.16-bookworm"
SOURCE = "orders_dev"
TARGET = "orders_recovery"
OBJECTS = """
SELECT json_build_object(
  'tables', (SELECT json_agg(relname ORDER BY relname) FROM pg_class
     WHERE relnamespace='dispatch'::regnamespace AND relkind='r'),
  'columns', (SELECT json_agg(json_build_array(c.relname, a.attname,
       format_type(a.atttypid,a.atttypmod),a.attnotnull) ORDER BY c.relname,a.attnum)
     FROM pg_attribute a JOIN pg_class c ON c.oid=a.attrelid
     WHERE c.relnamespace='dispatch'::regnamespace AND c.relkind='r' AND a.attnum>0 AND NOT a.attisdropped),
  'constraints', (SELECT json_agg(json_build_array(t.relname,co.conname,pg_get_constraintdef(co.oid))
       ORDER BY t.relname,co.conname) FROM pg_constraint co JOIN pg_class t ON co.conrelid=t.oid
       WHERE co.connamespace='dispatch'::regnamespace),
  'indexes', (SELECT json_agg(pg_get_indexdef(i.indexrelid) ORDER BY i.indexrelid::regclass::text) FROM pg_index i
       JOIN pg_class t ON t.oid=i.indrelid WHERE t.relnamespace='dispatch'::regnamespace),
  'customers', (SELECT json_agg(json_build_array(id,name,note) ORDER BY id) FROM dispatch.customers),
  'invoices', (SELECT json_agg(json_build_array(id,customer_id,total::text,
       to_char(issued AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS.US')) ORDER BY id) FROM dispatch.invoices)
)::text;
"""
SEED = """
CREATE SCHEMA dispatch;
CREATE TABLE dispatch.customers(id bigint PRIMARY KEY, name text NOT NULL, note text);
CREATE TABLE dispatch.invoices(id bigint PRIMARY KEY, customer_id bigint NOT NULL REFERENCES dispatch.customers,
    total numeric(24,8) NOT NULL, issued timestamptz NOT NULL);
CREATE INDEX invoices_issued_idx ON dispatch.invoices(issued);
INSERT INTO dispatch.customers VALUES (1,'Río Norte',NULL),(2,'Côte Est',''),(3,'北港','net 30');
INSERT INTO dispatch.invoices VALUES
 (101,1,19.99000001,'2024-11-03 01:30:00.123456-04'),(102,2,-0.00000001,'2024-11-03 01:30:00.123456-05'),
 (103,2,1234567890123456.12345678,'2024-05-10 18:14:22.000001+00'),(104,3,0,'2024-01-01 00:00:00+00');
GRANT USAGE ON SCHEMA dispatch TO ds_backup;
GRANT SELECT ON ALL TABLES IN SCHEMA dispatch TO ds_backup;
"""


def main():
    with tempfile.TemporaryDirectory(prefix="ds-backup-design-") as temp:
        root = Path(temp)
        cid = subprocess.check_output(
            [
                "docker",
                "run",
                "--rm",
                "--detach",
                "--pull=never",
                "--network",
                "none",
                "--label",
                "org.datastratum.test=backup-design",
                "--tmpfs",
                "/var/lib/postgresql/data",
                "-e",
                "POSTGRES_HOST_AUTH_METHOD=trust",
                IMAGE,
            ],
            text=True,
        ).strip()

        def cli(*args, **options):
            return subprocess.run(
                ["docker", "exec", "-i", cid, *args], timeout=40, **options
            )

        def sql(database, command, role="postgres"):
            return cli(
                "psql",
                "-XqAt",
                "-v",
                "ON_ERROR_STOP=1",
                "-U",
                role,
                "-d",
                database,
                input=command,
                capture_output=True,
                text=True,
                check=True,
            ).stdout.strip()

        try:
            for _ in range(150):
                if (
                    cli("pg_isready", "-U", "postgres", capture_output=True).returncode
                    == 0
                    and cli(
                        "sh",
                        "-c",
                        'test "$(cat /proc/1/comm)" = postgres',
                        capture_output=True,
                    ).returncode
                    == 0
                ):
                    break
                time.sleep(0.3)
            else:
                raise RuntimeError("Fixture did not start")
            for cmd in [
                "CREATE ROLE ds_backup LOGIN",
                "CREATE ROLE ds_restore LOGIN",
                f"CREATE DATABASE {SOURCE} TEMPLATE template0",
                f"CREATE DATABASE {TARGET} OWNER ds_restore TEMPLATE template0",
                "CREATE DATABASE recovery_denied TEMPLATE template0",
                "CREATE DATABASE recovery_lost OWNER ds_restore TEMPLATE template0",
            ]:
                sql("postgres", cmd)
            sql(SOURCE, SEED)
            tools = {
                name: cli(
                    "sh",
                    "-c",
                    f'readlink -f "$(pg_config --bindir)/{name}" && {name} --version',
                    text=True,
                    capture_output=True,
                    check=True,
                )
                .stdout.strip()
                .splitlines()
                for name in ["pg_dump", "pg_restore"]
            }
            opts = ["--no-owner", "--no-privileges", "--no-tablespaces"]
            keeper = subprocess.Popen(
                [
                    "docker",
                    "exec",
                    "-i",
                    cid,
                    "psql",
                    "-XqAt",
                    "-v",
                    "ON_ERROR_STOP=1",
                    "-U",
                    "ds_backup",
                    "-d",
                    SOURCE,
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                text=True,
            )
            try:
                keeper.stdin.write(
                    "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SELECT pg_export_snapshot();\n"
                )
                keeper.stdin.flush()
                token = keeper.stdout.readline().strip()
                if not re.fullmatch(r"[0-9A-F]+-[0-9A-F]+-\d+", token):
                    raise RuntimeError("Missing snapshot")
                baseline = json.loads(
                    sql(
                        SOURCE,
                        f"BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SET TRANSACTION SNAPSHOT '{token}';"
                        + OBJECTS
                        + "COMMIT;",
                        "ds_backup",
                    )
                )
                with (root / "staging").open("xb") as out:
                    cli(
                        "pg_dump",
                        "-Fc",
                        "--snapshot",
                        token,
                        *opts,
                        "--no-publications",
                        "--no-subscriptions",
                        "-U",
                        "ds_backup",
                        "-d",
                        SOURCE,
                        stdout=out,
                        stderr=subprocess.PIPE,
                        check=True,
                    )
            finally:
                keeper.communicate("ROLLBACK;\n", timeout=10)
            archive = (root / "staging").read_bytes()

            def restore(*args, data=archive):
                return cli("pg_restore", *args, input=data, capture_output=True)

            toc = restore("--list")
            toc.check_returncode()
            restore("--file=/dev/null").check_returncode()
            corrupt = restore("--file=/dev/null", data=archive[: len(archive) // 2])
            assert corrupt.returncode != 0
            # Simulate source activity after the backup; the verified baseline stays immutable.
            sql(SOURCE, "UPDATE dispatch.customers SET note='after backup' WHERE id=1;")
            assert json.loads(sql(SOURCE, OBJECTS)) != baseline
            destination_oid = sql(
                TARGET, "SELECT oid FROM pg_database WHERE datname=current_database()"
            )
            assert (
                sql(
                    SOURCE,
                    "SELECT oid FROM pg_database WHERE datname=current_database()",
                )
                != destination_oid
            )
            checks = "SELECT count(*) FROM pg_class WHERE relnamespace='public'::regnamespace AND relkind IN ('r','v','m','S','f');"
            assert sql(TARGET, checks, "ds_restore") == "0"
            denied = restore(
                "--single-transaction",
                "--exit-on-error",
                *opts,
                "-U",
                "ds_restore",
                "-d",
                "recovery_denied",
            )
            assert denied.returncode != 0
            assert (
                sql("recovery_denied", "SELECT to_regnamespace('dispatch') IS NULL;")
                == "t"
            )
            result = restore(
                "--single-transaction",
                "--exit-on-error",
                *opts,
                "-U",
                "ds_restore",
                "-d",
                TARGET,
            )
            result.check_returncode()
            actual = json.loads(sql(TARGET, OBJECTS, "ds_restore"))
            assert actual == baseline

            # Hold the private server at its real COMMIT reply, then end its utility.
            # pg_restore may have sent COMMIT; only the new read can establish the contents.
            def admin(statement):
                return cli(
                    "env",
                    "PGOPTIONS=-c synchronous_commit=off",
                    "psql",
                    "-XqAt",
                    "-v",
                    "ON_ERROR_STOP=1",
                    "-U",
                    "postgres",
                    "-d",
                    "postgres",
                    input=statement,
                    text=True,
                    capture_output=True,
                    check=True,
                ).stdout.strip()

            admin(
                "ALTER SYSTEM SET synchronous_standby_names='ds_backup_fixture_gate';"
            )
            admin("SELECT pg_reload_conf();")
            for _ in range(80):
                if admin("SHOW synchronous_standby_names;") == "ds_backup_fixture_gate":
                    break
                time.sleep(0.1)
            else:
                raise RuntimeError("Private server did not activate the commit gate")
            restore_process = subprocess.Popen(
                [
                    "docker",
                    "exec",
                    "-i",
                    cid,
                    "sh",
                    "-ec",
                    'echo $$ >/tmp/ds-design-restore.pid; export PGAPPNAME=ds_design_restore; exec "$@"',
                    "restore",
                    "pg_restore",
                    "--single-transaction",
                    "--exit-on-error",
                    *opts,
                    "-U",
                    "ds_restore",
                    "-d",
                    "recovery_lost",
                ],
                stdin=subprocess.PIPE,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            try:
                restore_process.stdin.write(archive)
                restore_process.stdin.close()
                for _ in range(160):
                    writer = admin(
                        "SELECT pid FROM pg_stat_activity WHERE datname='recovery_lost' "
                        "AND usename='ds_restore' AND application_name='ds_design_restore' AND wait_event='SyncRep';"
                    )
                    if writer.isdecimal():
                        break
                    if restore_process.poll() is not None:
                        raise RuntimeError("Restore left before the commit gate")
                    time.sleep(0.1)
                else:
                    raise RuntimeError("Restore never reached its native commit gate")
                cli(
                    "sh",
                    "-ec",
                    'pid=$(cat /tmp/ds-design-restore.pid); test "$(cat /proc/$pid/comm)" = pg_restore; '
                    'kill -KILL "$pid"',
                    capture_output=True,
                    check=True,
                )
                interrupted_code = restore_process.wait(timeout=10)
                assert interrupted_code != 0
            finally:
                admin("ALTER SYSTEM RESET synchronous_standby_names;")
                admin("SELECT pg_reload_conf();")
                restore_process.wait(timeout=15)
            for _ in range(100):
                if (
                    sql(
                        "postgres",
                        "SELECT count(*) FROM pg_stat_activity WHERE datname='recovery_lost'",
                    )
                    == "0"
                ):
                    break
                time.sleep(0.1)
            else:
                raise RuntimeError("Original restore writer is still present")
            recovered = json.loads(sql("recovery_lost", OBJECTS, "ds_restore"))
            assert recovered == baseline
            # A same-count discrepancy must survive the independent readback.
            sql(
                TARGET,
                "UPDATE dispatch.invoices SET total=0.00000000 WHERE id=102;",
                "ds_restore",
            )
            changed = json.loads(sql(TARGET, OBJECTS, "ds_restore"))
            assert len(changed["invoices"]) == len(baseline["invoices"])
            assert (
                changed["invoices"][1][2] == "0.00000000"
                and baseline["invoices"][1][2] == "-0.00000001"
            )
            assert changed["invoices"] != baseline["invoices"]
            counts = {k: len(v) for k, v in baseline.items()}
            print(
                json.dumps(
                    {
                        "server": sql(SOURCE, "SHOW server_version;"),
                        "binaries": tools,
                        "archive_bytes": len(archive),
                        "archive_sha256": hashlib.sha256(archive).hexdigest(),
                        "catalog_and_data_sha256": hashlib.sha256(
                            json.dumps(
                                baseline,
                                ensure_ascii=False,
                                sort_keys=True,
                                separators=(",", ":"),
                            ).encode()
                        ).hexdigest(),
                        "checks": counts,
                        "truncated_exit": corrupt.returncode,
                        "denied_restore_exit": denied.returncode,
                        "successful_restore_exit": result.returncode,
                        "checked_values": baseline["invoices"][1],
                        "source_relation_bytes": sql(
                            SOURCE,
                            "SELECT sum(pg_total_relation_size(oid)) FROM pg_class WHERE relnamespace='dispatch'::regnamespace AND relkind='r'",
                        ),
                        "interrupted_utility_exit": interrupted_code,
                        "fresh_read_after_lost_commit_reply": recovered == baseline,
                        "same_count_mismatch_detected": True,
                    },
                    indent=2,
                )
            )
        finally:
            subprocess.run(
                ["docker", "rm", "-f", "-v", cid],
                capture_output=True,
                timeout=20,
                check=True,
            )


if __name__ == "__main__":
    main()
