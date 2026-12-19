"""Quit while a desktop backup's pg_dump waits behind a lock: no utility process and no
database session of the backup outlives the exit."""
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
from postgres_desktop_fixture import database_fixture, tls
from postgres_snapshot_acceptance import sql

LOCK_REQUEST = """SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a USING(pid)
WHERE a.application_name='ds_probe_lock' AND l.mode='AccessExclusiveLock'
AND l.relation='dispatch.customers'::regclass AND {granted}"""
DUMP_WAITING = """SELECT count(*) FROM pg_stat_activity
WHERE application_name LIKE 'ds\\_backup\\_%' AND wait_event_type='Lock'"""
BACKUP_SESSIONS = "SELECT count(*) FROM pg_stat_activity WHERE usename='ds_backup'"
LEFT = """SELECT string_agg(concat_ws(' ', application_name, state, wait_event_type, wait_event), '; ')
FROM pg_stat_activity WHERE usename='ds_backup'"""
# Holds pg_dump at its start until the DDL lock is queued, then runs the real one in the
# same process. Version checks pass straight through.
GATE = """#!/bin/sh
case "$1" in --version|-V) exec "{real}/pg_dump" "$@";; esac
touch "{root}/dump-started"
while [ ! -e "{root}/dump-go" ]; do sleep 0.01; done
exec "{real}/pg_dump" "$@"
"""


def utilities(major):
    """The directory of the installed pg_dump and pg_restore for this server version."""
    for folder in (os.environ.get("DATASTRATUM_POSTGRES_BIN"), f"/usr/lib/postgresql/{major}/bin",
                   f"/opt/homebrew/opt/postgresql@{major}/bin", f"/usr/local/opt/postgresql@{major}/bin"):
        if folder and (Path(folder) / "pg_dump").is_file() and (Path(folder) / "pg_restore").is_file():
            return Path(folder).resolve()
    raise RuntimeError(f"Install pg_dump and pg_restore for PostgreSQL {major}")


def until(check, seconds, what):
    deadline = time.monotonic() + seconds
    while not check():
        if time.monotonic() > deadline:
            raise RuntimeError(what)
        time.sleep(0.05)


def main():
    design = runpy.run_path(str(ROOT / "fixtures/probes/postgres-backup-restore/fixture_probe.py"))
    with tempfile.TemporaryDirectory(prefix="ds-backup-exit-") as temp:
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
                                   "live_exit_stops_a_dump_held_behind_a_lock", "--", "--ignored", "--nocapture"],
                                  cwd=ROOT, env=env) as child:
                # The private psql connection asks for an ordinary DDL lock. EOF rolls it back.
                lock = subprocess.Popen(
                    ["docker", "exec", "-i", "-e", "PGAPPNAME=ds_probe_lock", db, "psql", "-XqAt",
                     "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "orders_dev"],
                    stdin=subprocess.PIPE, text=True, stdout=subprocess.DEVNULL,
                )
                try:
                    for stage in ("queue-lock", "dump-waiting", "exited"):
                        deadline = time.monotonic() + 900
                        while not (root / stage).exists():
                            if child.poll() is not None or time.monotonic() > deadline:
                                raise RuntimeError("Native desktop did not reach " + stage)
                            time.sleep(0.02)
                        if stage == "queue-lock":
                            lock.stdin.write("BEGIN; LOCK TABLE dispatch.customers IN ACCESS EXCLUSIVE MODE;\n")
                            lock.stdin.flush()
                            # It waits behind the share lock the backup snapshot holds.
                            until(lambda: sql(db, LOCK_REQUEST.format(granted="NOT l.granted"), "orders_dev") == "1",
                                  10, "The DDL lock did not queue behind the backup snapshot")
                            (root / "dump-go").touch()
                        elif stage == "dump-waiting":
                            until(lambda: sql(db, DUMP_WAITING, "orders_dev") == "1",
                                  4, "pg_dump did not wait for its table lock")
                            print("pg_dump waits for its table lock behind the queued DDL lock", flush=True)
                        else:
                            exited = time.monotonic()
                            try:
                                until(lambda: sql(db, BACKUP_SESSIONS, "orders_dev") == "0",
                                      3, "A backup session stayed on the server after the exit")
                            except RuntimeError:
                                print(sql(db, LEFT, "orders_dev"), flush=True)
                                raise
                            print(f"No ds_backup session left {time.monotonic() - exited:.2f} s after the exit returned", flush=True)
                            until(lambda: sql(db, LOCK_REQUEST.format(granted="l.granted"), "orders_dev") == "1",
                                  3, "The queued DDL lock was not granted after the exit")
                        (root / (stage + "-checked")).touch()
                    if child.wait(timeout=90):
                        raise RuntimeError("Native desktop exit check failed")
                finally:
                    if not lock.stdin.closed:
                        lock.stdin.close()
                    lock.wait(timeout=10)
                    if child.poll() is None:
                        child.terminate()
            print("Exit stopped the waiting pg_dump: no utility process, no backup session, and the DDL lock was granted.", flush=True)


if __name__ == "__main__":
    main()
