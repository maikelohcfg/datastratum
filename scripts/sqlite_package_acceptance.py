"""Launch a SQLite workspace acceptance recipe against an installed DEB or mounted DMG."""

import argparse
import hashlib
from pathlib import Path
import platform
import plistlib
import shutil
import subprocess
import sys
import tempfile

from sqlite_file_acceptance import ROOT, SMOKE


def linux(package, screenshot, workspace):
    from debian_mysql_profile_acceptance import GUEST_IMAGE

    with tempfile.TemporaryDirectory(
        prefix=f"ds-sqlite-{workspace}-proof-"
    ) as directory:
        bridge = Path(directory).resolve()
        bridge.chmod(0o777)
        mounts = [
            (package, "app.deb"),
            (Path(__file__).resolve(), "sqlite_package_acceptance.py"),
            (
                ROOT / f"scripts/sqlite_{workspace}_acceptance.py",
                f"sqlite_{workspace}_acceptance.py",
            ),
            (ROOT / "scripts/sqlite_file_acceptance.py", "sqlite_file_acceptance.py"),
            (ROOT / "scripts/fixtures/local_files.py", "fixtures/local_files.py"),
        ]
        mounts.extend(
            (SMOKE / name, name)
            for name in (
                "sqlite-workspace-deb.sh",
                f"sqlite-{workspace}-ui.py",
                "sqlite-file-ui.py",
                "profile-ui.py",
            )
        )
        command = [
            "docker",
            "run",
            "--rm",
            "--init",
            "--pull=never",
            "--platform",
            "linux/amd64",
            "--user",
            "root",
            "--network",
            "none",
            "--shm-size=256m",
            "--mount",
            f"type=bind,src={bridge},dst=/capture",
        ]
        for source, name in mounts:
            command.extend(
                ["--mount", f"type=bind,src={source},dst=/proof/{name},readonly"]
            )
        subprocess.run(
            [
                *command,
                GUEST_IMAGE,
                "timeout",
                "--kill-after=5s",
                "650s",
                "bash",
                "/proof/sqlite-workspace-deb.sh",
                workspace,
            ],
            check=True,
        )
        if screenshot:
            shutil.copyfile(bridge / f"{workspace}.png", screenshot)


def run_package(workspace, exercise, description):
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument(
        "package", type=Path, help="Release DMG, packaged .app executable or AMD64 DEB"
    )
    parser.add_argument("--screenshot", type=Path)
    parser.add_argument("--inside-guest", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    checksum = hashlib.sha256(package.read_bytes()).hexdigest()
    if args.inside_guest:
        with tempfile.TemporaryDirectory(prefix=f"ds-sqlite-{workspace}-") as directory:
            exercise(
                package,
                Path(directory),
                [sys.executable, f"/proof/sqlite-{workspace}-ui.py"],
                args.screenshot,
            )
    elif package.suffix == ".deb":
        linux(package, args.screenshot, workspace)
    elif sys.platform == "darwin":
        from mac_mongo_acceptance import package_executable

        with Path(
            "/System/Library/Frameworks/WebKit.framework/Resources/Info.plist"
        ).open("rb") as info:
            print(
                f"macOS {platform.mac_ver()[0]} {platform.machine()}, WebKit {plistlib.load(info)['CFBundleVersion']}",
                flush=True,
            )
        with tempfile.TemporaryDirectory(
            prefix=f"ds-sqlite-{workspace}-", dir="/private/tmp"
        ) as directory:
            root = Path(directory)
            runner = root / f"sqlite-{workspace}-ui"
            subprocess.run(
                [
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
                    str(ROOT / f"scripts/macos-sqlite-{workspace}-ui.m"),
                    "-o",
                    str(runner),
                ],
                check=True,
            )
            with package_executable(package) as binary:
                print(
                    "Packaged executable SHA-256 "
                    + hashlib.sha256(binary.read_bytes()).hexdigest(),
                    flush=True,
                )
                exercise(binary, root, [str(runner)], args.screenshot)
    else:
        parser.error(
            "Supply the native Mac package on macOS or a local Debian AMD64 package"
        )
    if hashlib.sha256(package.read_bytes()).hexdigest() != checksum:
        raise RuntimeError("Package changed during SQLite workspace acceptance")
    print(
        ("Installed executable SHA-256 " if args.inside_guest else "Package SHA-256 ")
        + checksum,
        flush=True,
    )
