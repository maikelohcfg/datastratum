"""Drive the packaged PostgreSQL inspector and compare its saved definitions to independent catalog reads."""

import argparse
from contextlib import ExitStack, closing
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import secrets
import shutil
import sqlite3
import subprocess
import tempfile
import time

from mac_mongo_acceptance import package_executable
from postgres_desktop_fixture import ROOT, database_fixture, tls

DESIGN = ROOT / "docs/design/postgres-schema-snapshot-v1"
GTK = ROOT / "infrastructure/linux-smoke"
spec = importlib.util.spec_from_file_location(
    "schema_fixture", DESIGN / "fixture_probe.py"
)
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)
EXPECTED = json.loads(
    (DESIGN / "fixture.js")
    .read_text()
    .removeprefix("const fixture = ")
    .strip()
    .removesuffix(";")
)["fingerprints"]
MARKER = "7912345678901234"


def sql(db, statement):
    proc = tls.run(
        "docker",
        "exec",
        "-i",
        db,
        "psql",
        "-XqAt",
        "-v",
        "ON_ERROR_STOP=1",
        "-U",
        "postgres",
        "-d",
        "postgres",
        input=statement,
        text=True,
        capture_output=True,
    )
    return proc.stdout.strip()


def set_up(db):
    password = secrets.token_hex(32)
    ddl = fixture.SETUP.split("\\connect fixture_db", 1)[1].replace(
        "ds_reader", "ds_shell_reader"
    )
    sql(
        db,
        ddl
        + f"""
      ALTER ROLE ds_shell_reader LOGIN PASSWORD '{password}';
      REVOKE SELECT ON pg_catalog.pg_database FROM PUBLIC;
      ALTER ROLE ds_shell_reader SET search_path = public;
      ALTER ROLE ds_shell_reader SET default_transaction_read_only = on;
      INSERT INTO dispatch.orders(id) VALUES ({MARKER});
    """,
    )
    return password


def read_catalog(db):
    return json.loads(
        sql(
            db,
            "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SET LOCAL ROLE ds_shell_reader; SET LOCAL search_path=pg_catalog;"
            + fixture.CATALOG
            + "COMMIT;",
        )
    )


def steps():
    def capture(initial=False):
        return [
            ["press", "Capture snapshot…" if initial else "Capture again…"],
            ["contains", "Capture schema snapshot"],
            ["press", "Capture snapshot"],
        ]

    def hash_button(kind):
        return "SHA-256 " + EXPECTED[kind][:12] + "…"

    return [
        ["press", "Browse schemas"],
        ["press", "dispatch"],
        *capture(True),
        ["contains", "Schema access denied"],
        ["checkpoint", "origin_denied"],
        *capture(True),
        ["contains", hash_button("baseline")],
        ["press", '"Order Lines"'],
        ["contains", "numeric(18,2)"],
        ["screenshot"],
        ["press", "Keys"],
        ["contains", 'PRIMARY KEY ("Order ID", "Line No")'],
        ["press", "Indexes"],
        ["contains", 'CREATE INDEX "Line price lookup"'],
        ["press", "shipments"],
        ["press", "Keys"],
        ["contains", 'REFERENCES dispatch."Order Lines"("Order ID", "Line No")'],
        ["press", hash_button("baseline")],
        ["contains", EXPECTED["baseline"]],
        ["checkpoint", "baseline"],
        *capture(),
        ["contains", "Same captured metadata as snapshot"],
        ["checkpoint", "repeat"],
        *capture(),
        ["contains", hash_button("changed")],
        ["contains", "Metadata changed since snapshot"],
        ["select", "Saved captures", "Snapshot 01"],
        ["contains", hash_button("baseline")],
        ["select", "Saved captures", "Snapshot 03"],
        ["contains", hash_button("changed")],
        ["checkpoint", "changed"],
        *capture(),
        ["contains", "Limited visibility"],
        ["press", "shipments"],
        ["press", "Keys"],
        ["contains", "Definition unavailable for this login"],
        ["contains", hash_button("limited")],
        ["checkpoint", "limited"],
        *capture(),
        ["contains", "Schema access denied"],
        ["checkpoint", "denied"],
        ["offline"],
        ["press", "Saved schema snapshots"],
        ["contains", "Limited visibility"],
        ["contains", hash_button("limited")],
        ["checkpoint", "offline"],
    ]


def verify_walk(root, db, command, env, password=None):
    recipe = steps()
    (root / "steps.json").write_text(json.dumps(recipe))
    proc = subprocess.Popen(
        command, env=env, stdin=subprocess.PIPE if password else subprocess.DEVNULL
    )
    if password:
        proc.stdin.write((password + "\n").encode())
        proc.stdin.close()
    observed = []
    try:
        for op, *args in recipe:
            if op != "checkpoint":
                continue
            stage = args[0]
            deadline = time.monotonic() + 100
            while not (root / (stage + ".request")).exists():
                if proc.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("Packaged inspector stopped before " + stage)
                time.sleep(0.12)
            assert sql(db, "SELECT id FROM dispatch.orders;") == MARKER
            if stage in ("baseline", "repeat", "changed", "limited"):
                record = read_catalog(db)
                digest = fixture.digest(record)
                assert digest == EXPECTED["baseline" if stage == "repeat" else stage], (
                    stage,
                    digest,
                )
                observed.append(record)
                print(stage, "PostgreSQL independently observed", digest, flush=True)
            if stage == "origin_denied":
                assert (
                    sql(
                        db,
                        "SELECT has_table_privilege('ds_shell_reader','pg_catalog.pg_database','SELECT')",
                    )
                    == "f"
                )
                sql(db, "GRANT SELECT ON pg_catalog.pg_database TO ds_shell_reader;")
            elif stage == "repeat":
                sql(
                    db,
                    'ALTER TABLE dispatch."Order Lines" ALTER COLUMN quantity SET DEFAULT 2;',
                )
            elif stage == "changed":
                sql(
                    db,
                    'REVOKE SELECT ON dispatch.orders,dispatch."Order Lines" FROM ds_shell_reader;',
                )
            elif stage == "limited":
                sql(db, "REVOKE USAGE ON SCHEMA dispatch FROM ds_shell_reader;")
            (root / (stage + ".ok")).touch()
        if proc.wait(timeout=40):
            raise RuntimeError("Desktop snapshot walkthrough failed")
    finally:
        if proc.poll() is None:
            (root / "abort").touch()
            try:
                proc.wait(timeout=7)
            except subprocess.TimeoutExpired:
                proc.terminate()
                proc.wait(timeout=10)
    print(
        f"Completed {len(recipe)} desktop actions, four observed captures, two denied captures and process restart.",
        flush=True,
    )
    return observed


def check_storage(path, expected):
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
        captures = db.execute("SELECT id,receipt FROM captures ORDER BY seq").fetchall()
        assert len(captures) == len(expected)
        prior = {}
        for (capture, raw), native in zip(captures, expected, strict=True):
            receipt = json.loads(raw)
            assert (
                receipt["role"] == "ds_shell_reader"
                and receipt["database"] == "postgres"
            )
            assert receipt["schema"] == "dispatch" and receipt[
                "fingerprint"
            ] == fixture.digest(native)
            previous = prior.get(receipt["coverage"])
            assert receipt["sequence"] == (previous["sequence"] + 1 if previous else 1)
            assert receipt["previousSequence"] == (
                previous["sequence"] if previous else None
            )
            assert receipt["previousFingerprint"] == (
                previous["fingerprint"] if previous else None
            )
            prior[receipt["coverage"]] = receipt
            tables = db.execute(
                "SELECT name FROM snapshot_tables WHERE capture=? ORDER BY ordinal",
                (capture,),
            ).fetchall()
            assert [r[0] for r in tables] == [t["name"] for t in native["tables"]]
            for t in native["tables"]:
                for section in ("columns", "keys", "indexes"):
                    rows = db.execute(
                        "SELECT body FROM snapshot_entries WHERE capture=? AND table_name=? AND section=? ORDER BY ordinal",
                        (capture, t["name"], section),
                    ).fetchall()
                    values = []
                    for (body,) in rows:
                        r = json.loads(body)
                        if section == "columns":
                            values.append(
                                [
                                    r["name"],
                                    r["nativeType"],
                                    r["nullable"],
                                    r["defaultExpression"],
                                ]
                            )
                        elif section == "keys":
                            values.append(
                                [
                                    r["name"],
                                    {
                                        "primary": "Primary key",
                                        "foreign": "Foreign key",
                                    }[r["kind"]],
                                    r["definition"],
                                ]
                            )
                        else:
                            values.append([r["name"], r["definition"]])
                    assert values == t[section], (t["name"], section)
    assert MARKER.encode() not in path.read_bytes()
    print(
        "Local SQLite matched every observed column, key and index of four captures. The denied attempt saved no capture.",
        flush=True,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    linux = package.suffix == ".deb"
    if not linux and package.suffix not in (".app", ".dmg"):
        parser.error("Choose a packaged desktop app, DMG or DEB")
    with ExitStack() as stack:
        root = Path(
            stack.enter_context(tempfile.TemporaryDirectory(prefix="ds-pg-snapshot-"))
        ).resolve()
        state = root / "state"
        state.mkdir(mode=0o700)
        shared = root
        db, network = stack.enter_context(database_fixture(root, linux))
        password = set_up(db)
        print(sql(db, "SELECT version();"), flush=True)
        if linux:
            shared = root / "shared"
            shared.mkdir()
            shared.chmod(0o777)
            cmd = [
                "docker",
                "run",
                "--rm",
                "--init",
                "-i",
                "--pull=never",
                "--platform",
                "linux/amd64",
                "--network",
                network,
                "--shm-size=256m",
            ]
            for src, dst, ro in [
                (package, "/input/app.deb", True),
                (root / "ca.crt", "/input/ca.crt", True),
                (shared, "/shared", False),
                *[
                    (GTK / name, "/input/" + name, True)
                    for name in (
                        "profile-ui.py",
                        "postgres-snapshot-ui.py",
                        "postgres-snapshot-deb.sh",
                    )
                ],
            ]:
                cmd += [
                    "--mount",
                    f"type=bind,src={src},dst={dst}" + (",readonly" if ro else ""),
                ]
            cmd += [
                "-e",
                "PGHOST=" + tls.DATABASE_HOST,
                "-e",
                "PGPORT=5432",
                "-e",
                "PGUSER=ds_shell_reader",
                "-e",
                "PGDATABASE=postgres",
                "-e",
                "PGSSLROOTCERT=/input/ca.crt",
                "datastratum-linux-smoke-env:1.96.1-amd64",
                "timeout",
                "480",
                "bash",
                "/input/postgres-snapshot-deb.sh",
            ]
            observed = verify_walk(shared, db, cmd, os.environ, password)
        else:
            executable = (
                package / "Contents/MacOS/datastratum-desktop"
                if package.suffix == ".app"
                else package
            )
            binary = stack.enter_context(package_executable(executable))
            driver = root / "mac-snapshot"
            tls.run(
                "xcrun",
                "clang",
                "-fobjc-arc",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-framework",
                "Cocoa",
                "-framework",
                "ApplicationServices",
                str(ROOT / "scripts/macos-postgres-snapshot-ui.m"),
                "-o",
                str(driver),
            )
            env = dict(
                os.environ,
                PGHOST=tls.DATABASE_HOST,
                PGHOSTADDR="127.0.0.1",
                PGPORT=str(tls.published_port(db, 5432)),
                PGUSER="ds_shell_reader",
                PGDATABASE="postgres",
                PGPASSWORD=password,
                PGSSLROOTCERT=str(root / "ca.crt"),
                DATASTRATUM_STATE_DIR=str(state),
            )
            observed = verify_walk(root, db, [str(driver), str(binary), str(root)], env)
        check_storage((shared if linux else state) / "snapshots.sqlite", observed)
        if args.screenshot:
            shutil.copyfile(shared / "snapshot.png", args.screenshot)
        if package.is_file():
            print("Package SHA-256", hashlib.sha256(package.read_bytes()).hexdigest())


if __name__ == "__main__":
    main()
