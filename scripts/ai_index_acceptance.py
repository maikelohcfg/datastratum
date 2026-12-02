"""Check exact disclosures, real tool requests and one human-approved staging index against PostgreSQL."""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile
import threading

from ai_context_acceptance import seed_ai
from ai_context_provider_fixture import ProviderFixture
from index_proposal_authority import seed_index_roles
from private_fixture_acceptance import source_hash
from postgres_desktop_fixture import ROOT, database_fixture, tls
from postgres_snapshot_acceptance import sql


def seed_index(db):
    password = seed_ai(db)
    seed_index_roles(db)
    sql(
        db,
        """
        INSERT INTO public.orders (id, customer_id, status, placed_at, total, row_version)
          SELECT 100000+s, (ARRAY[-12,11,19,27,77,9007199254740993,9007199254740994,9007199254740995]::bigint[])[1+s%8],
          'synthetic', timestamptz '2024-01-01'+s*interval '1 minute', 20.0,1
          FROM generate_series(1,10000) s;
        ANALYZE public.orders;
    """,
    )
    return password


def run(upstream, model, revoke=False, default_prompt=False, desktop_test=None):
    with tempfile.TemporaryDirectory(prefix="ds-index-turn-") as tmp:
        root = Path(tmp)
        with (
            database_fixture(root, False) as (db, _),
            ProviderFixture(upstream=upstream) as observer,
        ):
            password = seed_index(db)
            before = source_hash(db)
            done = threading.Event()
            t = threading.Thread(target=observer.serve_forever, daemon=True)
            t.start()

            def verify_unsent():
                if revoke:
                    while not (root / "revoke-now").exists():
                        if done.wait(0.02):
                            return
                    sql(
                        db,
                        "REVOKE REFERENCES (placed_at) ON public.orders FROM ds_ai_meta",
                    )
                    (root / "revoked").touch()
                    return
                while not (root / "review-ready").exists():
                    if done.wait(0.02):
                        return
                assert (
                    sql(
                        db,
                        "SELECT to_regclass('public.orders_customer_id_placed_at_idx') IS NULL",
                    )
                    == "t"
                )
                (root / "index-absent").touch()

            guard = threading.Thread(target=verify_unsent, daemon=True)
            guard.start()
            env = dict(
                os.environ,
                DS_INDEX_AI_ROOT=str(root),
                DS_TLS_FIXTURE_CA=str(root / "ca.crt"),
                DS_TLS_FIXTURE_PORT=str(tls.published_port(db, 5432)),
                DS_PROFILE_READER_PASSWORD=password,
                DATASTRATUM_AI_LOCAL_ENDPOINT=f"http://127.0.0.1:{observer.server_port}",
                DATASTRATUM_AI_LOCAL_MODEL=model,
            )
            if default_prompt:
                env["DS_INDEX_DEFAULT_PROMPT"] = "1"
            if revoke:
                env["DS_INDEX_REVOKE_DIR"] = str(root)
            try:
                test_name = "ai_index_integration::reviewed_model_proposal"
                command = (
                    [str(desktop_test), test_name, "--ignored", "--exact"]
                    if desktop_test
                    else [
                        "cargo",
                        "test",
                        "--offline",
                        "--locked",
                        "-p",
                        "datastratum-desktop",
                        "--features",
                        "fixtures",
                        test_name,
                        "--",
                        "--ignored",
                        "--exact",
                    ]
                )
                subprocess.run(command, env=env, cwd=ROOT, check=True, timeout=300)
                if revoke:
                    assert (root / "revoked").is_file()
                    assert observer.chat == [(root / "first").read_bytes()]
                    assert (
                        sql(
                            db,
                            "SELECT to_regclass('public.orders_customer_id_placed_at_idx') IS NULL",
                        )
                        == "t"
                    )
                    assert source_hash(db) == before
                    print(
                        "Revocation after the native plan check withheld the second request and the proposal."
                    )
                    return
                assert observer.chat == [
                    (root / "first").read_bytes(),
                    (root / "second").read_bytes(),
                ]
                assert all(
                    password.encode() not in payload for payload in observer.chat
                )
                assert source_hash(db) == before
                if default_prompt and (root / "answer-only").is_file():
                    assert (
                        sql(
                            db,
                            "SELECT to_regclass('public.orders_customer_id_placed_at_idx') IS NULL",
                        )
                        == "t"
                    )
                    print(
                        f"{model}: two byte-exact disclosures, model returned an explanation, index remained absent and source hashes matched."
                    )
                    return
                assert (root / "verified").is_file()
                assert (
                    sql(
                        db,
                        "SELECT i.indisvalid AND i.indisready FROM pg_index i WHERE indexrelid='public.orders_customer_id_placed_at_idx'::regclass",
                    )
                    == "t"
                )
                print(
                    f"{model}: two byte-exact disclosures, column metadata and estimate, staging index absent at proposal review, approved write and fresh native verification. Both table hashes matched."
                )
            finally:
                done.set()
                guard.join()
                observer.shutdown()
                t.join()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--ollama", help="Local loopback Ollama endpoint for genuine inference"
    )
    parser.add_argument("--model", default="fixture-tools")
    parser.add_argument(
        "--desktop-test",
        type=Path,
        help="Reuse the already compiled native desktop fixture executable",
    )
    parser.add_argument(
        "--revoke",
        action="store_true",
        help="Revoke metadata authority during the second disclosure",
    )
    parser.add_argument(
        "--default-prompt",
        action="store_true",
        help="Allow the model to end the investigation with an explanation",
    )
    args = parser.parse_args()
    run(
        args.ollama,
        args.model,
        args.revoke,
        args.default_prompt,
        args.desktop_test.resolve(strict=True) if args.desktop_test else None,
    )
