"""Exercise reviewed PostgreSQL comparison access with the locally installed Codex MCP client."""

from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import tempfile
import threading

from mcp_codex_acceptance import prepare_client, run_host
from postgres_desktop_fixture import database_fixture
from postgres_migration_plan_acceptance import DEV, STAGE, READER, drift, observe, seed
from postgres_snapshot_acceptance import sql


def rows(db, database):
    # Fixed project fixtures, stable primary-key ordering. Report only equality of source data.
    statement = """
        SELECT md5(coalesce(jsonb_agg(to_jsonb(o) ORDER BY o.id)::text,'[]'))
        FROM dispatch.orders o;
        SELECT md5(coalesce(jsonb_agg(to_jsonb(l) ORDER BY l."Order ID",l."Line No")::text,'[]'))
        FROM dispatch."Order Lines" l;
    """
    return sql(db, statement, database)


def comparison_baseline(db):
    # Observe DDL independently of the granted reader's privileges.
    return [(observe(db, name, "postgres"), rows(db, name)) for name in (DEV, STAGE)]


def exercise():
    with tempfile.TemporaryDirectory(
        prefix="ds-mcp-compare-", dir="/private/tmp"
    ) as tmp:
        root = Path(tmp)
        prepare_client(root)
        with database_fixture(root, False) as (db, _):
            password = seed(db)
            drift(db, STAGE)
            # Independent full catalog and business-row snapshots use a fixture administrator.
            baseline = comparison_baseline(db)
            stop = threading.Event()

            def revoke():
                while not (root / "revoke-privilege").exists():
                    if stop.wait(0.02):
                        return
                sql(db, f'REVOKE SELECT ON dispatch."Order Lines" FROM {READER}', DEV)
                (root / "privilege-revoked").touch()

            with ThreadPoolExecutor(max_workers=1) as executor:
                worker = executor.submit(revoke)
                try:
                    run_host(
                        root,
                        db,
                        password,
                        "mcp_comparison_integration::stock_client_compares_and_opens",
                    )
                finally:
                    stop.set()
                    worker.result()
            assert (root / "privilege-revoked").is_file()
            assert comparison_baseline(db) == baseline
            print(
                "Stock Codex exercised the comparison and migration review tools. Both PostgreSQL database definitions and row hashes matched."
            )


if __name__ == "__main__":
    exercise()
