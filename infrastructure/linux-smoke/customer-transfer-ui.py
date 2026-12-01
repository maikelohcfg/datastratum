"""Exercise the installed workbench through two saved profiles and their native credentials."""

import hashlib
import importlib.util
import os
from pathlib import Path
import sys
import time


def load(name, file):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(file))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


snapshot = load("transfer_snapshot_ui", "postgres-snapshot-ui.py")
certificates = load("transfer_ca_ui", "mongo-profile-ui.py")
ui = snapshot.ui


class TransferSurface(snapshot.SnapshotSurface):
    def save_profile(self, engine, name, host, database, role, secret):
        self.action("New connection")
        self.action(engine)
        self.field("Profile name", "profile-name", name)
        self.field("Database host", "db-host", host)
        self.field(
            "Database" if engine == "PostgreSQL" else "Target database",
            "db-name",
            database,
        )
        self.field("Database user", "db-user", role)
        if engine == "MySQL":
            ca = Path("/input/ca.crt")
            certificates.Profile.chooser(
                self, ca, hashlib.sha256(ca.read_bytes()).hexdigest()
            )
        self.key_action("Open native entry")
        self.enter_secret(secret, False, (name, host, database, role))
        self.label(
            "Credential ready for this target"
            if engine == "PostgreSQL"
            else "Credential ready for this draft"
        )
        self.action("Save profile")
        self.label(
            "Profile saved on this device"
            if engine == "PostgreSQL"
            else "Profile saved"
        )
        if engine == "PostgreSQL":
            self.action("Connect")
            self.label("Session connected")
        self.action("Close connection setup")

    def wait_button(self, name):
        deadline = time.monotonic() + 240
        while time.monotonic() < deadline:
            if any(
                n.get_name() == name
                and n.get_role_name() == "push button"
                and n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
                for n in ui.accessible_nodes(self.application)
            ):
                break
            time.sleep(0.3)
        else:
            headings = [
                n.get_name()
                for n in ui.accessible_nodes(self.application)
                if n.get_role_name() == "heading"
            ]
            raise RuntimeError(
                "Transfer did not finish. Desktop headings: " + str(headings)
            )

    def exercise(self, scenario):
        self.launch()
        secret = bytearray(os.environ.pop("PGPASSWORD").encode())
        try:
            self.save_profile(
                "MySQL",
                "Reporting",
                "mysql.datastratum.test",
                "datastratum_fixture",
                "ds_transfer",
                secret,
            )
            self.save_profile(
                "PostgreSQL",
                "Development",
                "postgres.datastratum.test",
                "postgres",
                "ds_reader",
                secret,
            )
        finally:
            secret[:] = bytes(len(secret))
        self.press("customers")
        self.label("100 rows shown")
        print(
            "Opened customers from a saved Development profile with a separate saved Reporting destination.",
            flush=True,
        )
        if scenario == "--profiles-only":
            return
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
        self.press("Start transfer to Reporting")
        if scenario == "--duplicate":
            self.wait_button("Inspect conflicting row")
            self.press("Inspect conflicting row")
            self.label("MySQL 1062 · SQLSTATE 23000")
            self.capture_window("/shared/conflict.png")
            Path("/shared/conflict-seen").touch()
            deadline = time.monotonic() + 45
            while not Path("/shared/conflict-cleared").exists():
                if time.monotonic() > deadline:
                    raise RuntimeError(
                        "Independent owner check did not clear the fixture conflict"
                    )
                time.sleep(0.1)
            self.press("Check checkpoint")
            self.wait_button("Review chunk…")
            self.press("Review chunk…")
            self.press("Insert reviewed chunk")
        self.wait_button("Reconcile transfer")
        self.press("Reconcile transfer")
        self.label("100,000 customers reconciled")
        self.capture_window("/shared/transfer.png")
        print(
            "The installed application approved, transferred and reconciled 100,000 customers.",
            flush=True,
        )


if __name__ == "__main__":
    listener = ui.enable_accessibility()
    surface = TransferSurface(sys.argv[1])
    try:
        surface.exercise(sys.argv[2] if len(sys.argv) > 2 else "transfer")
    finally:
        surface.stop()
        surface.keyboard.close()
