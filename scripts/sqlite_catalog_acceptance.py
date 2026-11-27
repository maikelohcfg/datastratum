"""Verify a packaged SQLite catalog through its native picker, workbench and independent database connection."""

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

from sqlite_file_acceptance import ROOT, SMOKE, descriptor_modes
from fixtures.local_files import sqlite_files, verify_sqlite


DDL = """
CREATE TABLE inventory(sku TEXT, warehouse TEXT, on_hand INTEGER NOT NULL, reserved INTEGER,
  available INTEGER GENERATED ALWAYS AS (on_hand - reserved) VIRTUAL,
  label TEXT GENERATED ALWAYS AS (warehouse || '/' || sku) STORED,
  PRIMARY KEY (warehouse,sku)) STRICT, WITHOUT ROWID;
INSERT INTO inventory(sku, warehouse, on_hand, reserved) VALUES ('pkg-private-sku','region',40,2);
CREATE TABLE shipments(id INTEGER PRIMARY KEY AUTOINCREMENT, price DECIMAL(38,18), payload);
CREATE VIEW totals AS SELECT warehouse, sum(available) AS remaining FROM inventory GROUP BY warehouse;
CREATE VIRTUAL TABLE search_inventory USING fts5(product);
CREATE TABLE "storage tag"(plain TEXT);
CREATE TABLE "storage  tag"("unit  label" "WARE  TYPE");
"""
KINDS = {"table": "table", "view": "view", "virtual": "virtual table"}
COLS = ["Ordinary", "Hidden", "Generated · virtual", "Generated · stored"]


def prepare(root):
    state = root / "state"
    state.mkdir(mode=0o700)
    directory = root / "files"
    directory.mkdir()
    sqlite_files(directory)
    path = directory / "inventory.sqlite3"
    (directory / "ecommerce.sqlite3").rename(path)
    with closing(sqlite3.connect(path)) as db:
        db.executescript(DDL)
        db.execute("CREATE TABLE wide_inventory(" + ",".join(f"field_{n:02d} TEXT" for n in range(1, 54)) + ")")
        for n in range(1, 23):
            db.execute(f"CREATE TABLE z_page_{n:02d}(id INTEGER PRIMARY KEY)")
        db.commit()
        version = db.execute("PRAGMA schema_version").fetchone()[0]
        objects = [
            "Inspect " + KINDS[kind] + " " + (name + " · 2 spaces at character 8" if name == "storage  tag" else name)
            for name, kind in db.execute(
                "SELECT name,type FROM pragma_table_list WHERE schema='main' AND type IN ('table','view','virtual') "
                "AND name NOT GLOB 'sqlite_*' ORDER BY name COLLATE BINARY"
            )
        ]
        columns = {}
        for name in ("inventory", "shipments", "totals", "search_inventory", "wide_inventory", "storage  tag"):
            columns[name] = [
                [
                    str(cid + 1),
                    field,
                    declared or "Undeclared",
                    "Yes" if required else "No",
                    f"Position {pk}" if pk else "—",
                    COLS[code],
                ]
                for cid, field, declared, required, pk, code in db.execute(
                    'SELECT cid,name,type,"notnull",pk,hidden FROM pragma_table_xinfo(?,?) ORDER BY cid',
                    (name, "main"),
                )
            ]
        assert columns["inventory"][0][4] == "Position 2" and columns["inventory"][1][4] == "Position 1"
        assert [r[5] for r in columns["inventory"][-2:]] == COLS[2:]
        assert columns["shipments"][0][3:5] == ["No", "Position 1"] and columns["shipments"][2][2] == "Undeclared"
        assert len(objects) == 30 and len(columns["wide_inventory"]) == 53
        assert [r[5] for r in columns["search_inventory"]] == ["Ordinary", "Hidden", "Hidden"]
        assert columns["storage  tag"][0][1:3] == ["unit  label", "WARE  TYPE"]
        assert db.execute("SELECT COUNT(*) FROM pragma_table_list WHERE type='shadow'").fetchone()[0] > 0
    with closing(sqlite3.connect(directory / "empty.sqlite3")) as db:
        db.execute("VACUUM")
    return path, version, objects, columns


def steps(path, version, objects, columns):
    def rows(name, offset=0):
        data = columns[name][offset : offset + 50]
        # Both ends of the wide page plus every exceptional column of the other objects.
        expected = data if len(data) <= 12 else [data[0], data[24], data[-1]]
        return ["rows", len(data), expected]

    open_file = [
        ["press", "New connection"],
        ["press", "SQLite"],
        ["pick", str(path)],
        ["press", "Open database"],
        ["text", "Session open"],
    ]
    flow = [
        *open_file,
        ["press", "Browse objects"],
        ["text", "Objects 1–25"],
        ["objects", objects[:25]],
        ["text", f"Schema version {version}"],
        ["observe", "listed"],
        ["press", "Inspect table inventory"],
        ["text", "Columns 1–6"],
        rows("inventory"),
        ["facts", [["Kind", "Table"], ["STRICT", "Yes"], ["WITHOUT ROWID", "Yes"]]],
        ["screenshot"],
        ["tab", "Connection"],
        ["text", "Session open"],
        ["tab", "Database catalog"],
        rows("inventory"),
    ]
    for kind, name in [("table", "shipments"), ("view", "totals"), ("virtual table", "search_inventory")]:
        flow.extend([["press", "Inspect " + kind + " " + name], rows(name)])
    flow.extend(
        [
            ["spaced", "Inspect table storage  tag · 2 spaces at character 8"],
            rows("storage  tag"),
            ["cell-labels", "unit  label · 2 spaces at character 5", "WARE  TYPE · 2 spaces at character 5"],
            ["press", "Inspect table wide_inventory"],
            ["text", "Columns 1–50"],
            rows("wide_inventory"),
            ["press", "Next columns"],
            ["text", "Columns 51–53"],
            rows("wide_inventory", 50),
            ["press", "Previous columns"],
            ["text", "Columns 1–50"],
            rows("wide_inventory"),
            ["press", "Next objects"],
            ["text", "Objects 26–30"],
            ["text", "Select an object"],
            ["objects", objects[25:]],
            ["press", "Previous objects"],
            ["text", "Objects 1–25"],
            ["objects", objects[:25]],
            ["observe", "change_schema"],
            ["press", "Inspect table shipments"],
            ["text", "Schema changed"],
            ["withdrawn"],
            ["press", "Reload objects"],
            ["text", f"Schema version {version + 1}"],
            ["press", "Inspect table shipments"],
            ["rows", 4, [*columns["shipments"], ["4", "carrier", "TEXT", "No", "—", "Ordinary"]]],
            ["tab", "Connection"],
            ["text", "Session open"],
            ["observe", "change_hidden"],
            ["tab", "Database catalog"],
            ["text", "Schema changed"],
            ["withdrawn"],
            ["press", "Reload objects"],
            ["text", f"Schema version {version + 2}"],
            ["press", "Inspect table shipments"],
            [
                "rows",
                5,
                [["4", "carrier", "TEXT", "No", "—", "Ordinary"], ["5", "tracking", "BLOB", "No", "—", "Ordinary"]],
            ],
            ["observe", "lock"],
            ["press", "Refresh catalog"],
            ["text", "Database is busy"],
            ["text", "SQLITE_BUSY · 5"],
            ["withdrawn"],
            ["observe", "release"],
            ["press", "Retry read"],
            ["text", "Objects 1–25"],
            ["objects", objects[:25]],
            ["observe", "replace_file"],
            ["press", "Refresh catalog"],
            ["text", "File session ended"],
            ["withdrawn"],
            ["press", "Open connection receipt"],
            ["text", "Session closed"],
            ["observe", "retired"],
            ["press", "Choose file again"],
            ["pick", str(path.parent / "empty.sqlite3")],
            ["press", "Open database"],
            ["text", "Session open"],
            ["press", "Browse objects"],
            ["text", "No tables or views"],
            ["objects", []],
            ["tab", "Connection"],
            ["press", "Disconnect"],
            ["text", "Disconnected"],
            ["observe", "finished"],
        ]
    )
    return flow


def exercise(binary, root, runner, screenshot):
    path, version, objects, columns = prepare(root)
    empty = path.parent / "empty.sqlite3"
    initial = hashlib.sha256(path.read_bytes()).digest()
    empty_hash = hashlib.sha256(empty.read_bytes()).digest()
    current = initial
    plan = steps(path, version, objects, columns)
    (root / "steps.json").write_text(json.dumps(plan))
    process = subprocess.Popen(
        [*runner, str(binary), str(root)], env={**os.environ, "DATASTRATUM_STATE_DIR": str(root / "state")}
    )
    old = path.with_suffix(".original")
    with closing(sqlite3.connect(path, timeout=1.0)) as writer:
        try:
            for action in plan:
                if action[0] != "observe":
                    continue
                phase = action[1]
                deadline = time.monotonic() + 140
                while not (root / (phase + ".request")).is_file():
                    if process.poll() is not None or time.monotonic() > deadline:
                        raise RuntimeError("The catalog desktop did not reach " + phase)
                    time.sleep(0.08)
                pid = int((root / "product.pid").read_text())
                original_location = old if phase in ("retired", "finished") else path
                if hashlib.sha256(original_location.read_bytes()).digest() != current:
                    raise RuntimeError("Browsing changed the catalog database at " + phase)
                if phase in ("listed", "change_schema", "change_hidden", "lock", "release", "replace_file") and set(
                    descriptor_modes(pid, path)
                ) != {"r"}:
                    raise RuntimeError("The catalog did not keep the read-only file handle")
                if phase in ("change_schema", "change_hidden"):
                    statement, expected_version = (
                        ("ALTER TABLE shipments ADD COLUMN carrier TEXT", version + 1)
                        if phase == "change_schema"
                        else ("ALTER TABLE shipments ADD COLUMN tracking BLOB", version + 2)
                    )
                    writer.execute(statement)
                    writer.commit()
                    assert writer.execute("PRAGMA schema_version").fetchone() == (expected_version,)
                    assert writer.execute("SELECT available FROM inventory").fetchall() == [(38,)]
                    current = hashlib.sha256(path.read_bytes()).digest()
                    assert current != initial
                elif phase == "lock":
                    writer.execute("BEGIN EXCLUSIVE")
                elif phase == "release":
                    writer.rollback()
                elif phase == "replace_file":
                    path.rename(old)
                    shutil.copyfile(empty, path)
                elif phase == "retired":
                    if descriptor_modes(pid, old) or descriptor_modes(pid, path):
                        raise RuntimeError("The closed catalog retained the former or substitute file")
                elif phase == "finished":
                    if descriptor_modes(pid, empty) or hashlib.sha256(empty.read_bytes()).digest() != empty_hash:
                        raise RuntimeError("Empty catalog changed or stayed open after disconnect")
                    if hashlib.sha256(path.read_bytes()).digest() != empty_hash:
                        raise RuntimeError("The substituted database was changed")
                (root / (phase + ".ok")).touch()
                print(f"{phase}: file bytes and native handle scope confirmed.", flush=True)
            if process.wait(timeout=25):
                raise RuntimeError("The catalog UI checks failed")
        finally:
            if process.poll() is None:
                (root / "abort").touch()
                try:
                    process.wait(timeout=12)
                except subprocess.TimeoutExpired:
                    process.terminate()
                    process.wait(timeout=10)
    verify_sqlite(old)
    if screenshot:
        shutil.copyfile(root / "catalog.png", screenshot)
    print(
        "Two object pages, two column pages, native column and constraint metadata, DDL, lock, retirement and empty catalog passed."
    )


def linux(package, screenshot):
    from debian_mysql_profile_acceptance import GUEST_IMAGE

    with tempfile.TemporaryDirectory(prefix="ds-catalog-proof-") as directory:
        bridge = Path(directory).resolve()
        bridge.chmod(0o777)
        mounts = [
            (package, "app.deb"),
            (Path(__file__).resolve(), "sqlite_catalog_acceptance.py"),
            (ROOT / "scripts/sqlite_file_acceptance.py", "sqlite_file_acceptance.py"),
            (ROOT / "scripts/fixtures/local_files.py", "fixtures/local_files.py"),
        ]
        mounts.extend(
            (SMOKE / name, name)
            for name in ("sqlite-catalog-deb.sh", "sqlite-catalog-ui.py", "sqlite-file-ui.py", "profile-ui.py")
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
            command.extend(["--mount", f"type=bind,src={source},dst=/proof/{name},readonly"])
        subprocess.run(
            [*command, GUEST_IMAGE, "timeout", "--kill-after=5s", "450s", "bash", "/proof/sqlite-catalog-deb.sh"],
            check=True,
        )
        if screenshot:
            shutil.copyfile(bridge / "catalog.png", screenshot)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path, help="Release DMG, packaged .app executable or AMD64 DEB")
    parser.add_argument("--screenshot", type=Path)
    parser.add_argument("--inside-guest", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    checksum = hashlib.sha256(package.read_bytes()).hexdigest()
    if args.inside_guest:
        with tempfile.TemporaryDirectory(prefix="ds-catalog-") as directory:
            exercise(package, Path(directory), [sys.executable, "/proof/sqlite-catalog-ui.py"], args.screenshot)
    elif package.suffix == ".deb":
        linux(package, args.screenshot)
    elif sys.platform == "darwin":
        from mac_mongo_acceptance import package_executable

        with Path("/System/Library/Frameworks/WebKit.framework/Resources/Info.plist").open("rb") as info:
            print(
                f"macOS {platform.mac_ver()[0]} {platform.machine()}, WebKit {plistlib.load(info)['CFBundleVersion']}",
                flush=True,
            )
        with tempfile.TemporaryDirectory(prefix="ds-catalog-", dir="/private/tmp") as directory:
            root = Path(directory)
            runner = root / "catalog-ui"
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
                    str(ROOT / "scripts/macos-sqlite-catalog-ui.m"),
                    "-o",
                    str(runner),
                ],
                check=True,
            )
            with package_executable(package) as binary:
                exercise(binary, root, [str(runner)], args.screenshot)
    else:
        parser.error("Supply the native Mac package on macOS or a local Debian AMD64 package")
    if hashlib.sha256(package.read_bytes()).hexdigest() != checksum:
        raise RuntimeError("Package changed during catalog acceptance")
    print(("Installed executable SHA-256 " if args.inside_guest else "Package SHA-256 ") + checksum, flush=True)


if __name__ == "__main__":
    main()
