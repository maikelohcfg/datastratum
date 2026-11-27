"""Run the packaged SQLite SQL workspace through the real desktop and compare its effects with SQLite."""

import argparse
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import platform
import plistlib
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time

from sqlite_file_acceptance import ROOT, SMOKE, SQLITE_VERSION, descriptor_modes
from fixtures.local_files import sqlite_files, verify_sqlite


TYPED = "select id,reading,ratio,payload,notes from measurements where id between 1 and 2 order by id;"
SCOPES = (
    "select 11 AS first_scope;\nselect 22 AS second_scope;\nselect 33 AS third_scope;"
)
PAGE = "WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<53) SELECT n FROM seq;"
TRIGGER = """CREATE TRIGGER audit_update AFTER UPDATE ON ledger
BEGIN
  INSERT INTO audit_log VALUES (CASE WHEN NEW.balance <> OLD.balance THEN 'changed;value' ELSE 'same' END);
  INSERT INTO audit_log VALUES ('done');
END;
INSERT INTO audit_log VALUES ('wrong statement');"""
LONG_READ = """WITH RECURSIVE seq(n) AS (VALUES(0) UNION ALL SELECT n+1 FROM seq WHERE n<500000000)
SELECT sum(n) AS total FROM seq;
UPDATE ledger SET balance=999;"""
BALANCE = "SELECT balance FROM ledger;"


def prepare(root):
    (root / "state").mkdir(mode=0o700)
    directory = root / "files"
    directory.mkdir()
    sqlite_files(directory)
    path = directory / "workspace.sqlite3"
    (directory / "ecommerce.sqlite3").rename(path)
    with closing(sqlite3.connect(path)) as db:
        db.executescript("""
            CREATE TABLE measurements(id INTEGER PRIMARY KEY,reading,ratio REAL,payload BLOB,notes TEXT);
            INSERT INTO measurements VALUES (1,9007199254740993,1.25,X'00FFAB',NULL),(2,'-0.00000001',2.5,X'','');
            CREATE TABLE ledger(id INTEGER PRIMARY KEY,balance INTEGER NOT NULL);
            INSERT INTO ledger VALUES(1,10);
            CREATE TABLE audit_log(message TEXT);
            CREATE TABLE constraint_sample(id INTEGER PRIMARY KEY,n INTEGER UNIQUE);
            INSERT INTO constraint_sample VALUES(1,10),(2,20),(3,30);
        """)
        assert db.execute("PRAGMA journal_mode").fetchone() == ("delete",)
        assert db.execute(
            "SELECT typeof(reading),typeof(ratio),typeof(payload),typeof(notes) FROM measurements ORDER BY id"
        ).fetchall() == [
            ("integer", "real", "blob", "null"),
            ("text", "real", "blob", "text"),
        ]
        version = db.execute("PRAGMA schema_version").fetchone()[0]
    return path, version


def cell(column, row, kind, value):
    return ["cell", f"{column}, row {row}, {kind} · {value}"]


def steps(path, version):
    def press(name):
        return ["press", name]

    def tab(name):
        return ["tab", name]

    def text(name):
        return ["text", name]

    def observe(name):
        return ["observe", name]

    def write(n, sql):
        return ["write", n, sql]

    def opened(writable):
        return [
            press("New connection"),
            press("SQLite"),
            ["pick", str(path)],
            *([press("Read and write")] if writable else []),
            press("Open database"),
            text("Session open"),
            text(SQLITE_VERSION),
        ]

    def tx(state, action):
        return [press("Transaction · " + state), press(action + " transaction")]

    def close(n):
        return [press(f"Close Query {n}"), text("Close query tab?"), press("Close tab")]

    return [
        *opened(False),
        press("Browse objects"),
        ["named", "Objects 1–5"],
        ["named", f"Schema version {version}"],
        press("Inspect table measurements"),
        ["named", "Columns 1–5"],
        press("New query"),
        write(1, TYPED),
        press("Format SQL"),
        text("Formatted document."),
        ["formatted", 1, TYPED],
        press("Undo formatting"),
        text("Formatting undone."),
        ["source", 1, TYPED],
        ["shortcut", 1],
        cell("reading", 1, "INTEGER", "9007199254740993"),
        cell("ratio", 1, "REAL", "1.25"),
        cell("payload", 1, "BLOB", "0x00FFAB"),
        cell("notes", 1, "NULL", "NULL"),
        cell("reading", 2, "TEXT", "-0.00000001"),
        cell("payload", 2, "BLOB", "0 bytes"),
        cell("notes", 2, "TEXT", "Empty text"),
        ["inspect", "reading, row 1, INTEGER · 9007199254740993", "9007199254740993"],
        press("Close inspector"),
        ["screenshot"],
        write(1, SCOPES),
        ["line", 1, 2],
        press("Run statement"),
        cell("second_scope", 1, "INTEGER", "22"),
        ["count", 1],
        ["select-lines", 1, 2],
        press("Format SQL"),
        text("Formatted selection."),
        press("Undo formatting"),
        text("Formatting undone."),
        press("Run selection"),
        cell("second_scope", 1, "INTEGER", "22"),
        ["count", 2],
        tab("Statement 1 · Completed"),
        cell("first_scope", 1, "INTEGER", "11"),
        ["source", 1, SCOPES],
        ["select-lines", 1, 1],
        press("Run all"),
        cell("third_scope", 1, "INTEGER", "33"),
        ["count", 3],
        ["partial", 1],
        ["disabled", "Run selection"],
        press("Choose SQL execution scope"),
        press("Run current statement"),
        cell("first_scope", 1, "INTEGER", "11"),
        ["count", 1],
        write(1, PAGE),
        press("Run all"),
        cell("n", 1, "INTEGER", "1"),
        press("Next result page"),
        cell("n", 53, "INTEGER", "53"),
        press("Previous result page"),
        cell("n", 1, "INTEGER", "1"),
        write(1, PAGE.replace("n<53", "n<1100")),
        press("Run all"),
        ["named", "Rows 1–50 of 1000 retained · Page 1 of 20"],
        write(1, "ATTACH ':memory:' AS extra;"),
        press("Run all"),
        text("SQLITE_AUTH · 23"),
        write(1, "UPDATE ledger SET balance=999;"),
        press("Run all"),
        text("SQLITE_READONLY · 8"),
        observe("readonly"),
        *close(1),
        press("Disconnect"),
        text("Disconnected"),
        observe("closed_read"),
        *opened(True),
        press("New query"),
        write(1, TRIGGER),
        ["line", 1, 3],
        press("Run statement"),
        text("Statement 1 · Completed"),
        ["count", 1],
        observe("trigger"),
        *tx("Idle", "Begin"),
        ["enabled", "Transaction · Open"],
        write(1, "UPDATE ledger SET balance=balance+2;\n" + BALANCE),
        press("Run all"),
        cell("balance", 1, "INTEGER", "12"),
        observe("uncommitted"),
        press("New query tab"),
        write(2, BALANCE),
        press("Run all"),
        cell("balance", 1, "INTEGER", "10"),
        ["enabled", "Transaction · Idle"],
        observe("hold_reader"),
        tab("Query 1"),
        *tx("Open", "Commit"),
        text("SQLITE_BUSY · 5"),
        ["enabled", "Transaction · Open"],
        observe("release_reader"),
        *tx("Open", "Commit"),
        ["enabled", "Transaction · Idle"],
        observe("committed"),
        tab("Query 2"),
        press("Run all"),
        cell("balance", 1, "INTEGER", "12"),
        tab("Query 1"),
        *tx("Idle", "Begin"),
        ["enabled", "Transaction · Open"],
        write(1, "UPDATE ledger SET balance=30;\n" + BALANCE),
        press("Run all"),
        cell("balance", 1, "INTEGER", "30"),
        *tx("Open", "Rollback"),
        ["enabled", "Transaction · Idle"],
        observe("rolled_back"),
        write(1, "SELECT absent_column FROM ledger;\nUPDATE ledger SET balance=999;"),
        press("Run all"),
        text("SQLITE_ERROR · 1"),
        text("Statement 2 · Not run"),
        observe("failed"),
        write(
            1,
            "UPDATE OR FAIL constraint_sample SET n=CASE id WHEN 1 THEN n+1 ELSE 30 END;\nUPDATE ledger SET balance=999;",
        ),
        press("Run all"),
        text("SQLITE_CONSTRAINT_UNIQUE · 2067"),
        text(
            "SQLite reported a constraint error. Earlier changes from this statement may remain. Verify the affected data before retrying."
        ),
        text("Statement 2 · Not run"),
        ["fact", "Rows affected", "1"],
        observe("partial_write"),
        write(1, LONG_READ),
        press("Run all"),
        text("Statement 1 · Running"),
        press("Cancel"),
        text("SQLITE_INTERRUPT · 9"),
        text("Statement 2 · Not run"),
        ["enabled", "Transaction · Idle"],
        observe("cancelled"),
        *tx("Idle", "Begin"),
        ["enabled", "Transaction · Open"],
        write(1, "UPDATE ledger SET balance=40;\n" + BALANCE),
        press("Run all"),
        cell("balance", 1, "INTEGER", "40"),
        *close(1),
        tab("Query 2"),
        press("Run all"),
        cell("balance", 1, "INTEGER", "12"),
        observe("closed_writer"),
        *close(2),
        press("Disconnect"),
        text("Disconnected"),
        observe("finished"),
    ]


def exercise(binary, root, runner, screenshot):
    path, version = prepare(root)
    digest = hashlib.sha256(path.read_bytes()).digest()
    recipe = steps(path, version)
    (root / "steps.json").write_text(json.dumps(recipe))
    process = subprocess.Popen(
        [*runner, str(binary), str(root)],
        env={**os.environ, "DATASTRATUM_STATE_DIR": str(root / "state")},
    )
    with closing(
        sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=1.0)
    ) as oracle:
        expected_balance = 10
        expected_unique = [(10,), (20,), (30,)]
        try:
            for _, phase in (item for item in recipe if item[0] == "observe"):
                deadline = time.monotonic() + 280
                while not (root / (phase + ".request")).exists():
                    if process.poll() is not None or time.monotonic() > deadline:
                        raise RuntimeError(
                            "Desktop did not reach SQLite SQL observation " + phase
                        )
                    time.sleep(0.08)
                pid = int((root / "product.pid").read_text())
                modes = set(descriptor_modes(pid, path))
                if phase == "committed":
                    expected_balance = 12
                if phase == "partial_write":
                    expected_unique[0] = (11,)
                observed_balance = oracle.execute(BALANCE).fetchall()
                assert observed_balance == [(expected_balance,)], (
                    phase,
                    observed_balance,
                )
                expected_audit = (
                    [("changed;value",), ("done",)] if expected_balance == 12 else []
                )
                assert (
                    oracle.execute(
                        "SELECT message FROM audit_log ORDER BY rowid"
                    ).fetchall()
                    == expected_audit
                ), phase
                observed_unique = oracle.execute(
                    "SELECT n FROM constraint_sample ORDER BY id"
                ).fetchall()
                assert observed_unique == expected_unique, (phase, observed_unique)
                trigger = oracle.execute(
                    "SELECT name FROM sqlite_schema WHERE type='trigger'"
                ).fetchall()
                assert trigger == (
                    [] if phase in ("readonly", "closed_read") else [("audit_update",)]
                ), phase
                if phase in ("readonly", "closed_read"):
                    assert hashlib.sha256(path.read_bytes()).digest() == digest, phase
                    assert modes == ({"r"} if phase == "readonly" else set()), (
                        phase,
                        modes,
                    )
                elif phase == "finished":
                    assert (
                        not modes
                        and not path.with_name(path.name + "-journal").exists()
                    ), modes
                else:
                    assert "u" in modes, (phase, modes)
                if phase == "hold_reader":
                    oracle.execute("BEGIN")
                    assert oracle.execute(BALANCE).fetchall() == [(10,)]
                if phase == "release_reader":
                    oracle.rollback()
                print(
                    f"{phase}: independent balance={expected_balance}, audit rows={len(expected_audit)}, UNIQUE values={[row[0] for row in observed_unique]}, file modes={sorted(modes)}.",
                    flush=True,
                )
                (root / (phase + ".ok")).touch()
            if process.wait(timeout=30):
                raise RuntimeError("The SQLite SQL UI driver failed")
        finally:
            if process.poll() is None:
                (root / "abort").touch()
                try:
                    process.wait(timeout=12)
                except subprocess.TimeoutExpired:
                    process.terminate()
                    process.wait(timeout=10)
    verify_sqlite(path)
    if screenshot:
        shutil.copyfile(root / "sql.png", screenshot)
    print("Packaged SQLite SQL checks passed.", flush=True)


def linux(package, screenshot):
    from debian_mysql_profile_acceptance import GUEST_IMAGE

    with tempfile.TemporaryDirectory(prefix="ds-sqlite-sql-proof-") as directory:
        bridge = Path(directory).resolve()
        bridge.chmod(0o777)
        mounts = [
            (package, "app.deb"),
            (Path(__file__).resolve(), "sqlite_sql_acceptance.py"),
            (ROOT / "scripts/sqlite_file_acceptance.py", "sqlite_file_acceptance.py"),
            (ROOT / "scripts/fixtures/local_files.py", "fixtures/local_files.py"),
        ]
        mounts.extend(
            (SMOKE / name, name)
            for name in (
                "sqlite-sql-deb.sh",
                "sqlite-sql-ui.py",
                "sqlite-file-ui.py",
                "profile-ui.py",
            )
        )
        command = [
            "docker",
            "run",
            "--rm",
            "--init",
            "--pull=never",
            "--platform",
            "linux/amd64",
            "--user",
            "root",
            "--network",
            "none",
            "--shm-size=256m",
            "--mount",
            f"type=bind,src={bridge},dst=/capture",
        ]
        for source, name in mounts:
            command.extend(
                ["--mount", f"type=bind,src={source},dst=/proof/{name},readonly"]
            )
        subprocess.run(
            [
                *command,
                GUEST_IMAGE,
                "timeout",
                "--kill-after=5s",
                "650s",
                "bash",
                "/proof/sqlite-sql-deb.sh",
            ],
            check=True,
        )
        if screenshot:
            shutil.copyfile(bridge / "sql.png", screenshot)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "package", type=Path, help="Release DMG, packaged .app executable or AMD64 DEB"
    )
    parser.add_argument("--screenshot", type=Path)
    parser.add_argument("--inside-guest", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    checksum = hashlib.sha256(package.read_bytes()).hexdigest()
    if args.inside_guest:
        with tempfile.TemporaryDirectory(prefix="ds-sqlite-sql-") as directory:
            exercise(
                package,
                Path(directory),
                [sys.executable, "/proof/sqlite-sql-ui.py"],
                args.screenshot,
            )
    elif package.suffix == ".deb":
        linux(package, args.screenshot)
    elif sys.platform == "darwin":
        from mac_mongo_acceptance import package_executable

        with Path(
            "/System/Library/Frameworks/WebKit.framework/Resources/Info.plist"
        ).open("rb") as info:
            print(
                f"macOS {platform.mac_ver()[0]} {platform.machine()}, WebKit {plistlib.load(info)['CFBundleVersion']}",
                flush=True,
            )
        with tempfile.TemporaryDirectory(
            prefix="ds-sqlite-sql-", dir="/private/tmp"
        ) as directory:
            root = Path(directory)
            runner = root / "sqlite-sql-ui"
            subprocess.run(
                [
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
                    str(ROOT / "scripts/macos-sqlite-sql-ui.m"),
                    "-o",
                    str(runner),
                ],
                check=True,
            )
            with package_executable(package) as binary:
                print(
                    "Packaged executable SHA-256 "
                    + hashlib.sha256(binary.read_bytes()).hexdigest(),
                    flush=True,
                )
                exercise(binary, root, [str(runner)], args.screenshot)
    else:
        parser.error(
            "Supply the native Mac package on macOS or a local Debian AMD64 package"
        )
    if hashlib.sha256(package.read_bytes()).hexdigest() != checksum:
        raise RuntimeError("Package changed during SQL acceptance")
    print(
        ("Installed executable SHA-256 " if args.inside_guest else "Package SHA-256 ")
        + checksum,
        flush=True,
    )


if __name__ == "__main__":
    main()
