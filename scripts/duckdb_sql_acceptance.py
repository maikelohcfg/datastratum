"""Exercise the source-bound DuckDB editor in an installed package using disposable local files."""

import ctypes
import hashlib
import json
import multiprocessing
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

from sqlite_file_acceptance import ROOT, descriptor_modes

AGGREGATE = "SELECT SUM(amount) AS total FROM main.type_samples;"
TYPED = "select id,exact_integer,amount,notes from main.type_samples where id >= 1 order by id;"
SCOPES = "\n".join(
    (
        "SELECT COUNT(*) AS records FROM main.type_samples;",
        AGGREGATE,
        "SELECT customer FROM main.type_samples WHERE id = 2;",
    )
)


def page_fixture(runtime, path):
    """Add >1 retained page to the disposable database through the packaged C library."""
    lib = ctypes.CDLL(str(runtime))
    handle = ctypes.c_void_p
    lib.duckdb_open.argtypes = [ctypes.c_char_p, ctypes.POINTER(handle)]
    lib.duckdb_connect.argtypes = [handle, ctypes.POINTER(handle)]
    lib.duckdb_query.argtypes = [handle, ctypes.c_char_p, handle]
    lib.duckdb_disconnect.argtypes = [ctypes.POINTER(handle)]
    lib.duckdb_close.argtypes = [ctypes.POINTER(handle)]
    db, connection = handle(), handle()
    try:
        assert lib.duckdb_open(os.fsencode(path), ctypes.byref(db)) == 0
        assert lib.duckdb_connect(db, ctypes.byref(connection)) == 0
        statement = b"CREATE TABLE page_sample AS SELECT i::INTEGER AS id FROM range(1,302) AS t(i)"
        assert lib.duckdb_query(connection, statement, None) == 0
    finally:
        if connection:
            lib.duckdb_disconnect(ctypes.byref(connection))
        if db:
            lib.duckdb_close(ctypes.byref(db))


def steps(database, parquet):
    def press(name):
        return ["press", name]

    def tab(name):
        return ["tab", name]

    def write(index, query):
        return ["write", index, query]

    def cell(name, row, native_type, value):
        return ["cell", f"{name}, row {row}, {native_type} · {value}"]

    def open_source(path, kind):
        return [
            press("New connection"),
            press("DuckDB"),
            *([press("Parquet file")] if kind == "parquet" else []),
            ["pick", str(path), kind],
            press("Open Parquet" if kind == "parquet" else "Open database"),
        ]

    def close(index):
        return [
            press(f"Close Query {index}"),
            ["text", "Close SQL editor?"],
            press("Close editor"),
        ]

    typed_cells = [
        cell("exact_integer", 1, "BIGINT", "9007199254740993"),
        cell("exact_integer", 2, "BIGINT", "-9007199254740993"),
        cell("amount", 1, "DECIMAL(30,8)", "123456789012345.12345678"),
        cell("amount", 2, "DECIMAL(30,8)", "-0.00000001"),
        cell("notes", 1, "VARCHAR", "NULL"),
        cell("notes", 2, "VARCHAR", "Empty text"),
    ]
    return [
        *open_source(database, "database"),
        ["table", "main.type_samples"],
        press("New query"),
        write(1, TYPED),
        press("Format SQL"),
        ["formatted", 1, TYPED, "type_samples"],
        press("Undo formatting"),
        ["source", 1, TYPED],
        press("Run all"),
        *typed_cells,
        ["observe", "database"],
        write(1, SCOPES),
        ["line", 1, 2],
        press("Run statement"),
        cell("total", 1, "DECIMAL(38,8)", "123456789012345.12345677"),
        ["count", 1],
        ["select-lines", 1, 2],
        press("Run selection"),
        ["count", 2],
        tab("Statement 1 · Completed"),
        cell("records", 1, "BIGINT", "2"),
        press("Run all"),
        ["count", 3],
        tab("Statement 3 · Completed"),
        cell("customer", 1, "VARCHAR", "customer-2"),
        write(1, "SELECT region FROM main.materialized_customers;\n" + AGGREGATE),
        press("Run all"),
        ["text", "Statement 1 · Refused"],
        ["text", "Statement 2 · Not sent"],
        write(1, "SELECT nonexistent FROM main.type_samples;\n" + AGGREGATE),
        press("Run all"),
        ["text", "Statement 1 · Failed"],
        ["text", "Statement 2 · Not sent"],
        press("Connection details"),
        ["table", "main.page_sample"],
        press("New query"),
        write(2, "SELECT id FROM main.page_sample ORDER BY id;"),
        press("Run all"),
        cell("id", 1, "INTEGER", "1"),
        press("Next result page"),
        cell("id", 51, "INTEGER", "51"),
        tab(f"Query 1 · {database.name}"),
        write(1, AGGREGATE),
        press("Run all"),
        cell("total", 1, "DECIMAL(38,8)", "123456789012345.12345677"),
        *close(1),
        tab(f"Query 2 · {database.name}"),
        *close(2),
        press("Connection details"),
        press("Disconnect"),
        ["text", "Disconnected"],
        ["observe", "db_closed"],
        *open_source(parquet, "parquet"),
        press("New query"),
        write(1, TYPED.replace("main.type_samples", "selected_file")),
        press("Run all"),
        *typed_cells,
        ["inspect", typed_cells[0][1], "9007199254740993"],
        press("Close inspector"),
        ["screenshot"],
        ["observe", "replace"],
        press("Run all"),
        press("Open connection receipt"),
        press("Choose file again"),
        ["text", "No file selected"],
        ["observe", "retired"],
        press("Cancel"),
    ]


def exercise(binary, root, runner, screenshot):
    incoming = (
        ROOT / "fixtures/.local/files-duckdb"
        if sys.platform == "darwin"
        else Path("/proof/duckdb-fixtures")
    )
    runtime = (
        binary.parents[1] / "Frameworks/libduckdb.dylib"
        if sys.platform == "darwin"
        else Path("/usr/lib/datastratum/libduckdb.so")
    )
    files = root / "files"
    files.mkdir()
    state = root / "state"
    state.mkdir(mode=0o700)
    database, parquet = (
        files / name for name in ("analytics.duckdb", "samples.parquet")
    )
    for path in (database, parquet):
        shutil.copyfile(incoming / path.name, path)
    # The child releases the packaged library mapping before the disk image is detached.
    prepare = multiprocessing.get_context("spawn").Process(
        target=page_fixture, args=(runtime, database)
    )
    prepare.start()
    prepare.join()
    if prepare.exitcode != 0:
        raise RuntimeError(
            "The packaged DuckDB library could not prepare the paging fixture"
        )
    original = files / "original.parquet"
    hashes = {
        path: hashlib.sha256(path.read_bytes()).digest() for path in (database, parquet)
    }
    actions = steps(database, parquet)
    (root / "steps.json").write_text(json.dumps(actions))
    proc = subprocess.Popen(
        [*runner, str(binary), str(root)],
        env={**os.environ, "DATASTRATUM_STATE_DIR": str(state)},
    )
    try:
        for _, phase in (a for a in actions if a[0] == "observe"):
            deadline = time.monotonic() + 220
            while not (root / (phase + ".request")).exists():
                if proc.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError(
                        "Packaged SQL walkthrough stopped before " + phase
                    )
                time.sleep(0.1)
            pid = int((root / "product.pid").read_text())
            if phase == "database":
                assert set(descriptor_modes(pid, database)) == {"r"}
            elif phase == "db_closed":
                assert not descriptor_modes(pid, database)
            elif phase == "replace":
                assert set(descriptor_modes(pid, parquet)) == {"r"}
                parquet.rename(original)
                shutil.copyfile(original, parquet)
            elif phase == "retired":
                assert not descriptor_modes(pid, original) and not descriptor_modes(
                    pid, parquet
                )
            for path, expected in hashes.items():
                current = original if path == parquet and original.exists() else path
                assert hashlib.sha256(current.read_bytes()).digest() == expected
            print(
                "Independent DuckDB SQL descriptor and content checks passed at "
                + phase,
                flush=True,
            )
            (root / (phase + ".ok")).touch()
        if proc.wait(timeout=35):
            raise RuntimeError("The packaged DuckDB SQL walkthrough failed")
    finally:
        if proc.poll() is None:
            (root / "abort").touch()
            try:
                proc.wait(timeout=8)
            except subprocess.TimeoutExpired:
                proc.terminate()
                proc.wait(timeout=8)
    if screenshot:
        shutil.copyfile(root / "sql.png", screenshot)
    print("Packaged DuckDB SQL workspace checks passed.", flush=True)


if __name__ == "__main__":
    from local_database_package import run_package

    run_package("sql", exercise, __doc__, engine="duckdb")
