"""Open the example folder through the mounted application's AppKit chooser."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from mac_mongo_acceptance import package_executable

ROOT = Path(__file__).resolve().parents[1]


def run(package, screenshot):
    example = ROOT / "docs/design/portable-workspace-v1/example/ecommerce-database"
    with tempfile.TemporaryDirectory(dir="/private/tmp", prefix="ds-workspace-ui-") as temp, package_executable(package) as binary:
        root = Path(temp)
        folder = root / example.name
        shutil.copytree(example, folder)
        harness = root / "workspace-ui"
        subprocess.run(["xcrun", "clang", "-Wall", "-Wextra", "-Werror", "-fobjc-arc",
                        "-framework", "Cocoa", "-framework", "ApplicationServices",
                        ROOT / "scripts/macos-portable-workspace-ui.m", "-o", harness], check=True)
        subprocess.run([harness, binary, folder, screenshot or root / "trust.png"],
                       env=dict(os.environ, DATASTRATUM_STATE_DIR=str(root / "private")), check=True)
        expected = {p.relative_to(example): p.read_bytes() for p in example.rglob("*") if p.is_file()}
        assert expected == {p.relative_to(folder): p.read_bytes() for p in folder.rglob("*") if p.is_file()}
        print("The mounted application selected the folder, recorded consent, retained trust after relaunch and forgot trust. All shared bytes matched.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    run(args.package.resolve(strict=True), args.screenshot.resolve() if args.screenshot else None)
