#!/usr/bin/env python3
"""Create or remove the large DuckDB browsing fixture: one database file and one Parquet file.

The database holds four tables of 10 million narrow rows each (numeric key, UUID key,
composite key, no key); the Parquet file holds 10 million rows with no key. The files go
to a folder you name (default: fixtures/.local/big-duckdb, ignored by Git). The rows are
written by DataStratum's own pinned DuckDB runtime through an ignored crate test, so no
DuckDB command-line tool or Python module is needed.

    python3 scripts/fixtures/big/duckdb.py create [--rows N] [--dir PATH]
    python3 scripts/fixtures/big/duckdb.py measure [--dir PATH]
    python3 scripts/fixtures/big/duckdb.py analytics [--dir PATH]
    python3 scripts/fixtures/big/duckdb.py remove [--dir PATH]

`measure` times every browsing step on the fixture through the native page reads.
`analytics` copies a 10-million-row table and the Parquet file into an on-disk analytics
workspace, joins them and cancels a copy. It needs about 3 GiB of free disk.
"""
import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
DEFAULT = REPO / "fixtures" / ".local" / "big-duckdb"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("action", choices=["create", "measure", "analytics", "remove"])
    parser.add_argument("--rows", type=int, default=10_000_000)
    parser.add_argument("--dir", type=Path, default=DEFAULT)
    args = parser.parse_args()
    target = args.dir.resolve()
    if args.action == "remove":
        for name in ("big.duckdb", "big.duckdb.wal", "big.parquet"):
            (target / name).unlink(missing_ok=True)
        shutil.rmtree(target / "spill", ignore_errors=True)
        shutil.rmtree(target / "state", ignore_errors=True)
        print(f"Removed the large DuckDB fixture from {target}.")
        return
    if args.action in ("measure", "analytics"):
        env = dict(os.environ, DS_BIG_DUCKDB_DIR=str(target))
        env.setdefault("CARGO_PROFILE_TEST_DEBUG", "0")
        test = "big_browsing_measure" if args.action == "measure" else "big_analytics_measure"
        subprocess.run(
            ["cargo", "test", "--locked", "--release", "-p", "datastratum-duckdb", "--lib",
             f"tests::big_fixture::{test}", "--", "--ignored", "--exact", "--nocapture"],
            cwd=REPO, env=env, check=True,
        )
        return
    if args.rows < 1:
        sys.exit("--rows must be positive.")
    if (target / "big.duckdb").exists() or (target / "big.parquet").exists():
        sys.exit(f"{target} already holds the fixture. Remove it first.")
    free = shutil.disk_usage(target.parent if not target.exists() else target).free
    if free < 15 * 2**30:
        sys.exit("Less than 15 GiB of disk is free. Free space before creating the fixture.")
    target.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, DS_BIG_DUCKDB_DIR=str(target), DS_BIG_ROWS=str(args.rows))
    env.setdefault("CARGO_PROFILE_TEST_DEBUG", "0")
    subprocess.run(
        ["cargo", "test", "--locked", "--release", "-p", "datastratum-duckdb", "--lib",
         "tests::big_fixture::big_browsing_fixture", "--", "--ignored", "--exact"],
        cwd=REPO, env=env, check=True,
    )
    for name in ("big.duckdb", "big.parquet"):
        print(f"{target / name}: {(target / name).stat().st_size / 2**30:.2f} GiB")


if __name__ == "__main__":
    main()
