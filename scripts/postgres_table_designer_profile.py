"""Exercise table designer IPC against the same saved TLS profile across two desktop sessions."""
import os
from pathlib import Path
import secrets
import subprocess
import tempfile

from postgres_desktop_fixture import ROOT, database_fixture, tls
from postgres_snapshot_acceptance import sql


def main():
    with tempfile.TemporaryDirectory(prefix="ds-designer-profile-") as directory:
        root = Path(directory)
        with database_fixture(root, False) as (db, _):
            password = secrets.token_hex(32)
            sql(db, f"CREATE ROLE ds_designer LOGIN PASSWORD '{password}'")
            sql(db, """
                ALTER ROLE ds_designer SET log_statement = 'ddl';
                CREATE SCHEMA dispatch AUTHORIZATION ds_designer;
                SET ROLE ds_designer;
                CREATE TABLE dispatch.table_a(id integer);
                CREATE TABLE dispatch.table_b(id integer);
                INSERT INTO dispatch.table_a VALUES (1);
                INSERT INTO dispatch.table_b VALUES (2);
            """)
            case = ("workbench::snapshots::tests::designer_saved_profile::"
                    "independent_reviews_duplicate_dispatch_and_reconnect")
            print(f"PostgreSQL {sql(db, 'SHOW server_version')}", flush=True)
            run = subprocess.run(
                ["cargo", "test", "--offline", "--locked", "-p", "datastratum-desktop",
                 "--bin", "datastratum-desktop", "--features", "fixtures", case,
                 "--", "--ignored", "--exact"],
                cwd=ROOT, text=True, stdout=subprocess.PIPE,
                env={
                    **os.environ,
                    "DS_TLS_FIXTURE_CA": str(root / "ca.crt"),
                    "DS_TLS_FIXTURE_PORT": str(tls.published_port(db, 5432)),
                    "DS_PROFILE_READER_PASSWORD": password,
                },
            )
            print(run.stdout, end="", flush=True)
            run.check_returncode()
            assert "1 passed" in run.stdout, "The fixture must execute its exact Rust IPC test."
            for table, column, row_id in [
                ("table_a", "first addition", 1),
                ("table_b", "second addition", 2),
            ]:
                rows = sql(db, f'SELECT id, "{column}" IS NULL FROM dispatch.{table}')
                assert rows == f"{row_id}|t", f"The initial row in {table} changed."
            logs = subprocess.run(
                ["docker", "logs", db], check=True, text=True,
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            ).stdout
            for table in ("table_a", "table_b"):
                count = logs.count(f'ALTER TABLE ONLY "dispatch"."{table}"')
                assert count == 1, f"Expected one logged ALTER TABLE on {table}, saw {count}."
            count = logs.count('CREATE TABLE "dispatch"."table_c"')
            assert count == 1, f"Expected one logged CREATE TABLE for table_c, saw {count}."
            shape = sql(db, """INSERT INTO dispatch.table_c DEFAULT VALUES;
                SELECT id, note, obj_description('dispatch.table_c'::regclass, 'pg_class') FROM dispatch.table_c""")
            assert shape.splitlines()[-1] == "1|new|Created by the desktop designer test", shape
            print("PostgreSQL logged one ALTER per table and one CREATE TABLE. Both original rows "
                  "retained NULL in their new column and the created table stored its reviewed defaults.")


if __name__ == "__main__":
    main()
