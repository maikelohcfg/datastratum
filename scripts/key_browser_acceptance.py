"""Exercise the packaged Redis and Valkey key browsers against pinned, restricted TLS servers."""

import argparse
import base64
from contextlib import nullcontext
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import tempfile
import time
from uuid import UUID, uuid4

from fixtures.key_browser import BINARY_KEY, BINARY_VALUE, REPO, start
from mac_mongo_acceptance import package_executable


def option(key):
    escaped = "".join(chr(c) if 32 <= c <= 126 and c != 92 else f"\\x{c:02X}" for c in key)
    return f"{escaped or 'Empty key'}, {len(key)} bytes"


def b64(value):
    return base64.b64encode(value).decode("ascii")


def steps(fixture, original):
    binary = option(BINARY_KEY)
    zero = option(b"")
    value = b64(BINARY_VALUE)
    return [
        ["text", ("Redis" if fixture.engine == "redis" else "Valkey") + " " + fixture.version],
        ["text", "Ready to scan"], ["list", []], ["checkpoint", "ready"], ["press", "Start scan"], ["members", original],
        ["select", binary], ["value", "key-size", "17 bytes"], ["value", "type-reply", "TYPE → string"],
        ["value", "ttl-reply", "PTTL → -1"], ["value", "value-caption", "8 bytes returned"],
        ["press", "Key bytes"], ["value", "raw-hex", BINARY_KEY.hex(" ").upper()], ["value", "raw-base", b64(BINARY_KEY)],
        ["text", BINARY_VALUE.hex(" ").upper()], ["disabled", "UTF-8"], ["press", "Base64"], ["value", "bytes-panel", value],
        ["press", "Hex"], ["text", BINARY_VALUE.hex(" ").upper()], ["screenshot"],
        ["select", zero], ["value", "key-name", "Empty key"], ["value", "key-size", "0 bytes"],
        ["press", "UTF-8"], ["value", "bytes-panel", "empty-key"],
        ["select", option(b"ds:fixture:empty")], ["value", "value-caption", "0 bytes returned"],
        ["select", option(b"ds:fixture:preview")], ["value", "value-caption", "First 4,096 bytes · More bytes observed"],
        ["press", "Base64"], ["value", "bytes-panel", b64(b"p" * 4096)],
        ["select", option(b"ds:fixture:data:000002")], ["value", "type-reply", "TYPE → hash"], ["absent", "bytes-panel"],
        ["select", option(b"ds:fixture:data:000001")], ["positive-ttl"], ["checkpoint", "expire"],
        ["press", "Inspect again"], ["value", "type-reply", "TYPE → none"], ["value", "ttl-reply", "PTTL → -2"],
        ["absent", "bytes-panel"], ["select", binary], ["value", "value-caption", "8 bytes returned"],
        ["checkpoint", "deny-value"], ["press", "Inspect again"], ["value", "type-reply", "TYPE → string"],
        ["value", "ttl-reply", "PTTL → -1"], ["text", "GETRANGE permission denied"], ["value", "value-caption", "Request denied"],
        ["absent", "bytes-panel"], ["checkpoint", "deny-ttl"], ["press", "Inspect again"],
        ["value", "ttl-reply", "PTTL → NOPERM"], ["value", "type-reply", "TYPE → string"],
        ["press", "Base64"], ["value", "bytes-panel", value], ["checkpoint", "deny-type"], ["press", "Inspect again"],
        ["value", "type-reply", "TYPE → NOPERM"], ["value", "ttl-reply", "PTTL → -1"], ["absent", "bytes-panel"],
        ["checkpoint", "populate"], ["press", "Restart scan"], ["batch", 1], ["press", "Scan next"], ["batch", 2],
        ["press", "Restart scan"], ["batch", 1], ["checkpoint", "disconnect"], ["press", "Scan next"],
        ["text", "This key session ended"], ["list", []], ["press", "Open new session"], ["text", "Ready to scan"],
        ["list", []], ["checkpoint", "reopened"], ["press", "Start scan"], ["batch", 1], ["checkpoint", "deny-scan"],
        ["press", "Restart scan"], ["text", "SCAN permission denied"], ["text", "NOPERM"], ["list", []],
    ]


def calls(fixture, command):
    stats = fixture.admin("INFO", "commandstats")
    match = re.search(rb"^cmdstat_" + command.encode() + rb":calls=(\d+),", stats, re.MULTILINE)
    return int(match[1]) if match else 0


def check_receipts(path, fixture):
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
        rows = db.execute("SELECT id,actor,action,connection_id,revision,session_id,state FROM operation ORDER BY rowid").fetchall()
    if not rows or any(r[1] != "desktop" or r[2] not in ("key_scan", "key_inspect") or r[4] != 1 for r in rows):
        raise RuntimeError("Unexpected action or target revision in the private key journal")
    sessions = list(dict.fromkeys(r[5] for r in rows))
    if len(sessions) != 2 or len({r[3] for r in rows}) != 1 or len({r[0] for r in rows}) != len(rows):
        raise RuntimeError("Expected separate operations on one connection and two explicit desktop sessions")
    for r in rows:
        for value in (r[0], r[3], r[5]):
            UUID(value)
    first = [(r[2], r[6]) for r in rows if r[5] == sessions[0]]
    second = [(r[2], r[6]) for r in rows if r[5] == sessions[1]]
    ordinary = [("key_scan", "completed")] + [("key_inspect", "completed")] * 8
    ordinary += [("key_inspect", "failed")] * 3 + [("key_scan", "completed")] * 3
    if first not in (ordinary, ordinary + [("key_scan", "failed")]) or second != [("key_scan", "completed"), ("key_scan", "failed")]:
        raise RuntimeError(f"Unexpected terminal state sequence for the two key sessions: {first}, {second}")
    private = [b"ds_reader", b"127.0.0.1", BINARY_KEY, b"ds:fixture:", b"qa:scan:", b"db-one-only", BINARY_VALUE,
               b64(BINARY_VALUE).encode(), (fixture.root / "reader").read_bytes().strip(), b"empty-key", b"p" * 64]
    for file in path.parent.glob(path.name + "*"):
        if file.is_file() and any(term in file.read_bytes() for term in private):
            raise RuntimeError("The key journal retained a credential, target, key or value")
    return len(rows)


def serve(fixture, bridge, child, scans_before):
    saved_scan_count = None
    populated_count = None
    for phase in ("ready", "expire", "deny-value", "deny-ttl", "deny-type", "populate", "disconnect", "reopened", "deny-scan"):
        deadline = time.monotonic() + 130
        while not (bridge / (phase + ".request")).exists():
            if child.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError("The packaged key browser did not reach " + phase)
            time.sleep(.1)
        if phase == "ready":
            if calls(fixture, "scan") != scans_before:
                raise RuntimeError("The package dispatched SCAN without an explicit first click")
        elif phase == "expire":
            if calls(fixture, "scan") != scans_before + 1:
                raise RuntimeError("Expected exactly one SCAN for the explicit first request")
            if fixture.admin("PEXPIRE", "ds:fixture:data:000001", 1) != 1:
                raise RuntimeError("The explicitly selected fixture key did not accept its expiry")
            while fixture.admin("EXISTS", "ds:fixture:data:000001"):
                if time.monotonic() > deadline:
                    raise RuntimeError("The fixture key did not expire")
                time.sleep(.02)
        elif phase in ("deny-value", "deny-ttl", "deny-type"):
            grants = {"deny-value": ["-getrange"], "deny-ttl": ["+getrange", "-pttl"], "deny-type": ["+pttl", "-type"]}
            if fixture.admin("ACL", "SETUSER", "ds_reader", *grants[phase]) != b"OK":
                raise RuntimeError("Could not limit the disposable read-only fixture grant")
        elif phase == "populate":
            with fixture.admin_session() as call:
                call("ACL", "SETUSER", "ds_reader", "+type")
                for index in range(120):
                    call("SET", f"qa:scan:{index:03d}", b"x")
                if call("DBSIZE") != 129:
                    raise RuntimeError("Expected 129 current fixture keys after the expiry and inserts")
            populated_count = calls(fixture, "scan")
        elif phase == "disconnect":
            saved_scan_count = calls(fixture, "scan")
            if saved_scan_count != populated_count + 3:
                raise RuntimeError("Restart, continue and restart must issue three explicit SCAN commands")
            if fixture.admin("CLIENT", "KILL", "USER", "ds_reader") < 1:
                raise RuntimeError("No package-owned restricted server connection was available to end")
        elif phase == "reopened":
            if calls(fixture, "scan") != saved_scan_count:
                raise RuntimeError("The newly opened session scanned its database before the explicit Start scan")
        else:
            fixture.admin("ACL", "SETUSER", "ds_reader", "-scan")
        (bridge / (phase + ".ok")).touch()
        print(f"{fixture.engine} server confirmed {phase}.", flush=True)


def guest_command(package, fixture, bridge, instance):
    files = [(package, "app.deb"), (fixture.root / "ca.crt", "ca.crt")]
    for name in ("key-browser-deb.sh", "key-browser-ui.py", "profile-ui.py"):
        files.append((REPO / "infrastructure/linux-smoke" / name, name))
    command = ["docker", "run", "--rm", "--init", "-i", "--pull=never", "--platform", "linux/amd64", "--name", instance,
               "--network", "container:" + fixture.container, "--user", "smoketest", "--shm-size=256m",
               "--label", "org.datastratum.test=key-browser-ui", "--mount", f"type=bind,src={bridge},dst=/capture"]
    for path, name in files:
        command.extend(["--mount", f"type=bind,src={path},dst=/proof/{name},readonly"])
    return [*command, "datastratum-linux-smoke-env:1.96.1-amd64", "timeout", "--kill-after=5s", "450s",
            "bash", "/proof/key-browser-deb.sh", fixture.engine]


def exercise(fixture, package, executable, screenshot):
    linux = package.suffix.lower() == ".deb"
    bridge = fixture.root / "gui"
    bridge.mkdir(mode=0o700)
    state = fixture.root / "desktop"
    cursor, keys = fixture.admin("SCAN", 0, "COUNT", 50)
    if cursor != b"0" or len(keys) != 10 or BINARY_KEY not in keys or b"" not in keys or b"db-one-only" in keys:
        raise RuntimeError("Expected the ten fixture keys in database 0")
    (bridge / "steps.json").write_text(json.dumps(steps(fixture, [option(key) for key in keys])))
    # SCAN permits different ordering across independent calls, including
    # during incremental rehashing. Validate visible keys against the stable
    # populated fixture, and verify counts/cursor progression at each click.
    populated = [key for key in keys if key != b"ds:fixture:data:000001"]
    populated.extend(f"qa:scan:{i:03d}".encode() for i in range(120))
    (bridge / "allowed.json").write_text(json.dumps([option(key) for key in populated]))
    initial_scans = calls(fixture, "scan")
    instance = "ds-key-window-" + uuid4().hex
    env = os.environ.copy()
    if linux:
        bridge.chmod(0o777)
        command = guest_command(package, fixture, bridge, instance)
    else:
        env.update(fixture.env(), DATASTRATUM_STATE_DIR=str(state), DS_PROOF_KEY_DIRECTORY=str(bridge))
        command = ["bash", "scripts/macos-sql-ui.sh", str(executable), "--keys-" + fixture.engine,
                   "--screenshot", str(bridge / "keys.png")]
    child = subprocess.Popen(command, cwd=REPO, env=env, stdin=subprocess.PIPE if linux else subprocess.DEVNULL)
    try:
        if linux:
            child.stdin.write((fixture.root / "reader").read_bytes())
            child.stdin.close()
        serve(fixture, bridge, child, initial_scans)
        if child.wait(timeout=55) != 0:
            raise RuntimeError("The actual key browser did not complete the denied scan")
    finally:
        if child.poll() is None:
            (bridge / "abort").touch()
            try:
                child.wait(timeout=20)
            except subprocess.TimeoutExpired:
                if linux:
                    subprocess.run(["docker", "stop", "-t", "1", instance], timeout=20, capture_output=True)
                child.terminate()
                child.wait(timeout=10)
    count = check_receipts((bridge if linux else state) / "activity.sqlite", fixture)
    if fixture.admin("GET", BINARY_KEY) != BINARY_VALUE:
        raise RuntimeError("The reference binary key changed during read-only desktop inspection")
    if screenshot:
        image = bridge / "keys.png"
        if not image.is_file() or image.stat().st_size < 5000:
            raise RuntimeError("No native binary inspector screenshot was captured")
        shutil.copyfile(image, screenshot)
    print(f"Verified {fixture.engine} {fixture.version}: {count} terminal desktop operations on two private leases, "
          "independent native ACL replies, expiry, continued scanning and explicit reconnect.", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--engine", choices=("redis", "valkey"), required=True)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    screenshot = args.screenshot.resolve() if args.screenshot else None
    if package.suffix.lower() not in (".deb", ".dmg") or screenshot and (
            screenshot.suffix.lower() != ".png" or not screenshot.parent.is_dir()):
        parser.error("Supply a local DMG or DEB and optionally a PNG path in an existing directory")
    mount = package_executable(package) if package.suffix.lower() == ".dmg" else nullcontext(None)
    with tempfile.TemporaryDirectory(prefix="datastratum-key-ui-") as tmp, mount as executable:
        with start(Path(tmp), args.engine) as fixture:
            exercise(fixture, package, executable, screenshot)
    print("Verified package SHA-256 " + hashlib.sha256(package.read_bytes()).hexdigest() + ".")


if __name__ == "__main__":
    main()
