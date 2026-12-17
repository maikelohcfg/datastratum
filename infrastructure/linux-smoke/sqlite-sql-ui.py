"""Exercise the packaged local-file SQLite SQL workspace using AT-SPI, GTK and the native editor."""

import importlib.util
import json
from pathlib import Path
import sys
import time

spec = importlib.util.spec_from_file_location(
    "sqlite_files", Path(__file__).with_name("sqlite-file-ui.py")
)
sqlite_files = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sqlite_files)
ui = sqlite_files.profile


class SqlWorkspace(sqlite_files.LocalFile):
    def editor(self, number):
        name = f"SQL editor Query {number}"
        node = self.wait(
            name,
            lambda n: (
                (n.get_name() or "").startswith(name)
                and n.get_state_set().contains(ui.Atspi.StateType.EDITABLE)
            ),
        )
        if not node.grab_focus():
            raise RuntimeError("AT-SPI could not focus " + name)

    def button_state(self, name, enabled):
        return self.wait(
            name + " enabled=" + str(enabled),
            lambda n: (
                n.get_name() == name
                and n.get_role_name() in ("button", "push button", "combo box")
                and n.get_state_set().contains(ui.Atspi.StateType.ENABLED) == enabled
            ),
        )

    def grid_cell(self, name):
        grid = self.wait(
            "Read-only query result",
            lambda n: n.get_name() == "Read-only query result" and n.get_table_iface(),
        )
        return self.wait(
            name,
            lambda n: (
                n.get_name() == name and n.get_role_name() in ("cell", "table cell")
            ),
            grid,
        )

    def execute_step(self, op, args):
        if op == "write":
            self.editor(args[0])
            self.keyboard.keys("ctrl+a")
            self.keyboard.keys("BackSpace")
            self.label("Unsent draft")
            ui.Gtk.Clipboard.get(ui.Gdk.SELECTION_CLIPBOARD).set_text(args[1], -1)
            self.keyboard.keys("ctrl+v")
            self.button_state("Run all", True)
            self.editor(args[0])
            if self.copy_focused_sql() != args[1]:
                raise RuntimeError(
                    "The native editor did not retain the exact SQL paste"
                )
            self.keyboard.keys("ctrl+Home")
        elif op in ("formatted", "source"):
            self.editor(args[0])
            source = self.copy_focused_sql()
            if op == "source" and source != args[1]:
                raise RuntimeError("Undo did not restore the original SQL")
            if op == "formatted" and (
                source == args[1]
                or source.count("\n") < 2
                or (args[2] if len(args) > 2 else "measurements") not in source
            ):
                raise RuntimeError("Format SQL did not reflow the query")
            self.keyboard.keys("ctrl+Home")
        elif op in ("line", "partial", "select-lines"):
            self.editor(args[0])
            self.keyboard.keys("ctrl+Home")
            if op == "partial":
                for _ in range(3):
                    self.keyboard.keys("shift+Right")
            else:
                for _ in range(args[1] - (op == "line")):
                    self.keyboard.keys("Down" if op == "line" else "shift+Down")
        elif op == "shortcut":
            self.button_state("Run statement", True)
            self.editor(args[0])
            self.keyboard.keys("ctrl+Return")
        elif op == "count":
            group = self.wait(
                "Statement results", lambda n: n.get_name() == "Statement results"
            )
            names = [
                n.get_name()
                for n in ui.accessible_nodes(group)
                if n.get_role_name() == "page tab"
            ]
            if len(names) != args[0]:
                raise RuntimeError(
                    f"Selected execution scope returned {names}, expected {args[0]} statements"
                )
        elif op == "named":
            # The release under test must announce the actual catalog range or version.
            # Do not derive its value from separate pager controls or the database.
            self.wait(
                args[0],
                lambda n: (
                    n.get_name() == args[0]
                    and n.get_role_name()
                    in ("panel", "grouping", "section", "status bar")
                ),
            )
        elif op == "max-page-size":
            self.wait("focus result page size", lambda n: n.get_role_name() == "combo box"
                      and n.get_name() == "Rows per page" and n.grab_focus())
            self.keyboard.keys("End")
        elif op == "file-details":
            self.label(args[0], self.file_details())
        elif op == "text":
            self.label(args[0])
        elif op in ("enabled", "disabled"):
            self.button_state(args[0], op == "enabled")
        elif op == "press":
            if (
                args[0].startswith("Transaction · ")
                or args[0] == "Choose SQL execution scope"
            ):
                self.key_action(args[0])
            else:
                self.action(args[0])
        elif op == "tab":
            tab = self.wait(
                args[0],
                lambda n: n.get_role_name() == "page tab" and n.get_name() == args[0],
            )
            if not tab.grab_focus():
                raise RuntimeError("Cannot focus the requested workspace tab")
            self.keyboard.keys("space")
        elif op == "pick":
            self.pick("Choose file…", args[0], "open")
        elif op == "cell":
            self.grid_cell(args[0])
        elif op == "fact":
            expected = "".join("".join(args).split())
            self.wait(
                "SQL message " + " ".join(args),
                lambda n: (
                    n.get_name() == "Execution output"
                    and expected in "".join(ui.text_runs(n).split())
                ),
            )
        elif op == "inspect":
            if not self.grid_cell(args[0]).grab_focus():
                raise RuntimeError("Cannot focus the result cell")
            self.keyboard.keys("Return")
            dialog = self.wait(
                "Inspect value",
                lambda n: (
                    n.get_name() == "Inspect value" and n.get_role_name() == "dialog"
                ),
            )
            self.label(args[1], dialog)
        elif op == "screenshot":
            self.wait(
                "focus returned to the inspected result cell",
                lambda n: (
                    n.get_role_name() in ("cell", "table cell")
                    and n.get_state_set().contains(ui.Atspi.StateType.FOCUSED)
                ),
            )
            # WebKit's accessibility tree can update before Xvfb paints the closed dialog.
            time.sleep(0.20)
            self.capture_window(str(self.root / "sql.png"))
        elif op == "observe":
            (self.root / (args[0] + ".request")).touch()
            deadline = time.monotonic() + 30
            while not (self.root / (args[0] + ".ok")).exists():
                if time.monotonic() > deadline or (self.root / "abort").exists():
                    raise RuntimeError(
                        "No independent SQLite observation for " + args[0]
                    )
                time.sleep(0.10)
        else:
            raise RuntimeError("Unknown packaged SQLite SQL acceptance step")

    def run(self):
        self.launch()
        for op, *args in json.loads((self.root / "steps.json").read_text()):
            print("GTK SQLite SQL:", op, *args, flush=True)
            self.execute_step(op, args)


if __name__ == "__main__":
    app = SqlWorkspace(sys.argv[1], Path(sys.argv[2]))
    try:
        app.run()
    except Exception:
        if app.application:
            for node in ui.accessible_nodes(app.application):
                if node.get_role_name() in (
                    "heading",
                    "alert",
                    "status bar",
                    "page tab",
                    "button",
                    "push button",
                    "panel",
                    "combo box",
                    "description value",
                ):
                    print(
                        "Fixture UI:",
                        node.get_role_name(),
                        node.get_name() or ui.text_runs(node)[:150],
                        flush=True,
                    )
        raise
    finally:
        app.stop()
        app.keyboard.close()
