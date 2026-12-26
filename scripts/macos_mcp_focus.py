"""Launch a disposable foreground Mac client with a dummy pairing panel."""

import argparse
from pathlib import Path
import plistlib
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("companion", type=Path, help="Path to the built datastratum-mcp executable")
    companion = parser.parse_args().companion.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="ds-focus-") as folder:
        root = Path(folder)
        app = root / "FocusCheck.app"
        executable = app / "Contents/MacOS/FocusCheck"
        executable.parent.mkdir(parents=True)
        with (app / "Contents/Info.plist").open("wb") as plist:
            plistlib.dump({
                "CFBundleExecutable": executable.name,
                "CFBundleIdentifier": "org.datastratum.tests.pairing-focus",
                "CFBundlePackageType": "APPL",
                "CFBundleVersion": "1",
            }, plist)
        subprocess.run([
            "xcrun", "clang", "-Wall", "-Wextra", "-Werror", "-fobjc-arc", "-framework", "AppKit",
            Path(__file__).with_suffix(".m"), "-o", executable,
        ], check=True)
        subprocess.run(["codesign", "--sign", "-", app], check=True)
        report = root / "report"
        print("Keep the temporary test window in front for three dummy panels.", flush=True)
        # open waits for the app but its exit status does not report test failures.
        subprocess.run([
            "open", "-nW", "--stdout", report, app, "--args", companion,
        ], check=True, timeout=50)
        result = report.read_text().strip() if report.exists() else ""
        if result != "PASS":
            raise SystemExit(result or "No test result from the foreground client.")
        print("Three visible pairing panels kept focus on the original control and exited on disconnect.")


if __name__ == "__main__":
    main()
