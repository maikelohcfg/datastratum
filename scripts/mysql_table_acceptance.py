"""Drive a saved database through Table Data and independently verify its writes on the fixture."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import sqlite3
import tempfile
import time
from uuid import UUID

from fixtures.mysql_profile import DATABASE, start
from fixtures.mysql_table import WRITER, seed
from mac_mongo_acceptance import package_executable
from mysql_catalog_acceptance import debian, macos

TABLE = "fixture_type_samples"
ORIGINAL = "12345678901234567890.123456789012345678"
PROPOSED = "12345678901234567890.123456789012345679"


def steps():
    first = "exact_value, row 1, " + ORIGINAL
    return [
        ["text", "Session open"],
        ["checkpoint", "connected"],
        ["press", "Browse objects"],
        ["press", "Inspect table " + TABLE],
        ["text", "Open Table Data"],
        ["checkpoint", "selected"],
        ["press", "Open Table Data"],
        ["cell", "unsigned_value, row 1, 18446744073709551615"],
        ["cell", first],
        ["cell", "binary_value, row 1, 0x00FFAB"],
        ["cell", "local_time, row 1, 2024-11-03 01:30:00.123456"],
        ["cell", "notes, row 1, NULL"],
        ["cell", "unsigned_value, row 2, 9007199254740993"],
        ["cell", "exact_value, row 2, -0.000000000000000001"],
        ["cell", "binary_value, row 2, 0 bytes"],
        ["cell", "notes, row 2, Empty string"],
        ["inspect", first],
        ["dialog", "Inspect value", [ORIGINAL]],
        ["press", "Done"],
        ["checkpoint", "opened"],
        ["press", "Next row page"],
        ["cell-value", "id", "26"],
        ["press", "Previous row page"],
        ["cell", first],
        ["checkpoint", "paged"],
        ["edit", first],
        ["dialog", "Edit decimal value", [ORIGINAL]],
        ["input", "Proposed value", PROPOSED],
        ["press", "Stage change"],
        ["text", "Review change"],
        ["checkpoint", "staged"],
        ["press", "Review change"],
        ["dialog", "Review staged change", [ORIGINAL, PROPOSED]],
        ["screenshot"],
        ["disclose", "Comparison and bound values"],
        [
            "dialog",
            "Review staged change",
            ["18446744073709551615", "0x00FFAB", "2024-11-03 01:30:00.123456", "NULL"],
        ],
        ["checkpoint", "reviewed"],  # An independent writer changes only notes here.
        ["press", "Apply 1 change"],
        ["conflict"],
        ["dialog", "Row conflict", [ORIGINAL, PROPOSED, "Empty string"]],
        ["checkpoint", "conflict"],
        ["press", "Use current row as base"],
        ["press", "Review change"],
        ["dialog", "Review staged change", [ORIGINAL, PROPOSED]],
        ["disclose", "Comparison and bound values"],
        [
            "dialog",
            "Review staged change",
            [
                "18446744073709551615",
                "0x00FFAB",
                "2024-11-03 01:30:00.123456",
                "Empty string",
            ],
        ],
        ["checkpoint", "rebased"],
        ["press", "Apply 1 change"],
        ["text", "Change committed"],
        ["cell", "exact_value, row 1, " + PROPOSED],
        ["cell", "notes, row 1, Empty string"],
        ["checkpoint", "committed"],
        ["tab", "Connection"],
        ["press", "Connection profile"],
        ["press", "Disconnect"],
        ["disconnect"],
        ["checkpoint", "disconnected"],
    ]


def statements(fixture):
    records = fixture._admin(
        "SELECT thread_id,HEX(argument) FROM mysql.general_log WHERE command_type IN ('Query','Execute') "
        f"AND SUBSTRING_INDEX(user_host,'[',1)='{WRITER}' ORDER BY event_time,thread_id"
    )
    # The server expands binary prepared bindings in Execute log records. A reversible
    # single-byte decoding keeps their octets intact while matching ASCII SQL markers.
    return [
        (int(thread), bytes.fromhex(argument).decode("latin-1"))
        for thread, argument in (r.split("\t") for r in records)
    ]


def guarded_updates(statements_):
    return [
        (thread, sql)
        for thread, sql in statements_
        if re.match(r"^\s*UPDATE\s", re.sub(r"/\*.*?\*/", " ", sql, flags=re.S), re.I)
    ]


def server_checks(fixture, bridge, child):
    catalog = None
    data = None
    for phase in (
        "connected",
        "selected",
        "opened",
        "paged",
        "staged",
        "reviewed",
        "conflict",
        "rebased",
        "committed",
        "disconnected",
    ):
        signal = bridge / (phase + ".request")
        deadline = time.monotonic() + 150
        while not signal.is_file():
            if child.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError(
                    "The packaged Table Data workflow did not reach " + phase
                )
            time.sleep(0.10)
        records = statements(fixture)
        updates = guarded_updates(records)
        active = fixture.sessions(WRITER)
        page_reads = [
            (thread, sql)
            for thread, sql in records
            if "/* datastratum_table_rows */" in sql
        ]
        expected_pages = {
            "connected": 0,
            "selected": 0,
            "opened": 1,
            "committed": 4,
            "disconnected": 4,
        }.get(phase, 3)
        assert len(page_reads) == expected_pages, f"Unexpected page read at {phase}"
        for marker, phases in (
            (
                "datastratum_table_conflict",
                {"conflict", "rebased", "committed", "disconnected"},
            ),
            ("datastratum_table_committed", {"committed", "disconnected"}),
        ):
            key_reads = [
                (thread, sql) for thread, sql in records if f"/* {marker} */" in sql
            ]
            assert len(key_reads) == int(phase in phases) and all(
                thread == data and "`id` = " in sql for thread, sql in key_reads
            ), f"Missing, repeated or unscoped {marker} read at {phase}"
        if phase == "connected":
            assert len(active) == 1 and len(set(fixture.observations(WRITER))) >= 2, (
                "No separate saved target session"
            )
            [catalog] = active
        if phase in ("connected", "selected"):
            assert active == [catalog] and not page_reads, (
                "A data read or data connection preceded Open Table Data"
            )
        elif phase == "disconnected":
            assert not active, (
                "A workbench or data connection remained after confirmed disconnect"
            )
        else:
            if phase == "opened":
                [data] = [thread for thread in active if thread != catalog]
            assert set(active) == {data, catalog}, (
                "Table Data lost its separate physical session"
            )
            assert page_reads and all(thread == data for thread, _ in page_reads), (
                "Unexpected row-read connection"
            )
        expected = (
            2
            if phase in ("committed", "disconnected")
            else 1
            if phase in ("conflict", "rebased")
            else 0
        )
        if len(updates) != expected or any(thread != data for thread, _ in updates):
            raise RuntimeError(
                f"{phase} expected {expected} reviewed updates on its Data connection; observed "
                f"{[(thread, sql[:72]) for thread, sql in updates]}"
            )
        for _, sql in updates:
            head, separator, guard = sql.partition("WHERE")
            columns = (
                "id",
                "unsigned_value",
                "exact_value",
                "binary_value",
                "local_time",
                "notes",
            )
            assert (
                separator
                and PROPOSED in head
                and ORIGINAL in guard
                and all(f"`{column}`" in guard for column in columns)
            ), (
                "An executed write did not bind the compared fixture row or the reviewed decimal"
            )
        desired = PROPOSED if expected == 2 else ORIGINAL
        notes = "NULL" if expected == 0 else "EMPTY"
        row = fixture._admin(
            f"SELECT exact_value,CASE WHEN notes IS NULL THEN 'NULL' WHEN OCTET_LENGTH(notes)=0 THEN 'EMPTY' "
            f"ELSE 'CHANGED' END,HEX(binary_value),unsigned_value FROM {DATABASE}.{TABLE} WHERE id=1"
        )
        assert row == [f"{desired}\t{notes}\t00FFAB\t18446744073709551615"], (
            f"Incorrect committed row at {phase}"
        )
        if phase == "reviewed":
            fixture._admin(
                f"UPDATE {DATABASE}.{TABLE} SET notes='' WHERE id=1 AND notes IS NULL"
            )
        elif phase in ("conflict", "rebased", "committed", "disconnected"):
            # Count transaction commands following the first reviewed UPDATE. Page browsing may
            # have completed read-only transactions before that point.
            update_index = records.index(updates[0])
            tails = [
                sql.strip().rstrip(";").upper()
                for thread, sql in records[update_index:]
                if thread == data
            ]
            assert "ROLLBACK" in tails, "The conflicted write has no confirmed rollback"
            if expected == 2:
                successful_tail = [
                    sql.strip().rstrip(";").upper()
                    for thread, sql in records[records.index(updates[1]) + 1 :]
                    if thread == data
                ]
                assert "COMMIT" in successful_tail, "The successful write has no COMMIT"
        signal.with_suffix(".ok").touch()
        print(
            f"{phase}: {len(page_reads)} native row pages and {len(updates)} guarded updates",
            flush=True,
        )


def check_receipts(state, fixture):
    with sqlite3.connect(
        (state / "profiles.sqlite").as_uri() + "?mode=ro", uri=True
    ) as db:
        [(owner, revision, engine, user, database)] = db.execute(
            "SELECT id,revision,engine,username,db_name FROM saved_profile"
        )
    assert (revision, engine, user, database) == (1, fixture.engine, WRITER, DATABASE)
    with sqlite3.connect(
        (state / "activity.sqlite").as_uri() + "?mode=ro", uri=True
    ) as db:
        rows = db.execute(
            "SELECT id,connection_id,revision,session_id,actor,action,state FROM operation ORDER BY rowid"
        ).fetchall()
    writes = [r for r in rows if r[5] == "table_apply"]
    assert (
        len(writes) == 2 and writes[-1][6] == "completed" and writes[0][6] == "failed"
    ), writes
    assert len({r[0] for r in rows}) == len(rows)
    assert all(r[1:3] == (owner, revision) and r[4] == "desktop" for r in rows)
    for r in rows:
        UUID(r[0])
        UUID(r[3])
    data_sessions = {r[3] for r in rows if r[5] in ("table_apply", "table_browse")}
    catalog_sessions = {r[3] for r in rows if r[5] == "metadata"}
    assert (
        len(data_sessions) == 1
        and len(catalog_sessions) == 1
        and data_sessions.isdisjoint(catalog_sessions)
    )
    assert not any(r[6] in ("queued", "running", "outcome_unknown") for r in rows)
    leases = state / "activity.sqlite.sessions"
    assert not leases.exists() or not any(
        p.name != "registry.lock" for p in leases.iterdir()
    )
    secret = (fixture.root / "reader").read_bytes().rstrip(b"\n")
    private = [
        x.encode()
        for x in (WRITER, DATABASE, TABLE, ORIGINAL, PROPOSED, "unsigned_value")
    ]
    for file in state.rglob("*"):
        if file.is_file():
            data = file.read_bytes()
            assert secret not in data, "The password appeared in application records"
            if file.name.startswith("activity.sqlite"):
                assert not any(x in data for x in private), (
                    "The journal contains private SQL or row data"
                )
    print(
        f"{len(rows)} scoped journal entries, including two distinct reviewed operations.",
        flush=True,
    )


def exercise(package, fixture, screenshot):
    seed(fixture)
    values = ",".join(
        f"({i},{i},{i},X'01','2024-11-03 01:30:00.000000','page')" for i in range(3, 27)
    )
    fixture._admin(
        f"INSERT INTO {DATABASE}.{TABLE} (id,unsigned_value,exact_value,binary_value,local_time,notes) VALUES {values}"
    )
    bridge = fixture.root / "gui"
    bridge.mkdir(mode=0o700)
    (bridge / "steps.json").write_text(json.dumps(steps()), encoding="utf-8")
    if package.suffix == ".deb":
        bridge.chmod(0o777)
        state = debian(
            package,
            fixture,
            bridge,
            workflow="table",
            observe=server_checks,
            user=WRITER,
        )
    else:
        with package_executable(package) as executable:
            state = macos(
                executable,
                fixture,
                bridge,
                workflow="table",
                observe=server_checks,
                before_restart=lambda f: guarded_updates(statements(f)),
                user=WRITER,
            )
    check_receipts(state, fixture)
    if screenshot:
        shot = bridge / "table.png"
        if not shot.is_file() or shot.stat().st_size < 5000:
            raise RuntimeError(
                "The packaged workbench did not produce its review screenshot"
            )
        shutil.copyfile(shot, screenshot)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--engine", choices=["mysql", "mariadb"], required=True)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    app = (
        package.name == "datastratum-desktop"
        and package.parents[2].name == "DataStratum.app"
    )
    if not app and package.suffix not in (".deb", ".dmg"):
        parser.error("Use a DataStratum.app executable, macOS DMG or amd64 DEB")
    if args.screenshot and (
        args.screenshot.suffix != ".png" or not args.screenshot.parent.is_dir()
    ):
        parser.error("Provide a PNG in an existing directory")
    digest = hashlib.sha256(package.read_bytes()).hexdigest()
    with (
        tempfile.TemporaryDirectory(prefix="datastratum-table-") as tmp,
        start(Path(tmp), args.engine) as fixture,
    ):
        exercise(package, fixture, args.screenshot)
        print(
            f"{fixture.engine} {fixture.version} packaged Table Data passed.",
            flush=True,
        )
    assert hashlib.sha256(package.read_bytes()).hexdigest() == digest, (
        "Package changed during acceptance"
    )
    print(("Application executable" if app else "Package") + " SHA-256 " + digest)
