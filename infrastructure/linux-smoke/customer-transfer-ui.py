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
    def save_profile(self, engine, name, host, database, role, secret, environment=None):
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
        if environment:
            self.select("Environment", environment)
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

    def wait_transfer_state(self, expected, predicate):
        deadline = time.monotonic() + 240
        previous = ()
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise RuntimeError("The desktop exited while waiting for " + expected)
            headings = []
            for node in ui.accessible_nodes(self.application):
                try:
                    role = node.get_role_name()
                    name = node.get_name()
                    if role == "heading":
                        name = name or ui.text_runs(node)
                        headings.append(name)
                    if predicate(node, role, name):
                        return
                except ui.GLib.Error:
                    # WebKit retires progress nodes when a receipt changes.
                    continue
            current = tuple(headings)
            if current and current != previous:
                print("Transfer screen: " + " · ".join(current), flush=True)
                previous = current
            time.sleep(0.3)
        raise RuntimeError(f"Waiting for {expected}. Last headings: {previous}")

    def wait_button(self, name):
        self.wait_transfer_state(
            name,
            lambda node, role, title: role in ("button", "push button")
            and title == name
            and node.get_state_set().contains(ui.Atspi.StateType.ENABLED),
        )

    def wait_reconciled(self, count):
        def matches(_node, role, title):
            quantity, suffix, rest = title.partition(" customers reconciled")
            if role != "heading" or not suffix or rest:
                return False
            digits = "".join(c for c in quantity if c.isdecimal())
            return digits == str(count)

        self.wait_transfer_state(f"{count} customers reconciled", matches)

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
        self.wait_reconciled(100_000)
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
