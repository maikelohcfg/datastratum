"""Stop a desktop backup after its connection went silent, while pg_dump is held at its
start: the job ends, and no session of the backup stays on the server."""
import os
from pathlib import Path
import runpy
import secrets
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / "scripts"))
sys.path.insert(0, str(Path(__file__).resolve().parent))
from postgres_desktop_fixture import database_fixture, tls
from postgres_snapshot_acceptance import sql
from postgres_backup_exit import utilities

# The backup's sessions: the dump step's own, which holds a transaction and share locks,
# and pg_dump's. The workbench's open connection of the same role stays: it is idle, in
# no transaction.
BACKUP_SESSIONS = """SELECT count(*) FROM pg_stat_activity a WHERE usename='ds_backup'
AND (xact_start IS NOT NULL OR application_name LIKE 'ds\\_backup\\_%'
     OR EXISTS (SELECT 1 FROM pg_locks l WHERE l.pid=a.pid AND l.locktype='relation'))"""
LEFT = """SELECT string_agg(concat_ws(' ', application_name, state, xact_start IS NOT NULL, wait_event_type, wait_event), '; ')
FROM pg_stat_activity WHERE usename='ds_backup'"""
# Marks pg_dump's start and holds it there until the desktop ends it. Version checks pass
# straight through.
GATE = """#!/bin/sh
case "$1" in --version|-V) exec "{real}/pg_dump" "$@";; esac
touch "{root}/dump-started"
while :; do sleep 0.01; done
"""


def main():
    design = runpy.run_path(str(ROOT / "fixtures/probes/postgres-backup-restore/fixture_probe.py"))
    with tempfile.TemporaryDirectory(prefix="ds-backup-silent-") as temp:
        root = Path(temp).resolve()
        with database_fixture(root, False) as (db, _):
            password = secrets.token_hex(32)
            for role in ("ds_backup", "ds_restore"):
                sql(db, f"CREATE ROLE {role} LOGIN PASSWORD '{password}'")
            sql(db, "CREATE DATABASE orders_dev OWNER postgres TEMPLATE template0")
            sql(db, "GRANT EXECUTE ON FUNCTION pg_control_system() TO ds_backup,ds_restore", "orders_dev")
            sql(db, design["SEED"], "orders_dev")
            print("Native fixture PostgreSQL " + sql(db, "SHOW server_version"), flush=True)
            real = utilities(int(sql(db, "SHOW server_version_num")) // 10000)
            gate = root / "utilities"
            gate.mkdir()
            (gate / "pg_dump").write_text(GATE.format(real=real, root=root))
            (gate / "pg_dump").chmod(0o700)
            (gate / "pg_restore").symlink_to(real / "pg_restore")
            env = dict(os.environ, DS_BACKUP_TEST_DIR=str(root), DS_BACKUP_PASSWORD=password,
                       DATASTRATUM_POSTGRES_BIN=str(gate),
                       DS_TLS_FIXTURE_PORT=str(tls.published_port(db, 5432)), DS_TLS_FIXTURE_CA=str(root / "ca.crt"))
            with subprocess.Popen(["cargo", "test", "--offline", "--locked", "-p", "datastratum-desktop", "--features", "fixtures",
                                   "live_stop_ends_a_backup_whose_connection_went_silent", "--", "--ignored", "--nocapture"],
                                  cwd=ROOT, env=env) as child:
                try:
                    deadline = time.monotonic() + 900
                    while not (root / "stopped").exists():
                        if child.poll() is not None or time.monotonic() > deadline:
                            raise RuntimeError("Native desktop did not stop the backup")
                        time.sleep(0.02)
                    stopped = time.monotonic()
                    print("ds_backup sessions when the backup ended: " + sql(db, LEFT, "orders_dev"), flush=True)
                    while sql(db, BACKUP_SESSIONS, "orders_dev") != "0":
                        if time.monotonic() - stopped > 10:
                            print(sql(db, LEFT, "orders_dev"), flush=True)
                            raise RuntimeError("A backup session stayed on the server after the Stop")
                        time.sleep(0.05)
                    print(f"No backup session or lock left {time.monotonic() - stopped:.2f} s after the backup ended", flush=True)
                    (root / "stopped-checked").touch()
                    if child.wait(timeout=90):
                        raise RuntimeError("Native desktop stop check failed")
                finally:
                    if child.poll() is None:
                        child.terminate()
            print("Stop ended a backup whose connection went silent, and no backup session stayed on the server.", flush=True)


if __name__ == "__main__":
    main()
