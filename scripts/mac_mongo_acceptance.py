"""Run the packaged macOS collection browser against a dedicated, read-only MongoDB TLS login."""

import argparse
from contextlib import contextmanager
import hashlib
import os
from pathlib import Path
import plistlib
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time

from fixtures.mongo_browse import AUTH_DATABASE, DATABASE, HIDDEN, MARKER, READER, REPO, start


def verify_saved(executable, fixture, state, capture, destination):
    selected = fixture.root / "selected-fixture.pem"
    pem = (fixture.root / "ca.crt").read_bytes()
    selected.write_bytes(pem)
    digest = hashlib.sha256(pem).hexdigest()
    env = {**os.environ, **fixture.cli_env(), "DATASTRATUM_STATE_DIR": str(state),
           "DS_PROOF_CA_SOURCE": str(selected), "DS_PROOF_CA_DIGEST": digest}
    accepted, rejected = fixture.auth_counts()
    _, initial_open = fixture.cursor_counts()
    for mode in ("--mongo-profile-create", "--mongo-profile-reopen"):
        command = ["bash", "scripts/macos-sql-ui.sh", str(executable), mode]
        if mode.endswith("create") and destination:
            command.extend(("--screenshot", str(capture)))
        subprocess.run(command, cwd=REPO, env=env, timeout=220, check=True)
        with sqlite3.connect((state / "profiles.sqlite").as_uri() + "?mode=ro", uri=True) as db:
            version = db.execute("PRAGMA user_version").fetchone()[0]
            old = version == 3
            common = "connection_profile" if old else "saved_profile" if version < 6 else "server_profile"
            direct = "mongo_profile" if old else "direct_profile"
            profiles = db.execute("SELECT c.id,c.revision,c.storage,c.native_ref,m.auth_database,m.ca_sha256,m.ca_pem "
                                  f"FROM {common} c JOIN {direct} m ON m.profile_id=c.id").fetchall()
        if len(profiles) != 1 or profiles[0][1:] != (1, "session", None, AUTH_DATABASE, digest, pem):
            raise RuntimeError("Expected a single session-only profile with the original CA bytes and separate authentication database")
        if mode.endswith("create"):
            selected.rename(fixture.root / "moved-after-save.pem")
    with sqlite3.connect((state / "activity.sqlite").as_uri() + "?mode=ro", uri=True) as db:
        reads = db.execute("SELECT connection_id,revision,session_id,state FROM operation WHERE actor='desktop' "
                           "AND action='document_browse'").fetchall()
    if len(reads) != 2 or any((r[0], r[1], r[3]) != (profiles[0][0], 1, "completed") for r in reads) or reads[0][2] == reads[1][2]:
        raise RuntimeError("Two native reconnects must read the same saved revision through independent session leases")
    for file in state.rglob("*"):
        if not file.is_file():
            continue
        data = file.read_bytes()
        blocked = [fixture.password.strip(), fixture.owner]
        if file.name.startswith("activity.sqlite"):
            blocked += [READER, DATABASE, AUTH_DATABASE, str(fixture.root), HIDDEN, MARKER, "9007199254740993"]
        if any(value.encode() in data for value in blocked):
            raise RuntimeError("A secret, target, or document value was retained outside its permitted store")
    passed, failed = fixture.auth_counts()
    _, opened = fixture.cursor_counts()
    if passed < accepted + 4 or failed != rejected or opened != initial_open:
        raise RuntimeError("Expected separate successful native Test/Connect logins and cursor release after the app exited")
    if destination:
        if not capture.is_file() or capture.stat().st_size < 5000:
            raise RuntimeError("The native tested profile was not captured")
        shutil.copyfile(capture, destination)
    print(f"Verified macOS saved profile on MongoDB {fixture.version}: {passed - accepted} native TLS logins, "
          "two app launches, two distinct document leases, session credentials re-entered, original CA retained after its source moved.")


def verify(executable, server, destination, saved):
    with tempfile.TemporaryDirectory(prefix="datastratum-mongo-mac-") as tmp:
        directory = Path(tmp).resolve()
        with start(directory, server, auth_database=AUTH_DATABASE if saved else DATABASE) as fixture:
            state = directory / "desktop-state"
            capture = directory / "workbench.png"
            if saved:
                verify_saved(executable, fixture, state, capture, destination)
                return
            before_finds, before_get_more, before_open = fixture.browse_counts()
            command = ["bash", "scripts/macos-sql-ui.sh", str(executable), "--mongo"]
            if destination:
                command.extend(("--screenshot", str(capture)))
            env = {**os.environ, **fixture.cli_env(), "DATASTRATUM_STATE_DIR": str(state)}
            subprocess.run(command, cwd=REPO, env=env, timeout=220, check=True)
            # Desktop keyset reads use a bounded find per page. The small fixture fits
            # in a single batch per find. The CLI cursor test separately requires getMore.
            after_finds, after_get_more, after_open = fixture.browse_counts()
            if after_finds - before_finds < 4 or after_open != before_open:
                raise RuntimeError(f"Expected native page reads and all cursors closed, observed "
                                   f"{after_finds - before_finds} finds and {after_open - before_open} extra cursors")
            journal = state / "activity.sqlite"
            with sqlite3.connect(journal.as_uri() + "?mode=ro", uri=True) as db:
                operations = db.execute("SELECT action, state, actor FROM operation").fetchall()
            expected = {("metadata", "completed", "desktop"), ("document_browse", "completed", "desktop"),
                        ("document_browse", "failed", "desktop")}
            if set(operations) != expected:
                raise RuntimeError("The packaged window did not finish its catalog, document and denied reads")
            hidden = (fixture.password.strip(), HIDDEN, READER, DATABASE, MARKER, str(directory),
                      "9007199254740993", "private-document-sentinel", "literal.path")
            for file in state.rglob("*"):
                if file.is_file():
                    data = file.read_bytes()
                    if any(marker.encode() in data for marker in hidden):
                        raise RuntimeError("Private desktop state retained credentials, target names, filters or BSON")
            if destination:
                if not capture.is_file() or capture.stat().st_size < 5000:
                    raise RuntimeError("The requested native workbench screenshot was not captured")
                shutil.copyfile(capture, destination)
            print(f"Verified the native macOS workbench on MongoDB {fixture.version} over TLS, "
                  f"{len(operations)} redacted desktop receipts and "
                  f"{after_finds - before_finds} finds, {after_get_more - before_get_more} getMores. All cursors closed.")


@contextmanager
def package_executable(package):
    if package.suffix.lower() != ".dmg":
        if package.name != "datastratum-desktop" or not package.is_file():
            raise ValueError("Supply a real DataStratum.app executable or its DMG")
        yield package
        return
    checksum = hashlib.sha256(package.read_bytes()).hexdigest()
    mounted = subprocess.check_output(["hdiutil", "attach", "-readonly", "-nobrowse", "-plist", str(package)], timeout=45)
    entities = plistlib.loads(mounted)["system-entities"]
    disks = [e["dev-entry"] for e in entities if "dev-entry" in e]
    volumes = [Path(e["mount-point"]) for e in entities if "mount-point" in e]
    if not disks:
        raise RuntimeError("The mounted disk image did not identify its block device")
    try:
        if len(volumes) != 1 or not os.statvfs(volumes[0]).f_flag & os.ST_RDONLY:
            raise RuntimeError("A single read-only DataStratum volume was expected")
        executable = volumes[0] / "DataStratum.app/Contents/MacOS/datastratum-desktop"
        if not executable.is_file():
            raise RuntimeError("No DataStratum application was found in the mounted volume")
        yield executable
    finally:
        # WebKit can hold the read-only image briefly after its app window exits.
        for attempt in range(5):
            detached = subprocess.run(["hdiutil", "detach", disks[0]], timeout=45, stdout=subprocess.DEVNULL)
            if detached.returncode != 16 or attempt == 4:
                detached.check_returncode()
                break
            time.sleep(1)
    print(f"Verified and detached read-only DMG, SHA-256 {checksum}.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path, help="The release DMG or executable inside a DataStratum.app package")
    parser.add_argument("--server", choices=("7.0", "8.0"), default="8.0")
    parser.add_argument("--screenshot", type=Path, help="Save the native BSON inspector or tested connection form as a PNG")
    parser.add_argument("--saved-profile", action="store_true", help="create a saved session-only profile and reconnect after restart")
    args = parser.parse_args()
    package = args.package.resolve()
    if sys.platform != "darwin" or not package.is_file():
        parser.error("A real DataStratum macOS package is required")
    dest = args.screenshot.resolve() if args.screenshot else None
    if dest and (dest.suffix.lower() != ".png" or not dest.parent.is_dir()):
        parser.error("The screenshot needs a .png filename in an existing directory")
    with package_executable(package) as executable:
        verify(executable, args.server, dest, args.saved_profile)


if __name__ == "__main__":
    main()
