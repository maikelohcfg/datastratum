"""Drive the guarded string editor in the mounted macOS app against a disposable server."""

import argparse
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time

from fixtures.key_browser import REPO, start
from key_browser_acceptance import calls, option
from mac_mongo_acceptance import package_executable


KEY = b"ds:edit:mac:\0\xff"
ORIGINAL = b"old\0\xff"
PROPOSED = b"new\x80\0"
COMPETING = b"updated\xff"
HEX = PROPOSED.hex(" ").upper()


def steps():
    return [
        ["press", "Browse keys"], ["select", option(KEY)], ["press", "Edit string…"],
        ["input", "Replacement bytes", "replacement", HEX], ["press", "Stage change"],
        ["press", "Review change"], ["text", "Review string change"],
        ["text", HEX], ["screenshot"], ["checkpoint", "first-review"],
        ["press", "Apply change"], ["text", "Original bytes changed"], ["checkpoint", "conflict"],
        ["press", "Inspect again"], ["press", "Use fresh read for new edit"], ["press", "Stage change"],
        ["press", "Review change"], ["text", COMPETING.hex(" ").upper()], ["checkpoint", "reviewed-again"],
        ["press", "Apply change"], ["text", "String change applied"], ["checkpoint", "applied"],
    ]


def proof(app, fixture, capture):
    role = "noinfo" if fixture.engine == "valkey" else "reader"
    gui, state = fixture.root / "gui", fixture.root / "desktop"
    gui.mkdir(mode=0o700)
    (gui / "steps.json").write_text(json.dumps(steps()))
    # This fixture is new and private to one GUI run. Preserve its seeded dataset
    # in DB 4 and give the visible DB 0 a small set of independently checked keys.
    assert fixture.admin("SWAPDB", 0, 4) == b"OK"
    assert fixture.admin("SET", "ds:catalog:region", "west") == b"OK"
    assert fixture.admin("SET", KEY, ORIGINAL, "PX", 240000) == b"OK"
    expiry = fixture.admin("PEXPIRETIME", KEY)
    assert expiry > 0
    assert fixture.admin("ACL", "SETUSER", "ds_" + role, "resetkeys", "~ds:edit:mac:*",
                         "+watch", "+unwatch", "+multi", "+exec", "+discard", "+set") == b"OK"
    env = {**os.environ, **fixture.env(role), "DATASTRATUM_STATE_DIR": str(state),
           "DS_PROOF_KEY_DIRECTORY": str(gui), "DATASTRATUM_ENVIRONMENT": "Development",
           "DATASTRATUM_CONNECTION_NAME": fixture.engine.capitalize() + " edit fixture"}
    cmd = ["bash", "scripts/macos-sql-ui.sh", str(app), "--keys-" + fixture.engine, "--screenshot", str(capture or gui / "review.png")]
    initial = calls(fixture, "set")
    child = subprocess.Popen(cmd, env=env, cwd=REPO)
    try:
        for phase in ("first-review", "conflict", "reviewed-again", "applied"):
            deadline = time.monotonic() + 85
            while not (gui / (phase + ".request")).exists():
                if child.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("The packaged editor did not reach " + phase)
                time.sleep(.07)
            expected = {"first-review": ORIGINAL, "applied": PROPOSED}.get(phase, COMPETING)
            assert fixture.admin("GET", KEY) == expected
            assert fixture.admin("GET", "ds:catalog:region") == b"west"
            assert fixture.admin("PEXPIRETIME", KEY) == expiry
            assert calls(fixture, "set") - initial == {"first-review": 0, "applied": 2}.get(phase, 1)
            if phase == "first-review":
                assert fixture.admin("SET", KEY, COMPETING, "XX", "KEEPTTL") == b"OK"
            (gui / (phase + ".ok")).touch()
        assert child.wait(timeout=45) == 0
    finally:
        if child.poll() is None:
            (gui / "abort").touch()
            try:
                child.wait(timeout=12)
            except subprocess.TimeoutExpired:
                child.terminate()
                child.wait(timeout=10)
    with sqlite3.connect((state / "activity.sqlite").as_uri() + "?mode=ro", uri=True) as db:
        rows = db.execute("""SELECT o.id,o.session_id,o.state,e.affected_rows FROM operation o
            JOIN event e ON o.id=e.operation_id AND o.state=e.state
            WHERE o.action='key_edit_apply' ORDER BY o.rowid""").fetchall()
        assert len(rows) == 2 and rows[0][0] != rows[1][0] and rows[0][1] == rows[1][1]
        assert [(r[2], str(r[3])) for r in rows] == [("completed", "0"), ("completed", "1")]
    print(f"{fixture.engine} {fixture.version}: guarded byte conflict and explicit fresh review applied one edit; absolute expiry and activity counts passed.", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("engine", choices=["redis", "valkey"])
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    with package_executable(args.package.resolve(strict=True)) as app, tempfile.TemporaryDirectory(prefix="datastratum-key-edit-mac-") as tmp:
        with start(Path(tmp), args.engine) as fixture:
            proof(app, fixture, args.screenshot.resolve() if args.screenshot else None)
