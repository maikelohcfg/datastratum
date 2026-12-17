"""Exercise native backup commands with separate saved roles on a disposable TLS fixture."""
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


def main():
    design = runpy.run_path(str(ROOT / "fixtures/probes/postgres-backup-restore/fixture_probe.py"))
    with tempfile.TemporaryDirectory(prefix="ds-backup-ipc-") as temp:
        root = Path(temp).resolve()
        with database_fixture(root, False) as (db, _):
            password = secrets.token_hex(32)
            for role in ("ds_backup", "ds_restore"):
                sql(db, f"CREATE ROLE {role} LOGIN PASSWORD '{password}'")
            for name, owner in (("orders_dev","postgres"),("orders_recovery","ds_restore"),("occupied","ds_restore")):
                sql(db,f"CREATE DATABASE {name} OWNER {owner} TEMPLATE template0")
                sql(db,"GRANT EXECUTE ON FUNCTION pg_control_system() TO ds_backup,ds_restore",name)
            sql(db,design["SEED"],"orders_dev")
            sql(db,"CREATE SCHEMA other; CREATE TABLE other.occupied(id integer)","occupied")
            before=sql(db,design["OBJECTS"],"orders_dev")
            print("Native fixture PostgreSQL "+sql(db,"SHOW server_version"),flush=True)
            env=dict(os.environ, DS_BACKUP_TEST_DIR=str(root),DS_BACKUP_PASSWORD=password,
                     DS_TLS_FIXTURE_PORT=str(tls.published_port(db,5432)),DS_TLS_FIXTURE_CA=str(root/"ca.crt"))
            with subprocess.Popen(["cargo","test","--offline","--locked","-p","datastratum-desktop","--features","fixtures",
                                   "live_backup_commands_verify_archived_baseline","--","--ignored","--nocapture"],cwd=ROOT,env=env) as child:
                # The private psql connection holds an ordinary DDL lock until the
                # desktop reports the native lock timeout. EOF rolls back on failure.
                lock = subprocess.Popen(
                    ["docker","exec","-i","-e","PGAPPNAME=ds_probe_lock",db,"psql","-XqAt",
                     "-v","ON_ERROR_STOP=1","-U","postgres","-d","orders_dev"],
                    stdin=subprocess.PIPE, text=True, stdout=subprocess.DEVNULL,
                )
                try:
                    for stage in ("lock-source","unlock-source","saved","verified"):
                        deadline=time.monotonic()+600
                        while not (root/stage).exists():
                            if child.poll() is not None or time.monotonic()>deadline:
                                raise RuntimeError("Native desktop did not reach "+stage)
                            time.sleep(0.15)
                        if stage=="lock-source":
                            lock.stdin.write("BEGIN; LOCK TABLE dispatch.customers IN ACCESS EXCLUSIVE MODE;\n")
                            lock.stdin.flush()
                            lock_deadline=time.monotonic()+10
                            while sql(db, """SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a USING(pid)
                                              WHERE a.application_name='ds_probe_lock' AND l.mode='AccessExclusiveLock'
                                              AND l.granted AND l.relation='dispatch.customers'::regclass""", "orders_dev")!="1":
                                if lock.poll() is not None or time.monotonic()>lock_deadline:
                                    raise RuntimeError("Fixture could not acquire the source DDL lock")
                                time.sleep(0.1)
                        elif stage=="unlock-source":
                            lock.stdin.close()
                            if lock.wait(timeout=10): raise RuntimeError("Lock holder failed")
                        elif stage=="saved":
                            sql(db,"UPDATE dispatch.customers SET note='After backup' WHERE id=1","orders_dev")
                        else:
                            assert sql(db,design["OBJECTS"],"orders_recovery")==before
                            sql(db,"ALTER ROLE ds_backup NOLOGIN")
                            sql(db,"UPDATE dispatch.invoices SET total=0 WHERE id=102","orders_recovery")
                        (root/(stage+"-checked")).touch()
                    if child.wait(timeout=90): raise RuntimeError("Native desktop verification failed")
                finally:
                    if not lock.stdin.closed: lock.stdin.close()
                    lock.wait(timeout=10)
                    if child.poll() is None: child.terminate()
            assert sql(db,"SELECT count(*) FROM dispatch.invoices","orders_recovery")=="4"
            print("Independent fresh sessions confirmed the complete archived schema and every fixture row before the same-count decimal change.",flush=True)


if __name__ == "__main__":
    main()
