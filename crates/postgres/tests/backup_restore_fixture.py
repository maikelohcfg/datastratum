"""Run matching native PostgreSQL utilities against a disposable TLS PostgreSQL instance."""

import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
from postgres_desktop_fixture import database_fixture, tls
from postgres_snapshot_acceptance import sql


def main():
    with tempfile.TemporaryDirectory(prefix="ds-native-archive-") as d:
        root = Path(d)
        with database_fixture(root, False) as (db, _):
            password = secrets.token_urlsafe(32)
            (root / "secret").write_text(password)
            (root / "secret").chmod(0o600)
            for role in ["ds_backup", "ds_restore"]:
                sql(db, f"CREATE ROLE {role} LOGIN PASSWORD '{password}'")
            for name in [
                "source_origin",
                "empty_target",
                "lost_target",
                "native_comparison",
                "excluded_source",
                "excluded_target",
            ]:
                sql(db, f"CREATE DATABASE {name} TEMPLATE template0")
                sql(
                    db,
                    "GRANT EXECUTE ON FUNCTION pg_catalog.pg_control_system() TO ds_backup,ds_restore",
                    name,
                )
                sql(db, f"GRANT CREATE ON DATABASE {name} TO ds_restore", name)
            sql(
                db,
                r"""CREATE SCHEMA "Order;Desk";
                CREATE TABLE "Order;Desk".customers(id bigint PRIMARY KEY, name text NOT NULL, notes text, amount numeric(24,8),created timestamptz, data bytea);
                INSERT INTO "Order;Desk".customers VALUES (1,'Main; account',NULL,4.00000001,'2024-11-03 01:30:00.123456-04','\x002701'),
                    (2,E'Coffee\nCOMMIT;\n''quoted'' 🍐','',-0.00000001,'2024-11-03 01:30:00.123456-05',NULL);
                CREATE SEQUENCE "Order;Desk"."Next;id" INCREMENT BY 7;
                SELECT nextval('"Order;Desk"."Next;id"');
                CREATE VIEW "Order;Desk"."old orders" AS SELECT id FROM "Order;Desk".customers;
                GRANT USAGE ON SCHEMA "Order;Desk" TO ds_backup;
                GRANT SELECT ON ALL TABLES IN SCHEMA "Order;Desk" TO ds_backup;
                GRANT SELECT ON ALL SEQUENCES IN SCHEMA "Order;Desk" TO ds_backup;""",
                "source_origin",
            )
            sql(db, "CREATE PUBLICATION excluded_publication", "excluded_source")
            sql(
                db,
                """COMMENT ON COLUMN "Order;Desk".customers.notes IS 'Review this field';""",
                "source_origin",
            )
            port = tls.published_port(db, 5432)
            env = {
                **os.environ,
                "DS_BACKUP_NATIVE_ROOT": str(root),
                "DS_BACKUP_NATIVE_PORT": str(port),
            }
            print(sql(db, "SHOW server_version"), flush=True)
            try:
                subprocess.run(
                    [
                        "cargo",
                        "test",
                        "--offline",
                        "--locked",
                        "-p",
                        "datastratum-postgres",
                        "--test",
                        "backup_restore",
                        "--",
                        "--ignored",
                        "--nocapture",
                    ],
                    env=env,
                    cwd=ROOT,
                    check=True,
                )
            except subprocess.CalledProcessError:
                log = subprocess.run(
                    ["docker", "logs", db], capture_output=True, text=True
                )
                print(
                    "\n".join(
                        line
                        for line in (log.stdout + log.stderr).splitlines()
                        if "ERROR:" in line
                    )[-900:],
                    flush=True,
                )
                raise
            args = [
                "docker",
                "exec",
                "-i",
                db,
                "pg_restore",
                "--single-transaction",
                "--exit-on-error",
                "--no-owner",
                "--no-privileges",
                "-U",
                "ds_restore",
                "-d",
                "native_comparison",
            ]
            with (root / "verified.dump").open("rb") as stream:
                subprocess.run(args, stdin=stream, check=True)
            query = "SELECT id,name,notes,amount,created AT TIME ZONE 'UTC',encode(data,'hex') FROM \"Order;Desk\".customers ORDER BY id"
            assert (
                sql(db, query, "native_comparison")
                == sql(db, query, "empty_target")
                == sql(db, query, "lost_target")
            )
            for observed in ["native_comparison", "empty_target", "lost_target"]:
                assert (
                    sql(
                        db,
                        'SELECT last_value,is_called FROM "Order;Desk"."Next;id"',
                        observed,
                    )
                    == "1|t"
                )
                assert (
                    sql(db, 'SELECT count(*) FROM "Order;Desk"."old orders"', observed)
                    == "2"
                )
            print(
                "Independent stock pg_restore accepted the published custom archive. All scalar values, sequence position and view rows matched the bound writer and its lost-acknowledgement run.",
                flush=True,
            )


if __name__ == "__main__":
    main()
