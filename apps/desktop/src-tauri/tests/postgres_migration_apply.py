"""Exercise the native saved-profile migration IPC against a disposable TLS PostgreSQL server."""

import os
from pathlib import Path
import runpy
import secrets
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / "scripts"))
from postgres_desktop_fixture import database_fixture, tls  # noqa: E402
from postgres_snapshot_acceptance import sql  # noqa: E402


def main():
    fixture = runpy.run_path(
        str(ROOT / "fixtures/probes/postgres-migration-apply/fixture_probe.py")
    )
    with tempfile.TemporaryDirectory(prefix="ds-pg-migration-ipc-") as temp:
        path = Path(temp).resolve()
        with database_fixture(path, False) as (server, _):
            password = secrets.token_hex(32)
            sql(
                server,
                f"CREATE ROLE ds_reader LOGIN; CREATE ROLE ds_limited; CREATE ROLE ds_migrator LOGIN PASSWORD '{password}';",
            )
            for name in (
                "ds_apply_reference",
                "ds_apply_live",
                "ds_apply_lost",
                "ds_apply_rolled",
                "ds_apply_guard",
            ):
                sql(server, "CREATE DATABASE " + name)
                sql(
                    server,
                    fixture["prior"]["BASE"] + fixture["plan"]["reference"],
                    name,
                )
                if name != "ds_apply_reference":
                    sql(server, fixture["prior"]["DRIFT"], name)
                sql(
                    server,
                    'GRANT USAGE, CREATE ON SCHEMA dispatch TO ds_migrator; GRANT SELECT ON ALL TABLES IN SCHEMA dispatch TO ds_migrator; ALTER TABLE dispatch."Order Lines" OWNER TO ds_migrator;',
                    name,
                )
            print(sql(server, "SELECT version();"), flush=True)
            subprocess.run(
                [
                    "cargo",
                    "test",
                    "--offline",
                    "--locked",
                    "-p",
                    "datastratum-desktop",
                    "live_saved_writer_commits_and_reopened_unknown_receipt_verifies_without_replay",
                    "--",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ],
                check=True,
                cwd=ROOT,
                env=dict(
                    os.environ,
                    DS_APPLY_IPC_FIXTURE="disposable",
                    DS_TLS_FIXTURE_PORT=str(tls.published_port(server, 5432)),
                    DS_TLS_FIXTURE_CA=str(path / "ca.crt"),
                    DS_APPLY_IPC_PASSWORD=password,
                ),
            )
            for name in ("ds_apply_live", "ds_apply_lost", "ds_apply_rolled"):
                actual = sql(
                    server,
                    """SELECT column_name || ':' || coalesce(column_default, 'none') FROM information_schema.columns WHERE table_schema='dispatch' AND table_name='Order Lines' AND column_name IN ('quantity','packing_slot') ORDER BY column_name;""",
                    name,
                )
                assert actual.splitlines() == ["packing_slot:none", "quantity:1"], (
                    actual
                )
            before = sql(
                server,
                "SELECT column_default FROM information_schema.columns WHERE table_schema='dispatch' AND table_name='Order Lines' AND column_name='quantity'",
                "ds_apply_guard",
            )
            assert before == "2"
            print(
                "Independent catalog reads confirmed both the acknowledged and interrupted-receipt scenarios.",
                flush=True,
            )


if __name__ == "__main__":
    main()
