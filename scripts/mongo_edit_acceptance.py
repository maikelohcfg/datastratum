"""Exercise a real packaged MongoDB document editor and attest each Apply at the independent database."""

import argparse
from contextlib import nullcontext
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import time
from uuid import uuid4

from fixtures.mongo_browse import AUTH_DATABASE, DATABASE, MARKER, REPO, start
from fixtures.mongo_edit import (COMPETING, ORIGINAL, PROPOSED, SIBLING, UNCERTAIN, WRITER, assert_documents,
                                capture, change_sibling, compete, lose_write_concern, provision, revoke_update,
                                start_update_count, updates, writer_env)
from mac_mongo_acceptance import package_executable


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def inspect_audit(path, expected_profile, secrets):
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as journal:
        writes = journal.execute("""
            SELECT o.connection_id,o.revision,o.session_id,o.state,e.affected_rows,o.rowid
            FROM operation o JOIN event e ON e.operation_id=o.id AND e.state=o.state
            WHERE o.actor='desktop' AND o.action='document_edit' ORDER BY o.rowid
        """).fetchall()
        reads = journal.execute("""
            SELECT connection_id,revision,session_id,state,rowid FROM operation
            WHERE actor='desktop' AND action='document_verify' ORDER BY rowid
        """).fetchall()
    check([(r[3], r[4]) for r in writes] == [("completed", "0"), ("completed", "1"),
                                              ("outcome_unknown", None), ("failed", None)],
          "The four reviewed submissions did not retain exact terminal states and affected-document counts")
    check(all(tuple(row[:2]) == expected_profile for row in writes + reads), "A native receipt escaped the saved profile revision")
    observed = [row for row in reads if writes[2][5] < row[4] < writes[3][5]]
    check(len(observed) == 1 and observed[0][2] != writes[2][2] and observed[0][3] == "completed",
          "The uncertain submission did not receive exactly one completed verification on a fresh session")
    for file in path.parent.glob(path.name + "*"):
        if file.is_file():
            content = file.read_bytes()
            private = [*secrets, AUTH_DATABASE, DATABASE, WRITER, MARKER, "000000000000000000000001",
                       str(ORIGINAL), str(COMPETING), str(PROPOSED), str(UNCERTAIN), "12345678901234567890.2300"]
            check(not any(marker.encode() in content for marker in private), "The activity journal retained credentials, document or target data")
    return len(writes), len(reads)


def signals(fixture, before, process, bridge, linux):
    # Before each acknowledgement, physical BSON and the server profiler independently witness the GUI action.
    phases = (["stale-reviewed", "stale-refused"] if linux else []) + [
        "first-review", "conflict", "rebased-review", "applied", "uncertain-review", "unknown", "verified", "deny-review", "denied"]
    wide, sibling, expected = ORIGINAL, "ABC", []
    for phase in phases:
        deadline = time.monotonic() + 105
        request = bridge / (phase + ".request")
        while not request.exists():
            check(process.poll() is None, f"The package test exited before {phase}")
            check(time.monotonic() < deadline, f"Timed out waiting for the package to reach {phase}")
            time.sleep(.08)
        if phase == "conflict":
            expected.append([0, 0, None])
        elif phase == "applied":
            wide = PROPOSED
            expected.append([1, 1, None])
        elif phase == "unknown":
            wide = UNCERTAIN
            expected.append([1, 1, None])
        assert_documents(fixture, before, wide, sibling)
        measured = updates(fixture)
        # Unauthorized attempts can be rejected before the profiler creates a document.
        completed = [row for row in measured if row[2] != 13]
        check(completed == expected, f"Unexpected number or effect of writer submissions at {phase}")
        if phase == "first-review":
            compete(fixture)
            wide = COMPETING
        elif phase == "rebased-review":
            change_sibling(fixture)
            sibling = SIBLING
        elif phase == "uncertain-review":
            lose_write_concern(fixture)
        elif phase == "deny-review":
            revoke_update(fixture)
        (bridge / (phase + ".ok")).touch()
        print(f"Verified {phase} against all six raw BSON documents and {len(completed)} server update(s).", flush=True)


def guest_command(package, fixture, bridge, name, screenshot):
    inputs = [(package, "app.deb"), (fixture.root / "ca.crt", "ca.crt")]
    for source in ("mongo-edit-deb.sh", "mongo-edit-ui.py", "mongo-profile-ui.py", "mongo-ui.py", "profile-ui.py"):
        inputs.append((REPO / "infrastructure/linux-smoke" / source, source))
    command = ["docker", "run", "--rm", "--init", "--pull=never", "-i", "--platform", "linux/amd64", "--name", name,
               "--network", f"container:{fixture.container}", "--user", "smoketest", "--shm-size=256m",
               "--label", "org.datastratum.test=mongo-edit-ui", "--mount", f"type=bind,src={bridge},dst=/capture"]
    for source, target in inputs:
        command += ["--mount", f"type=bind,src={source},dst=/proof/{target},readonly"]
    command += ["datastratum-linux-smoke-env:1.96.1-amd64", "timeout", "--kill-after=5s", "430s",
                "bash", "/proof/mongo-edit-deb.sh"]
    if screenshot:
        command.append("/capture/review.png")
    return command


def exercise(package, executable, fixture, screenshot):
    linux = package.suffix.lower() == ".deb"
    bridge = fixture.root / "gui"
    bridge.mkdir(mode=0o700)
    state = fixture.root / "desktop"
    env = os.environ.copy()
    guest = "ds-mongo-document-edit-" + uuid4().hex
    if linux:
        bridge.chmod(0o777)  # The guest UID writes only under the host's private temporary directory.
        command = guest_command(package, fixture, bridge, guest, screenshot)
    else:
        selected = fixture.root / "selected-fixture.pem"
        shutil.copyfile(fixture.root / "ca.crt", selected)
        env.update(writer_env(fixture), DATASTRATUM_STATE_DIR=str(state), DS_PROOF_EDIT_SIGNALS=str(bridge),
                   DS_PROOF_CA_SOURCE=str(selected), DS_PROOF_CA_DIGEST=hashlib.sha256(selected.read_bytes()).hexdigest())
        command = ["bash", "scripts/macos-sql-ui.sh", str(executable), "--mongo-edit"]
        if screenshot:
            command += ["--screenshot", str(bridge / "review.png")]
    before = capture(fixture)
    start_update_count(fixture)
    _, cursors = fixture.cursor_counts()
    process = subprocess.Popen(command, cwd=REPO, env=env, stdin=subprocess.PIPE if linux else subprocess.DEVNULL)
    try:
        if linux:
            process.stdin.write((fixture.root / "writer").read_bytes())
            process.stdin.close()
        signals(fixture, before, process, bridge, linux)
        check(process.wait(timeout=30) == 0, "The package did not finish its native editing workflow")
    finally:
        if process.poll() is None:
            if linux:
                subprocess.run(["docker", "stop", "-t", "1", guest], capture_output=True, timeout=20)
            process.terminate()
            try:
                process.wait(timeout=12)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
    if linux:
        expected = tuple(json.loads((bridge / "profile.json").read_text()))
        audit = bridge / "activity.sqlite"
    else:
        with sqlite3.connect((state / "profiles.sqlite").as_uri() + "?mode=ro", uri=True) as profiles:
            version = profiles.execute("PRAGMA user_version").fetchone()[0]
            common = "connection_profile" if version == 3 else "saved_profile" if version < 6 else "server_profile"
            expected, = profiles.execute(f"SELECT id,revision FROM {common}").fetchall()
        audit = state / "activity.sqlite"
    check(expected[1] == (2 if linux else 1), "A guarded attempt used an unexpected saved profile revision")
    writes, reads = inspect_audit(audit, expected, [fixture.owner, fixture.password.strip(), (fixture.root / "writer").read_text().strip()])
    assert_documents(fixture, before, UNCERTAIN, SIBLING)
    check(fixture.cursor_counts()[1] == cursors, "The package left an open MongoDB cursor")
    if screenshot:
        image = bridge / "review.png"
        check(image.is_file() and image.stat().st_size > 5000, "The native guarded review was not captured")
        shutil.copyfile(image, screenshot)
    print(f"Verified MongoDB {fixture.version}: {writes} native editing receipts, {reads} independent inspection/verification receipt(s), "
          "one accurate conflict, one acknowledged update, one independently observed uncertain update, and a server denial.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path, help="Release macOS DMG or Debian amd64 DEB")
    parser.add_argument("--server", choices=("7.0", "8.0"), default="8.0")
    parser.add_argument("--screenshot", type=Path, help="Capture the real reviewed Int64 comparison as PNG")
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    screenshot = args.screenshot.resolve() if args.screenshot else None
    if package.suffix.lower() not in (".dmg", ".deb") or screenshot and (
            screenshot.suffix.lower() != ".png" or not screenshot.parent.is_dir()):
        parser.error("Supply a release DMG or DEB and optionally a PNG path in an existing directory")
    mount = package_executable(package) if package.suffix.lower() == ".dmg" else nullcontext(None)
    with tempfile.TemporaryDirectory(prefix="datastratum-mongo-edit-") as working, mount as executable:
        with start(Path(working).resolve(), args.server, auth_database=AUTH_DATABASE, edit_faults=True) as fixture:
            provision(fixture)
            exercise(package, executable, fixture, screenshot)
    print("Verified package SHA-256 " + hashlib.sha256(package.read_bytes()).hexdigest() + ".")


if __name__ == "__main__":
    main()
