"""Restart the installed workbench while its first MySQL COMMIT is waiting for an ACK."""

import importlib.util
import json
import os
from pathlib import Path
import sqlite3
import sys
import time


def load():
    spec = importlib.util.spec_from_file_location(
        "transfer_ui", Path(__file__).with_name("transfer-base-ui.py")
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


base = load()
SHARED = Path("/shared")
PROFILES = (
    (
        "MySQL",
        "Reporting",
        "mysql.datastratum.test",
        "datastratum_fixture",
        "ds_transfer",
    ),
    ("PostgreSQL", "Development", "postgres.datastratum.test", "postgres", "ds_reader"),
)


def rendezvous(stage):
    (SHARED / (stage + ".request")).touch()
    deadline = time.monotonic() + 75
    while not (SHARED / (stage + ".ok")).exists():
        if (SHARED / "abort").exists() or time.monotonic() >= deadline:
            raise RuntimeError("Fixture did not confirm " + stage)
        time.sleep(0.1)


def check_journal():
    files = list(Path(os.environ["DATASTRATUM_STATE_DIR"]).rglob("transfers.sqlite"))
    assert len(files) == 1
    with sqlite3.connect(files[0].as_uri() + "?mode=ro", uri=True) as db:
        [(record, held)] = db.execute("SELECT record,held FROM run").fetchall()
        attempts = db.execute(
            "SELECT ordinal,attempt,outcome,observation FROM attempt ORDER BY ordinal,attempt"
        ).fetchall()
    status = json.loads(record)["status"]
    assert held == 0 and status["phase"] == "verified"
    assert (
        status["acknowledgedRows"],
        status["observedRows"],
        status["unknownAttempts"],
    ) == (1007, 1000, 1)
    assert [
        (ordinal, outcome, observation) for ordinal, _, outcome, observation in attempts
    ] == [
        (0, "unknown", "all_match"),
        (1, "acknowledged", None),
        (2, "acknowledged", None),
    ]
    print(
        "Journal retained the original unknown attempt with all 1,000 values observed. "
        "Two later chunks acknowledged 1,007 rows. No chunk was inserted twice.",
        flush=True,
    )


class RecoverySurface(base.TransferSurface):
    def reattach(self, profile, secret):
        engine, name, host, database, role = profile
        self.edit_saved_profile(name)
        self.key_action("Open native entry")
        self.enter_secret(secret, False, (name, host, database, role))
        if engine == "PostgreSQL":
            self.label("Credential available until app exit.")
            self.action("Connect")
            self.label("Session connected")
        else:
            self.label("Session credential attached")
        self.action("Close connection setup")

    def exercise_recovery(self):
        self.launch()
        secret = bytearray(os.environ.pop("PGPASSWORD").encode())
        try:
            for profile in PROFILES:
                self.save_profile(*profile, secret)
            self.press("customers")
            self.label("100 rows shown")
            self.press("Transfer to MySQL…")
            self.select(
                "Saved MySQL connection",
                "Reporting",
                ("Reporting", "datastratum_fixture", "r1"),
            )
            self.select("Existing MySQL table", "datastratum_fixture.customers")
            self.press("Check mappings")
            self.press("Inspect joined_at mapping")
            self.select("Timestamp interpretation", "Store UTC calendar values")
            self.press("Review transfer…")
            rendezvous("arm")
            self.press("Start transfer to Reporting")
            rendezvous("commit-waiting")
            self.stop()
            rendezvous("desktop-exited")
            self.launch()
            for profile in PROFILES:
                self.reattach(profile, secret)
        finally:
            secret[:] = bytes(len(secret))
        self.press("customers")
        self.label("100 rows shown")
        self.press("Transfer to MySQL…")
        self.label("Saved transfer receipts")
        button = self.wait(
            "saved Reporting customer transfer receipt",
            lambda n: (
                n.get_role_name() in ("button", "push button")
                and "Reporting" in n.get_name()
                and "datastratum_fixture.customers" in n.get_name()
            ),
        )
        self.press(button.get_name())
        self.press("Check uncertain chunk")
        self.label("The original commit acknowledgement remains unknown.")
        self.press("Review resume…")
        rendezvous("resume-review")
        self.press("Resume transfer")
        self.wait_button("Reconcile transfer")
        self.press("Reconcile transfer")
        self.wait_reconciled(2007)
        self.label("The original commit acknowledgement remains unknown.")
        self.capture_window("/shared/recovered.png")
        check_journal()


if __name__ == "__main__":
    listener = base.ui.enable_accessibility()
    surface = RecoverySurface(sys.argv[1])
    try:
        surface.exercise_recovery()
    finally:
        surface.stop()
        surface.keyboard.close()
