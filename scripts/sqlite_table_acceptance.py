"""Open Table Data from the packaged SQLite catalog and compare each reviewed write with the file."""

from contextlib import closing
import hashlib
import json
import os
import shutil
import sqlite3
import subprocess
import time

from fixtures.local_files import sqlite_files, verify_sqlite
from sqlite_file_acceptance import SQLITE_VERSION, descriptor_modes

BASE = 9007199254740993
READ = "SELECT sequence, typeof(sequence), notes, typeof(notes), hex(payload) FROM device_events WHERE id=1042"


def prepare(root):
    (root / "state").mkdir(mode=0o700)
    folder = root / "files"
    folder.mkdir()
    sqlite_files(folder)
    path = folder / "ecommerce.sqlite3"
    with closing(sqlite3.connect(path)) as db:
        db.executescript("""
            CREATE TABLE device_events(id INTEGER PRIMARY KEY, device TEXT NOT NULL, sequence, payload BLOB, notes TEXT);
            CREATE TABLE device_totals(site TEXT NOT NULL, device TEXT NOT NULL, pulses INTEGER NOT NULL,
                PRIMARY KEY(site,device)) WITHOUT ROWID;
            CREATE VIEW event_feed AS SELECT * FROM device_events;
            INSERT INTO device_totals VALUES('north','gateway-04',711),('west','gateway-04',916);
        """)
        rows = [
            (1042, "gateway-04", BASE, bytes.fromhex("00FFAB"), None),
            (1043, "gateway-11", "000184", b"", ""),
            (1044, "gateway-04", BASE + 2, bytes.fromhex("CAFE"), "Resumed"),
            (1045, "gateway-08", 184, bytes.fromhex("02"), None),
            (1046, "gateway-11", 184.5, bytes.fromhex("F0"), "Legacy reading"),
        ]
        rows.extend((1042 + i, "gateway-12", i, b"", None) for i in range(5, 30))
        db.executemany("INSERT INTO device_events VALUES(?,?,?,?,?)", rows)
        db.commit()
    return path


def recipe(path):
    def press(name):
        return ["press", name]

    def cell(column, row, storage, value):
        return ["cell", f"{column}, row {row}, {storage} · {value}"]

    def connect(writable):
        return [
            press("New connection"),
            press("SQLite"),
            ["pick", str(path)],
            *([press("Read and write")] if writable else []),
            press("Open database"),
            ["text", SQLITE_VERSION],
            press("Browse objects"),
            press("Inspect table device_events"),
            press("Browse data"),
        ]

    first = cell("sequence", 1, "INTEGER", BASE)

    def edit():
        return [
            ["edit", first[1]],
            ["input", "Edit sequence", str(BASE + 1)],
            press("Stage cell edit"),
        ]

    def disconnect():
        return [["receipt", path.name], press("Disconnect"), ["text", "Disconnected"]]

    return [
        *connect(False),
        first,
        cell("sequence", 2, "TEXT", "000184"),
        cell("sequence", 5, "REAL", "184.5"),
        cell("payload", 1, "BLOB", "0x00FFAB"),
        cell("payload", 2, "BLOB", "0 bytes"),
        cell("notes", 1, "NULL", "NULL"),
        cell("notes", 2, "TEXT", "Empty text"),
        ["inspect", first[1]],
        ["text", str(BASE)],
        press("Done"),
        ["disabled", "Edit cell"],
        press("Next row page"),
        cell("id", 1, "INTEGER", "1067"),
        press("Previous row page"),
        first,
        ["observe", "readonly"],
        *disconnect(),
        ["observe", "closed_read"],
        *connect(True),
        *edit(),
        ["observe", "staged"],
        press("Review changes"),
        ["text", "Review staged changes"],
        ["screenshot"],
        ["observe", "compete"],
        press("Apply 1 change"),
        ["conflict"],
        ["text", "Compare conflicting row"],
        ["observe", "conflict"],
        press("Discard conflicting change"),
        *edit(),
        press("Review changes"),
        ["observe", "hold_reader"],
        press("Apply 1 change"),
        ["rolledback"],
        ["observe", "release_reader"],
        press("Review changes"),
        press("Apply 1 change"),
        cell("sequence", 1, "INTEGER", BASE + 1),
        ["observe", "committed"],
        *disconnect(),
        ["observe", "finished"],
    ]


def exercise(binary, root, runner, screenshot):
    path = prepare(root)
    digest = hashlib.sha256(path.read_bytes()).digest()
    steps = recipe(path)
    (root / "steps.json").write_text(json.dumps(steps))
    proc = subprocess.Popen(
        [*runner, str(binary), str(root)],
        env={**os.environ, "DATASTRATUM_STATE_DIR": str(root / "state")},
    )
    try:
        with closing(
            sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, isolation_level=None)
        ) as observer:
            for _, phase in (step for step in steps if step[0] == "observe"):
                deadline = time.monotonic() + 180
                while not (root / (phase + ".request")).exists():
                    if proc.poll() is not None or time.monotonic() > deadline:
                        raise RuntimeError(
                            "The desktop did not reach the Table Data checkpoint "
                            + phase
                        )
                    time.sleep(0.08)
                modes = set(
                    descriptor_modes(int((root / "product.pid").read_text()), path)
                )
                if phase in ("readonly", "closed_read"):
                    assert modes == ({"r"} if phase == "readonly" else set()), (
                        phase,
                        modes,
                    )
                    assert hashlib.sha256(path.read_bytes()).digest() == digest
                elif phase == "finished":
                    assert not modes, (phase, modes)
                else:
                    assert "u" in modes, (phase, modes)
                if phase == "compete":
                    with closing(sqlite3.connect(path)) as rival:
                        rival.execute("UPDATE device_events SET notes='' WHERE id=1042")
                        rival.commit()
                if phase == "hold_reader":
                    observer.execute("BEGIN")
                value = BASE + 1 if phase in ("committed", "finished") else BASE
                notes = None if phase in ("readonly", "closed_read", "staged") else ""
                expected = (
                    value,
                    "integer",
                    notes,
                    "null" if notes is None else "text",
                    "00FFAB",
                )
                assert observer.execute(READ).fetchone() == expected, (phase, expected)
                assert observer.execute(
                    "SELECT count(*) FROM device_events"
                ).fetchone() == (30,)
                if phase == "release_reader":
                    observer.rollback()
                    assert observer.execute(READ).fetchone() == expected
                print(
                    f"{phase}: independent sequence={value}, notes={notes!r}, modes={sorted(modes)}.",
                    flush=True,
                )
                (root / (phase + ".ok")).touch()
        if proc.wait(timeout=30):
            raise RuntimeError("The Table Data driver did not finish successfully")
    finally:
        if proc.poll() is None:
            (root / "abort").touch()
            try:
                proc.wait(timeout=12)
            except subprocess.TimeoutExpired:
                proc.terminate()
                proc.wait(timeout=10)
    verify_sqlite(path)
    if screenshot:
        shutil.copyfile(root / "table.png", screenshot)
    print("Packaged SQLite Table Data checks passed.", flush=True)


if __name__ == "__main__":
    from local_database_package import run_package

    run_package("table", exercise, __doc__)
