"""Run native administration reads on a fresh, role-restricted TLS PostgreSQL server."""

import importlib.util
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
_fixture = importlib.import_module("postgres_desktop_fixture")
database_fixture, tls = _fixture.database_fixture, _fixture.tls
sql = importlib.import_module("postgres_snapshot_acceptance").sql


def verify_saved_profile(db, root):
    password = tls.prepare_desktop_reader(db)
    sql(db, "ALTER ROLE ds_shell_reader CONNECTION LIMIT 2")
    name = (
        "workbench::administration::profile_receipt_tests::"
        "saved_profile_binds_refresh_receipts_to_session_and_revision"
    )
    subprocess.run(
        [
            "cargo",
            "test",
            "--offline",
            "--locked",
            "-p",
            "datastratum-desktop",
            "--bin",
            "datastratum-desktop",
            "--features",
            "fixtures",
            name,
            "--",
            "--ignored",
            "--exact",
        ],
        cwd=ROOT,
        check=True,
        env={
            **os.environ,
            "DS_TLS_FIXTURE_CA": str(root / "ca.crt"),
            "DS_TLS_FIXTURE_PORT": str(tls.published_port(db, 5432)),
            "DS_PROFILE_READER_PASSWORD": password,
        },
    )


def main():
    spec = importlib.util.spec_from_file_location(
        "admin_design_fixture",
        ROOT / "fixtures/probes/postgres-dba-metadata/fixture_probe.py",
    )
    design = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(design)
    with tempfile.TemporaryDirectory(prefix="ds-native-administration-") as d:
        root = Path(d)
        with database_fixture(root, False) as (db, _):
            sql(db, design.SETUP)
            sql(
                db,
                """
                CREATE ROLE ds_inherited LOGIN;
                GRANT ds_inherited TO ds_reader;
                ALTER ROLE ds_reader SET timezone='America/Cancun';
                CREATE ROLE ds_scope_denied LOGIN;
                GRANT ds_dispatch TO ds_scope_denied;
                GRANT SELECT ON pg_catalog.pg_stat_activity TO ds_scope_denied;
                REVOKE EXECUTE ON FUNCTION pg_catalog.has_any_column_privilege(oid,text)
                    FROM PUBLIC;
                GRANT EXECUTE ON FUNCTION pg_catalog.has_any_column_privilege(oid,text)
                    TO ds_reader,ds_monitor,ds_denied;
                CREATE TABLE dispatch."Order.""Archive" (id int);
                GRANT SELECT ON dispatch."Order.""Archive" TO ds_dispatch;
                CREATE SCHEMA z_bulk;
                GRANT USAGE ON SCHEMA z_bulk TO ds_monitor;
                DO $$ BEGIN FOR i IN 1..140 LOOP
                  EXECUTE format('CREATE TABLE z_bulk.%I(id int)', repeat('"',53)||i::text);
                END LOOP; END $$;
                GRANT SELECT ON ALL TABLES IN SCHEMA z_bulk TO ds_monitor;
            """,
                "fixture_db",
            )
            password = secrets.token_urlsafe(32)
            (root / "secret").write_text(password)
            (root / "secret").chmod(0o600)
            for role in [
                "ds_reader",
                "ds_worker",
                "ds_monitor",
                "ds_inherited",
                "ds_scope_denied",
                "ds_denied",
            ]:
                sql(db, f"ALTER ROLE {role} PASSWORD '{password}'")
            print(f"PostgreSQL {sql(db, 'SHOW server_version')}", flush=True)
            subprocess.run(
                [
                    "cargo",
                    "test",
                    "--offline",
                    "--locked",
                    "-p",
                    "datastratum-postgres",
                    "--test",
                    "administration",
                    "--",
                    "--ignored",
                    "--nocapture",
                ],
                cwd=ROOT,
                check=True,
                env={
                    **os.environ,
                    "DS_ADMIN_NATIVE_ROOT": str(root),
                    "DS_ADMIN_NATIVE_PORT": str(tls.published_port(db, 5432)),
                },
            )
            verify_saved_profile(db, root)


if __name__ == "__main__":
    main()
