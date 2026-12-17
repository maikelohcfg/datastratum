"""Exercise the release desktop SQLite picker, admission, receipt and disconnect using disposable files."""

import argparse
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import platform
import plistlib
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from uuid import UUID

from fixtures.local_files import sqlite_files, verify_sqlite


ROOT = Path(__file__).resolve().parents[1]
SMOKE = ROOT / "infrastructure/linux-smoke"
SQLITE_VERSION = "3.54.1"  # SQLite bundled by the workspace's libsqlite3-sys 0.39.1.
COLLISION = b"already occupied by another application\n"


def steps(files, state):
    flow = []

    def select(path, trigger="Choose file…", kind="open"):
        flow.append(["pick", trigger, str(path), kind])

    def start():
        flow.extend([["press", "New connection"], ["press", "SQLite"], ["text", "Open database file"]])

    def close():
        flow.append(["press", "Close dialog"])

    def receipt(file, mode, phase, title="Session open"):
        flow.extend([["receipt", title, str(file), mode, phase], ["observe", phase]])

    def disconnect():
        flow.extend([["press", "Disconnect"], ["text", "Disconnected"]])

    sample = files / "ecommerce.sqlite3"
    start()
    select(sample)
    flow.extend([["pick", "Choose another…", str(sample), "cancel"], ["text", str(sample)],
                 ["checked", "Read only"], ["press", "Open database"]])
    receipt(sample, "Read only", "existing_ro")
    flow.append(["screenshot"])
    disconnect()
    flow.append(["observe", "closed_ro"])
    start()
    select(sample)
    flow.extend([["press", "Read and write"], ["checked", "Read and write"], ["press", "Open database"]])
    receipt(sample, "Read and write", "existing_rw")
    disconnect()
    start()
    select(files / "readonly.sqlite3")
    flow.extend([["press", "Read and write"], ["press", "Open database"], ["text", "File access denied"],
                 ["checked", "Read and write"], ["press", "Read only"], ["press", "Open database"]])
    receipt(files / "readonly.sqlite3", "Read only", "permission_ro")
    disconnect()
    start()
    select(files / "malformed.sqlite3")
    flow.extend([["press", "Open database"], ["text", "File format unavailable"], ["text", "SQLITE_NOTADB · 26"]])
    close()
    start()
    select(state / "protected.sqlite3", kind="protected")
    flow.append(["text", "Private DataStratum file"])
    close()
    start()
    select(files / "displaced.sqlite3")
    flow.extend([["observe", "replace_selected"], ["press", "Open database"], ["text", "File changed at this location"]])
    close()
    start()
    select(files / "live.sqlite3")
    flow.append(["press", "Open database"])
    receipt(files / "live.sqlite3", "Read only", "replace_live")
    flow.extend([["retired"], ["observe", "retired"], ["press", "Choose file again"], ["text", "Choose a SQLite database"]])
    flow.append(["press", "Create new"])
    select(files / "collision.sqlite3", "Choose location…", "create")
    flow.extend([["observe", "create_collision"], ["press", "Create database"], ["text", "A file already exists here"]])
    select(files / "created.sqlite3", "Choose another…", "create")
    flow.extend([["observe", "before_create"], ["press", "Create database"]])
    receipt(files / "created.sqlite3", "Read and write", "created", "New database open")
    # Quit with the file open. A restart must not silently restore this authorization.
    flow.extend([["restart"], ["text", "Disconnected"], ["observe", "restart_closed"]])
    start()
    select(files / "created.sqlite3")
    flow.extend([["checked", "Read only"], ["press", "Open database"]])
    receipt(files / "created.sqlite3", "Read only", "reopened")
    disconnect()
    flow.append(["observe", "finished"])
    return flow


def descriptor_modes(pid, path):
    if sys.platform == "darwin":
        result = subprocess.run(["/usr/sbin/lsof", "-a", "-p", str(pid), "-Ffa", str(path)],
                                capture_output=True, text=True, check=False)
        if result.returncode not in (0, 1) or result.stderr:
            raise RuntimeError(f"Could not inspect the owned process's file descriptors: {result.stderr}")
        return [line[1:] for line in result.stdout.splitlines() if line.startswith("a")]
    target = path.stat()
    modes = []
    for fd in Path(f"/proc/{pid}/fd").iterdir():
        try:
            held = fd.stat()
            if (held.st_dev, held.st_ino) != (target.st_dev, target.st_ino):
                continue
            info = (Path(f"/proc/{pid}/fdinfo") / fd.name).read_text()
            flags = int(re.search(r"^flags:\s+(\d+)$", info, re.M)[1], 8)
            modes.append({os.O_RDONLY: "r", os.O_RDWR: "u", os.O_WRONLY: "w"}[flags & os.O_ACCMODE])
        except FileNotFoundError:  # The process may close unrelated WebView descriptors.
            continue
    return modes


def exercise(binary, root, runner, screenshot):
    files = root / ("files-" + root.name)
    files.mkdir()
    state = root / "state"
    state.mkdir(mode=0o700)
    sqlite_files(files)
    sample = files / "ecommerce.sqlite3"
    verify_sqlite(sample)
    original = sample.read_bytes()
    for name in ("readonly", "displaced", "live"):
        shutil.copyfile(sample, files / (name + ".sqlite3"))
    (files / "readonly.sqlite3").chmod(0o444)
    shutil.copyfile(sample, state / "protected.sqlite3")
    invalid = files / "malformed.sqlite3"
    invalid.write_bytes(b"This is not an SQLite database.\n" * 80)
    invalid_hash = hashlib.sha256(invalid.read_bytes()).digest()
    flow = steps(files, state)
    (root / "steps.json").write_text(json.dumps(flow))
    env = {**os.environ, "DATASTRATUM_STATE_DIR": str(state)}
    child = subprocess.Popen([*runner, str(binary), str(root)], env=env)
    receipt_ids = set()
    original_pid = None
    try:
        for op, *args in flow:
            if op != "observe":
                continue
            phase = args[0]
            request = root / (phase + ".request")
            deadline = time.monotonic() + 140
            while not request.exists():
                if child.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("The desktop did not reach " + phase)
                time.sleep(.08)
            pid = int((root / "product.pid").read_text())
            if phase == "existing_ro":
                original_pid = pid
            if phase == "restart_closed" and original_pid == pid:
                raise RuntimeError("Restart did not launch a fresh native process")
            if phase in ("existing_ro", "existing_rw", "permission_ro", "replace_live", "created", "reopened"):
                _, title, path_str, mode, _ = next(s for s in flow if s[0] == "receipt" and s[-1] == phase)
                path = Path(path_str)
                labels = json.loads((root / (phase + ".json")).read_text())
                candidates = {str(UUID(v)) for v in labels if re.fullmatch(r"[0-9A-Fa-f-]{36}", v)}
                if len(candidates) != 1 or candidates & receipt_ids:
                    raise RuntimeError("Receipt lacked one fresh session identifier: " + phase)
                receipt_ids.update(candidates)
                size = path.stat().st_size
                for value in (title, path.name, path_str, SQLITE_VERSION, "File location", "SQLite runtime", "Session"):
                    if value not in labels:
                        raise RuntimeError(f"Receipt omitted {value!r} in {phase}: {labels}")
                # WebKitGTK can expose the access paragraph as a single text
                # node. Check the exact mode and byte count in either tree.
                sizes = {f"{size} bytes", f"{size:,} bytes"}
                separate = mode in labels and "File size at open" in labels and sizes.intersection(labels)
                combined = any(f"{mode} · File size at open {value}" in labels for value in sizes)
                if not (separate or combined):
                    raise RuntimeError(f"Missing access mode or exact file size {size} on receipt: {labels}")
                modes = descriptor_modes(pid, path)
                if not modes or (mode == "Read only" and set(modes) != {"r"}) or (mode == "Read and write" and "u" not in modes):
                    raise RuntimeError(f"File descriptor access {modes} disagrees with {phase}: {mode}")
                print(f"{phase}: SQLite {SQLITE_VERSION}, {size} bytes, fresh session, descriptor access {modes}.", flush=True)
            if phase in ("replace_selected", "replace_live"):
                path = files / ("displaced.sqlite3" if phase == "replace_selected" else "live.sqlite3")
                path.rename(path.with_suffix(".original"))
                shutil.copyfile(sample, path)
            if phase == "create_collision":
                with (files / "collision.sqlite3").open("xb") as other:
                    other.write(COLLISION)
            if phase == "before_create":
                if (files / "collision.sqlite3").read_bytes() != COLLISION or (files / "created.sqlite3").exists():
                    raise RuntimeError("Review touched a new destination or collision data changed")
            if phase in ("created", "reopened", "finished"):
                new = files / "created.sqlite3"
                if not new.read_bytes().startswith(b"SQLite format 3\0") or (new.stat().st_mode & 0o777) != 0o600:
                    raise RuntimeError("New database did not have its SQLite header and private file permissions")
                with closing(sqlite3.connect(new.as_uri() + "?mode=ro&immutable=1", uri=True)) as db:
                    if db.execute("PRAGMA integrity_check").fetchall() != [("ok",)] or db.execute("SELECT * FROM sqlite_schema").fetchall():
                        raise RuntimeError("The independently opened created database was invalid or nonempty")
            if phase in ("closed_ro", "retired", "restart_closed", "finished"):
                closed = {"closed_ro": sample, "retired": files / "live.original", "restart_closed": files / "created.sqlite3",
                          "finished": files / "created.sqlite3"}[phase]
                if descriptor_modes(pid, closed):
                    raise RuntimeError("The app still holds the retired file " + phase)
            (root / (phase + ".ok")).touch()
            print(f"Observed {phase}.", flush=True)
        if child.wait(timeout=30):
            raise RuntimeError("Desktop picker checks failed")
    finally:
        if child.poll() is None:
            (root / "abort").touch()
            try:
                child.wait(timeout=12)
            except subprocess.TimeoutExpired:
                child.terminate()
                child.wait(timeout=10)
    if (sample.read_bytes() != original or (state / "protected.sqlite3").read_bytes() != original
            or (files / "readonly.sqlite3").read_bytes() != original or invalid_hash != hashlib.sha256(invalid.read_bytes()).digest()
            or (files / "collision.sqlite3").read_bytes() != COLLISION):
        raise RuntimeError("The opened, read-only, invalid, protected or collision fixture changed")
    verify_sqlite(sample)
    profile_store = state / "profiles.sqlite"
    with closing(sqlite3.connect(profile_store.as_uri() + "?mode=ro", uri=True)) as db:
        if db.execute("SELECT COUNT(*) FROM server_profile").fetchone() != (0,):
            raise RuntimeError("The local SQLite session created a saved connection profile")
    if screenshot:
        shutil.copyfile(root / "receipt.png", screenshot)
    print("Six distinct local sessions, confirmed file modes, picker cancellation, identity loss, protected/invalid files, collision, restart and release passed.")


def linux(package, screenshot):
    from debian_mysql_profile_acceptance import GUEST_IMAGE
    with tempfile.TemporaryDirectory(prefix="ds-sqlite-proof-") as directory:
        bridge = Path(directory).resolve()
        bridge.chmod(0o777)
        mounts = [(package, "app.deb"), (Path(__file__).resolve(), "sqlite_file_acceptance.py"),
                  (ROOT / "scripts/fixtures/local_files.py", "fixtures/local_files.py")]
        mounts.extend((SMOKE / name, name) for name in ("sqlite-file-deb.sh", "sqlite-file-ui.py", "profile-ui.py"))
        command = ["docker", "run", "--rm", "--init", "--pull=never", "--platform", "linux/amd64",
                   "--user", "smoketest", "--network", "none", "--shm-size=256m",
                   "--mount", f"type=bind,src={bridge},dst=/capture"]
        for source, dest in mounts:
            command.extend(["--mount", f"type=bind,src={source},dst=/proof/{dest},readonly"])
        subprocess.run([*command, GUEST_IMAGE, "timeout", "--kill-after=5s", "500s", "bash", "/proof/sqlite-file-deb.sh"], check=True)
        if screenshot:
            shutil.copyfile(bridge / "receipt.png", screenshot)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path, help="The release DMG, .app executable, or amd64 DEB")
    parser.add_argument("--screenshot", type=Path, help="Save the packaged receipt to this PNG")
    parser.add_argument("--inside-guest", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    checksum = hashlib.sha256(package.read_bytes()).hexdigest()
    if args.inside_guest:
        with tempfile.TemporaryDirectory(prefix="ds-sqlite-") as directory:
            exercise(package, Path(directory).resolve(), [sys.executable, "/proof/sqlite-file-ui.py"], args.screenshot)
    elif package.suffix == ".deb":
        linux(package, args.screenshot)
    elif sys.platform == "darwin":
        from mac_mongo_acceptance import package_executable
        with Path("/System/Library/Frameworks/WebKit.framework/Resources/Info.plist").open("rb") as info:
            print(f"macOS {platform.mac_ver()[0]} {platform.machine()}, WebKit {plistlib.load(info)['CFBundleVersion']}.", flush=True)
        with tempfile.TemporaryDirectory(prefix="ds-sqlite-", dir="/private/tmp") as directory:
            root = Path(directory)
            runner = root / "sqlite-file-ui"
            subprocess.run(["xcrun", "clang", "-fobjc-arc", "-Wall", "-Wextra", "-Werror", "-framework", "Cocoa",
                            "-framework", "ApplicationServices", str(ROOT / "scripts/macos-sqlite-file-ui.m"), "-o", str(runner)], check=True)
            with package_executable(package) as binary:
                exercise(binary, root, [str(runner)], args.screenshot)
    else:
        parser.error("Use a native Mac for the DMG or supply a local amd64 Debian package")
    if hashlib.sha256(package.read_bytes()).hexdigest() != checksum:
        raise RuntimeError("Package bytes changed during acceptance")
    print(("Extracted executable SHA-256 " if args.inside_guest else "Package SHA-256 ") + checksum, flush=True)


if __name__ == "__main__":
    main()
