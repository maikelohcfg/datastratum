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
    def open_connection(self):
        if (
            os.environ["PGUSER"] != "ds_shell_reader"
            or os.environ["PGHOST"] != "postgres.datastratum.test"
        ):
            raise ValueError("Expected the disposable read-only PostgreSQL login")
        self.process = subprocess.Popen(
            [self.binary, "--connect-env"], stdin=subprocess.DEVNULL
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
                in ("push button", "toggle button", "radio button", "page tab")
                and n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
            ),
        )
        self.action(name, button)

    def select(self, name, value):
        combo = self.wait(
            name,
            lambda n: (
                n.get_role_name() == "combo box" and n.get_name().startswith(name)
            ),
        )
        option = self.wait(
            value,
            lambda n: n.get_role_name() == "menu item" and n.get_name() == value,
            combo,
        )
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
        self.open_connection()
        for op, *args in json.loads((SHARED / "steps.json").read_text()):
            print("GTK snapshot:", op, *args, flush=True)
            if op == "press":
                self.press(args[0])
            elif op == "select":
                self.select(*args)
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
