"""Release a held restore through an edited saved profile on a disposable TLS fixture."""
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

WRITER = """SELECT count(*) FROM pg_stat_activity
            WHERE application_name='{0}' AND usename='ds_restore' AND datname='orders_recovery'"""


def main():
    with tempfile.TemporaryDirectory(prefix="ds-restore-hold-") as temp:
        root = Path(temp).resolve()
        with database_fixture(root, False) as (db, _):
            password = secrets.token_hex(32)
            for role in ("ds_backup", "ds_restore"):
                sql(db, f"CREATE ROLE {role} LOGIN PASSWORD '{password}'")
            sql(db, "CREATE DATABASE orders_recovery OWNER ds_restore TEMPLATE template0")
            sql(db, "GRANT EXECUTE ON FUNCTION pg_control_system() TO ds_backup,ds_restore", "orders_recovery")
            print("Native fixture PostgreSQL " + sql(db, "SHOW server_version"), flush=True)
            env = dict(os.environ, DS_BACKUP_TEST_DIR=str(root), DS_BACKUP_PASSWORD=password,
                       DS_TLS_FIXTURE_PORT=str(tls.published_port(db, 5432)),
                       DS_TLS_FIXTURE_CA=str(root / "ca.crt"))
            test = "edited_target_profile_releases_a_held_restore_only_after_a_fresh_observation"
            writer = None
            with subprocess.Popen(["cargo", "test", "--offline", "--locked", "-p", "datastratum-desktop",
                                   "--features", "fixtures", test, "--", "--ignored", "--nocapture"],
                                  cwd=ROOT, env=env) as child:
                try:
                    for stage in ("writer-active", "writer-ended"):
                        deadline = time.monotonic() + 900
                        while not (root / stage).exists():
                            if child.poll() is not None or time.monotonic() > deadline:
                                raise RuntimeError("Native desktop did not reach " + stage)
                            time.sleep(0.15)
                        tag = (root / "writer-id").read_text()
                        if stage == "writer-active":
                            # A session that looks like the original restore writer.
                            writer = subprocess.Popen(
                                ["docker", "exec", "-i", "-e", "PGAPPNAME=" + tag, db, "psql", "-XqAt",
                                 "-U", "ds_restore", "-d", "orders_recovery"],
                                stdin=subprocess.PIPE, text=True, stdout=subprocess.DEVNULL)
                            want = "1"
                        else:
                            writer.stdin.close()
                            writer.wait(timeout=10)
                            want = "0"
                        until = time.monotonic() + 10
                        while sql(db, WRITER.format(tag), "orders_recovery") != want:
                            if time.monotonic() > until:
                                raise RuntimeError("Fixture writer session did not reach " + stage)
                            time.sleep(0.1)
                        (root / (stage + "-checked")).touch()
                    if child.wait(timeout=300):
                        raise RuntimeError("Native desktop restore release failed")
                finally:
                    if writer and not writer.stdin.closed:
                        writer.stdin.close()
                    if writer:
                        writer.wait(timeout=10)
                    if child.poll() is None:
                        child.terminate()
            print("A held restore stayed held while its writer was active and was released only by a fresh observation through the edited profile.", flush=True)


if __name__ == "__main__":
    main()
