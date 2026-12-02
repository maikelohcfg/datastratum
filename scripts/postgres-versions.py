"""Run the same desktop editor and CLI checks on digest-pinned PostgreSQL 15–18."""

import argparse
import json
import os
from pathlib import Path
import platform
import secrets
import subprocess
import tempfile

from postgres_desktop_fixture import ROOT, database_fixture, tls
from postgres_snapshot_acceptance import sql

VERSIONS = {
    15: "postgres:15-bookworm@sha256:0cb925629e7eb35c77276f3165440d1670c35c2ddbe92b346c579299b75a520f",
    16: None,  # The same reference image as the other desktop tests.
    17: "postgres:17-bookworm@sha256:1eff563f6c868b9b433566e9f3cf6e5c79fbd3b95bf70ec7277d376cdbfc50d7",
    18: "postgres:18-bookworm@sha256:e742a2668255221388004f3a42b6150a2103f5054ab3a4a93ae9e4f01e551c35",
}
TEST = "editor_commands::parameter_tests::postgres_versions_verified_tls"


def check(major, binary, test, env):
    with tempfile.TemporaryDirectory(prefix=f"datastratum-pg{major}-") as tmp:
        work = Path(tmp)
        with database_fixture(work, False, image=VERSIONS[major]) as (db, _):
            version = sql(db, "SHOW server_version")
            assert version.startswith(f"{major}."), version
            password = secrets.token_hex(32)
            sql(
                db,
                f"CREATE ROLE ds_version_check LOGIN PASSWORD '{password}'; CREATE TABLE orders(id integer PRIMARY KEY); INSERT INTO orders VALUES (1),(2); GRANT SELECT ON orders TO ds_version_check",
            )
            sql(
                db,
                'CREATE TABLE "mixed.Name" ("Readable Name" bigint, hidden text); GRANT SELECT ("Readable Name") ON "mixed.Name" TO ds_version_check',
            )
            columns = ", ".join(f"col_{i} integer" for i in range(260))
            sql(
                db,
                f"CREATE TABLE wide_columns ({columns}); GRANT SELECT ON wide_columns TO ds_version_check",
            )
            settings = dict(
                env,
                PGHOST="localhost",
                PGHOSTADDR="127.0.0.1",
                PGPORT=str(tls.published_port(db, 5432)),
                PGDATABASE="postgres",
                PGUSER="ds_version_check",
                PGPASSWORD=password,
                PGSSLROOTCERT=str(work / "ca.crt"),
            )
            subprocess.run(
                [test, TEST, "--ignored", "--exact"],
                check=True,
                cwd=ROOT,
                env=settings,
                timeout=50,
            )

            def cli(*args, ok=True):
                result = subprocess.run(
                    [binary, "--state-dir", work / "activity", *args],
                    cwd=work,
                    env=settings,
                    capture_output=True,
                    timeout=35,
                )
                if ok != (result.returncode == 0):
                    raise RuntimeError(result.stderr.decode()[:1000])
                return json.loads(result.stdout) if ok else None

            assert cli("connections", "test")["connected"]
            snap = cli("snapshot", "--output", "pg.json")
            assert snap["tables"] >= 1
            assert (
                int(
                    cli("export", "--table", "orders", "--output", "orders.parquet")[
                        "rows"
                    ]
                )
                == 2
            )
            (work / "query.sql").write_text("SELECT 1_000::bigint")
            rows = cli("query", "--file", "query.sql", ok=major >= 16)
            if major >= 16:
                assert rows["rows"] == [[{"kind": "int64", "value": "1000"}]]
            print(
                f"PostgreSQL {version.strip()}: verified TLS, Tauri parameterized editor and native SQLSTATE, CLI catalog/snapshot/Parquet, version-gated SQL",
                flush=True,
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("majors", nargs="*", type=int)
    parser.add_argument("--cli", type=Path)
    parser.add_argument("--desktop-test", type=Path)
    ns = parser.parse_args()
    if bool(ns.cli) != bool(ns.desktop_test):
        parser.error("supply both prebuilt executables together")
    majors = ns.majors or list(VERSIONS)
    if not set(majors) <= VERSIONS.keys():
        parser.error("choose 15, 16, 17 or 18")
    env = os.environ.copy()
    # Build both entry points once and invoke the exact artifacts directly for each server.
    flags = ["--locked", "--offline", "--message-format=json-render-diagnostics"]

    def build(args, name, test=False):
        result = subprocess.run(
            ["cargo", *args, *flags],
            cwd=ROOT,
            stdout=subprocess.PIPE,
            check=True,
            text=True,
        )
        artifacts = [
            json.loads(line)
            for line in result.stdout.splitlines()
            if line.startswith("{")
        ]
        return Path(
            next(
                a["executable"]
                for a in artifacts
                if a.get("reason") == "compiler-artifact"
                and a.get("executable")
                and a["target"]["name"] == name
                and a["profile"]["test"] == test
            )
        )

    binary = (
        ns.cli.resolve(strict=True)
        if ns.cli
        else build(["build", "-p", "datastratum-cli"], "datastratum")
    )
    test = (
        ns.desktop_test.resolve(strict=True)
        if ns.desktop_test
        else build(
            [
                "test",
                "--no-run",
                "-p",
                "datastratum-desktop",
                "--features",
                "fixtures",
                "--bin",
                "datastratum-desktop",
            ],
            "datastratum-desktop",
            True,
        )
    )
    if platform.system() == "Darwin":
        env["DYLD_LIBRARY_PATH"] = str(ROOT / "target/duckdb-runtime/macos")
    elif platform.system() == "Linux":
        env["LD_LIBRARY_PATH"] = str(ROOT / "target/duckdb-runtime/linux")
    for major in majors:
        check(major, binary, test, env)


if __name__ == "__main__":
    main()
