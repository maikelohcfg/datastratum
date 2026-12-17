"""Drive a PostgreSQL backup and restore from the installed GTK workbench."""

import importlib.util
import json
import os
from pathlib import Path
import sqlite3
import sys
import time

spec = importlib.util.spec_from_file_location(
    "snapshot", Path(__file__).with_name("postgres-snapshot-ui.py")
)
snapshot = importlib.util.module_from_spec(spec)
spec.loader.exec_module(snapshot)
ui = snapshot.ui
SHARED = Path("/shared")
PROFILES = (
    ("Recovery", "orders_recovery", "ds_restore"),
    ("Development", "orders_dev", "ds_backup"),
)


def checkpoint(name):
    (SHARED / (name + ".request")).touch()
    deadline = time.monotonic() + 80
    while not (SHARED / (name + ".ok")).exists():
        if (SHARED / "abort").exists() or time.monotonic() >= deadline:
            raise RuntimeError("Independent fixture stopped at " + name)
        time.sleep(0.15)


def check_receipts(scenario):
    path = (
        Path(os.environ["DATASTRATUM_STATE_DIR"]) / "postgres-backups/receipts.sqlite"
    )
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
        records = [
            json.loads(body)["status"]
            for (body,) in db.execute("SELECT body FROM receipt")
        ]
    assert len(records) == 2
    (archive,) = [r for r in records if r["operation"] == "backup"]
    (restore,) = [r for r in records if r["operation"] == "restore"]
    assert archive["phase"] == "saved" and restore["archiveId"] == archive["id"]
    assert archive["source"]["database"] == "orders_dev"
    assert restore["target"]["database"] == "orders_recovery"
    assert restore["phase"] == ("different" if scenario == "drift" else "verified")
    assert restore["unknownOutcome"] == (scenario == "interrupted")
    if scenario == "drift":
        (difference,) = restore["differences"]
        assert "102" in difference["object"] and "total" in difference["object"]
        assert json.loads(difference["expected"]) == "-0.00000001"
        assert json.loads(difference["observed"]) == "0.00000000"
        assert next(c for c in restore["checks"] if c["label"] == "Rows")["matched"]
    assert (
        restore["archiveHash"] == archive["archiveHash"]
        and restore["baselineHash"] == archive["baselineHash"]
    )
    print(
        "Private journal has one archive and one restore with the original outcome.",
        flush=True,
    )


class BackupSurface(snapshot.SnapshotSurface):
    def profile(self, name, db, role, secret, existing=False, connect=False):
        host = "postgres.datastratum.test"
        if existing:
            self.edit_saved_profile(name)
        else:
            self.action("New connection")
            self.action("PostgreSQL")
            self.field("Profile name", "profile-name", name)
            self.field("Database host", "db-host", host)
            self.field("Database", "db-name", db)
            self.field("Database user", "db-user", role)
        self.key_action("Open native entry")
        self.enter_secret(secret, False, (name, host, db, role))
        if existing:
            self.label("Credential available until app exit.")
        else:
            self.label("Credential ready for this target")
            self.action("Save profile")
            self.label("Profile saved on this device")
        if connect:
            self.action("Connect")
            self.label("Session connected")
        self.action("Close connection setup")

    def pick(self):
        self.key_action("Choose file…")
        chooser = self.wait(
            "native backup picker",
            lambda n: (
                n.get_name() == "Choose backup archive"
                and n.get_role_name() in ("file chooser", "dialog")
            ),
        )
        parent = chooser.get_parent()
        while parent is not None:
            if parent.get_role_name() == "document web":
                raise RuntimeError("Expected a native file picker")
            parent = parent.get_parent()
        self.keyboard.keys("ctrl+l")
        field = self.wait(
            "archive path",
            lambda n: (
                n.get_role_name() in ("entry", "text")
                and n.get_state_set().contains(ui.Atspi.StateType.EDITABLE)
                and n.get_state_set().contains(ui.Atspi.StateType.FOCUSED)
            ),
            chooser,
        )
        assert field.set_text_contents("/shared/orders.dump")
        self.action("Choose location", chooser)
        self.press("Create archive")

    def enter(self, database):
        self.press(database)
        self.press("Back up database…")

    def require_outcome(self, expected, blocked):
        result = self.wait(
            expected,
            lambda n: (
                n.get_role_name() == "heading" and n.get_name() in (expected, blocked)
            ),
        )
        if result.get_name() == expected:
            return
        path = (
            Path(os.environ["DATASTRATUM_STATE_DIR"])
            / "postgres-backups/receipts.sqlite"
        )
        with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
            (body,) = db.execute(
                "SELECT body FROM receipt ORDER BY rowid DESC LIMIT 1"
            ).fetchone()
        status = json.loads(body)["status"]
        raise RuntimeError(
            blocked
            + " "
            + repr([status[k] for k in ("message", "exitCode", "sqlstate")])
        )

    def exercise(self, scenario):
        self.launch()
        secret = bytearray(os.environ.pop("PGPASSWORD").encode())
        try:
            for profile in PROFILES:
                self.profile(*profile, secret, connect=profile[0] == "Development")
            self.enter("orders_dev")
            self.pick()
            self.require_outcome("Archive created", "Backup incomplete")
            checkpoint("archive")
            self.press("Restore to another database…")
            self.select(
                "Saved target database", "Recovery", ("Recovery", "orders_recovery")
            )
            self.label("orders_recovery")
            self.press("Check target")
            self.require_outcome("Destination checks", "Restore blocked")
            self.press("Review restore…")
            checkpoint("review")
            if scenario == "interrupted":
                checkpoint("arm")
            self.press("I trust the creators of this archive’s database objects.")
            self.press("Restore to orders_recovery")
            if scenario == "interrupted":
                checkpoint("waiting")
                self.stop()
                checkpoint("exited")
                self.launch()
                self.profile(*PROFILES[0], secret, existing=True, connect=True)
                self.enter("orders_recovery")
                self.label("Saved backup and restore receipts")
                receipt = self.wait(
                    "saved restore receipt",
                    lambda n: (
                        n.get_role_name() in ("button", "push button")
                        and "orders_recovery" in n.get_name()
                        and "restore" in n.get_name().lower()
                    ),
                )
                self.press(receipt.get_name())
                self.label("The original restore outcome remains unknown.")
            else:
                self.label("Restore acknowledged")
            checkpoint("restored")
            if scenario == "drift":
                checkpoint("drift")
            self.press(
                "Check on fresh connection"
                if scenario == "interrupted"
                else "Verify restored database"
            )
            self.label(
                {
                    "success": "Archived contents verified",
                    "drift": "Restored contents differ",
                    "interrupted": "Archived contents observed",
                }[scenario]
            )
            if scenario == "drift":
                self.label("Observed differences")
                # Bring the last comparison into view for the evidence screenshot.
                bottom = self.wait(
                    "end of comparison", lambda n: n.get_name() == "Back to backups"
                )
                assert bottom.grab_focus()
            if scenario == "interrupted":
                self.label("The original restore outcome remains unknown.")
            check_receipts(scenario)
            self.capture_window("/shared/result.png")
            print(
                "Installed workbench completed the "
                + scenario
                + " restore walkthrough.",
                flush=True,
            )
        finally:
            secret[:] = bytes(len(secret))


if __name__ == "__main__":
    listener = ui.enable_accessibility()
    surface = BackupSurface(sys.argv[1])
    try:
        surface.exercise(sys.argv[2])
    except Exception:
        if surface.application:
            print(
                "Last desktop headings:",
                [
                    n.get_name()
                    for n in ui.accessible_nodes(surface.application)
                    if n.get_role_name() == "heading"
                ],
                flush=True,
            )
        raise
    finally:
        surface.stop()
        surface.keyboard.close()
