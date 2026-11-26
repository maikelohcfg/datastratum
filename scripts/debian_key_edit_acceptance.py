"""Drive a packaged Debian guarded string editor and independently check the real Redis or Valkey server."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile
from uuid import uuid4

from fixtures import key_edit as edit
from fixtures.key_browser import REPO, start


def guest(package, fixture, bridge, container, mode):
    root = REPO / "infrastructure/linux-smoke"
    mounted = [(package, "app.deb"), (fixture.root / "ca.crt", "ca.crt"), (root / "key-edit-deb.sh", "runner.sh")]
    for script in (
        "key-edit-ui.py",
        "key-profile-ui.py",
        "key-browser-ui.py",
        "mongo-profile-ui.py",
        "mongo-ui.py",
        "profile-ui.py",
    ):
        mounted.append((root / script, "ui/" + script))
    for script in (
        "fixtures/key_edit.py",
        "fixtures/key_browser.py",
        "fixtures/mongo_browse.py",
        "check-key-string-edit-native.py",
    ):
        mounted.append((REPO / "scripts" / script, "scripts/" + script))
    if mode == "unknown":
        # Only the disposable server leaf is needed to withhold its one response.
        # Its read-only mount is accessible to the GTK user in this private guest.
        leaf = fixture.root / "guest-leaf.key"
        shutil.copyfile(fixture.root / "server.key", leaf)
        leaf.chmod(0o644)
        mounted.extend([(leaf, "relay/server.key"), (fixture.root / "server.crt", "relay/server.crt")])
    command = [
        "docker",
        "run",
        "--rm",
        "--init",
        "--pull=never",
        "-i",
        "--name",
        container,
        "--platform",
        "linux/amd64",
        "--user",
        "smoketest",
        "--network",
        "container:" + fixture.container,
        "--shm-size=256m",
        "--label",
        "org.datastratum.test=key-edit-ui",
        "--mount",
        f"type=bind,src={bridge},dst=/capture",
    ]
    for path, name in mounted:
        command.extend(["--mount", f"type=bind,src={path},dst=/proof/{name},readonly"])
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
        mode,
    ]


def check_server(fixture, child, bridge, mode, expiry, initial, role):
    # EXEC counts include atomic, read-only TYPE/GETRANGE snapshots. Only
    # the rival and one explicit replacement change the successful SET count.
    phases = (
        [
            ("original-reviewed", edit.ORIGINAL, (0, 0)),
            ("conflict", edit.RIVAL, (0, 1)),
            ("rebased-reviewed", edit.RIVAL, (1, 1)),
            ("applied", edit.PROPOSED, (2, 2)),
            ("deny-watch", edit.PROPOSED, (3, 2)),
            ("denied", edit.PROPOSED, (3, 2)),
        ]
        if mode == "guarded"
        else [
            ("drop-exec-reply", edit.ORIGINAL, (0, 0)),
            ("unknown", edit.UNCERTAIN, (1, 1)),
            ("verified", edit.UNCERTAIN, (2, 1)),
        ]
    )
    for phase, value, expected in phases:
        edit.checkpoint(bridge, child, phase)
        edit.observed(fixture, expiry, value)
        measured = tuple(a - b for a, b in zip(edit.counts(fixture), initial))
        if measured != expected:
            raise RuntimeError(f"{phase} expected {expected} EXEC/SET, observed {measured}")
        if phase == "original-reviewed":
            edit.compete(fixture)
        elif phase == "deny-watch":
            assert fixture.admin("ACL", "SETUSER", "ds_" + role, "-watch") == b"OK"
        edit.confirm(bridge, phase)
        print(
            f"{fixture.engine} {phase}: preserved exact DB 1 bytes/expiry, unaffected sibling and DB 0; "
            f"{measured[0]} EXEC, {measured[1]} SET since setup.",
            flush=True,
        )


def exercise(package, fixture, mode, screenshot, failure_screenshot):
    bridge = fixture.root / "control"
    bridge.mkdir(mode=0o700)
    bridge.chmod(0o777)  # Multiple UIDs; the host fixture's outer directory is 0700.
    role = "noinfo" if fixture.engine == "valkey" else "reader"
    expiry = edit.provision(fixture, role)
    initial = edit.counts(fixture)
    name = "ds-key-edit-ui-" + uuid4().hex
    with (fixture.root / role).open("rb") as secret:
        child = subprocess.Popen(guest(package, fixture, bridge, name, mode), stdin=secret, cwd=REPO)
    try:
        check_server(fixture, child, bridge, mode, expiry, initial, role)
        if child.wait(timeout=55):
            raise RuntimeError("The isolated native GTK editor did not complete its journal checks")
    except Exception:
        if failure_screenshot and (bridge / "review.png").is_file():
            shutil.copyfile(bridge / "review.png", failure_screenshot)
        raise
    finally:
        if child.poll() is None:
            (bridge / "abort").touch()
            try:
                child.wait(timeout=12)
            except subprocess.TimeoutExpired:
                subprocess.run(["docker", "stop", "-t", "1", name], capture_output=True, timeout=20)
                child.wait(timeout=12)
    if screenshot:
        png = bridge / ("review.png" if mode == "guarded" else "verification.png")
        if not png.is_file() or png.stat().st_size < 5000:
            raise RuntimeError("The actual native edit screenshot was not captured")
        shutil.copyfile(png, screenshot)
    print(
        f"Verified {fixture.engine} {fixture.version} {mode}: normal saved-profile connection, exact native string editing, "
        "private journal and independent server evidence.",
        flush=True,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--engine", choices=("redis", "valkey"), required=True)
    parser.add_argument("--case", choices=("all", "guarded", "unknown"), default="all")
    parser.add_argument("--review-screenshot", type=Path)
    parser.add_argument("--verification-screenshot", type=Path)
    parser.add_argument(
        "--failure-screenshot", type=Path, help="Keep the review pane from a failed run for diagnosis"
    )
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    if package.suffix != ".deb":
        parser.error("Supply the local amd64 Debian package")
    for mode in ("guarded", "unknown") if args.case == "all" else (args.case,):
        image = args.review_screenshot if mode == "guarded" else args.verification_screenshot
        if any(
            path.suffix != ".png" or not path.parent.is_dir() for path in (image, args.failure_screenshot) if path
        ):
            parser.error("Supply a PNG in an existing directory")
        with tempfile.TemporaryDirectory(prefix="datastratum-debian-key-edit-") as directory:
            with start(Path(directory), args.engine) as fixture:
                exercise(package, fixture, mode, image, args.failure_screenshot)
    print("Verified Debian package SHA-256 " + hashlib.sha256(package.read_bytes()).hexdigest())
