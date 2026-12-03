"""Verify CLI snapshot, diff, exchange formats and a one-shot job on a single disposable TLS server."""

import argparse
import hashlib
import csv
import json
import os
from pathlib import Path
import secrets
import select
import signal
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
from postgres_desktop_fixture import database_fixture, tls  # noqa: E402
from postgres_snapshot_acceptance import sql  # noqa: E402


def exercise(binary):
    with tempfile.TemporaryDirectory(prefix="ds-cli-workspace-") as tmp:
        work = Path(tmp)
        with database_fixture(work, False) as (db, _):
            password = secrets.token_hex(24)
            sql(db, "CREATE DATABASE cli_fixture")
            sql(db, f"CREATE ROLE cli_workflow LOGIN PASSWORD '{password}'")
            sql(
                db,
                """CREATE TABLE orders(id bigint PRIMARY KEY, amount numeric(24,4), note text,
                    placed_at timestamptz NOT NULL DEFAULT '2026-01-01T00:00:00Z',
                    total numeric(24,4) GENERATED ALWAYS AS (amount) STORED);
                INSERT INTO orders VALUES (9007199254740993,35.0700,NULL),(9007199254740994,1.0000,'');
                GRANT SELECT ON orders TO cli_workflow""",
                "cli_fixture",
            )
            env = dict(
                os.environ,
                PGHOST="localhost",
                PGHOSTADDR="127.0.0.1",
                PGPORT=str(tls.published_port(db, 5432)),
                PGUSER="cli_workflow",
                PGDATABASE="cli_fixture",
                PGPASSWORD=password,
                PGSSLROOTCERT=str(work / "ca.crt"),
            )

            utilities = ROOT / "target/backup-utilities/macos/bin"
            if sys.platform == "darwin" and utilities.is_dir():
                env.setdefault("DATASTRATUM_POSTGRES_BIN", str(utilities))

            cli = [str(binary), "--state-dir", str(work / "state")]

            def call(*args, ok=True):
                proc = subprocess.run(
                    [*cli, *map(str, args)],
                    cwd=work,
                    env=env,
                    capture_output=True,
                    timeout=120,
                )
                assert (proc.returncode == 0) == ok, proc.stderr.decode()[:1000]
                return json.loads(proc.stdout) if proc.stdout else None

            query = work / "saved.sql"
            query.write_text("SELECT 'inside\ufefftext'::text;", encoding="utf-8-sig")
            assert (
                call("query", "--file", query)["rows"][0][0]["value"]
                == "inside\ufefftext"
            )
            left, right = work / "before.json", work / "after.json"
            captured = call("snapshot", "--output", left)
            assert captured["tables"] == 1
            call("snapshot", "--output", left, ok=False)
            sql(
                db,
                """ALTER TABLE orders ADD COLUMN shipping_date date,
                   ADD COLUMN "=heading" text DEFAULT '@fixture label'""",
                "cli_fixture",
            )
            call("snapshot", "--output", right)
            difference = call("diff", "--reference", left, "--target", right)
            assert any("shipping_date" in json.dumps(i) for i in difference["items"])
            for suffix in ("csv", "json", "parquet"):
                dest = work / f"orders.{suffix}"
                result = call("export", "--table", "orders", "--output", dest)
                assert (
                    int(result["rows"]) == 2
                    and int(result["bytes"]) == dest.stat().st_size
                )
                if suffix == "csv":
                    with dest.open(newline="") as src:
                        rows = list(csv.DictReader(src))
                        assert all(r["=heading"] == "@fixture label" for r in rows)
                        assert sorted(r["amount"] for r in rows) == [
                            "1.0000",
                            "35.0700",
                        ]
                if suffix == "json":
                    assert (
                        "9007199254740993" in dest.read_text()
                        and "35.0700" in dest.read_text()
                    )
                if suffix == "parquet":
                    assert dest.read_bytes()[:4] == dest.read_bytes()[-4:] == b"PAR1"
            sheet = work / "orders-sheet.csv"
            exported = call(
                "export", "--table", "orders", "--output", sheet, "--spreadsheet-safe"
            )
            assert exported["format"] == "spreadsheet_csv" and exported["rows"] == 2
            with sheet.open(newline="") as src:
                rows = list(csv.DictReader(src))
                assert len(rows) == 2 and all(
                    r["'=heading"] == "'@fixture label" for r in rows
                )
                assert sorted(r["amount"] for r in rows) == ["1.0000", "35.0700"]
            workspace = ROOT / "docs/design/workspace-schedules-v1/example"
            (shared_query,) = (workspace / "queries").glob("*.sql")
            monthly = call("query", "--file", shared_query)
            assert len(monthly["rows"]) == 1
            assert monthly["columns"][1]["name"] == "revenue"
            assert monthly["rows"][0][1]["value"] == "36.0700"
            flags = ("--workspace", workspace, "--job", "daily-development-backup")
            review = call("job", "inspect", *flags)
            run = ("--reference", review["reference"], "--output-dir", ".")
            call("job", "run", *flags, "--trust", "unreviewed", *run, ok=False)
            receipt = call("job", "run", *flags, "--trust", review["fingerprint"], *run)
            assert receipt["outcome"]["phase"] == "completed"
            folder = Path(receipt["outputDirectory"])
            assert receipt == json.loads((folder / "receipt.json").read_text())
            assert (folder / "database.dump").read_bytes()[:5] == b"PGDMP"
            assert (
                json.loads((folder / "snapshot.json").read_text())["fingerprint"]
                == json.loads(right.read_text())["fingerprint"]
            )
            assert (
                hashlib.sha256((folder / "database.dump").read_bytes()).hexdigest()
                == receipt["outcome"]["archiveSha256"]
            )
            if os.name == "posix":
                assert folder.stat().st_mode & 0o077 == 0
                assert all(p.stat().st_mode & 0o077 == 0 for p in folder.iterdir())
                with subprocess.Popen(
                    [
                        *cli,
                        "job",
                        "run",
                        *map(str, flags),
                        "--trust",
                        review["fingerprint"],
                        *map(str, run),
                    ],
                    cwd=work,
                    env=env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                ) as proc:
                    readable, _, _ = select.select([proc.stderr], [], [], 30)
                    assert readable, "Missing job-start notice"
                    notice = proc.stderr.readline()
                    assert notice.startswith(b"Job output: "), notice
                    proc.send_signal(signal.SIGINT)
                    stdout, stderr = proc.communicate(timeout=45)
                assert proc.returncode != 0, stderr
                stopped = json.loads(stdout)
                assert stopped["outcome"] == {
                    "phase": "cancelled",
                    "step": "snapshot",
                }, stopped
                files = sorted(
                    p.name for p in Path(stopped["outputDirectory"]).iterdir()
                )
                assert files == ["receipt.json"], files
            print(
                "PostgreSQL",
                sql(db, "SHOW server_version"),
                "CLI BOM query, snapshot, changed-column diff, CSV/JSON/Parquet, verified job archive and snapshot cancellation passed",
            )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    exercise(parser.parse_args().binary.resolve())
