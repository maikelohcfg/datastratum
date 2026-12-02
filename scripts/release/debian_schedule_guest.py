"""Exercise two actual daily triggers in the installed desktop over GTK accessibility."""

from datetime import datetime, timedelta, timezone
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

spec = importlib.util.spec_from_file_location(
    "portable", "/input/portable-workspace-ui.py"
)
portable = importlib.util.module_from_spec(spec)
spec.loader.exec_module(portable)
ui = portable.ui
SHARED = Path("/shared")


def fixture(folder):
    shutil.copytree("/input/example", folder, dirs_exist_ok=True)
    # Allow time for two native choices, credential verification and server probes.
    due = datetime.now(timezone.utc).replace(second=0, microsecond=0) + timedelta(
        minutes=3
    )
    missed = due + timedelta(minutes=2)
    path = folder / "jobs/daily-backup.yaml"
    original = path.read_text()
    if "'0 18 * * *'" not in original or "America/Cancun" not in original:
        raise ValueError("The example schedule changed, review the fixture")
    for output, occurrence, identifier, name in [
        (path, due, "daily-development-backup", "Daily development backup"),
        (
            folder / "jobs/offline-backup.yaml",
            missed,
            "daily-offline-backup",
            "Offline backup",
        ),
    ]:
        output.write_text(
            original.replace(
                "0 18 * * *", f"{occurrence.minute} {occurrence.hour} * * *"
            )
            .replace("America/Cancun", "UTC")
            .replace("daily-development-backup", identifier)
            .replace("Daily development backup", name)
        )
    manifest = folder / "datastratum.yaml"
    manifest.write_text(
        manifest.read_text().replace(
            "  - jobs/daily-backup.yaml",
            "  - jobs/daily-backup.yaml\n  - jobs/offline-backup.yaml",
        )
    )
    return due, missed


class Scheduler(portable.Workspace):
    def activation(self, directory):
        self.press("Review activation…")
        self.choose_folder(
            directory,
            "Choose local folder…",
            "Choose schedule output folder",
            "Choose",
            str(directory),
        )
        self.press("Allow this job to run on this schedule while DataStratum is open.")
        self.press("Enable schedule")
        self.enabled("Disable schedule…", True)


def run():
    if os.geteuid() == 0:
        raise RuntimeError("The package must run as the disposable unprivileged user")
    registration = ui.enable_accessibility()
    app = Scheduler("/usr/bin/datastratum-desktop")
    try:
        with (
            tempfile.TemporaryDirectory(
                dir=Path.home(), prefix="schedule-workspace-"
            ) as raw,
            tempfile.TemporaryDirectory(
                dir=Path.home(), prefix="schedule-output-"
            ) as dest,
        ):
            folder, output = Path(raw), Path(dest)
            app.launch()
            app.save_disconnected()
            due, missed = fixture(folder)
            app.choose_folder(folder)
            app.press("Review workspace trust…")
            app.press("Trust these reviewed workspace files on this device.")
            app.press("Trust reviewed files")
            app.press("Resolve connection…")
            app.select("Local profile", "Development · PostgreSQL · Development")
            app.press("Save local mapping")
            app.enabled("Connect saved profile", True)
            app.press("Jobs and schedules")
            app.select("Workspace job", "Daily development backup")
            app.activation(output)
            app.select("Workspace job", "Offline backup")
            app.activation(output)
            app.select("Workspace job", "Daily development backup")
            if time.time() >= due.timestamp():
                raise RuntimeError(
                    "The on-time trigger passed before both jobs were enabled"
                )
            ui.progress(
                "Enabled both jobs through native folder choice and explicit local consent"
            )
            time.sleep(max(0, due.timestamp() - time.time()))
            app.label("Completed")
            app.press("View receipt")
            app.label("pg_restore read the archive table of contents.")
            archives = list(output.glob("*.dump"))
            snapshots = list(output.glob("*.schema.json"))
            if len(archives) != 1 or len(snapshots) != 1:
                raise RuntimeError(
                    "Expected exactly one custom archive and schema snapshot"
                )
            archive, snapshot = archives[0], snapshots[0]
            capture = json.loads(snapshot.read_bytes())
            if (
                capture["formatVersion"] != 1
                or len(capture["fingerprint"]) != 64
                or not any(
                    t["name"] == "schedule_items" for t in capture["content"]["tables"]
                )
            ):
                raise RuntimeError(
                    "The saved snapshot did not contain the seeded table"
                )
            shutil.copyfile(archive, SHARED / "verified.dump")
            receipt = dict(
                onTimeOccurrence=due.isoformat(),
                closedOccurrence=missed.isoformat(),
                originalArchiveName=archive.name,
                archiveBytes=archive.stat().st_size,
                archiveSha256=hashlib.sha256(archive.read_bytes()).hexdigest(),
                snapshotFingerprint=capture["fingerprint"],
                snapshotFileSha256=hashlib.sha256(snapshot.read_bytes()).hexdigest(),
            )
            app.stop()
            if time.time() >= missed.timestamp():
                raise RuntimeError(
                    "The second occurrence passed while the desktop was still open"
                )
            receipt["desktopStopped"] = datetime.now(timezone.utc).isoformat()
            time.sleep(max(0, missed.timestamp() - time.time()) + 3)
            receipt["relaunchRequested"] = datetime.now(timezone.utc).isoformat()
            app.launch()
            app.choose_folder(folder)
            app.press("Jobs and schedules")
            app.select("Workspace job", "Offline backup")
            app.label("Skipped while closed or asleep")
            app.press("View receipt")
            app.label(
                "The desktop was closed, asleep or unavailable at the scheduled time."
            )
            app.press("Back to schedule")
            app.select("Workspace job", "Daily development backup")
            app.label("Completed")
            app.press("View receipt")
            app.label("pg_restore read the archive table of contents.")
            if (
                len(list(output.glob("*.dump"))) != 1
                or len(list(output.glob("*.schema.json"))) != 1
            ):
                raise RuntimeError(
                    "The skipped occurrence created an unexpected output"
                )
            receipt.update(
                completedReceiptAfterRelaunch=True,
                missedReceiptAfterRelaunch=True,
                webkit=subprocess.check_output(
                    ["dpkg-query", "-W", "-f=${Version}", "libwebkit2gtk-4.1-0"],
                    text=True,
                ),
            )
            (SHARED / "schedule.json").write_text(json.dumps(receipt, indent=2) + "\n")
            ui.progress(
                "Confirmed the original completed receipt and the skipped offline occurrence after relaunch"
            )
    finally:
        app.stop()
        app.keyboard.close()
        del registration


if __name__ == "__main__":
    run()
