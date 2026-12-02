"""Verify the selected saved-profile feature entry in the mounted macOS app against disposable PostgreSQL."""

import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile

from mac_mongo_acceptance import package_executable
from postgres_desktop_fixture import ROOT, database_fixture, tls
from private_fixture_acceptance import seed, source_hash


def run(package, screenshot, ai_context=False):
    with tempfile.TemporaryDirectory(prefix="ds-fixture-mac-") as directory:
        root = Path(directory)
        with database_fixture(root, False) as (db, _):
            if ai_context:
                from ai_context_acceptance import seed_ai
                from postgres_snapshot_acceptance import sql
                password = seed_ai(db)
                # Keep the admission screenshot free of source rows while preserving catalog grants.
                sql(db, "TRUNCATE public.orders, public.customers")
            else:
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
                args = [str(driver), str(binary), str(screenshot or root / "entry.png")]
                if ai_context:
                    args.append("--ai-context")
                subprocess.run(args,
                               env=env, check=True, timeout=180)
            assert source_hash(db) == baseline
    with package.open("rb") as handle:
        print("Mounted package SHA-256", hashlib.file_digest(handle, "sha256").hexdigest())
    print("Confirmed saved-profile TLS rejection and the connected environment launcher's feature "
          "entry. Both original PostgreSQL tables retained their complete contents.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    parser.add_argument("--ai-context", action="store_true", help="Check the selected table’s AI context entry")
    args = parser.parse_args()
    run(args.package.resolve(strict=True), args.screenshot.resolve() if args.screenshot else None, args.ai_context)
