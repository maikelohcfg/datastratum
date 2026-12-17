"""Exercise native DDL and fresh verification against an isolated PostgreSQL TLS fixture."""

import importlib
import os
from pathlib import Path
import runpy
import secrets
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
_fixture = importlib.import_module("postgres_desktop_fixture")
database_fixture, tls = _fixture.database_fixture, _fixture.tls
sql = importlib.import_module("postgres_snapshot_acceptance").sql


def native(root, db, case):
    subprocess.run(
        [
            "cargo", "test", "--offline", "--locked", "-p", "datastratum-postgres",
            "--features", "fixtures", "--test", "designer", "--",
            case, "--exact", "--ignored", "--nocapture",
        ],
        cwd=ROOT,
        check=True,
        env={
            **os.environ,
            "DS_DESIGNER_ROOT": str(root),
            "DS_DESIGNER_PORT": str(tls.published_port(db, 5432)),
        },
    )


def main():
    base = runpy.run_path(
        str(ROOT / "fixtures/probes/postgres-table-designer/fixture_probe.py")
    )["BASE"]
    with tempfile.TemporaryDirectory(prefix="ds-native-designer-") as d:
        root = Path(d)
        with database_fixture(root, False) as (db, _):
            sql(db, base)
            secret = secrets.token_urlsafe(32)
            (root / "secret").write_text(secret)
            (root / "secret").chmod(0o600)
            for role in ["ds_designer", "ds_reader"]:
                sql(db, f"ALTER ROLE {role} PASSWORD '{secret}'")
            sql(
                db,
                """REVOKE EXECUTE ON FUNCTION pg_control_system() FROM PUBLIC;
                SET ROLE ds_designer;
                CREATE TABLE dispatch."occupied key"(id int);
                CREATE TABLE dispatch.loss(id int);
                CREATE TABLE dispatch.swap(id int);
                CREATE TABLE dispatch.parents(id int);
                CREATE TABLE dispatch.child() INHERITS (dispatch.parents);
                CREATE TABLE dispatch."large note"(id int);
                RESET ROLE;
                CREATE TABLE dispatch.visible_parent(id integer PRIMARY KEY);
                GRANT SELECT ON dispatch.visible_parent TO ds_reader;
                CREATE SCHEMA restricted;
                CREATE TABLE restricted.child(id integer REFERENCES dispatch.visible_parent);
            """,
                "fixture_db",
            )
            sql(
                db,
                """DO $$BEGIN EXECUTE format('COMMENT ON TABLE dispatch."large note" IS %L',repeat('z',66000)); END$$;""",
                "fixture_db",
            )
            # The protocol fault injector reads only the isolated loopback PLAINTEXT
            # connection in its own case. All catalog/assertion connections use verified TLS.
            with (root / "server/pg_hba.conf").open("a") as f:
                f.write("hostnossl fixture_db ds_designer all scram-sha-256\n")
            sql(db, "SELECT pg_reload_conf()")
            print(f"PostgreSQL {sql(db, 'SHOW server_version')}", flush=True)

            native(root, db, "verified_addition_and_transaction_failures")
            native(root, db, "verified_table_creation")
            sql(
                db,
                """
                GRANT EXECUTE ON FUNCTION pg_control_system() TO ds_designer;
                SET ROLE ds_designer;
                CREATE TABLE dispatch.restart_receipt(id integer);
                """,
                "fixture_db",
            )
            native(root, db, "capture_receipt_before_restart")
            tls.run("docker", "restart", db, stdout=subprocess.DEVNULL)
            tls.wait_container(db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres")
            native(root, db, "verify_after_restart")
            rows = sql(
                db,
                'SELECT count(*),count("Ref ""B"""),string_agg(line_total::text,\',\' ORDER BY item_id) FROM dispatch."Shipment Items"',
                "fixture_db",
            )
            assert rows == "2|0|22.50,0.50", (
                "Original rows and generated values did not match"
            )
            print(
                "Independent PostgreSQL read verified two NULLs and original generated values.",
                flush=True,
            )


if __name__ == "__main__":
    main()
