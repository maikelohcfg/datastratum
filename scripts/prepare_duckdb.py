"""Prepare one checksum-pinned DuckDB C library for compilation and desktop packaging."""

import argparse
import hashlib
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
VERSION = "1.4.2"
RELEASE = f"https://github.com/duckdb/duckdb/releases/download/v{VERSION}"
CHECKSUMS = {
    "osx-universal": "3951dd422902e8a02db6128520b94e71aed88c42af80ead134da0efd62fc49ed",
    "linux-amd64": "0a68e623cbdcfa06e10e1b5d6a3092d3fd3679f616008fb1a39b92e4a10d8f43",
    "linux-arm64": "095194f4a16aa507afcb4c2e83aa682162a87dd8e779c00bc1bd9c0ebb2ec970",
    "windows-amd64": "4d3e5f2ee009a8fff5b8d43bc50f61c6b246b2b227748bc900f8520ec8fac0b0",
    "windows-arm64": "1d04039a655f6acab130ad50155954b9f57489d31162d2414fefbe4ceb687ab6",
}


def release_files(target):
    if target is None:
        target = platform.machine().lower() + "-" + sys.platform
    arch = target.split("-")[0].lower()
    arch = {"x86_64": "amd64", "aarch64": "arm64"}.get(arch, arch)
    if arch in ("amd64", "arm64"):
        if "darwin" in target:
            return "osx-universal", "macos", ["libduckdb.dylib"]
        if "windows" in target or "win32" in target:
            return "windows-" + arch, "windows", ["duckdb.dll", "duckdb.lib"]
        if "linux" in target and "musl" not in target:
            return "linux-" + arch, "linux", ["libduckdb.so"]
    raise ValueError("No pinned DuckDB desktop runtime for " + target)


def digest(path):
    with path.open("rb") as file:
        result = hashlib.sha256()
        for block in iter(lambda: file.read(1024 * 1024), b""):
            result.update(block)
        return result.hexdigest()


def temporary(directory):
    return tempfile.NamedTemporaryFile(dir=directory, prefix=".duckdb-", delete=False)


def install(member, dest, archive):
    dest.parent.mkdir(parents=True, exist_ok=True)
    with temporary(dest.parent) as tmp:
        path = Path(tmp.name)
        try:
            with archive.open(member) as source:
                shutil.copyfileobj(source, tmp)
            tmp.close()
            if dest.is_file() and digest(dest) == digest(path):
                return
            path.chmod(0o644)
            path.replace(dest)
        finally:
            path.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", help="Rust target triple, defaults to the host")
    parser.add_argument(
        "--link-dir", type=Path, help="Cargo linker and test runtime directory"
    )
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    asset, system, members = release_files(args.target)
    cache = ROOT / "target/duckdb-native" / asset
    cache.mkdir(parents=True, exist_ok=True)
    filename = "libduckdb-" + asset + ".zip"
    cached = cache / filename
    if not cached.is_file() or digest(cached) != CHECKSUMS[asset]:
        if args.offline:
            raise ValueError(
                f"Fetch {filename} once with scripts/prepare_duckdb.py before an offline build."
            )
        with temporary(cache) as tmp:
            pending = Path(tmp.name)
        try:
            subprocess.run(
                [
                    "curl",
                    "--fail",
                    "--location",
                    "--silent",
                    "--show-error",
                    "--retry",
                    "2",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--output",
                    str(pending),
                    RELEASE + "/" + filename,
                ],
                check=True,
            )
            if digest(pending) != CHECKSUMS[asset]:
                raise ValueError("DuckDB release archive checksum mismatch")
            pending.replace(cached)
        finally:
            pending.unlink(missing_ok=True)
    with zipfile.ZipFile(cached) as archive:
        # Package the original release library. Cargo also needs the Windows import library.
        install(
            members[0], ROOT / "target/duckdb-runtime" / system / members[0], archive
        )
        if args.link_dir:
            for member in members:
                install(member, args.link_dir / member, archive)
    print(f"Prepared DuckDB {VERSION} from verified {filename}.")


if __name__ == "__main__":
    main()
