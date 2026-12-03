"""Build a local release candidate on an Apple Silicon Mac and record its evidence.

Builds every installer this host can produce from one clean revision, then
writes them with their evidence into target/release-candidate/<revision>/:

  macos-arm64/   Apple Silicon DMG, native build
  macos-x64/     Intel DMG, cross-compiled for x86_64-apple-darwin
  windows-x64/   NSIS installer, cross-compiled with cargo-xwin
  linux-x64/     DEB and RPM, built in the Debian image of infrastructure/linux-smoke

Each installer gets <name>.sha256 and <name>.spdx.json from scripts/package-evidence.py
and a check that every licence and notice file is inside it. SHA256SUMS lists
every installer, and candidate.json records the revision, host, toolchain and
how each installer was built. Run `--dry-run` to print the plan without building.
See RELEASING.md for the full procedure.
"""

import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
from notices import check as check_notices  # noqa: E402

LLVM = Path("/opt/homebrew/opt/llvm/bin")
TARGETS = {
    "macos-arm64": dict(
        triple="aarch64-apple-darwin", method="native build on Apple Silicon",
        command=["pnpm", "tauri", "build", "--ci", "--target", "aarch64-apple-darwin", "--bundles", "app,dmg", "--", "--locked"],
        outputs=["target/aarch64-apple-darwin/release/bundle/dmg/*.dmg"],
    ),
    "macos-x64": dict(
        triple="x86_64-apple-darwin", method="cross-compiled on Apple Silicon; runs natively only on Intel",
        command=["pnpm", "tauri", "build", "--ci", "--target", "x86_64-apple-darwin", "--bundles", "app,dmg", "--", "--locked"],
        outputs=["target/x86_64-apple-darwin/release/bundle/dmg/*.dmg"],
    ),
    "windows-x64": dict(
        triple="x86_64-pc-windows-msvc", method="cross-compiled on macOS with cargo-xwin and makensis",
        command=["pnpm", "tauri", "build", "--ci", "--runner", "cargo-xwin", "--target", "x86_64-pc-windows-msvc",
                 "--bundles", "nsis", "--", "--locked"],
        outputs=["target/x86_64-pc-windows-msvc/release/bundle/nsis/*.exe"],
    ),
    "linux-x64": dict(
        triple="x86_64-unknown-linux-gnu", method="built in the Debian 12 amd64 image under Docker emulation",
        command=[sys.executable, "infrastructure/linux-smoke/check.py", "--arch", "amd64"],
        outputs=["target/linux-x86_64/bundle/deb/*.deb", "target/linux-x86_64/bundle/rpm/*.rpm"],
    ),
}


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def version(*argv):
    try:
        return subprocess.check_output(argv, cwd=ROOT, text=True, stderr=subprocess.STDOUT).strip().splitlines()[0]
    except (OSError, subprocess.CalledProcessError):
        return None


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def preflight(keys, built, env):
    problems = []
    if sys.version_info < (3, 11):
        problems.append("Python 3.11 or later is required")
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        problems.append("this procedure targets an Apple Silicon Mac; elsewhere use the release workflow")
    # Inspection tools are needed for every selected target, build tools only
    # for the targets this run builds.
    tools = {"pnpm", "cargo", "cargo-about", "rustup", "node"}
    if {"macos-arm64", "macos-x64"} & keys:
        tools |= {"hdiutil"}
    if "windows-x64" in keys:
        tools |= {"7zz"}
    if "linux-x64" in keys:
        tools |= {"bsdtar"}
    if {"macos-arm64", "macos-x64"} & built:
        tools |= {"lipo"}
    if "windows-x64" in built:
        tools |= {"cargo-xwin", "makensis", "clang-cl", "lld-link", "llvm-rc"}
    if "linux-x64" in built:
        tools |= {"docker"}
    for tool in sorted(tools):
        if shutil.which(tool, path=env["PATH"]) is None:
            problems.append(f"{tool} is not on PATH")
    installed = set(subprocess.check_output(["rustup", "target", "list", "--installed"], cwd=ROOT, text=True).split())
    for key in sorted(built - {"linux-x64"}):
        if TARGETS[key]["triple"] not in installed:
            problems.append(f"rustup target add {TARGETS[key]['triple']}")
    return problems


def run(command, env, log):
    print("+ " + " ".join(command), flush=True)
    with log.open("ab") as stream:
        stream.write(("\n+ " + " ".join(command) + "\n").encode())
        stream.flush()
        process = subprocess.Popen(command, cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        captured = []
        for line in process.stdout:
            stream.write(line)
            captured.append(line.decode(errors="replace"))
        if process.wait() != 0:
            raise RuntimeError(f"{command[0]} exited with {process.returncode}; see {log}")
    return "".join(captured)


def built_installers(key, started, output):
    if key == "linux-x64":
        # check.py prints the path and digest of each package it copied out of
        # the container. Use exactly those, not whatever else is in the folder.
        found = [(ROOT / path, digest) for path, digest in re.findall(r"(?m)^Copied (.+) \(([0-9a-f]{64})\)$", output)]
        if len(found) != 2:
            raise RuntimeError("The Linux build did not report one DEB and one RPM")
        for path, digest in found:
            if sha256(path) != digest:
                raise RuntimeError(f"{path.name} changed after the Linux build reported it")
        return [path for path, _ in found]
    installers = []
    for pattern in TARGETS[key]["outputs"]:
        fresh = [p for p in ROOT.glob(pattern) if p.stat().st_mtime >= started]
        if len(fresh) != 1:
            raise RuntimeError(f"Expected one new {pattern} from this build, found {len(fresh)}")
        installers += fresh
    return installers


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--targets", default=",".join(TARGETS),
                        help="comma-separated subset of " + ", ".join(TARGETS))
    parser.add_argument("--installer", action="append", default=[], metavar="TARGET=PATH",
                        help="use an installer already built from this revision instead of building TARGET (repeatable)")
    parser.add_argument("--allow-dirty", action="store_true",
                        help="rehearse from a modified checkout; the folder is suffixed -dirty and is not a candidate")
    parser.add_argument("--dry-run", action="store_true", help="print the plan and preflight result only")
    args = parser.parse_args()

    keys = {k.strip() for k in args.targets.split(",") if k.strip()}
    if unknown := keys - set(TARGETS):
        parser.error("unknown target " + ", ".join(sorted(unknown)))
    supplied = {}
    for item in args.installer:
        key, _, path = item.partition("=")
        if key not in keys or not path:
            parser.error(f"--installer {item}: expected one of the selected targets, then =PATH")
        supplied.setdefault(key, []).append(Path(path).resolve(strict=True))

    revision = git("rev-parse", "--verify", "HEAD^{commit}")
    short = git("rev-parse", "--short", revision)
    dirty = git("status", "--porcelain", "--untracked-files=normal")
    name = short + ("-dirty" if dirty else "")
    out = ROOT / "target/release-candidate" / name

    env = dict(os.environ, CI="true")
    if LLVM.is_dir():
        # cargo-xwin needs clang-cl, lld-link and llvm-rc; Homebrew keeps LLVM off PATH.
        env["PATH"] = str(LLVM) + os.pathsep + env["PATH"]
    problems = preflight(keys, keys - set(supplied), env)
    if dirty and not args.allow_dirty:
        # The Linux build also snapshots untracked files, so they count too.
        problems.append(f"{len(dirty.splitlines())} uncommitted or untracked paths; build from one clean commit "
                        "or rehearse with --allow-dirty")

    print(f"Revision {revision}{' (dirty)' if dirty else ''} -> {out.relative_to(ROOT)}")
    for key in TARGETS:
        if key not in keys:
            continue
        if key in supplied:
            print(f"  {key}: reuse {', '.join(str(p) for p in supplied[key])}")
        else:
            print(f"  {key}: {' '.join(TARGETS[key]['command'])}")
    for problem in problems:
        print(f"  preflight: {problem}", file=sys.stderr)
    if args.dry_run:
        sys.exit(1 if problems else 0)
    if problems:
        sys.exit("Preflight failed.")
    if out.exists():
        sys.exit(f"{out} already exists. Keep earlier candidates for comparison; commit a new revision instead.")
    out.mkdir(parents=True)
    log = out / "build.log"
    print(f"Build output goes to {log.relative_to(ROOT)}", flush=True)

    # A stale licence bundle would ship the wrong notices in every installer.
    run([sys.executable, "scripts/release/licenses.py", "--check"], env, log)
    run(["pnpm", "install", "--frozen-lockfile"], env, log)

    record = dict(
        revision=revision, dirty=bool(dirty), created=datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        host=dict(platform=platform.platform(), machine=platform.machine()),
        toolchain=dict(rustc=version("rustc", "-V"), cargo=version("cargo", "-V"), node=version("node", "--version"),
                       pnpm=version("pnpm", "--version"), python=platform.python_version(),
                       cargoXwin=version("cargo", "xwin", "--version"), docker=version("docker", "--version")),
        signed=False, notarized=False, installers=[],
    )
    for key in [k for k in TARGETS if k in keys]:
        spec = TARGETS[key]
        if key in supplied:
            installers, method = supplied[key], spec["method"] + " (supplied with --installer)"
        else:
            started = time.time() - 1
            output = run(spec["command"], env, log)
            installers, method = built_installers(key, started, output), spec["method"]
        folder = out / key
        folder.mkdir()
        for source in installers:
            installer = folder / source.name
            shutil.copy2(source, installer)
            run([sys.executable, "scripts/package-evidence.py", str(installer), "--target", spec["triple"],
                 "--source-revision", revision, "--output-dir", str(folder)], env, log)
            notices, missing = check_notices(installer)
            if missing:
                raise RuntimeError(f"{installer.name} lacks {', '.join(missing)}")
            digest = sha256(installer)
            recorded = (folder / (installer.name + ".sha256")).read_text().split()[0]
            if recorded != digest or sha256(source) != digest:
                raise RuntimeError(f"{installer.name} changed while its evidence was written")
            record["installers"].append(dict(target=key, triple=spec["triple"], file=f"{key}/{installer.name}",
                                              bytes=installer.stat().st_size, sha256=digest, built=method,
                                              notices=notices))
    sums = "".join(f"{i['sha256']}  {i['file']}\n" for i in record["installers"])
    (out / "SHA256SUMS").write_text(sums)
    record["notBuilt"] = sorted(set(TARGETS) - keys)
    (out / "candidate.json").write_text(json.dumps(record, indent=2) + "\n")
    print(sums, end="")
    print(f"Wrote {out.relative_to(ROOT)}. Verify with: cd {out.relative_to(ROOT)} && shasum -a 256 -c SHA256SUMS")


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
