"""Exercise CSV, JSON and Parquet append in a packaged desktop and verify each write from PostgreSQL."""

import argparse
from contextlib import ExitStack
from decimal import Decimal
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import sqlite3
import subprocess
import tempfile
import time
import uuid

from mac_mongo_acceptance import package_executable

ROOT = Path(__file__).resolve().parents[1]
GTK = ROOT / "infrastructure/linux-smoke"
spec = importlib.util.spec_from_file_location(
    "tls_fixture", ROOT / "scripts/check-postgres-tls.py"
)
tls = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tls)
NAMES = ["id", "big_value", "exact_value", "nullable_text"]
VALUES = [
    ("9007199254740993", "12345678901234567890.123456789012345678", None),
    ("-9007199254740993", "-0.000000000000000001", ""),
]


def sources(directory):
    import pyarrow as pa
    import pyarrow.parquet as pq

    directory.mkdir()
    groups = {}
    for group, ids in [
        ("csv", [8001, 8002]),
        ("json", [8003, 8004]),
        ("parquet", [8005, 8006]),
        ("duplicate", [8007, 8001]),
    ]:
        rows = [(str(i), *values) for i, values in zip(ids, VALUES, strict=True)]
        kind = "csv" if group == "duplicate" else group
        name = ("duplicate-keys" if group == "duplicate" else "type_cases") + "." + kind
        path = directory / name
        if kind == "csv":
            with path.open("w", newline="", encoding="utf-8") as file:
                file.write(",".join(NAMES) + "\r\n")
                for key, large, dec, note in rows:
                    file.write(
                        ",".join([key, large, dec, '""' if note == "" else ""]) + "\r\n"
                    )
        elif kind == "json":
            path.write_text(
                json.dumps(
                    [dict(zip(["incoming_id", *NAMES[1:]], row)) for row in rows]
                )
            )
        else:
            schema = pa.schema(
                [
                    ("id", pa.int64()),
                    ("big_value", pa.int64()),
                    ("exact_value", pa.decimal128(38, 18)),
                    ("nullable_text", pa.string()),
                ]
            )
            values = [
                dict(zip(NAMES, [int(key), int(big), Decimal(number), note]))
                for key, big, number, note in rows
            ]
            pq.write_table(
                pa.Table.from_pylist(values, schema=schema), path, compression="snappy"
            )
        groups[group] = (name, rows)
    return groups


def recipe(groups):
    steps = [["press", "type_cases"], ["press", "Import…"]]
    for i, (kind, (name, _)) in enumerate(groups.items()):
        if i:
            steps.append(["press", "Choose another file"])
        steps.extend(
            [
                [
                    "format",
                    "CSV"
                    if kind == "duplicate"
                    else {"csv": "CSV", "parquet": "Parquet", "json": "JSON"}[kind],
                ],
                ["pick", name],
                ["press", "Map columns"],
                *([["map", "Target for incoming_id", "id"]] if kind == "json" else []),
                ["text", "9007199254740993"],
                ["text", "-0.000000000000000001"],
                ["text", "SQL NULL"],
                ["text", "Empty text"],
            ]
        )
        if i == 0:
            steps.append(["screenshot"])
        steps.extend(
            [
                ["press", "Review import"],
                ["checkpoint", "before_" + kind],
                ["press", "Append 2 rows"],
                [
                    "contains",
                    "Import rolled back" if kind == "duplicate" else "Import committed",
                ],
            ]
        )
        if kind == "duplicate":
            steps.append(["contains", "23505"])
        steps.append(["checkpoint", "after_" + kind])
    return steps


def observe(db):
    result = tls.output(
        "docker",
        "exec",
        db,
        "psql",
        "-XAt",
        "-U",
        "postgres",
        "-c",
        "SELECT COALESCE(json_agg(json_build_array(id::text,big_value::text,exact_value::text,nullable_text) ORDER BY id),'[]') FROM public.type_cases",
    )
    return [tuple(row) for row in json.loads(result)]


def verify(directory, db, groups, command, env, secret=None):
    steps = recipe(groups)
    (directory / "steps.json").write_text(json.dumps(steps))
    proc = subprocess.Popen(
        command, env=env, stdin=subprocess.PIPE if secret else subprocess.DEVNULL
    )
    if secret:
        proc.stdin.write((secret + "\n").encode())
        proc.stdin.close()
    expected = []
    try:
        for op, *args in steps:
            if op != "checkpoint":
                continue
            phase = args[0]
            deadline = time.monotonic() + 110
            while not (directory / (phase + ".request")).exists():
                if proc.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("Packaged import stopped before " + phase)
                time.sleep(0.12)
            if phase.startswith("after_") and phase != "after_duplicate":
                expected.extend(groups[phase[6:]][1])
            actual = observe(db)
            if actual != expected:
                raise RuntimeError(
                    "Independent PostgreSQL readback differed at " + phase
                )
            print(
                phase, len(actual), "rows verified from a fresh connection", flush=True
            )
            (directory / (phase + ".ok")).touch()
        if proc.wait(timeout=30):
            raise RuntimeError("Packaged import exited unsuccessfully")
    finally:
        if proc.poll() is None:
            (directory / "abort").touch()
            try:
                proc.wait(timeout=12)
            except subprocess.TimeoutExpired:
                proc.terminate()
                proc.wait(timeout=8)
    print(
        f"Completed {len(steps)} desktop actions, eight independent PostgreSQL checks.",
        flush=True,
    )


def check_journal(file):
    with sqlite3.connect(file.resolve().as_uri() + "?mode=ro", uri=True) as db:
        body = [r[0] for r in db.execute("SELECT body FROM job ORDER BY seq")]
    jobs = [json.loads(row)["job"] for row in body]
    assert [j["phase"] for j in jobs] == [
        "committed",
        "committed",
        "committed",
        "rolled_back",
    ]
    assert [j["format"] for j in jobs] == ["csv", "json", "parquet", "csv"]
    assert len({j["id"] for j in jobs}) == 4 and all(j["rows"] == 2 for j in jobs)
    assert (
        jobs[-1]["problem"]["sqlstate"] == "23505" and jobs[-1]["problem"]["row"] == 2
    )
    assert not any(
        marker in row
        for marker in (
            "9007199254740993",
            "-0.000000000000000001",
            "12345678901234567890.123456789012345678",
        )
        for row in body
    )
    print(
        "Four durable job receipts confirmed, including row 2 / SQLSTATE 23505.",
        flush=True,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    linux = package.suffix == ".deb"
    if not linux and package.suffix not in (".dmg", ".app"):
        parser.error("Expected a DMG, app bundle or DEB")
    with ExitStack() as stack:
        work = Path(
            stack.enter_context(tempfile.TemporaryDirectory(prefix="ds-pg-import-"))
        ).resolve()
        state = work / "state"
        state.mkdir(mode=0o700)
        inputs = work / "inputs"
        groups = sources(inputs)
        hashes = {
            p.name: hashlib.sha256(p.read_bytes()).digest() for p in inputs.iterdir()
        }
        shared = work / "shared" if linux else work
        if linux:
            shared.mkdir()
            shared.chmod(0o777)
        assets = work / "server"
        assets.mkdir()
        tls.certificates(work, assets)
        (assets / "password").write_text(secrets.token_urlsafe(32))
        (assets / "password").chmod(0o600)
        (assets / "pg_hba.conf").write_text(
            "local all all trust\nhostssl all all all scram-sha-256\n"
        )
        network = tls.output(
            "docker",
            "network",
            "create",
            "--internal",
            "--label",
            "org.datastratum.test=import",
            "ds-import-" + uuid.uuid4().hex,
        )
        stack.callback(
            tls.run, "docker", "network", "rm", network, stdout=subprocess.DEVNULL
        )
        sql_image = tls.pinned_image("core", "postgres-dev", "postgres")
        startup = """set -eu
install -d -m 0700 -o postgres -g postgres /run/ds
install -m 0600 -o postgres -g postgres /fixture/password /run/ds/password
install -m 0600 -o postgres -g postgres /fixture/server.key /run/ds/server.key
install -m 0644 -o postgres -g postgres /fixture/server.crt /run/ds/server.crt
exec docker-entrypoint.sh postgres -c ssl=on -c ssl_key_file=/run/ds/server.key -c ssl_cert_file=/run/ds/server.crt -c hba_file=/fixture/pg_hba.conf"""
        # macOS reaches a loopback-published port. The Debian client uses an isolated Docker network.
        netopts = (
            ["--network", network, "--network-alias", tls.DATABASE_HOST]
            if linux
            else ["-p", "127.0.0.1::5432"]
        )
        db = stack.enter_context(
            tls.container(
                *netopts,
                "--mount",
                f"type=bind,src={assets},dst=/fixture,readonly",
                "-e",
                "POSTGRES_PASSWORD_FILE=/run/ds/password",
                "--entrypoint",
                "sh",
                sql_image,
                "-c",
                startup,
            )
        )
        tls.wait_container(db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres")
        writer = secrets.token_hex(32)
        ddl = re.search(
            r"CREATE TABLE type_cases \([\s\S]+?\n\);",
            (ROOT / "fixtures/postgres/seed.sql").read_text(),
        ).group()
        sql = (
            ddl
            + f"\nCREATE ROLE ds_table_writer LOGIN PASSWORD '{writer}';"
            + """
GRANT USAGE ON SCHEMA public TO ds_table_writer;
GRANT SELECT ON public.type_cases TO ds_table_writer;
GRANT INSERT (id, big_value, exact_value, nullable_text) ON public.type_cases TO ds_table_writer;
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
"""
        )
        tls.run(
            "docker",
            "exec",
            "-i",
            db,
            "psql",
            "-X",
            "-v",
            "ON_ERROR_STOP=1",
            "-U",
            "postgres",
            input=sql,
            capture_output=True,
            text=True,
        )
        version, *permissions = tls.output(
            "docker",
            "exec",
            db,
            "psql",
            "-XAt",
            "-v",
            "ON_ERROR_STOP=1",
            "-U",
            "postgres",
            "-c",
            """
SELECT version();
SELECT has_table_privilege('ds_table_writer', 'public.type_cases', 'SELECT'),
       has_table_privilege('ds_table_writer', 'public.type_cases', 'INSERT');
SELECT attname FROM pg_attribute
WHERE attrelid = 'public.type_cases'::regclass AND attnum > 0 AND NOT attisdropped
  AND has_column_privilege('ds_table_writer', attrelid, attnum, 'INSERT')
ORDER BY attnum;
""",
        ).splitlines()
        if permissions != ["t|f", *NAMES]:
            raise RuntimeError(
                "The fixture writer's PostgreSQL grants differed from the four reviewed columns"
            )
        print(version, flush=True)
        print(
            "Verified table SELECT and column-only INSERT on id, big_value, exact_value and nullable_text.",
            flush=True,
        )
        if linux:

            def mount(src, dest, ro=True):
                return [
                    "--mount",
                    f"type=bind,src={src},dst={dest}" + (",readonly" if ro else ""),
                ]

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
                *mount(package, "/input/app.deb"),
                *mount(work / "ca.crt", "/input/ca.crt"),
                *mount(inputs, "/input/files"),
                *mount(shared, "/shared", False),
            ]
            for name in (
                "profile-ui.py",
                "postgres-import-ui.py",
                "postgres-import-deb.sh",
            ):
                cmd.extend(mount(GTK / name, "/input/" + name))
            cmd.extend(
                [
                    "-e",
                    "PGHOST=" + tls.DATABASE_HOST,
                    "-e",
                    "PGPORT=5432",
                    "-e",
                    "PGUSER=ds_table_writer",
                    "-e",
                    "PGDATABASE=postgres",
                    "-e",
                    "PGSSLROOTCERT=/input/ca.crt",
                    "datastratum-linux-smoke-env:1.96.1-amd64",
                    "timeout",
                    "480",
                    "bash",
                    "/input/postgres-import-deb.sh",
                ]
            )
            verify(shared, db, groups, cmd, os.environ, writer)
        else:
            executable = (
                package / "Contents/MacOS/datastratum-desktop"
                if package.suffix == ".app"
                else package
            )
            binary = stack.enter_context(package_executable(executable))
            driver = work / "mac-import"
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
                str(ROOT / "scripts/macos-postgres-import-ui.m"),
                "-o",
                str(driver),
            )
            env = dict(
                os.environ,
                PGHOST=tls.DATABASE_HOST,
                PGHOSTADDR="127.0.0.1",
                PGPORT=str(tls.published_port(db, 5432)),
                PGUSER="ds_table_writer",
                PGDATABASE="postgres",
                PGPASSWORD=writer,
                PGSSLROOTCERT=str(work / "ca.crt"),
                DATASTRATUM_STATE_DIR=str(state),
            )
            verify(shared, db, groups, [str(driver), str(binary), str(work)], env)
        assert hashes == {
            p.name: hashlib.sha256(p.read_bytes()).digest() for p in inputs.iterdir()
        }
        check_journal(shared / "imports.sqlite" if linux else state / "imports.sqlite")
        if args.screenshot:
            shutil.copyfile(shared / "import.png", args.screenshot)
        if package.is_file():
            print("Package SHA-256", hashlib.sha256(package.read_bytes()).hexdigest())


if __name__ == "__main__":
    main()
