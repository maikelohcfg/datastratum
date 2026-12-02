"""Operate the installed schema snapshot inspector through GTK Accessibility."""

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import time

spec = importlib.util.spec_from_file_location(
    "profile", Path(__file__).with_name("profile-ui.py")
)
ui = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ui)
SHARED = Path("/shared")


class SnapshotSurface(ui.Surface):
    def open_migration_profile(self):
        """Create an ordinary saved writer in this disposable fixture."""
        if os.environ.get("PGHOST") != "postgres.datastratum.test":
            raise ValueError("Expected the project-owned TLS fixture")
        self.stop()
        self.launch()
        name, database, user = "Staging migration", "orders_staging", "ds_migrator"
        self.action("New connection")
        self.action("PostgreSQL")
        self.field("Profile name", "profile-name", name)
        self.field("Database host", "db-host", os.environ["PGHOST"])
        self.field("Database", "db-name", database)
        self.field("Database user", "db-user", user)
        self.select("Environment", "Staging")
        self.attach_migration_credential()
        self.label("Credential ready for this target")
        self.action("Save profile")
        self.label("Profile saved on this device")
        self.action("Connect")
        self.label("Session connected")
        self.action("Close connection setup")

    def attach_migration_credential(self):
        self.action("Open native entry")
        secret = bytearray(os.environ["PGPASSWORD"].encode())
        try:
            self.enter_secret(
                secret,
                False,
                (
                    "Staging migration",
                    os.environ["PGHOST"],
                    "orders_staging",
                    "ds_migrator",
                ),
            )
        finally:
            secret[:] = bytes(len(secret))

    def open_connection(self, database="postgres", user="ds_shell_reader"):
        if os.environ["PGHOST"] != "postgres.datastratum.test" or (
            database,
            user,
        ) not in {
            ("postgres", "ds_shell_reader"),
            ("orders_dev", "ds_shell_reader"),
            ("orders_staging", "ds_shell_reader"),
            ("orders_staging", "ds_limited"),
        }:
            raise ValueError("Expected the disposable read-only PostgreSQL login")
        self.process = subprocess.Popen(
            [self.binary, "--connect-env"],
            stdin=subprocess.DEVNULL,
            env=dict(os.environ, PGDATABASE=database, PGUSER=user),
        )
        self.application = self.wait(
            "installed snapshot window",
            lambda n: (
                n.get_role_name() == "application"
                and n.get_process_id() == self.process.pid
            ),
        )

    def press(self, name):
        button = self.wait(
            name,
            lambda n: (
                n.get_name() == name
                and n.get_role_name()
                in (
                    "push button",
                    "toggle button",
                    "radio button",
                    "page tab",
                    "check box",
                )
                and n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
            ),
        )
        self.action(name, button)

    def select(self, name, value, fields=()):
        combo = self.wait(
            name,
            lambda n: (
                n.get_role_name() == "combo box" and n.get_name().startswith(name)
            ),
        )

        def matches(n):
            if n.get_role_name() != "menu item":
                return False
            label = n.get_name()
            return all(field in label for field in fields) if fields else label == value

        option = self.wait(value, matches, combo)
        if fields and sum(matches(n) for n in ui.accessible_nodes(combo)) != 1:
            raise RuntimeError("Ambiguous saved capture option")
        index = option.get_index_in_parent()
        if not 0 <= index < 50 or not combo.grab_focus():
            raise RuntimeError("Saved capture selector was unavailable")
        self.keyboard.keys("Home")
        for _ in range(index):
            self.keyboard.keys("Down")

    def contains(self, expected):
        if expected != "Definition unavailable for this login":
            self.label(expected)
            return
        detail = self.wait(
            "captured table definition",
            lambda n: n.get_name() == "Captured table definition",
        )
        self.wait(expected, lambda n: ui.visible_text(n, expected), detail)
        if "Order Lines" in ui.text_runs(detail):
            raise RuntimeError("The accessible foreign key revealed its hidden target")

        # Inspect WebKit's rendered text as well as its accessibility tree.
        keys = self.wait(
            "Keys",
            lambda n: n.get_role_name() == "toggle button" and n.get_name() == "Keys",
            detail,
        )
        if not keys.grab_focus():
            raise RuntimeError("Could not focus the captured key definitions")
        rendered = self.copy_focused_sql()
        self.keyboard.keys("Escape")
        if expected not in rendered or "Order Lines" in rendered:
            raise RuntimeError("The visible foreign key did not mask its hidden target")
        print("GTK verified the restricted definition and hidden target.", flush=True)

    def run(self):
        actions = json.loads((SHARED / "steps.json").read_text())
        if actions[0][0] != "connect":
            self.open_connection()
        for op, *args in actions:
            print("GTK snapshot:", op, *args, flush=True)
            if op == "press":
                self.press(args[0])
            elif op == "field":
                self.field(args[0], None, args[1])
            elif op == "select":
                self.select(*args)
            elif op == "receipt":
                self.select(args[0], "saved capture", args[1:])
            elif op == "connect":
                self.stop()
                self.open_connection(*args)
            elif op == "saved-writer":
                self.open_migration_profile()
            elif op == "reattach-writer":
                self.action("Open profile Staging migration")
                self.label("No credential attached")
                self.attach_migration_credential()
                self.label("Credential available until app exit.")
                self.action("Close connection setup")
            elif op == "evidence":
                scope = self.wait(args[0], lambda n: n.get_name() == args[0])
                self.label(args[1], scope)
            elif op == "read-script":
                label = args[0] if args else "Complete SQL script"
                scope = self.wait("complete SQL", lambda n: n.get_name() == label)

                def complete(node):
                    value = ui.text_runs(node)
                    return value.startswith("BEGIN;") and value.endswith("COMMIT;")

                node = self.wait("complete migration transaction", complete, scope)
                (SHARED / "reviewed.sql").write_text(
                    ui.text_runs(node), encoding="utf-8"
                )
            elif op == "contains":
                self.contains(args[0])
            elif op == "screenshot":
                self.capture_window(str(SHARED / "snapshot.png"))
            elif op == "offline":
                self.stop()
                self.launch()
            elif op == "checkpoint":
                name = args[0]
                (SHARED / (name + ".request")).touch(exist_ok=False)
                deadline = time.monotonic() + 50
                while not (SHARED / (name + ".ok")).exists():
                    if time.monotonic() > deadline or (SHARED / "abort").exists():
                        raise RuntimeError(
                            "Independent catalog check failed at " + name
                        )
                    time.sleep(0.1)
            else:
                raise ValueError(op)


if __name__ == "__main__":
    surface = SnapshotSurface(sys.argv[1])
    try:
        surface.run()
    finally:
        surface.stop()
        surface.keyboard.close()
