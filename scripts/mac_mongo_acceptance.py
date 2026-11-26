"""Run the packaged macOS collection browser against a dedicated, read-only MongoDB TLS login."""

import argparse
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile

from fixtures.mongo_browse import DATABASE, HIDDEN, MARKER, READER, REPO, start


def verify(executable, server, destination):
    with tempfile.TemporaryDirectory(prefix="datastratum-mongo-mac-") as tmp:
        directory = Path(tmp).resolve()
        with start(directory, server) as fixture:
            state = directory / "desktop-state"
            capture = directory / "workbench.png"
            before_get_more, before_open = fixture.cursor_counts()
            command = ["bash", "scripts/macos-sql-ui.sh", str(executable), "--mongo"]
            if destination:
                command.extend(("--screenshot", str(capture)))
            env = {**os.environ, **fixture.cli_env(), "DATASTRATUM_STATE_DIR": str(state)}
            subprocess.run(command, cwd=REPO, env=env, timeout=220, check=True)
            after_get_more, after_open = fixture.cursor_counts()
            if after_get_more <= before_get_more or after_open != before_open:
                raise RuntimeError("Expected native getMore traffic and no open cursor after the desktop closed")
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
                  f"{after_get_more - before_get_more} server getMores. All cursors closed.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path, help="The executable inside the DataStratum.app package")
    parser.add_argument("--server", choices=("7.0", "8.0"), default="8.0")
    parser.add_argument("--screenshot", type=Path, help="Save the native BSON inspector as a PNG")
    args = parser.parse_args()
    exe = args.executable.resolve()
    if sys.platform != "darwin" or exe.name != "datastratum-desktop" or not exe.is_file():
        parser.error("A real DataStratum macOS executable is required")
    dest = args.screenshot.resolve() if args.screenshot else None
    if dest and (dest.suffix.lower() != ".png" or not dest.parent.is_dir()):
        parser.error("The screenshot needs a .png filename in an existing directory")
    verify(exe, args.server, dest)


if __name__ == "__main__":
    main()
