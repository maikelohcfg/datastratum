"""Verify a saved Redis or Valkey profile on Debian, with independent server observations."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
from uuid import uuid4

from fixtures.key_browser import REPO, start
from key_browser_acceptance import calls


COMMANDS = ("scan", "type", "pttl", "getrange", "keys", "get")


def read_counts(fixture):
    return tuple(calls(fixture, command) for command in COMMANDS)


def client_databases(fixture, user):
    clients = [dict(item.split(b"=", 1) for item in line.split() if b"=" in item)
               for line in fixture.admin("CLIENT", "LIST", "TYPE", "normal").splitlines()]
    return [row.get(b"db") for row in clients if row.get(b"user") == user.encode()]


def denied_command(fixture, user, command):
    entries = [dict(zip(row[::2], row[1::2])) for row in fixture.admin("ACL", "LOG", "16")]
    return any(row.get(b"username") == user.encode() and row.get(b"object") == command.encode()
               and row.get(b"reason") == b"command" for row in entries)


def observe(fixture, bridge, child, user, initial):
    for phase in ("select-denied", "tested", "saved", "connected", "scanned", "disconnected"):
        deadline = time.monotonic() + 150
        while not (bridge / (phase + ".request")).is_file():
            if child.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError("The actual packaged GUI did not reach " + phase)
            time.sleep(.1)
        counts = tuple(a - b for a, b in zip(read_counts(fixture), initial))
        expected = ((1, 1, 1, 1, 0, 0) if phase == "disconnected" else
                    (1, 0, 0, 0, 0, 0) if phase == "scanned" else (0,) * len(COMMANDS))
        if counts != expected:
            raise RuntimeError(f"Unexpected key command counts at {phase}: {dict(zip(COMMANDS, counts))}")
        connected = phase in ("connected", "scanned")
        deadline = time.monotonic() + 5
        while True:
            databases = client_databases(fixture, user)
            if (connected and databases and set(databases) == {b"1"}) or (not connected and not databases):
                break
            if time.monotonic() >= deadline:
                raise RuntimeError("Unexpected restricted client connection or logical database at " + phase)
            time.sleep(.05)
        if phase == "select-denied":
            if not denied_command(fixture, user, "select"):
                raise RuntimeError("The independent server ACL log did not record the denied SELECT")
            if fixture.admin("ACL", "SETUSER", user, "+select") != b"OK":
                raise RuntimeError("Could not grant SELECT on the isolated fixture")
        if phase == "tested" and user == "ds_noinfo" and not denied_command(fixture, user, "info"):
            raise RuntimeError("The test showed configured identity without a corresponding INFO denial in the server ACL log")
        (bridge / (phase + ".ok")).touch()
        print(f"{fixture.engine} confirmed {phase}, with key command counts {counts} and {len(databases)} live profile clients.", flush=True)


def guest(package, fixture, bridge, name):
    scripts = REPO / "infrastructure/linux-smoke"
    mounts = [(package, "app.deb"), (fixture.root / "ca.crt", "ca.crt"), (fixture.root / "unrelated.crt", "unrelated.crt")]
    for script in ("key-profile-deb.sh", "key-profile-ui.py", "profile-ui.py", "mongo-profile-ui.py", "mongo-ui.py", "key-browser-ui.py"):
        mounts.append((scripts / script, script))
    command = ["docker", "run", "--rm", "--init", "--pull=never", "-i", "--name", name, "--platform", "linux/amd64",
               "--user", "smoketest", "--network", "container:" + fixture.container, "--shm-size=256m",
               "--label", "org.datastratum.test=key-profile-ui", "--mount", f"type=bind,src={bridge},dst=/capture"]
    for path, target in mounts:
        command.extend(["--mount", f"type=bind,src={path},dst=/proof/{target},readonly"])
    return [*command, "datastratum-linux-smoke-env:1.96.1-amd64", "timeout", "--kill-after=5s", "450s",
            "bash", "/proof/key-profile-deb.sh", fixture.engine, fixture.version]


def exercise(fixture, package, screenshot):
    role = "reader" if fixture.engine == "redis" else "noinfo"
    user = "ds_" + role
    bridge = fixture.root / "gui"
    bridge.mkdir(mode=0o700)
    bridge.chmod(0o777)  # Separate container UID, below the fixture's 0700 temporary directory.
    name = "ds-saved-key-ui-" + uuid4().hex
    initial = read_counts(fixture)
    with (fixture.root / role).open("rb") as private_input:
        child = subprocess.Popen(guest(package, fixture, bridge, name), cwd=REPO, stdin=private_input)
    try:
        observe(fixture, bridge, child, user, initial)
        if child.wait(timeout=45) != 0:
            raise RuntimeError("The native profile or private storage checks failed")
    finally:
        if child.poll() is None:
            (bridge / "abort").touch()
            try:
                child.wait(timeout=12)
            except subprocess.TimeoutExpired:
                subprocess.run(["docker", "stop", "-t", "1", name], timeout=16, capture_output=True)
                child.wait(timeout=15)
    if screenshot:
        receipt = bridge / "receipt.png"
        if not receipt.is_file() or receipt.stat().st_size < 5000:
            raise RuntimeError("The native Test receipt screenshot is missing")
        shutil.copyfile(receipt, screenshot)
    identity = "server-reported" if role == "reader" else "configured only after native INFO denial"
    print(f"Verified {fixture.engine} {fixture.version} ({identity}): wrong trust, WRONGPASS, denied SELECT, "
          "out-of-range ERR, Test, Save, normal restart, stored trust and credential, DB 1 scan, exact bytes, "
          "revision-bound discovery, scan and inspection receipts and Disconnect.", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--engine", choices=("redis", "valkey"), required=True)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    capture = args.screenshot.resolve() if args.screenshot else None
    if package.suffix.lower() != ".deb" or capture and (capture.suffix.lower() != ".png" or not capture.parent.is_dir()):
        parser.error("Supply a local Debian package and optionally a PNG path in an existing directory")
    with tempfile.TemporaryDirectory(prefix="datastratum-debian-key-profile-") as directory:
        with start(Path(directory), args.engine) as fixture:
            exercise(fixture, package, capture)
    print("Debian package SHA-256 " + hashlib.sha256(package.read_bytes()).hexdigest())
