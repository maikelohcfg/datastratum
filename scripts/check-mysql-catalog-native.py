#!/usr/bin/env python3
"""Verify saved-connection catalog paging, metadata fidelity, privileges, deadline and session loss."""

import argparse
import json
import os
from pathlib import Path
import platform
import runpy
import subprocess
import tempfile
import time

from fixtures.mongo_browse import REPO
from fixtures.mysql_catalog import (
    DATABASE,
    NAMES,
    PARTIAL_USER,
    reads,
    remove_gone,
    seed,
)
from fixtures.mysql_profile import start

MATRIX = runpy.run_path(str(REPO / "scripts/check-mysql-profile-native.py"))["MATRIX"]


def read_partial_key(fixture):
    local_cli = (
        ["--ssl-mode=VERIFY_IDENTITY"]
        if fixture.engine == "mysql"
        else ["--ssl-verify-server-cert"]
    )
    # Observe what the restricted account is actually entitled to see for the key,
    # independently, using the official CLI on a verified local TLS connection.
    query = """
SELECT k.ORDINAL_POSITION FROM information_schema.KEY_COLUMN_USAGE k
WHERE k.CONSTRAINT_NAME='PRIMARY' AND k.REFERENCED_TABLE_NAME IS NULL
AND k.TABLE_SCHEMA='datastratum_fixture' AND k.TABLE_NAME='fixture_composite'
AND k.COLUMN_NAME='second_part'
"""
    process = subprocess.run(
        [
            "docker",
            "exec",
            "-i",
            fixture.container,
            "sh",
            "-ec",
            'IFS= read -r MYSQL_PWD; export MYSQL_PWD; exec "$@"',
            "fixture-partial-observer",
            fixture.engine,
            "--no-defaults",
            "--host=127.0.0.1",
            "--ssl-ca=/run/ds-tls/ca.crt",
            *local_cli,
            "--user=" + PARTIAL_USER,
            "--database=" + DATABASE,
            "--batch",
            "--skip-column-names",
        ],
        input=(fixture.root / "reader").read_text() + query + ";\n",
        text=True,
        capture_output=True,
        timeout=8,
    )
    if process.returncode or process.stdout.strip() not in ("", "1"):
        raise RuntimeError(
            "Could not verify the independent restricted key observation"
        )
    return process.stdout.strip()


def check(engine, image, binary):
    with tempfile.TemporaryDirectory(
        prefix="datastratum-catalog-", dir=REPO / "target"
    ) as tmp:
        root = Path(tmp)
        with start(root, engine, image=image) as fixture:
            seed(fixture)
            (root / "names").write_text("\n".join(NAMES))
            (root / "partial-key").write_text(read_partial_key(fixture))
            environment = dict(
                os.environ,
                DS_CATALOG_ROOT=tmp,
                DS_CATALOG_PORT=str(fixture.port),
                DS_CATALOG_FAMILY=engine,
            )
            with subprocess.Popen(
                [binary, "--ignored", "--exact", "catalog_on_admitted_socket"],
                env=environment,
            ) as child:
                paused = False

                def checkpoint(name, action):
                    deadline = time.monotonic() + 50
                    while not (root / name).exists():
                        if child.poll() is not None or time.monotonic() > deadline:
                            raise RuntimeError("Native catalog stopped before " + name)
                        time.sleep(0.08)
                    action()
                    (root / (name + ".ok")).touch()

                try:

                    def admitted():
                        if reads(fixture) or len(fixture.sessions()) != 1:
                            raise RuntimeError(
                                "Catalog queried before Browse or connection was not pinned"
                            )

                    checkpoint("admitted", admitted)
                    original = fixture.sessions()[0]

                    def remove():
                        seen = reads(fixture)
                        if {x for x, _ in seen} != {original} or {
                            kind for _, kind in seen
                        } != {"objects", "columns"}:
                            raise RuntimeError(
                                "Catalog queries did not run on the admitted socket"
                            )
                        remove_gone(fixture)

                    checkpoint("remove", remove)

                    def pause():
                        nonlocal paused
                        subprocess.run(
                            ["docker", "pause", fixture.container],
                            capture_output=True,
                            check=True,
                            timeout=10,
                        )
                        paused = True

                    checkpoint("pause", pause)

                    def resume():
                        nonlocal paused
                        subprocess.run(
                            ["docker", "unpause", fixture.container],
                            capture_output=True,
                            check=True,
                            timeout=10,
                        )
                        paused = False

                    checkpoint("resume", resume)

                    def kill():
                        active = fixture.sessions()
                        if len(active) != 1 or active[0] == original:
                            raise RuntimeError(
                                "Expected one fresh authenticated connection"
                            )
                        fixture.kill(active[0])

                    checkpoint("kill", kill)
                    if child.wait(timeout=20) or fixture.sessions():
                        raise RuntimeError(
                            "Native catalog test failed or a session remained"
                        )
                finally:
                    if paused:
                        subprocess.run(
                            ["docker", "unpause", fixture.container],
                            capture_output=True,
                            timeout=10,
                        )
                    if child.poll() is None:
                        child.kill()
            print(
                f"{engine} {fixture.version} catalog passed on {platform.system()} {platform.machine()}",
                flush=True,
            )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("releases", nargs="*")
    releases = parser.parse_args().releases or list(MATRIX)
    if any(key not in MATRIX for key in releases):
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
            "catalog",
            "--no-run",
            "--message-format=json",
        ],
        cwd=REPO,
        check=True,
        stdout=subprocess.PIPE,
    )
    [binary] = [
        a["executable"]
        for line in compiled.stdout.splitlines()
        if (a := json.loads(line)).get("executable")
        and a["target"]["name"] == "catalog"
    ]
    for key in releases:
        check(*MATRIX[key], binary)
