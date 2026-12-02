"""Inspect the actual AMD64 NSIS payload on any host with 7-Zip."""

import argparse
import hashlib
from pathlib import Path
import struct
import subprocess
import tempfile


def check_amd64(path):
    with path.open("rb") as stream:
        assert stream.read(2) == b"MZ", path.name
        stream.seek(0x3C)
        (offset,) = struct.unpack("<I", stream.read(4))
        stream.seek(offset)
        assert stream.read(6) == b"PE\0\0\x64\x86", path.name


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("installer", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="datastratum-nsis-review-") as temp:
        package = args.installer.resolve(strict=True)
        subprocess.run(
            ["7zz", "x", "-o" + temp, str(package)],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        (desktop,) = Path(temp).rglob("datastratum-desktop.exe")
        for filename in (
            "datastratum-desktop.exe",
            "datastratum.exe",
            "datastratum-mcp.exe",
            "duckdb.dll",
        ):
            check_amd64(desktop.with_name(filename))
        for name in ("LICENSE", "NOTICE"):
            assert any(
                f.is_file() and f.stat().st_size for f in Path(temp).rglob(name)
            ), name
        with package.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        print(
            f"{package.name}: AMD64 desktop, CLI, MCP companion, DuckDB and license notices verified; SHA-256 {digest}"
        )


if __name__ == "__main__":
    main()
