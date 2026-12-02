"""Verify the private-fixture entry in the mounted macOS app against disposable PostgreSQL."""

import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile

from mac_mongo_acceptance import package_executable
from postgres_desktop_fixture import ROOT, database_fixture, tls
from private_fixture_acceptance import seed, source_hash


def run(package, screenshot):
    with tempfile.TemporaryDirectory(prefix="ds-fixture-mac-") as directory:
        root = Path(directory)
        with database_fixture(root, False) as (db, _):
            password = seed(db)
            baseline = source_hash(db)
            credential = root / "reader"
            credential.touch(mode=0o600)
            credential.write_text(password + "\n")
            driver = root / "private-fixture"
            tls.run(
                "xcrun", "clang", "-fobjc-arc", "-Wall", "-Wextra", "-Werror",
                "-framework", "Cocoa", "-framework", "ApplicationServices",
                str(ROOT / "scripts/macos-private-fixture-ui.m"), "-o", str(driver),
            )
            env = dict(
                os.environ, PGHOST=tls.DATABASE_HOST, PGHOSTADDR="127.0.0.1",
                PGPORT=str(tls.published_port(db, 5432)), PGUSER="ds_shell_reader",
                PGDATABASE="postgres", PGPASSWORD=password, PGSSLROOTCERT=str(root / "ca.crt"),
                DS_PROOF_PASSWORD_FILE=str(credential), DATASTRATUM_STATE_DIR=str(root / "state"),
            )
            with package_executable(package) as binary:
                subprocess.run([str(driver), str(binary), str(screenshot or root / "entry.png")],
                               env=env, check=True, timeout=180)
            assert source_hash(db) == baseline
    with package.open("rb") as handle:
        print("Mounted package SHA-256", hashlib.file_digest(handle, "sha256").hexdigest())
    print("Confirmed saved-profile TLS rejection and the connected environment launcher's fixture "
          "entry. Both original PostgreSQL tables retained their complete contents.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    run(args.package.resolve(strict=True), args.screenshot.resolve() if args.screenshot else None)
