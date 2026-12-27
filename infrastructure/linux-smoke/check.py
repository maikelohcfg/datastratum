"""Build and launch the packaged Debian payload in a detached, bounded local container."""

import argparse
import hashlib
import io
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import uuid


ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
ROOT_INPUTS = {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "package.json",
               "pnpm-lock.yaml", "pnpm-workspace.yaml", "patches/vitepress@1.6.4.patch",
               "LICENSE", "NOTICE", "scripts/prepare_duckdb.py", "scripts/tauri.mjs",
               "scripts/linux-package.mjs", "crates/duckdb-native-sys/THIRD-PARTY-NOTICES.txt",
               "licenses/THIRD-PARTY-RUST.txt"}
DESKTOP_INPUTS = {"package.json", "index.html", "tsconfig.json", "vite.config.ts", "src-tauri/build.rs",
                  "src-tauri/Cargo.toml", "src-tauri/tauri.conf.json", "src-tauri/tauri.linux.conf.json", "scripts/native-smoke.mjs"}


def run(*args, **kwargs):
    return subprocess.run(args, cwd=ROOT, check=True, **kwargs)


def build_input(path):
    if any(p in {".git", ".local", "node_modules", "target", "dist", "gen", ".env"}
           or p.startswith(".env.") for p in path.parts):
        return False
    if path.as_posix() in ROOT_INPUTS:
        return True
    parts = path.parts
    if parts[0] == "vendor":
        return True
    if parts[:2] == ("apps", "desktop"):
        rel = Path(*parts[2:])
        return (rel.as_posix() in DESKTOP_INPUTS or rel.parts[:1] == ("src",)
                or rel.parts[:2] in (("src-tauri", "src"), ("src-tauri", "icons"),
                                     ("src-tauri", "native"), ("src-tauri", "benchmark")))
    if parts[:3] == ("crates", "mcp-bridge", "src") and path.suffix in (".m", ".c"):
        return True
    if len(parts) >= 3 and parts[0] in ("apps", "crates"):
        return parts[2:] in (("Cargo.toml",), ("build.rs",)) or (
            parts[2] in ("src", "tests", "examples") and path.suffix in (".rs", ".sql")
        )
    return parts[:3] == ("packages", "contracts", "src") and path.suffix == ".ts"


def snapshot(directory, source_root=ROOT):
    names = run("git", "-C", str(source_root), "ls-files", "-co", "--exclude-standard", "-z", capture_output=True).stdout.split(b"\0")
    files = sorted({Path(os.fsdecode(name)) for name in names if name} - {Path(".")})
    manifest = []
    with tarfile.open(directory / "source.tar", "w") as archive:
        for rel in files:
            if not build_input(rel):
                continue
            path = source_root / rel
            if path.is_symlink() or not path.is_file():
                raise RuntimeError(f"Unexpected build input {rel}")
            payload = path.read_bytes()
            entry = tarfile.TarInfo(rel.as_posix())
            entry.size = len(payload)
            entry.mode = 0o644
            manifest.append(f"{hashlib.sha256(payload).hexdigest()}  {rel.as_posix()}")
            archive.addfile(entry, io.BytesIO(payload))
    (directory / "inputs.sha256").write_text("\n".join(manifest) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=("amd64", "arm64"), default="amd64")
    parser.add_argument("--source-root", type=Path, default=ROOT, help="Git checkout supplying the package inputs")
    parser.add_argument("--jobs", type=int, choices=(1, 2), default=1, help="Concurrent Cargo jobs within the container")
    args = parser.parse_args()
    label = {"amd64": "x86_64", "arm64": "aarch64"}[args.arch]
    output = ROOT / "target" / f"linux-{label}"
    run_id = uuid.uuid4().hex[:10]
    evidence = output / "runs" / run_id
    evidence.mkdir(parents=True)
    snapshot(evidence, args.source_root.resolve(strict=True))
    run(sys.executable, str(ROOT / "scripts/prepare_duckdb.py"), "--target", label + "-unknown-linux-gnu")
    native_asset = f"linux-{args.arch}/libduckdb-linux-{args.arch}.zip"
    native_archive = ROOT / "target/duckdb-native" / native_asset
    image = f"datastratum-linux-smoke-env:1.96.1-{args.arch}"
    platform = f"linux/{args.arch}"
    run("docker", "buildx", "build", "--load", "--pull=false", "--platform", platform, "-t", image, str(HERE))
    project = hashlib.sha256(str(ROOT).encode()).hexdigest()[:10]
    cache = f"datastratum-smoke-{project}-{args.arch}"
    name = f"datastratum-linux-{args.arch}-{run_id}"
    container = run(
        "docker", "run", "--detach", "--name", name, "--platform", platform,
        "--mount", f"type=bind,src={native_archive},dst=/work/target/duckdb-native/{native_asset},readonly",
        "--label", "org.datastratum.test=linux-package", "--cpus=4", "--memory=9g", "--memory-swap=9g",
        "--shm-size=256m", "-e", f"CARGO_BUILD_JOBS={args.jobs}", "-e", "CI=true",
        "--mount", f"type=bind,src={evidence / 'source.tar'},dst=/input/source.tar,readonly",
        "--mount", f"type=volume,src={cache}-registry,dst=/usr/local/cargo/registry",
        "--mount", f"type=volume,src={cache}-target,dst=/work/target",
        "--mount", f"type=volume,src={cache}-pnpm,dst=/cache/pnpm", image,
        capture_output=True, text=True,
    ).stdout.strip()
    print(f"Detached container {name}; evidence {evidence}", flush=True)
    (evidence / "container-id").write_text(container + "\n", encoding="utf-8")
    with (evidence / "verification.log").open("wb") as log:
        run("docker", "logs", "--follow", container, stdout=log, stderr=subprocess.STDOUT)
    code = run("docker", "wait", container, capture_output=True, text=True).stdout.strip()
    if code != "0":
        raise RuntimeError(f"Container exited {code}. Inspect {evidence / 'verification.log'} and container {name}.")
    log = (evidence / "verification.log").read_text(encoding="utf-8", errors="replace")
    if "The packaged WebView mounted React and signalled the Rust host." not in log:
        raise RuntimeError("The DEB readiness handshake is missing.")
    for kind in ("deb", "rpm"):
        checksum = re.search(rf"(?m)^([a-f0-9]{{64}})  target/release/bundle/{kind}/(.+\.{kind})$", log)
        if not checksum:
            raise RuntimeError(f"The {kind.upper()} checksum is missing.")
        filename = checksum.group(2)
        if Path(filename).name != filename:
            raise RuntimeError("Unexpected package filename.")
        package = evidence / filename
        run("docker", "cp", f"{container}:/output/{filename}", str(package))
        if hashlib.sha256(package.read_bytes()).hexdigest() != checksum.group(1):
            raise RuntimeError("The copied artifact digest differs from the build output.")
        destination = output / "bundle" / kind
        destination.mkdir(parents=True, exist_ok=True)
        os.replace(package, destination / filename)
        print(f"Copied {destination / filename} ({checksum.group(1)})")
    shutil.copyfile(evidence / "verification.log", output / "verification.log")
    run("docker", "rm", container, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError) as error:
        print(error, file=sys.stderr)
        sys.exit(1)
