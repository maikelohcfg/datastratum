"""Verify installed PostgreSQL–MySQL comparison against private synthetic customer tables."""

import argparse
from collections import Counter
from contextlib import ExitStack
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from customer_transfer_acceptance import desktop_command
from fixtures.customer_comparison import seed_comparison
from fixtures.customer_transfer import MYSQL_DB, ROOT, design, start
from mac_mongo_acceptance import package_executable
from postgres_desktop_fixture import tls


def independent(fixture, root):
    files = [root / "pg.tsv", root / "mysql.tsv"]
    with files[0].open("wb") as stream:
        fixture.source(design["SOURCE"], stream)
    with files[1].open("wb") as stream:
        fixture.target(f"USE {MYSQL_DB}; " + design["DEST"] + " ORDER BY id", stream)
    counts, changes = Counter(), {}

    def read(stream):
        line = stream.readline()
        if not line:
            return None
        key, *values = line.rstrip(b"\n").split(b"\t")
        assert len(values) == 6
        return int(key), values

    with files[0].open("rb") as pg, files[1].open("rb") as mysql:
        a, b = read(pg), read(mysql)
        while a or b:
            if not b or a and a[0] < b[0]:
                counts["source_only"] += 1
                changes[a[0]] = "source_only"
                a = read(pg)
            elif not a or b[0] < a[0]:
                counts["target_only"] += 1
                changes[b[0]] = "target_only"
                b = read(mysql)
            else:
                delta = [i for i, (x, y) in enumerate(zip(a[1], b[1])) if x != y]
                counts["changed" if delta else "equal"] += 1
                if delta:
                    changes[a[0]] = delta
                a, b = read(pg), read(mysql)
    assert counts == {"source_only": 2, "target_only": 2, "equal": 99994, "changed": 4}
    assert changes == {
        -1: "target_only",
        17: [2, 4],
        42: [0],
        81: "source_only",
        913: "source_only",
        7111: [3],
        9007199254740993: [5],
        9007199254740995: "target_only",
    }
    hashes = []
    for path in files:
        with path.open("rb") as stream:
            hashes.append(hashlib.file_digest(stream, "sha256").digest())
    return hashes


def linux_run(fixture, root, package, screenshot):
    shared = root / "shared"
    shared.mkdir()
    shared.chmod(0o777)
    # Use the transfer harness to install the package and create native credentials.
    command = desktop_command(package, fixture, root, shared)
    gtk = ROOT / "infrastructure/linux-smoke"
    idx = command.index("datastratum-linux-smoke-env:1.96.1-amd64")
    mount = f"type=bind,src={gtk / 'customer-transfer-ui.py'},dst=/input/customer-transfer-ui.py,readonly"
    command[command.index(mount)] = mount.replace(
        "/input/customer-transfer-ui.py", "/input/transfer-base-ui.py"
    )
    command[idx:idx] = [
        "--mount",
        f"type=bind,src={gtk / 'customer-comparison-ui.py'},dst=/input/customer-transfer-ui.py,readonly",
    ]
    subprocess.run(
        command, input=(fixture.password + "\n").encode(), timeout=540, check=True
    )
    if screenshot:
        shutil.copyfile(shared / "comparison.png", screenshot)


def mac_run(fixture, root, package, screenshot):
    credential = root / "reader"
    credential.write_text(fixture.password + "\n")
    credential.chmod(0o600)
    ca = root / "selected-fixture.pem"
    shutil.copyfile(root / "ca.crt", ca)
    fixture.source(
        f"CREATE USER ds_shell_reader PASSWORD '{fixture.password}'; "
        "GRANT SELECT ON public.customers TO ds_shell_reader;"
    )
    driver = root / "mac-comparison"
    tls.run(
        "xcrun",
        "clang",
        "-fobjc-arc",
        "-Wall",
        "-Wextra",
        "-Werror",
        "-framework",
        "Cocoa",
        "-framework",
        "ApplicationServices",
        str(ROOT / "scripts/macos-customer-comparison-ui.m"),
        "-o",
        str(driver),
    )
    env = dict(
        os.environ,
        PGHOST=tls.DATABASE_HOST,
        PGHOSTADDR="127.0.0.1",
        PGPORT=str(tls.published_port(fixture.pg, 5432)),
        PGUSER="ds_shell_reader",
        PGDATABASE="postgres",
        PGPASSWORD=fixture.password,
        PGSSLROOTCERT=str(ca),
        DS_COMPARE_MYSQL_PORT=str(tls.published_port(fixture.mysql, 3306)),
        DS_PROOF_CA_SOURCE=str(ca),
        DS_PROOF_CA_DIGEST=hashlib.sha256(ca.read_bytes()).hexdigest(),
        DS_PROOF_PASSWORD_FILE=str(credential),
        DATASTRATUM_STATE_DIR=str(root / "state"),
    )
    with package_executable(package) as binary:
        subprocess.run(
            [str(driver), str(binary), str(screenshot or root / "comparison.png")],
            env=env,
            check=True,
            timeout=260,
        )


def run(package, screenshot):
    linux = package.suffix == ".deb"
    if not linux and package.suffix != ".dmg":
        raise ValueError("Choose an installed desktop package (.deb or .dmg).")
    with (
        tempfile.TemporaryDirectory(prefix="ds-customer-comparison-") as directory,
        ExitStack() as scope,
    ):
        root = Path(directory).resolve()
        fixture = scope.enter_context(start(root, linux=linux))
        seed_comparison(fixture)
        before = independent(fixture, root)
        print(
            "Independent real-engine merge verified 2 source-only, 4 changed, 2 target-only and 99,994 equal rows.",
            flush=True,
        )
        if linux:
            linux_run(fixture, root, package, screenshot)
        else:
            mac_run(fixture, root, package, screenshot)
        assert before == independent(fixture, root), (
            "The two original tables must retain all keys and mapped values"
        )
        print(
            "Both complete native table hashes matched the original observations.",
            flush=True,
        )
    with package.open("rb") as file:
        print(
            "Package SHA-256 " + hashlib.file_digest(file, "sha256").hexdigest(),
            flush=True,
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    run(
        args.package.resolve(strict=True),
        args.screenshot.resolve() if args.screenshot else None,
    )
