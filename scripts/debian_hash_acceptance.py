"""Verify the packaged GTK hash field browser and independently observe its field-only reads."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
from uuid import uuid4

from fixtures import key_hash_gui as data
from fixtures.key_browser import REPO, start
from fixtures.key_edit import checkpoint, confirm


def guest(package, fixture, bridge, name):
    linux = REPO / "infrastructure/linux-smoke"
    files = [(package, "app.deb"), (fixture.root / "ca.crt", "ca.crt"), (linux / "hash-fields-deb.sh", "runner.sh")]
    for filename in (
        "hash-fields-ui.py",
        "key-profile-ui.py",
        "key-browser-ui.py",
        "mongo-profile-ui.py",
        "mongo-ui.py",
        "profile-ui.py",
    ):
        files.append((linux / filename, "ui/" + filename))
    for filename in ("key_hash_gui.py", "key_browser.py", "mongo_browse.py"):
        files.append((REPO / "scripts/fixtures" / filename, "scripts/fixtures/" + filename))
    command = [
        "docker",
        "run",
        "--rm",
        "--init",
        "--pull=never",
        "-i",
        "--name",
        name,
        "--platform",
        "linux/amd64",
        "--user",
        "smoketest",
        "--network",
        "container:" + fixture.container,
        "--shm-size=256m",
        "--label",
        "org.datastratum.test=hash-fields-ui",
        "--mount",
        f"type=bind,src={bridge},dst=/capture",
    ]
    for path, target in files:
        command.extend(["--mount", f"type=bind,src={path},dst=/proof/{target},readonly"])
    return [
        *command,
        "datastratum-linux-smoke-env:1.96.1-amd64",
        "timeout",
        "--kill-after=5s",
        "390s",
        "bash",
        "/proof/runner.sh",
        fixture.engine,
        fixture.version,
    ]


def assert_pages(bridge):
    pages = json.loads((bridge / "pages.json").read_text())
    if not 2 <= len(pages) <= 12 or any(len(page) > 256 for page in pages):
        raise RuntimeError("The live multi-batch field scan did not expose the expected bounded pages")
    names = {item for page in pages for item in page}
    expected = {data.field_label(field) for field in [*data.FIELDS, *data.PAGE_FIELDS]}
    if names != expected:
        raise RuntimeError("The complete GTK field traversal differed from the fixture membership")
    return len(pages)


def server_checks(fixture, bridge, child, role, snapshot):
    base = data.totals(fixture)
    expected = []
    denied = {"scan": 0, "read": 0}
    phases = [
        ("inspected", ()),
        ("names", ("scan", b"0")),
        ("pinned", ()),
        ("binary", ("read", data.FIELD)),
        ("empty", ("read", b"")),
        ("utf8", ("read", b"message")),
        ("nil", ("read", data.TRANSIENT)),
        ("read-again", ("read", data.TRANSIENT)),
        ("read-denied", ()),
        ("wrongtype", ("read", data.FIELD)),
        ("scan-denied", ()),
        ("scanned-again", ("scan", b"0")),
        ("oversize", ("read", data.LARGE)),
    ]
    if role == "noinfo":
        phases.extend([("reopened", ()), ("fresh-scan", ("scan", b"0"))])
    phases += [("continued", ("read", data.FIELD)), ("pages", ()), ("name-limit", ("scan", b"0"))]
    for phase, native in phases:
        checkpoint(bridge, child, phase, timeout=100)
        events = snapshot()
        if native:
            expected.append((1, *native))
        if phase in ("scan-denied", "read-denied"):
            operation = phase.split("-")[0]
            command = "hscan" if operation == "scan" else "hget"
            data.assert_log_denial(fixture, role, command)
            denied[operation] += 1
        if phase == "pages":
            pages = assert_pages(bridge)
            extra = events[len(expected) :]
            if len(extra) != pages or not all(
                db == 1 and verb == "scan" and cursor is not None and (cursor == b"0") == (index == 0)
                for index, (db, verb, cursor) in enumerate(extra)
            ):
                raise RuntimeError(
                    "The server did not receive a single field-only continuation per displayed batch"
                )
            expected.extend(extra)
        if events != expected:
            raise RuntimeError(
                f"{phase}: unexpected field command or source; expected {len(expected)}, observed {len(events)}"
            )
        totals = data.totals(fixture)
        delta = {name: count - base[name] for name, count in totals.items()}
        for name, operation in (("hscan", "scan"), ("hget", "read")):
            if delta.pop(name) != sum(verb == operation for _, verb, _ in expected) + denied[operation]:
                raise RuntimeError(f"{phase}: the server's independent {name.upper()} attempt count differs")
        if any(delta.values()):
            raise RuntimeError(f"{phase}: the desktop requested unsolicited hash data or metadata")
        data.mutate(fixture, phase, role)
        confirm(bridge, phase)
        print(
            f"{fixture.engine} {phase}: {len(events)} permitted field commands, "
            f"{sum(denied.values())} proven denials.",
            flush=True,
        )


def exercise(package, fixture, screenshot):
    bridge = fixture.root / "control"
    bridge.mkdir(mode=0o700)
    bridge.chmod(0o777)  # The host fixture root is private to this invocation.
    role = "reader" if fixture.engine == "redis" else "noinfo"
    expires = data.provision(fixture, role)
    with fixture.admin_session() as admin:
        assert admin("HSET", data.KEY, data.FIELD, b"separate database zero") == 1
        zero = admin("DUMP", data.KEY)
    name = "ds-hash-ui-" + uuid4().hex
    with data.observe_wire(fixture) as snapshot, (fixture.root / role).open("rb") as secret:
        child = subprocess.Popen(guest(package, fixture, bridge, name), stdin=secret, cwd=REPO)
        try:
            server_checks(fixture, bridge, child, role, snapshot)
            if child.wait(timeout=60):
                raise RuntimeError("The Debian hash field GUI or its private journal checks failed")
        finally:
            if child.poll() is None:
                (bridge / "abort").touch()
                try:
                    child.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    subprocess.run(["docker", "stop", "-t", "1", name], capture_output=True, timeout=20)
                    child.wait(timeout=10)
    with fixture.admin_session() as admin:
        assert admin("DUMP", data.KEY) == zero
        assert admin("SELECT", 1) == b"OK" and admin("GET", "db-one-only") == b"hidden"
        assert admin("PEXPIRETIME", data.KEY) == expires
        for field, value in {**data.FIELDS, data.TRANSIENT: data.RESTORED}.items():
            assert admin("HGET", data.KEY, field) == value
    if screenshot:
        image = bridge / "hash.png"
        if not image.is_file() or image.stat().st_size < 5000:
            raise RuntimeError("The native hash browser screenshot was unavailable")
        shutil.copyfile(image, screenshot)
    print(
        f"Verified Debian GUI on {fixture.engine} {fixture.version}, saved DB 1 profile, "
        f"package SHA-256 {hashlib.sha256(package.read_bytes()).hexdigest()}."
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--engine", choices=("redis", "valkey"), required=True)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    deb = args.package.resolve(strict=True)
    if deb.suffix != ".deb" or (
        args.screenshot and (args.screenshot.suffix != ".png" or not args.screenshot.parent.is_dir())
    ):
        parser.error("Supply a local AMD64 Debian package and, optionally, a PNG path in an existing directory")
    with (
        tempfile.TemporaryDirectory(prefix="datastratum-hash-gtk-") as temp,
        start(Path(temp), args.engine) as server,
    ):
        exercise(deb, server, args.screenshot)
