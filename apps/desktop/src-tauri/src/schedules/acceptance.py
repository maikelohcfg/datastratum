"""Run the native app-open scheduler with disposable PostgreSQL and matching local utilities."""
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[5]
sys.path.insert(0, str(ROOT / "scripts"))
from postgres_desktop_fixture import database_fixture, tls
from postgres_snapshot_acceptance import sql


def main():
    with tempfile.TemporaryDirectory(prefix="ds-scheduler-") as temp:
        root = Path(temp)
        with database_fixture(root, linux=False) as (database, _):
            password = secrets.token_hex(32)
            sql(database, f"CREATE ROLE ds_shell_reader LOGIN PASSWORD '{password}'")
            sql(database, "GRANT EXECUTE ON FUNCTION pg_control_system() TO ds_shell_reader")
            sql(database, """CREATE TABLE public.schedule_items(id integer PRIMARY KEY, name text);
                  INSERT INTO public.schedule_items VALUES(1,'Alpha'),(2,'Beta');
                  GRANT SELECT ON public.schedule_items TO ds_shell_reader;""")
            env = dict(os.environ, DS_PROFILE_READER_PASSWORD=password,
                       DS_TLS_FIXTURE_PORT=str(tls.published_port(database, 5432)),
                       DS_TLS_FIXTURE_CA=str(root / "ca.crt"))
            subprocess.run(["cargo", "test", "--locked", "--offline", "-p", "datastratum-desktop",
                            "--features", "fixtures", "schedules::tests::live_schedule", "--",
                            "--ignored", "--exact", "--nocapture"], env=env, cwd=ROOT, check=True)
            print("PostgreSQL", sql(database, "SHOW server_version"))


if __name__ == "__main__":
    main()
