"""Confirm that an installer carries every licence and notice file, each non-empty.

Supports .dmg (macOS, hdiutil), .exe (NSIS, 7-Zip), .deb (pure Python) and
.rpm (bsdtar or rpm2cpio). Prints the size of each notice and exits non-zero
when one is missing or empty.
"""

import argparse
import io
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import sys
import tarfile
import tempfile

# Resource names inside every installer. The first four come from tauri.conf.json;
# the last three are the renderer notices Vite emits, added by scripts/tauri.mjs.
NOTICES = [
    "LICENSE",
    "NOTICE",
    "DuckDB-NOTICES.txt",
    "THIRD-PARTY-RUST.txt",
    "third-party-licenses.md",
    "monaco-third-party-notices.txt",
    "sql-format-worker-licenses.txt",
]


def sizes_from_tar(stream):
    with tarfile.open(fileobj=stream) as archive:
        return {PurePosixPath(m.name).name: m.size for m in archive.getmembers() if m.isfile()}


def deb(path):
    # A .deb is an ar archive; the payload is the data.tar.* member.
    data = path.read_bytes()
    if not data.startswith(b"!<arch>\n"):
        raise ValueError(f"{path.name} is not an ar archive")
    offset = 8
    while offset + 60 <= len(data):
        header = data[offset:offset + 60]
        name = header[:16].decode().strip().rstrip("/")
        size = int(header[48:58].decode().strip())
        body = data[offset + 60:offset + 60 + size]
        if name.startswith("data.tar"):
            if name.endswith(".zst"):
                from compression import zstd  # Python 3.14+
                body = zstd.decompress(body)
            return sizes_from_tar(io.BytesIO(body))
        offset += 60 + size + (size & 1)
    raise ValueError(f"{path.name} has no data.tar member")


def rpm(path):
    if shutil.which("bsdtar"):
        # bsdtar prints member names in the locale's encoding, which is the right decoding here.
        listing = subprocess.check_output(["bsdtar", "-tvf", str(path)], text=True)  # encoding: locale
    else:
        cpio = subprocess.run(["rpm2cpio", str(path)], check=True, capture_output=True).stdout
        listing = subprocess.check_output(["cpio", "-itv", "--quiet"], input=cpio).decode()
    sizes = {}
    for line in listing.splitlines():
        fields = line.split()
        if len(fields) >= 9 and line.startswith("-"):
            sizes[PurePosixPath(fields[-1]).name] = int(fields[4])
    return sizes


def nsis(path):
    seven = shutil.which("7zz") or shutil.which("7z")
    if not seven:
        raise RuntimeError("7-Zip (7zz or 7z) is required to inspect an NSIS installer")
    with tempfile.TemporaryDirectory(prefix="datastratum-notices-") as temp:
        subprocess.run([seven, "x", "-y", "-o" + temp, str(path)], check=True, stdout=subprocess.DEVNULL)
        return {f.name: f.stat().st_size for f in Path(temp).rglob("*") if f.is_file()}


def dmg(path):
    with tempfile.TemporaryDirectory(prefix="datastratum-notices-") as mount:
        subprocess.run(["hdiutil", "attach", "-readonly", "-nobrowse", "-noautoopen", "-mountpoint", mount, str(path)],
                       check=True, stdout=subprocess.DEVNULL)
        try:
            (app,) = Path(mount).glob("*.app")
            resources = app / "Contents/Resources"
            return {f.name: f.stat().st_size for f in resources.iterdir() if f.is_file()}
        finally:
            subprocess.run(["hdiutil", "detach", mount, "-quiet"], check=False)


READERS = {".deb": deb, ".rpm": rpm, ".exe": nsis, ".dmg": dmg}


def check(path):
    reader = READERS.get(path.suffix.lower())
    if reader is None:
        raise ValueError(f"Unsupported installer type: {path.name}")
    sizes = reader(path)
    missing = [n for n in NOTICES if not sizes.get(n)]
    return {n: sizes.get(n, 0) for n in NOTICES}, missing


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("installers", nargs="+", type=Path)
    args = parser.parse_args()
    failed = False
    for installer in args.installers:
        found, missing = check(installer.resolve(strict=True))
        print(installer.name)
        for name, size in found.items():
            print(f"  {size:>9}  {name}")
        if missing:
            failed = True
            print(f"  missing or empty: {', '.join(missing)}", file=sys.stderr)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    os.umask(0o077)
    main()
