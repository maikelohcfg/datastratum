"""Exercise the installed SQLite Table Data workspace through GTK accessibility."""

import importlib.util
import json
from pathlib import Path
import sys
import time

spec = importlib.util.spec_from_file_location(
    "local_file", Path(__file__).with_name("sqlite-file-ui.py")
)
local_file = importlib.util.module_from_spec(spec)
spec.loader.exec_module(local_file)
ui = local_file.profile


class TableData(local_file.LocalFile):
    def capture_review(self):
        dialog = self.wait(
            "Review staged changes",
            lambda n: n.get_role_name() == "dialog" and n.get_name() == "Review staged changes",
        )
        button = self.wait("Apply 1 change", lambda n: n.get_name() == "Apply 1 change", dialog)
        # WebKitGTK can expose a modal to AT-SPI before X11 paints its first
        # frame. Check a patch of the visible primary button at its native bounds.
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            bounds = button.get_extents(ui.Atspi.CoordType.SCREEN)
            if bounds.width > 16 and bounds.height > 12:
                patch = ui.Gdk.pixbuf_get_from_window(
                    ui.Gdk.get_default_root_window(),
                    bounds.x + 5, bounds.y + bounds.height // 2, 4, 4,
                )
                if patch:
                    samples = patch.get_pixels()
                    channels = patch.get_n_channels()
                    if all(samples[i+2] > samples[i]+64 for i in range(0, len(samples)-2, channels)):
                        self.capture_window(str(self.root / "table.png"))
                        return
            time.sleep(0.08)
        raise RuntimeError("The review dialog did not paint its apply button")

    def cell(self, label):
        grid = self.wait(
            "Table data rows",
            lambda n: n.get_name() == "Table data rows" and n.get_table_iface(),
        )
        return self.wait(
            label,
            lambda n: (
                n.get_name() == label and n.get_role_name() in ("cell", "table cell")
            ),
            grid,
        )

    def execute(self, op, args):
        if op == "press":
            self.action(args[0])
        elif op == "pick":
            self.pick("Choose file…", args[0], "open")
        elif op == "file-details":
            self.label(args[0], self.file_details())
        elif op == "receipt":
            branch = self.wait(
                args[0],
                lambda n: n.get_role_name() in ("button", "push button") and (n.get_name() or "").startswith(args[0]),
            )
            if not branch.get_state_set().contains(ui.Atspi.StateType.EXPANDED):
                branch.do_action(0)
            self.action("Connection details")
        elif op == "tab":
            tab = self.wait(
                args[0],
                lambda n: n.get_role_name() == "page tab" and n.get_name() == args[0],
            )
            if not tab.grab_focus():
                raise RuntimeError("Could not focus the workspace tab")
            self.keyboard.keys("space")
        elif op in ("cell", "edit", "inspect"):
            cell = self.cell(args[0])
            if op != "cell":
                if not cell.grab_focus():
                    raise RuntimeError("Could not focus the selected cell")
                self.keyboard.keys("F2" if op == "edit" else "Return")
        elif op == "text":
            self.label(args[0])
        elif op == "input":
            self.field(args[0], None, args[1])
        elif op == "disabled":
            self.wait(
                args[0],
                lambda n: (
                    n.get_name() == args[0]
                    and n.get_role_name() in ("button", "push button")
                    and not n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
                ),
            )
        elif op == "conflict":
            control = self.wait(
                "row conflict",
                lambda n: (
                    (n.get_role_name(), n.get_name())
                    in (("dialog", "Compare conflicting row"), ("button", "Compare row"), ("push button", "Compare row"))
                ),
            )
            if control.get_role_name() in ("button", "push button"):
                self.action("Compare row")
        elif op == "rolledback":
            self.label("The SQLite database is busy or locked. SQLite applied no changes.")
        elif op == "observe":
            (self.root / (args[0] + ".request")).touch()
            start = time.monotonic()
            while not (self.root / (args[0] + ".ok")).exists():
                if time.monotonic() - start > 30 or (self.root / "abort").exists():
                    raise RuntimeError(
                        "The independent SQLite observation failed at " + args[0]
                    )
                time.sleep(0.08)
        elif op == "screenshot":
            self.capture_review()
        else:
            raise ValueError("Unknown Table Data acceptance action")

    def run(self):
        self.launch()
        for op, *args in json.loads((self.root / "steps.json").read_text()):
            print("GTK Table Data:", op, *args, flush=True)
            self.execute(op, args)


if __name__ == "__main__":
    app = TableData(sys.argv[1], Path(sys.argv[2]))
    try:
        app.run()
    except Exception:
        if app.application:
            print(
                "Owned workbench:",
                [
                    (n.get_role_name(), n.get_name())
                    for n in ui.accessible_nodes(app.application)
                    if n.get_role_name()
                    in (
                        "heading",
                        "alert",
                        "dialog",
                        "page tab",
                        "button",
                        "push button",
                        "table",
                    )
                ],
                flush=True,
            )
        raise
    finally:
        app.stop()
        app.keyboard.close()
