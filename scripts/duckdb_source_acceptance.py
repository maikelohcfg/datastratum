"""Exercise both DuckDB source flows in a packaged desktop using disposable native fixtures."""

import ctypes
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

from sqlite_file_acceptance import ROOT, descriptor_modes


def steps(database, parquet, bad):
    def press(name):
        return ["press", name]

    def start():
        return [press("New connection"), press("DuckDB"), ["text", "Open local source"]]

    def cells():
        return [
            ["cell", "exact_integer, row 1, BIGINT · 9007199254740993"],
            ["cell", "exact_integer, row 2, BIGINT · -9007199254740993"],
            ["cell", "amount, row 1, DECIMAL(30,8) · 123456789012345.12345678"],
            ["cell", "amount, row 2, DECIMAL(30,8) · -0.00000001"],
            ["cell", "notes, row 1, VARCHAR · NULL"],
            ["cell", "notes, row 2, VARCHAR · Empty text"],
        ]

    return [
        *start(),
        ["pick", "Choose file…", str(database), "database"],
        ["pick", "Choose another…", str(database), "cancel_database"],
        ["text", str(database)],
        ["observe", "hold_writer"],
        press("Open database"),
        ["text", "Database is locked"],
        ["observe", "unlock"],
        press("Open database"),
        ["text", "Read-only database"],
        ["text", "Choose a table, then preview its rows."],
        ["observe", "database_open"],
        ["table", "main.type_samples"],
        press("Preview rows"),
        *cells(),
        ["observe", "database_preview"],
        press("Disconnect"),
        ["text", "Disconnected"],
        ["observe", "database_closed"],
        *start(),
        press("Parquet file"),
        ["pick", "Choose file…", str(bad), "parquet"],
        press("Open Parquet"),
        ["text", "Invalid Parquet file"],
        ["pick", "Choose another…", str(parquet), "parquet"],
        press("Open Parquet"),
        ["text", "Selected Parquet file only"],
        ["text", "Preview rows from the selected Parquet file."],
        press("Preview rows"),
        *cells(),
        ["screenshot"],
        ["observe", "replace"],
        press("Refresh preview"),
        ["text", "Session ended"],
        ["observe", "retired"],
        press("Choose file again"),
        ["text", "No file selected"],
        press("Cancel"),
    ]


def hold_writer(lib, database):
    # Keep the writer in a separate process. Closing a second descriptor in the
    # writer's process can release POSIX record locks during a checksum read.
    native = ctypes.CDLL(str(lib))
    native.duckdb_library_version.restype = ctypes.c_char_p
    assert native.duckdb_library_version() == b"v1.4.2"
    native.duckdb_open.argtypes = [ctypes.c_char_p, ctypes.POINTER(ctypes.c_void_p)]
    native.duckdb_close.argtypes = [ctypes.POINTER(ctypes.c_void_p)]
    writer = ctypes.c_void_p()
    assert (
        native.duckdb_open(os.fsencode(database), ctypes.byref(writer)) == 0 and writer
    )
    try:
        print("ready", flush=True)
        sys.stdin.readline()
    finally:
        native.duckdb_close(ctypes.byref(writer))


def exercise(binary, root, runner, screenshot):
    incoming = (
        ROOT / "fixtures/.local/files-duckdb"
        if sys.platform == "darwin"
        else Path("/proof/duckdb-fixtures")
    )
    source = root / "files"
    source.mkdir()
    (root / "state").mkdir(mode=0o700)
    database, parquet = (
        source / name for name in ("analytics.duckdb", "samples.parquet")
    )
    for dest in (database, parquet):
        shutil.copyfile(incoming / dest.name, dest)
    bad = source / "invalid.parquet"
    bad.write_bytes(b"DataStratum disposable invalid fixture\n")
    original = source / "original.parquet"
    original_hash = {
        s: hashlib.sha256(s.read_bytes()).digest() for s in (database, parquet)
    }
    lib = (
        binary.parents[1] / "Frameworks/libduckdb.dylib"
        if sys.platform == "darwin"
        else Path("/usr/lib/datastratum/libduckdb.so")
    )
    writer = None
    actions = steps(database, parquet, bad)
    (root / "steps.json").write_text(json.dumps(actions))
    proc = subprocess.Popen(
        [*runner, str(binary), str(root)],
        env={**os.environ, "DATASTRATUM_STATE_DIR": str(root / "state")},
    )
    try:
        for _, phase in (step for step in actions if step[0] == "observe"):
            deadline = time.monotonic() + 150
            while not (root / (phase + ".request")).exists():
                if proc.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError(
                        "The packaged DuckDB flow stopped before " + phase
                    )
                time.sleep(0.1)
            pid = int((root / "product.pid").read_text())
            if phase == "hold_writer":
                writer = subprocess.Popen(
                    [
                        sys.executable,
                        __file__,
                        "--hold-writer",
                        str(lib),
                        str(database),
                    ],
                    stdin=subprocess.PIPE,
                    stdout=subprocess.PIPE,
                    text=True,
                )
                assert writer.stdout.readline().strip() == "ready"
            elif phase == "unlock":
                writer.communicate(input="done\n", timeout=10)
                assert writer.returncode == 0
                writer = None
            elif phase in ("database_open", "database_preview"):
                assert set(descriptor_modes(pid, database)) == {"r"}
            elif phase == "database_closed":
                assert not descriptor_modes(pid, database)
            elif phase == "replace":
                assert set(descriptor_modes(pid, parquet)) == {"r"}
                parquet.rename(original)
                shutil.copyfile(bad, parquet)
            elif phase == "retired":
                assert not descriptor_modes(pid, original) and not descriptor_modes(
                    pid, parquet
                )
            for path, expected in original_hash.items():
                observed = original if path == parquet and original.exists() else path
                assert hashlib.sha256(observed.read_bytes()).digest() == expected, phase
            print("Independent DuckDB file check passed at " + phase, flush=True)
            (root / (phase + ".ok")).touch()
        if proc.wait(timeout=35):
            raise RuntimeError("Packaged DuckDB walkthrough failed")
    finally:
        if writer and writer.poll() is None:
            writer.communicate(input="done\n", timeout=10)
        if proc.poll() is None:
            (root / "abort").touch()
            try:
                proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                proc.terminate()
                proc.wait(timeout=8)
    if screenshot:
        shutil.copyfile(root / "source.png", screenshot)
    print("Packaged DuckDB local source checks passed.", flush=True)


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--hold-writer":
        hold_writer(sys.argv[2], sys.argv[3])
        sys.exit(0)
    from local_database_package import run_package

    run_package("source", exercise, __doc__, engine="duckdb")
