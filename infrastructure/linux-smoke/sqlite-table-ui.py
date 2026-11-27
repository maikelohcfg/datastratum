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
                    and n.get_role_name() == "push button"
                    and not n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
                ),
            )
        elif op == "conflict":
            control = self.wait(
                "row conflict",
                lambda n: (
                    (n.get_role_name(), n.get_name())
                    in (("dialog", "Row changed"), ("push button", "Compare row"))
                ),
            )
            if control.get_role_name() == "push button":
                self.action("Compare row")
        elif op == "rolledback":
            self.label("SQLITE_BUSY · 5")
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
            self.capture_window(str(self.root / "table.png"))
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
