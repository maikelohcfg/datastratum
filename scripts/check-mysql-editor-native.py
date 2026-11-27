#!/usr/bin/env python3
"""Exercise independent native SQL editors and withhold a real COMMIT acknowledgement."""

import argparse
import json
import os
from pathlib import Path
import platform
import runpy
import secrets
import subprocess
import tempfile
import time

from fixtures.mongo_browse import REPO
from fixtures.mysql_editor import DATABASE, executions, seed
from fixtures.mysql_profile import start
from fixtures.tls_relay import relay

MATRIX = runpy.run_path(str(REPO / "scripts/check-mysql-profile-native.py"))["MATRIX"]


def wait_for(test, child, label):
    deadline = time.monotonic() + 50
    while not test():
        if child.poll() is not None or time.monotonic() > deadline:
            raise RuntimeError("Editor fixture did not reach " + label)
        time.sleep(0.05)


def run(engine, image, binary):
    with tempfile.TemporaryDirectory(
        prefix="datastratum-editor-", dir=REPO / "target"
    ) as tmp:
        root = Path(tmp)
        with (
            start(root, engine, image=image) as fixture,
            relay(fixture.port) as forwarding,
        ):
            seed(fixture)
            env = dict(
                os.environ,
                DS_EDITOR_ROOT=tmp,
                DS_EDITOR_FAMILY=engine,
                DS_EDITOR_PORT=str(fixture.port),
                DS_EDITOR_RELAY_PORT=str(forwarding.server_address[1]),
            )
            with subprocess.Popen(
                [binary, "--ignored", "--exact", "independent_verified_editor"], env=env
            ) as child:
                try:
                    wait_for(
                        lambda: (root / "deny-control").exists(),
                        child,
                        "control denial",
                    )
                    wait_for(
                        lambda: fixture._admin(
                            "SELECT ID FROM information_schema.PROCESSLIST "
                            "WHERE USER='ds_editor_writer' AND INFO LIKE '/*ds_editor_%' AND INFO LIKE '%SLEEP(2)%'"
                        ),
                        child,
                        "the owned denial test query",
                    )
                    fixture._admin(
                        f"ALTER USER 'ds_editor_writer'@'%' IDENTIFIED BY '{secrets.token_hex(32)}'"
                    )
                    (root / "deny-control.ok").touch()
                    wait_for(
                        lambda: (root / "restore-control").exists(),
                        child,
                        "successful execution after cancellation denial",
                    )
                    password = (root / "reader").read_text().removesuffix("\n")
                    fixture._admin(
                        f"ALTER USER 'ds_editor_writer'@'%' IDENTIFIED BY '{password}'"
                    )
                    (root / "restore-control.ok").touch()
                    wait_for(
                        lambda: (root / "running").exists(),
                        child,
                        "running cancellation",
                    )
                    wait_for(
                        lambda: fixture._admin(
                            "SELECT ID FROM information_schema.PROCESSLIST "
                            "WHERE USER='ds_editor_writer' AND INFO LIKE '/*ds_editor_%' AND INFO LIKE '%SLEEP(30)%'"
                        ),
                        child,
                        "the owned SQL execution",
                    )
                    (root / "running.ok").touch()
                    wait_for(
                        lambda: (root / "ready-commit").exists(),
                        child,
                        "prepared transaction",
                    )
                    forwarding.allow_replies.clear()
                    (root / "ready-commit.ok").touch()
                    wait_for(
                        lambda: forwarding.reply_held.is_set(),
                        child,
                        "held encrypted acknowledgement",
                    )
                    wait_for(
                        lambda: (
                            fixture._admin(
                                f"SELECT amount FROM {DATABASE}.editor_ledger WHERE id=1"
                            )
                            == ["11"]
                        ),
                        child,
                        "independent read of committed data",
                    )
                    forwarding.cut()
                    if child.wait(timeout=25):
                        raise RuntimeError("Native editor checks failed")
                    issued = executions(fixture)
                    if sum(sql == "COMMIT" for _, sql in issued) != 1 or any(
                        "amount=777" in sql or "amount=999" in sql for _, sql in issued
                    ):
                        raise RuntimeError(
                            "A forbidden statement was issued or a write was replayed"
                        )
                finally:
                    forwarding.cut()
                    if child.poll() is None:
                        child.kill()
            print(
                f"{engine} {fixture.version} native editor passed on {platform.system()} {platform.machine()}.",
                flush=True,
            )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("releases", nargs="*")
    releases = parser.parse_args().releases or list(MATRIX)
    if any(k not in MATRIX for k in releases):
        parser.error("choose from " + ", ".join(MATRIX))
    compiled = subprocess.run(
        [
            "cargo",
            "test",
            "--locked",
            "--offline",
            "-p",
            "datastratum-mysql",
            "--test",
            "editor",
            "--no-run",
            "--message-format=json",
        ],
        cwd=REPO,
        check=True,
        stdout=subprocess.PIPE,
    )
    [binary] = [
        a["executable"]
        for raw in compiled.stdout.splitlines()
        if (a := json.loads(raw)).get("executable") and a["target"]["name"] == "editor"
    ]
    for k in releases:
        run(*MATRIX[k], binary)
