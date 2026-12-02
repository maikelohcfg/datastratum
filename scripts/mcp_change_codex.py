"""Exercise an actual Codex staging proposal and corroborate the outcome from PostgreSQL."""
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import secrets
import tempfile
import threading

from mcp_codex_acceptance import prepare_client, run_host
from postgres_desktop_fixture import database_fixture
from postgres_snapshot_acceptance import sql


def seed(db):
    password = secrets.token_hex(32)
    sql(db, f"""
        CREATE ROLE ds_shell_reader LOGIN NOINHERIT PASSWORD '{password}';
        CREATE ROLE ds_mcp_row_writer NOLOGIN NOINHERIT;
        GRANT ds_mcp_row_writer TO ds_shell_reader WITH INHERIT FALSE, SET TRUE;
        CREATE TABLE public.orders (id bigint PRIMARY KEY, status text NOT NULL, private_note text);
        INSERT INTO public.orders SELECT n, 'local-original-180a', 'private-only-31cd'
          FROM generate_series(1044,1048) AS n;
        GRANT USAGE ON SCHEMA public TO ds_shell_reader,ds_mcp_row_writer;
        GRANT SELECT ON public.orders TO ds_shell_reader;
        GRANT SELECT(id,status,tableoid,xmin), UPDATE(status) ON public.orders TO ds_mcp_row_writer;
    """)
    return password


def run():
    with tempfile.TemporaryDirectory(prefix="ds-stage-change-", dir="/private/tmp") as temp:
        root = Path(temp)
        prepare_client(root)
        with database_fixture(root, False) as (db, _):
            password = seed(db)
            stop = threading.Event()
            def checkpoints():
                for name, action in (
                    ("assert-awaiting", "SELECT count(*) FROM public.orders WHERE status='local-original-180a'"),
                    ("competing-update", "UPDATE public.orders SET status='local-competing-180a' WHERE id=1045"),
                    ("revoke-writer", "REVOKE UPDATE(status) ON public.orders FROM ds_mcp_row_writer"),
                    ("restore-writer", "GRANT UPDATE(status) ON public.orders TO ds_mcp_row_writer"),
                ):
                    while not (root / name).exists():
                        if stop.wait(.015):
                            return
                    result = sql(db, action)
                    if name == "assert-awaiting":
                        assert result.strip() == "5"
                    (root / (name + "-done")).touch()

            with ThreadPoolExecutor(max_workers=1) as executor:
                worker = executor.submit(checkpoints)
                try:
                    run_host(root, db, password, "mcp_row_integration::stock_client_proposes_one_desktop_approved_staging_change")
                finally:
                    stop.set()
                    worker.result()
            assert sql(db, "SELECT string_agg(status, ',' ORDER BY id) FROM public.orders") == (
                "accepted-cell-81da,local-competing-180a,recovered-cell-52be,local-original-180a,local-original-180a"
            )
            assert sql(db, "SELECT count(*) FROM public.orders WHERE private_note='private-only-31cd'") == "5"
            for file in (root / "state").rglob("*"):
                if file.is_file():
                    data = file.read_bytes()
                    assert all(token.encode() not in data for token in (
                        password, "local-original-180a", "private-only-31cd", "accepted-cell-81da", "recovered-cell-52be",
                    )), file.name
            print("Stock Codex proposed exact staging cell changes. PostgreSQL confirmed the approved row, concurrent conflict, uncertain-commit observation and untouched revoked/declined rows.")


if __name__ == "__main__":
    run()
