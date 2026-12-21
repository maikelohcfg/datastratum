"""Verify a restore target whose connection goes silent while the comparison waits for a
table lock this harness holds: the desktop's inspection deadline ends the read, and no
session of it stays on the server.

The lock is on a table in information_schema that a view in the seeded schema reads. The
comparison reads that view's definition, and pg_get_viewdef locks the tables a view
reads. The identity checks before the comparison (the probe, with its own 8-second
bound) size only the tables outside information_schema, so they never wait for it."""
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / "scripts"))
from postgres_desktop_fixture import database_fixture, tls
from postgres_snapshot_acceptance import sql
import runpy

HELD = """CREATE TABLE information_schema.ds_verify_hold(id int);
CREATE VIEW dispatch.ds_verify_hold AS SELECT id FROM information_schema.ds_verify_hold;"""
HOLD = "BEGIN; LOCK TABLE information_schema.ds_verify_hold IN ACCESS EXCLUSIVE MODE; SELECT pg_sleep(900);"
WAITING = """SELECT count(*) FROM pg_stat_activity
WHERE usename='ds_restore' AND wait_event_type='Lock'"""
IN_TRANSACTION = """SELECT count(*) FROM pg_stat_activity
WHERE usename='ds_restore' AND xact_start IS NOT NULL"""
RELEASE = """SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
WHERE query LIKE '%pg_sleep(900)%' AND pid <> pg_backend_pid()"""


def wait_for(root, name, child, limit):
    deadline = time.monotonic() + limit
    while not (root / name).exists():
        if child.poll() is not None or time.monotonic() > deadline:
            raise RuntimeError(f"The desktop test did not reach {name}")
        time.sleep(0.02)


def main():
    design = runpy.run_path(str(ROOT / "fixtures/probes/postgres-backup-restore/fixture_probe.py"))
    with tempfile.TemporaryDirectory(prefix="ds-verify-silent-") as temp:
        root = Path(temp).resolve()
        with database_fixture(root, False) as (db, _):
            password = secrets.token_hex(32)
            # The seed grants to ds_backup; only ds_restore connects.
            for role in ("ds_backup", "ds_restore"):
                sql(db, f"CREATE ROLE {role} LOGIN PASSWORD '{password}'")
            sql(db, "CREATE DATABASE orders_dev OWNER postgres TEMPLATE template0")
            sql(db, "GRANT EXECUTE ON FUNCTION pg_control_system() TO ds_restore", "orders_dev")
            sql(db, design["SEED"], "orders_dev")
            sql(db, HELD, "orders_dev")
            sql(db, "GRANT USAGE ON SCHEMA dispatch TO ds_restore; GRANT SELECT ON ALL TABLES IN SCHEMA dispatch TO ds_restore", "orders_dev")
            print("Native fixture PostgreSQL " + sql(db, "SHOW server_version"), flush=True)
            env = dict(os.environ, DS_BACKUP_TEST_DIR=str(root), DS_BACKUP_PASSWORD=password,
                       DS_TLS_FIXTURE_PORT=str(tls.published_port(db, 5432)), DS_TLS_FIXTURE_CA=str(root / "ca.crt"))
            hold = None
            with subprocess.Popen(["cargo", "test", "--offline", "--locked", "-p", "datastratum-desktop", "--features", "fixtures",
                                   "verification_on_a_silent_connection_ends_at_the_inspection_deadline", "--", "--ignored", "--nocapture"],
                                  cwd=ROOT, env=env) as child:
                try:
                    wait_for(root, "lock", child, 900)
                    hold = subprocess.Popen(["docker", "exec", "-i", db, "psql", "-XqAt", "-U", "postgres", "-d", "orders_dev", "-c", HOLD],
                                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                    time.sleep(1)
                    (root / "lock-checked").touch()
                    deadline = time.monotonic() + 60
                    while sql(db, WAITING, "orders_dev") == "0":
                        if child.poll() is not None or time.monotonic() > deadline:
                            raise RuntimeError("The verification never waited for the lock")
                        time.sleep(0.02)
                    (root / "verify-waiting").touch()
                    print("A verification statement waits for the harness's lock", flush=True)
                    wait_for(root, "verified", child, 300)
                    ended = time.monotonic()
                    while sql(db, IN_TRANSACTION, "orders_dev") != "0":
                        if time.monotonic() - ended > 10:
                            raise RuntimeError("The verification's transaction stayed on the server")
                        time.sleep(0.05)
                    print(f"No verification transaction left {time.monotonic() - ended:.2f} s after it ended", flush=True)
                    (root / "verified-checked").touch()
                    if child.wait(timeout=90):
                        raise RuntimeError("The desktop verification check failed")
                finally:
                    sql(db, RELEASE, "orders_dev")
                    if hold is not None:
                        hold.wait(timeout=30)
                    if child.poll() is None:
                        child.terminate()
            print("Verification on a silent connection ended at the inspection deadline, and no transaction of it stayed.", flush=True)


if __name__ == "__main__":
    main()
