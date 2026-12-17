"""Exercise local analytics from the command palette in an installed Linux or macOS workbench."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import time

from local_database_package import run_package
from sqlite_file_acceptance import ROOT, descriptor_modes


def walkthrough(database, parquet):
    def press(label):
        return ["press", label]

    def copy(path, kind, *, check_schema=False):
        label = "Choose Parquet file" if kind == "parquet" else "Choose DuckDB database"
        return [
            ["pick", label, str(path), kind],
            *(
                [
                    ["option", "Base table", "main.type_samples"],
                    ["contains", "does not match the saved schema"],
                    ["disabled", "Copy dataset"],
                ]
                if check_schema
                else []
            ),
            *(
                [["option", "Base table", "main.materialized_customers"]]
                if kind == "database"
                else []
            ),
            press("Copy dataset"),
        ]

    def close():
        return [
            press("Close workspace"),
            ["dialog", "Close analytics workspace?", "Close workspace"],
        ]

    return [
        press("Find a command"),
        press("Join DuckDB & Parquet"),
        press("New analytics workspace"),
        *copy(parquet, "parquet"),
        *copy(database, "database"),
        ["enabled", "Run join"],
        ["observe", "move_sources"],
        press("Run join"),
        press("Chart data"),
        ["text", "9007199254740993"],
        ["text", "-9007199254740993"],
        press("Joined rows"),
        ["text", "123456789012345.12345678"],
        ["text", "-0.00000001"],
        ["text", "NULL"],
        ["text", "Empty text"],
        press("SQL"),
        ["contains", "INNER JOIN"],
        press("Chart"),
        ["screenshot"],
        press("Save definition"),
        ["field", "Definition name", "Regional totals"],
        ["dialog", "Save analysis definition", "Save definition"],
        ["text", "Regional totals"],
        *close(),
        ["observe", "closed"],
        ["restart"],
        press("Find a command"),
        press("Join DuckDB & Parquet"),
        press("Regional totals"),
        ["disabled", "Run join"],
        ["observe", "restore_sources"],
        *copy(database, "database", check_schema=True),
        *copy(parquet, "parquet"),
        ["enabled", "Run join"],
        press("Run join"),
        press("Chart data"),
        ["text", "9007199254740993"],
        ["text", "-9007199254740993"],
        *close(),
        ["observe", "finished"],
    ]


def exercise(binary, root, runner, screenshot):
    incoming = (
        ROOT / "fixtures/.local/files-duckdb"
        if sys.platform == "darwin"
        else Path("/proof/duckdb-fixtures")
    )
    files = root / "files"
    files.mkdir()
    state = root / "state"
    state.mkdir(mode=0o700)
    paths = [files / name for name in ("analytics.duckdb", "samples.parquet")]
    for path in paths:
        shutil.copyfile(incoming / path.name, path)
    hashes = {path: hashlib.sha256(path.read_bytes()).digest() for path in paths}
    actions = walkthrough(*paths)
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
                        "Installed analytics walkthrough stopped before " + phase
                    )
                time.sleep(0.1)
            pid = int((root / "product.pid").read_text())
            for path in paths:
                hidden = path.with_name("moved-" + path.name)
                original = path if path.exists() else hidden
                if hashlib.sha256(original.read_bytes()).digest() != hashes[
                    path
                ] or descriptor_modes(pid, original):
                    raise RuntimeError(
                        "The original file changed or its reader stayed open at "
                        + phase
                    )
                if phase == "move_sources":
                    path.rename(hidden)
                elif phase == "restore_sources":
                    hidden.rename(path)
            if phase in ("closed", "finished"):
                with sqlite3.connect(
                    (state / "analytics.sqlite").as_uri() + "?mode=ro", uri=True
                ) as db:
                    definitions = db.execute(
                        "SELECT body, joined_sql, chart_sql, chart_kind FROM definitions WHERE name = ?",
                        ("Regional totals",),
                    ).fetchall()
                if len(definitions) != 1:
                    raise RuntimeError("Expected one durable analysis definition")
                body, joined, chart, chart_kind = definitions[0]
                saved = json.loads(body)
                if not (
                    {item["alias"] for item in saved["inputs"]}
                    == {"samples", "regions"}
                    and saved["config"]
                    == {
                        "leftKey": "id",
                        "rightKey": "id",
                        "group": "region",
                        "measure": "exact_integer",
                    }
                    and "INNER JOIN" in joined
                    and "GROUP BY" in chart
                    and chart_kind == "bar"
                ):
                    raise RuntimeError(
                        "Saved definition differed from the reviewed join and chart"
                    )
                for storage in state.rglob("*"):
                    if storage.is_file():
                        content = storage.read_bytes()
                        for marker in (
                            str(files).encode(),
                            b"samples.parquet",
                            b"analytics.duckdb",
                            b"customer-2",
                            b"123456789012345.12345678",
                        ):
                            if marker in content:
                                raise RuntimeError(
                                    "Private workspace state retained file provenance or a data value"
                                )
            print("Independent file and state checks passed at " + phase, flush=True)
            (root / (phase + ".ok")).touch()
        if proc.wait(timeout=40):
            raise RuntimeError("Installed analytics walkthrough failed")
    finally:
        if proc.poll() is None:
            (root / "abort").touch()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.terminate()
                proc.wait(timeout=10)
    if screenshot:
        shutil.copyfile(root / "analytics.png", screenshot)
    print(f"Installed local analytics passed {len(actions)} actions.", flush=True)


if __name__ == "__main__":
    run_package("analytics", exercise, __doc__, engine="duckdb")
