"""Generate or check licenses/THIRD-PARTY-RUST.txt, the Rust licence bundle shipped in every installer.

The file is produced by cargo-about from Cargo.lock, licenses/about.toml and
licenses/about.hbs. Run without arguments after changing Rust dependencies and
commit the result. `--check` regenerates into a temporary file and fails when the
committed copy differs, so CI catches a stale bundle before it is packaged.
"""

import argparse
import difflib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
CONFIG = ROOT / "licenses/about.toml"
TEMPLATE = ROOT / "licenses/about.hbs"
OUTPUT = ROOT / "licenses/THIRD-PARTY-RUST.txt"
# The rendered text depends on cargo-about's licence detection. Pin the version
# so a contributor and CI produce identical bytes.
CARGO_ABOUT = "0.9.3"
INSTALL = f"cargo install --locked cargo-about@{CARGO_ABOUT} --features cli"


def cargo_about_version():
    if shutil.which("cargo-about") is None:
        return None
    out = subprocess.run(["cargo", "about", "--version"], capture_output=True, text=True, check=True).stdout
    return out.split()[-1] if out.strip() else None


def require_unpublished():
    # cargo-about skips crates with `publish = false` as DataStratum's own code.
    # A workspace crate without it would be listed as a third-party crate and
    # could be published to a registry by accident.
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--offline", "--no-deps", "--format-version", "1"], cwd=ROOT))
    publishable = sorted(p["name"] for p in meta["packages"] if p.get("publish") != [])
    if publishable:
        sys.exit("Add `publish.workspace = true` to the [package] section of: " + ", ".join(publishable))


def generate(destination):
    # Fetch every platform's crates first so the offline scan sees all four
    # installer targets, not only the host's.
    subprocess.run(["cargo", "fetch", "--locked"], cwd=ROOT, check=True)
    # --offline: cargo-about reads only the licence files packaged in each
    # crate, never a network service, so every machine renders the same bytes.
    subprocess.run(["cargo", "about", "generate", "--locked", "--offline", "--workspace", "--fail",
                    "-c", str(CONFIG), str(TEMPLATE), "-o", str(destination)], cwd=ROOT, check=True)
    # Some crates ship CRLF licence files. Git stores this file with LF
    # (`* text=auto`), so write LF and compare like with like.
    text = destination.read_bytes()
    destination.write_bytes(text.replace(b"\r\n", b"\n").replace(b"\r", b"\n"))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--check", action="store_true", help="fail if the committed file is stale")
    args = parser.parse_args()
    version = cargo_about_version()
    if version != CARGO_ABOUT:
        found = f"cargo-about {version}" if version else "no cargo-about"
        sys.exit(f"Found {found}; this file is generated with {CARGO_ABOUT}. Install it with:\n  {INSTALL}")
    require_unpublished()
    if not args.check:
        generate(OUTPUT)
        print(f"Wrote {OUTPUT.relative_to(ROOT)} ({OUTPUT.stat().st_size} bytes)")
        return
    with tempfile.TemporaryDirectory() as scratch:
        fresh = Path(scratch) / OUTPUT.name
        generate(fresh)
        expected = fresh.read_bytes()
    current = OUTPUT.read_bytes() if OUTPUT.is_file() else b""
    if current == expected:
        print(f"{OUTPUT.relative_to(ROOT)} matches Cargo.lock")
        return
    diff = difflib.unified_diff(current.decode(errors="replace").splitlines(),
                                expected.decode(errors="replace").splitlines(),
                                "committed", "regenerated", lineterm="", n=1)
    for count, line in enumerate(diff):
        if count == 60:
            print("...")
            break
        print(line)
    sys.exit(f"{OUTPUT.relative_to(ROOT)} is stale. Run `python3 scripts/release/licenses.py` and commit the result.")


if __name__ == "__main__":
    main()
