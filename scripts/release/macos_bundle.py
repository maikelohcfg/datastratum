"""Exercise both sidecars and the workbench from the selected architecture's disk image."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from mac_mongo_acceptance import package_executable  # noqa: E402
from installed_sidecars import check  # noqa: E402
from notices import NOTICES  # noqa: E402


def output(*argv, **kwargs):
    return subprocess.check_output(argv, text=True, **kwargs).strip()


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("dmg", type=Path)
    p.add_argument("--arch", required=True, choices=["x86_64", "arm64"])
    p.add_argument("--output", required=True, type=Path)
    p.add_argument(
        "--postgres-workspace",
        action="store_true",
        help="Exercise the shipped CLI, portable SQL and backup job on disposable PostgreSQL",
    )
    a = p.parse_args()
    dmg = a.dmg.resolve(strict=True)
    with dmg.open("rb") as f:
        sha = hashlib.file_digest(f, "sha256").hexdigest()
    with package_executable(dmg) as desktop, tempfile.TemporaryDirectory() as tmp:
        contents = desktop.parent.parent
        cli = desktop.with_name("datastratum")
        mcp = desktop.with_name("datastratum-mcp")
        duck = contents / "Frameworks/libduckdb.dylib"
        binaries = [desktop, cli, mcp, duck]
        for binary in binaries:
            assert output("lipo", "-archs", binary) == a.arch, binary.name
        for notice in NOTICES:
            assert (contents / "Resources" / notice).stat().st_size > 0, notice
        state = Path(tmp) / "app"
        state.mkdir(mode=0o700)
        env = dict(os.environ, DATASTRATUM_STATE_DIR=str(state))
        sidecars = check(desktop.parent, state)
        if a.postgres_workspace:
            subprocess.run(
                [sys.executable, ROOT / "apps/cli/tests/workspace_workflow.py", cli],
                env=env,
                cwd=ROOT,
                check=True,
                timeout=240,
            )
        # native-smoke waits 45 s, then diagnoses a stuck app for at most 50 s before it
        # kills it: leave room for both and for start-up.
        subprocess.run(
            ["node", ROOT / "apps/desktop/scripts/native-smoke.mjs", desktop],
            env=env,
            check=True,
            timeout=110,
        )
        validation = subprocess.run(
            ["codesign", "--verify", "--deep", "--strict", contents.parent],
            capture_output=True,
            text=True,
        )
        signing = subprocess.run(
            ["codesign", "-dv", "--verbose=2", contents.parent],
            capture_output=True,
            text=True,
        ).stderr
        record = dict(
            package=dmg.name,
            sha256=sha,
            packageBytes=dmg.stat().st_size,
            host=platform.platform(),
            hostArchitecture=platform.machine(),
            executableArchitecture=a.arch,
            execution="Rosetta 2"
            if a.arch == "x86_64" and platform.machine() == "arm64"
            else "native",
            **sidecars,
            postgresWorkspace=a.postgres_workspace,
            webviewReady=True,
            signatureVerified=validation.returncode == 0,
            signing=[
                line
                for line in signing.splitlines()
                if line.startswith(("Signature=", "Authority=", "TeamIdentifier="))
            ],
        )
    a.output.parent.mkdir(parents=True, exist_ok=True)
    a.output.write_text(json.dumps(record, indent=2) + "\n")
    print(json.dumps(record))


if __name__ == "__main__":
    main()
