"""Verify a portable workspace against a disposable, local TLS PostgreSQL server."""

import os
from pathlib import Path
import secrets
import subprocess
import tempfile

from postgres_desktop_fixture import ROOT, database_fixture, tls
from postgres_snapshot_acceptance import sql


def main():
    with tempfile.TemporaryDirectory(prefix="ds-portable-") as temp:
        root = Path(temp)
        with database_fixture(root, linux=False) as (db, _):
            password = secrets.token_hex(32)
            sql(db, f"CREATE ROLE ds_shell_reader LOGIN PASSWORD '{password}'")
            env = dict(os.environ, DS_PROFILE_READER_PASSWORD=password,
                       DS_TLS_FIXTURE_PORT=str(tls.published_port(db, 5432)),
                       DS_TLS_FIXTURE_CA=str(root / "ca.crt"))
            subprocess.run([
                "cargo", "test", "--locked", "--offline", "-p", "datastratum-desktop",
                "--features", "fixtures", "portable_integration::inspect_map_connect_and_open_unsent_sql",
                "--", "--ignored", "--exact",
            ], cwd=ROOT, env=env, check=True)
            print("PostgreSQL", sql(db, "SHOW server_version"))


if __name__ == "__main__":
    main()
