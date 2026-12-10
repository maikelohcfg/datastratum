"""Open a disposable verified migration receipt in the installed macOS workbench, offline."""

import argparse
from contextlib import closing
import os
from pathlib import Path
import shutil
import sqlite3
import tempfile

from mac_mongo_acceptance import package_executable
from postgres_migration_apply_acceptance import resume
from postgres_snapshot_acceptance import ROOT, drive_steps, tls


def run(package, fixture, screenshot):
    # Restrict this test to a synthetic artifact deliberately exported by the Debian walkthrough.
    with closing(
        sqlite3.connect(fixture.resolve().as_uri() + "?mode=ro", uri=True)
    ) as db:
        owners = set(
            db.execute(
                "SELECT DISTINCT json_extract(receipt,'$.database'), json_extract(receipt,'$.role') FROM captures"
            )
        )
        assert owners == {
            ("orders_dev", "ds_shell_reader"),
            ("orders_staging", "ds_migrator"),
        }
        [(phase, sequence, step_count)] = db.execute(
            "SELECT json_extract(m.status,'$.phase'),c.sequence,json_extract(m.status,'$.stepCount') FROM migration_runs m "
            "JOIN captures c ON c.id=m.target_id WHERE json_extract(m.status,'$.verification')='expected'"
        ).fetchall()
        assert phase in ("committed", "unknown")
        assert step_count in (3, 7)
    with (
        tempfile.TemporaryDirectory(prefix="ds-pg-snapshot-") as temp,
        package_executable(package.resolve()) as binary,
    ):
        root = Path(temp).resolve()
        state = root / "state"
        state.mkdir(mode=0o700)
        private = state / "snapshots.sqlite"
        shutil.copyfile(fixture, private)
        private.chmod(0o600)
        driver = root / "workbench"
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
            str(ROOT / "scripts/macos-postgres-snapshot-ui.m"),
            "-o",
            str(driver),
        )
        result = f"{step_count} changes verified" if phase == "committed" else "Planned changes observed"
        remaining = "tracking_note" if step_count == 3 else "delivery_zones"
        steps = [["offline"], *resume(sequence, result, remaining)]
        if phase == "unknown":
            steps.append(["contains", "The original commit outcome remains unknown"])
        steps.append(["screenshot"])
        env = {k: v for k, v in os.environ.items() if not k.startswith("PG")}
        env["DATASTRATUM_STATE_DIR"] = str(state)
        drive_steps(
            root,
            steps,
            [str(driver), str(binary), str(root)],
            env,
            None,
            lambda stage: None,
        )
        if screenshot:
            shutil.copyfile(root / "snapshot.png", screenshot)
        print(
            f"Passed {len(steps)} macOS workbench actions on a verified fixture receipt with no credential or database connection."
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("fixture", type=Path)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    run(args.package, args.fixture, args.screenshot)
