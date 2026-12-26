"""Operate the mounted Mac hash browser and independently count its field reads."""

import argparse
import base64
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from fixtures import key_hash_gui as h
from fixtures.key_browser import REPO, start
from key_browser_acceptance import option
from mac_mongo_acceptance import package_executable


def recipe(reported):
    steps = [
        ["press", "Browse keys"],
        ["select", option(h.KEY)],
        ["press", "Browse fields"],
        ["text", "Select a field"],
        ["press", "Source"],
        ["text", "Hash source"],
        ["text", h.KEY.hex(" ").upper()],
        ["text", "reported" if reported else "configured only"],
        ["press", "Close"],
        ["checkpoint", "names"],
        ["select", option(h.FIELD)],
        ["text", h.VALUE.hex(" ").upper()],
        ["disabled", "UTF-8"],
        ["screenshot"],
        ["press", "Base64"],
        ["text", base64.b64encode(h.VALUE).decode()],
        ["select", "Empty field name, 0 bytes"],
        ["text", "Empty value · 0 bytes"],
        ["checkpoint", "empty"],
        ["select", option(h.TRANSIENT)],
        ["text", "No value returned · nil"],
        ["select", option(h.LARGE)],
        ["text", "Value exceeds the preview limit"],
        ["text", "4,097 bytes"],
        ["checkpoint", "large"],
    ]
    if reported:
        steps.extend([["select", option(h.FIELD)], ["text", h.VALUE.hex(" ").upper()]])
    else:
        steps.extend(
            [
                ["press", "Reopen key session"],
                ["text", "Start a fresh field scan"],
                ["checkpoint", "reopened"],
                ["press", "Start field scan"],
                ["text", "Select a field"],
                ["select", option(h.FIELD)],
                ["text", h.VALUE.hex(" ").upper()],
            ]
        )
    return steps + [["checkpoint", "finished"]]


def exercise(app, fixture, screenshot):
    reported = fixture.engine == "redis"
    role = "reader" if reported else "noinfo"
    # The environment launcher opens DB 0. This fresh private instance keeps the
    # ordinary fixture's keys in DB 4 and exposes precisely the hash under test.
    assert fixture.admin("SWAPDB", 0, 4) == b"OK"
    expiry = h.provision(fixture, role, 0)
    gui = fixture.root / "gui"
    gui.mkdir(mode=0o700)
    (gui / "steps.json").write_text(json.dumps(recipe(reported)))
    env = {
        **os.environ,
        **fixture.env(role),
        "DATASTRATUM_STATE_DIR": str(fixture.root / "state"),
        "DS_PROOF_KEY_DIRECTORY": str(gui),
        "DATASTRATUM_ENVIRONMENT": "Development",
        "DATASTRATUM_CONNECTION_NAME": fixture.engine.capitalize() + " hash fixture",
    }
    scan = (0, "scan", b"0")
    binary = (0, "read", h.FIELD)
    before = [
        scan,
        binary,
        (0, "read", b""),
        (0, "read", h.TRANSIENT),
        (0, "read", h.LARGE),
    ]
    phases = {"names": [scan], "empty": before[:3], "large": before}
    if not reported:
        phases["reopened"] = before
    phases["finished"] = before + ([] if reported else [scan]) + [binary]
    with h.observe_wire(fixture) as snapshot:
        child = subprocess.Popen(
            [
                "bash",
                "scripts/macos-sql-ui.sh",
                str(app),
                "--keys-" + fixture.engine,
                "--screenshot",
                str(screenshot or gui / "field.png"),
            ],
            env=env,
            cwd=REPO,
        )
        try:
            for name, expected in phases.items():
                deadline = time.monotonic() + 70
                while not (gui / (name + ".request")).is_file():
                    if child.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError(
                            "Packaged hash browser did not reach " + name
                        )
                    time.sleep(0.08)
                assert snapshot() == expected, name
                assert fixture.admin("PEXPIRETIME", h.KEY) == expiry, name
                if name == "empty":
                    assert fixture.admin("HDEL", h.KEY, h.TRANSIENT) == 1
                (gui / (name + ".ok")).touch()
            if child.wait(timeout=35):
                raise RuntimeError("Packaged editor exited unsuccessfully")
        finally:
            if child.poll() is None:
                (gui / "abort").touch()
                try:
                    child.wait(timeout=12)
                except subprocess.TimeoutExpired:
                    child.terminate()
                    child.wait(timeout=10)
    print(
        f"{fixture.engine} {fixture.version}: mounted Mac app passed exact binary fields, nil, empty, 4097-byte limit and session disposition.",
        flush=True,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("engine", choices=("redis", "valkey"))
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    with (
        package_executable(args.package.resolve(strict=True)) as app,
        tempfile.TemporaryDirectory(prefix="datastratum-hash-mac-") as tmp,
    ):
        with start(Path(tmp), args.engine) as fixture:
            exercise(
                app, fixture, args.screenshot.resolve() if args.screenshot else None
            )
