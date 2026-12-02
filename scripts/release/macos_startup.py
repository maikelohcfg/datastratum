#!/usr/bin/env python3
"""Measure first and repeat launch of an exact mounted DMG under fresh user state."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import tempfile
import uuid

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from mac_mongo_acceptance import package_executable  # noqa: E402


def main(dmg, dest):
    dest.mkdir(parents=True, exist_ok=False)
    with dmg.open("rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    initial_load = os.getloadavg()
    with (
        tempfile.TemporaryDirectory(prefix="ds-startup-") as temporary,
        package_executable(dmg) as binary,
    ):
        temp = Path(temporary)
        command = temp / "startup"
        subprocess.run(
            [
                "xcrun",
                "clang",
                "-fobjc-arc",
                "-fblocks",
                "-Wall",
                "-Werror",
                "-framework",
                "Cocoa",
                "-framework",
                "ApplicationServices",
                ROOT / "scripts/release/macos_startup.m",
                "-o",
                command,
            ],
            check=True,
        )
        subprocess.run(
            [command, binary, temp / "metrics.json"],
            check=True,
            env=dict(os.environ, DATASTRATUM_STATE_DIR=str(temp / "state")),
        )
        data = json.loads((temp / "metrics.json").read_text())
        for measurement in data.values():
            samples = measurement["idleSamples"]
            measurement["attributedRssMedianBytes"] = round(
                statistics.median(s["attributedRssBytes"] for s in samples)
            )
            measurement["completeFootprintMedianBytes"] = (
                round(statistics.median(s["attributedFootprintBytes"] for s in samples))
                if all(
                    s["footprintProcesses"] == s["measuredProcesses"] for s in samples
                )
                else None
            )
            measurement["rendererIdentified"] = all(
                any("WebContent" in n for n in s["attributedWebKit"]) for s in samples
            )
        data.update(
            host=platform.platform(),
            cpu=platform.machine(),
            package=dmg.name,
            packageSha256=digest,
            packageBytes=dmg.stat().st_size,
            idleSettleSeconds=4,
            attribution="macOS process group, descendants and OS process responsibility",
            hostLoadAverageAtStart=initial_load,
        )
        with dmg.open("rb") as f:
            if hashlib.file_digest(f, "sha256").hexdigest() != digest:
                raise SystemExit("The disk image changed during qualification")
        (dest / "metrics.json").write_text(json.dumps(data, indent=2) + "\n")
        for phase in ("firstLaunch", "relaunch"):
            print(
                phase,
                data[phase]["readyMs"],
                "ms;",
                data[phase]["attributedRssMedianBytes"],
                "attributed bytes;",
                "renderer identified:",
                data[phase]["rendererIdentified"],
            )
        print(dest / "metrics.json")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("dmg", type=Path)
    p.add_argument("--output", type=Path)
    a = p.parse_args()
    main(
        a.dmg.resolve(strict=True),
        a.output or ROOT / "target" / "verification" / "startup" / str(uuid.uuid4()),
    )
