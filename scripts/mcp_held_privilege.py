"""Change native PostgreSQL authority while the MCP host is holding a response for delivery."""

import os
from pathlib import Path
import subprocess
import tempfile
import threading

from ai_context_acceptance import seed_ai, source_hash
from postgres_desktop_fixture import ROOT, database_fixture, tls
from postgres_snapshot_acceptance import sql


def exercise():
    with tempfile.TemporaryDirectory(prefix="ds-mcp-held-") as temp:
        root = Path(temp).resolve()
        with database_fixture(root, False) as (db, _):
            password = seed_ai(db)
            before = source_hash(db)
            stop = threading.Event()
            changes = [
                ("revoke", "REVOKE REFERENCES (placed_at) ON public.orders FROM ds_ai_meta"),
                ("replace", """BEGIN;
                    DROP TABLE reports.orders;
                    CREATE TABLE reports.orders(archived_key uuid NOT NULL);
                    GRANT SELECT (archived_key) ON reports.orders TO ds_shell_reader;
                    GRANT REFERENCES (archived_key) ON reports.orders TO ds_ai_meta;
                    COMMIT"""),
            ]

            def apply_changes():
                for name, statement in changes:
                    while not (root / f"{name}-requested").exists():
                        if stop.wait(0.01):
                            return
                    sql(db, statement)
                    (root / f"{name}-observed").touch()

            worker = threading.Thread(target=apply_changes, daemon=True)
            worker.start()
            env = dict(
                os.environ, DS_MCP_HELD_ROOT=str(root),
                DS_TLS_FIXTURE_CA=str(root / "ca.crt"),
                DS_TLS_FIXTURE_PORT=str(tls.published_port(db, 5432)),
                DS_PROFILE_READER_PASSWORD=password,
            )
            try:
                subprocess.run([
                    "cargo", "test", "--offline", "--locked", "-p", "datastratum-desktop",
                    "--features", "fixtures", "mcp_clients::tests::native_authority_changes_before_delivery",
                    "--", "--ignored", "--exact",
                ], cwd=ROOT, env=env, check=True)
            finally:
                stop.set()
                worker.join()
            assert all((root / f"{name}-observed").is_file() for name, _ in changes)
            assert source_hash(db) == before
            print("Held responses withheld after restricted role privilege loss and a same-shape table replacement.")


if __name__ == "__main__":
    exercise()
