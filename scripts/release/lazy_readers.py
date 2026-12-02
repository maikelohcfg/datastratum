"""Exercise native lazy-open retry and count 20 simultaneous real PostgreSQL reads."""

import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from postgres_desktop_fixture import database_fixture, tls  # noqa: E402
from postgres_snapshot_acceptance import sql  # noqa: E402


def main():
    name = "workbench::editors::lazy::tests::twenty_live_readers_coalesce_retry_and_release_only_unused_sessions"
    test = ["cargo", "test", "--offline", "--locked", "-p", "datastratum-desktop", "--features", "fixtures", name]
    subprocess.run(test + ["--no-run"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory(prefix="datastratum-lazy-readers-") as tmp:
        directory = Path(tmp)
        with database_fixture(directory, False) as (db, _):
            password = secrets.token_hex(32)
            sql(db, f"CREATE ROLE ds_shell_reader LOGIN PASSWORD '{password}'")
            sql(db, "ALTER ROLE ds_shell_reader SET default_transaction_read_only=on")
            env = dict(os.environ, DS_TLS_FIXTURE_PORT=str(tls.published_port(db,5432)),
                       DS_TLS_FIXTURE_CA=str(directory/"ca.crt"), DS_PROFILE_READER_PASSWORD=password)
            with subprocess.Popen(test+["--","--ignored","--exact"], cwd=ROOT, env=env) as process:
                peak = 0
                while process.poll() is None:
                    count = sql(db,"SELECT count(*) FROM pg_stat_activity WHERE usename='ds_shell_reader' "
                                "AND state='active' AND wait_event='PgSleep' AND query LIKE '%datastratum_lazy_readers%'")
                    peak=max(peak,int(count.strip()))
                    time.sleep(0.1)
                if process.returncode:
                    raise SystemExit(process.returncode)
                if peak!=20:
                    raise SystemExit(f"Expected 20 simultaneous active database queries, measured {peak}")
                print(f"PostgreSQL reported {peak} simultaneous fixture reads; 20 unique native session IDs returned.")


if __name__ == "__main__":
    main()
