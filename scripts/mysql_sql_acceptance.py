"""Exercise the real saved-profile MySQL/MariaDB SQL editor in a mounted DMG or Debian package."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import sqlite3
import tempfile
import time
from uuid import UUID

from fixtures.mysql_editor import executions, seed
from fixtures.mysql_profile import DATABASE, USER, start
from mac_mongo_acceptance import package_executable
from mysql_catalog_acceptance import debian, macos


FIRST = "select 101 as first_probe"
SAMPLE = "select unsigned_value,exact_value,binary_value,local_time,notes from fixture_type_samples order by id"
LAST = "select 303 as last_probe"
SOURCE = ";\n".join((FIRST, SAMPLE, LAST)) + ";"
LOCAL = "SET @ds_editor_gui = 7"
READ = "SELECT CAST(@ds_editor_gui AS SIGNED) AS session_value"
PAGED = ("WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<53) "
         "SELECT n AS page_probe FROM seq ORDER BY n")
FAIL = "SELECT (SELECT id FROM fixture_type_samples) AS sql_error_probe"
SLOW = "SELECT amount FROM editor_ledger WHERE SLEEP(30)=0"
UNSENT = "SELECT 404 AS must_stay_unsent"
DECIMAL = "12345678901234567890.123456789012345678"
PHASES = [
    ("connected", []), ("two-drafts", []), ("restored", []),
    ("caret", [(1, LAST)]), ("selection", [(1, FIRST), (1, SAMPLE)]),
    ("all", [(1, FIRST), (1, SAMPLE), (1, LAST)]), ("begin", [(1, "START TRANSACTION")]),
    ("source-variable", [(1, LOCAL), (1, READ)]), ("isolated", [(2, READ)]), ("pages", [(2, PAGED)]),
    ("rollback", [(1, "ROLLBACK")]), ("failed", [(1, FAIL)]), ("running", [(1, SLOW)]),
    ("cancelled", []), ("disconnected", []),
]


def steps():
    out = []
    def add(op, *args):
        out.append([op, *args])
    add("press", "New query")
    add("write", 1, SOURCE)
    add("tab", "Connection")
    add("press", "New query")
    add("write", 2, READ + ";")
    add("checkpoint", "two-drafts")
    add("tab", "Query 1")
    add("source", 1, SOURCE)
    add("press", "Format SQL")
    add("text", "Undo formatting")
    add("formatted", 1, SOURCE)
    add("press", "Undo formatting")
    add("source", 1, SOURCE)
    add("checkpoint", "restored")
    add("end", 1)
    add("text", "Statement 3 of 3")
    add("press", "Run statement")
    add("cell", "last_probe, row 1, 303")
    add("checkpoint", "caret")
    add("select", 1, 2)
    add("text", "Selected lines 1–2")
    add("press", "Run selection")
    add("tab", "Statement 2 · Completed")
    for name in ("unsigned_value, row 1, 18446744073709551615", "unsigned_value, row 2, 9007199254740993",
                 "exact_value, row 1, " + DECIMAL, "exact_value, row 2, -0.000000000000000001",
                 "binary_value, row 1, 0x00FFAB", "binary_value, row 2, 0 bytes",
                 "local_time, row 1, 2024-11-03 01:30:00.123456", "notes, row 1, NULL", "notes, row 2, Empty string"):
        add("cell", name)
    add("inspect", "exact_value, row 1, " + DECIMAL, DECIMAL)
    add("press", "Close inspector")
    add("screenshot")
    add("checkpoint", "selection")
    add("press", "Run all")
    add("tab", "Statement 3 · Completed")
    add("cell", "last_probe, row 1, 303")
    add("checkpoint", "all")
    add("press", "Transaction · Idle")
    add("press", "Start transaction")
    add("text", "Transaction · Open")
    add("checkpoint", "begin")
    add("write", 1, LOCAL + ";\n" + READ + ";")
    add("press", "Run all")
    add("cell", "session_value, row 1, 7")
    add("checkpoint", "source-variable")
    add("tab", "Query 2")
    add("source", 2, READ + ";")
    add("text", "Transaction · Idle")
    add("press", "Run statement")
    add("cell", "session_value, row 1, NULL")
    add("checkpoint", "isolated")
    add("write", 2, PAGED + ";")
    add("press", "Run statement")
    add("cell", "page_probe, row 1, 1")
    add("text", "Rows 1–50 of 53 · Page 1 of 2")
    add("press", "Next result page")
    add("cell", "page_probe, row 53, 53")
    add("text", "Rows 51–53 of 53 · Page 2 of 2")
    add("press", "Previous result page")
    add("cell", "page_probe, row 1, 1")
    add("checkpoint", "pages")
    add("tab", "Query 1")
    add("press", "Transaction · Open")
    add("press", "Rollback transaction")
    add("text", "Transaction · Idle")
    add("checkpoint", "rollback")
    add("write", 1, FAIL + ";\n" + UNSENT + ";")
    add("press", "Run all")
    add("tab", "Statement 1 · Failed")
    add("text", "Statement 2 · Not run")
    add("text", "1242 · SQLSTATE 21000")
    add("text", "A subquery returned more than one row. Check that it returns a single value.")
    add("checkpoint", "failed")
    add("write", 1, SLOW + ";\n" + UNSENT + ";")
    add("press", "Run all")
    add("checkpoint", "running")
    add("press", "Cancel")
    add("tab", "Statement 1 · Cancelled")
    add("text", "Statement 2 · Not run")
    add("text", "1317 · SQLSTATE 70100")
    add("checkpoint", "cancelled")
    add("tab", "Connection")
    add("press", "Connection profile")
    add("press", "Disconnect")
    add("text", "Disconnect this session?")
    add("press", "Disconnect")
    add("text", "Session disconnected")
    add("checkpoint", "disconnected")
    return [["text", "Session open"], ["checkpoint", "connected"], *out]


def server_checks(fixture, bridge, child):
    expected = []
    editor_threads = {}
    for phase, added in PHASES:
        signal = bridge / (phase + ".request")
        deadline = time.monotonic() + 145
        while not signal.exists():
            if child.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError(f"The packaged editor did not reach {phase}. "
                                   f"Verified prior server executions: {len(expected)}")
            time.sleep(.12)
        expected.extend(added)
        observed = executions(fixture)
        if phase == "running":
            # The button acknowledges a native run before its separate socket dispatches.
            # Wait for the marked statement to reach the isolated server before permitting Cancel.
            dispatch_deadline = time.monotonic() + 8
            while len(observed) == len(expected) - 1 and time.monotonic() < dispatch_deadline:
                time.sleep(.1)
                observed = executions(fixture)
        if [sql.strip() for _, sql in observed] != [sql for _, sql in expected]:
            raise RuntimeError(f"{phase} differed from the explicit user submissions: {observed!r}")
        for (wanted, _), (thread, _) in zip(expected, observed):
            if editor_threads.setdefault(wanted, thread) != thread:
                raise RuntimeError("An editor used a different physical connection during its run")
        active = fixture.sessions()
        if phase == "connected" and (len(active) != 1 or len(set(fixture.observations())) < 2):
            raise RuntimeError("Test and the reopened saved connection did not use independent threads")
        if phase == "two-drafts" and len(active) != 3:
            raise RuntimeError("Expected a saved connection plus two separate unsent editor sessions")
        if phase == "isolated" and len(set(editor_threads.values())) != 2:
            raise RuntimeError("Both SQL tabs used the same native database connection")
        if phase == "running":
            [count] = fixture._admin("SELECT COUNT(*) FROM INFORMATION_SCHEMA.PROCESSLIST "
                f"WHERE ID={editor_threads[1]} AND USER='{USER}' AND LOCATE('SLEEP(30)',INFO)>0")
            if count != "1":
                raise RuntimeError("The Cancel action would not target the independently observed active statement")
        if phase == "disconnected" and active:
            raise RuntimeError("The saved connection or an editor thread remained after Disconnect")
        signal.with_suffix(".ok").touch()
        print(f"{phase}: {len(expected)} real user submissions across {len(editor_threads)} executing editors", flush=True)


def check_receipts(state, fixture):
    with sqlite3.connect((state / "profiles.sqlite").as_uri() + "?mode=ro", uri=True) as db:
        [(owner, revision, engine, user, database)] = db.execute("SELECT id,revision,engine,username,db_name FROM server_profile")
    if (revision, engine, user, database) != (1, fixture.engine, USER, DATABASE):
        raise RuntimeError("The journal did not belong to the selected saved profile")
    with sqlite3.connect((state / "activity.sqlite").as_uri() + "?mode=ro", uri=True) as db:
        rows = db.execute("SELECT id,connection_id,revision,session_id,actor,action,state FROM operation ORDER BY rowid").fetchall()
    submitted = [pair for _, items in PHASES for pair in items]
    if len(rows) != len(submitted) or len({row[0] for row in rows}) != len(rows):
        raise RuntimeError(f"Expected {len(submitted)} unique admitted user operations, received {len(rows)}")
    sessions = {}
    for row, (editor, sql) in zip(rows, submitted):
        op, source, rev, lease, actor, action, outcome = row
        UUID(op)
        UUID(lease)
        expected = "cancelled" if sql == SLOW else "failed" if sql == FAIL else "completed"
        if ((source, rev, actor, action, outcome) != (owner, revision, "desktop", "sql", expected)
                or sessions.setdefault(editor, lease) != lease):
            raise RuntimeError(f"Unexpected target, editor, action or outcome for recorded operation {op}")
    if len(set(sessions.values())) != 2:
        raise RuntimeError("Expected a distinct native editor lease for each SQL tab")
    history = state / "query-history.sqlite"
    if history.exists():
        with sqlite3.connect(history.as_uri() + "?mode=ro", uri=True) as db:
            if db.execute("SELECT COUNT(*) FROM entry").fetchone()[0]:
                raise RuntimeError("An editor statement was retained without opting into history")
    secret = (fixture.root / "reader").read_bytes().rstrip(b"\n")
    private = [x.encode() for x in (USER, DATABASE, DECIMAL, "fixture_type_samples", "must_stay_unsent",
                                    "unsigned_value", "sql_error_probe", "ds_editor_gui")]
    for path in state.rglob("*"):
        if path.is_file():
            data = path.read_bytes()
            if secret in data or (path.name.startswith("activity.sqlite") and any(x in data for x in private)):
                raise RuntimeError("Private profile or SQL/result content appeared in application records")
    print(f"{len(rows)} journal receipts on two editor leases; outcomes match the independent execution log.", flush=True)


def exercise(package, fixture, screenshot):
    seed(fixture)
    bridge = fixture.root / "gui"
    bridge.mkdir(mode=0o700)
    (bridge / "steps.json").write_text(json.dumps(steps()), encoding="utf-8")
    if package.suffix == ".deb":
        bridge.chmod(0o777)  # Only the guest bridge is writable by the unprivileged disposable desktop.
        state = debian(package, fixture, bridge, workflow="sql", observe=server_checks)
    else:
        with package_executable(package) as executable:
            state = macos(executable, fixture, bridge, workflow="sql", observe=server_checks, before_restart=executions)
    check_receipts(state, fixture)
    if screenshot:
        shot = bridge / "sql.png"
        if not shot.is_file() or shot.stat().st_size < 5000:
            raise RuntimeError("The packaged SQL result window did not produce a screenshot")
        shutil.copyfile(shot, screenshot)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--engine", choices=["mysql", "mariadb"], required=True)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    app = package.name == "datastratum-desktop" and package.parents[2].name == "DataStratum.app"
    if not app and package.suffix not in (".deb", ".dmg"):
        parser.error("Use a DataStratum.app executable, macOS DMG or amd64 DEB")
    if args.screenshot and (args.screenshot.suffix != ".png" or not args.screenshot.parent.is_dir()):
        parser.error("Use a PNG in an existing directory")
    digest = hashlib.sha256(package.read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory(prefix="datastratum-sql-editor-") as temporary, start(Path(temporary), args.engine) as fixture:
        exercise(package, fixture, args.screenshot)
        print(f"{fixture.engine} {fixture.version} packaged SQL workspace passed.", flush=True)
    if hashlib.sha256(package.read_bytes()).hexdigest() != digest:
        raise RuntimeError("The native package changed during acceptance")
    print(("Application executable" if app else "Package") + " SHA-256 " + digest)
