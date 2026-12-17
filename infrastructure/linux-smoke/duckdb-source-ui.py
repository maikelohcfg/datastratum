"""Exercise the installed DuckDB Connection tab and system file picker through AT-SPI."""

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


class Sources(local_file.LocalFile):
    def dump(self):
        for node in ui.accessible_nodes(self.application):
            try:
                text = node.get_text_iface()
                print(
                    "GTK source state:",
                    node.get_role_name(),
                    repr(node.get_name()),
                    repr(ui.Atspi.Text.get_text(node, 0, -1)[:320]) if text is not None else "",
                    flush=True,
                )
            except ui.GLib.Error:
                continue

    def pick_source(self, trigger, target, kind):
        self.key_action(trigger)
        title = "Choose Parquet file" if kind == "parquet" else "Choose DuckDB database"

        def native_dialog(node):
            if (
                node.get_role_name() not in ("dialog", "file chooser")
                or node.get_name() != title
            ):
                return False
            ancestor = node.get_parent()
            while ancestor:
                if ancestor.get_role_name() == "document web":
                    return False
                ancestor = ancestor.get_parent()
            return True

        dialog = self.wait(title, native_dialog)
        if kind == "cancel_database":
            self.action("Cancel", dialog)
            self.label("File selection cancelled.")
            return
        if not Path(target).is_relative_to(self.root):
            raise ValueError("Expected a disposable DuckDB source")
        self.keyboard.keys("ctrl+l")
        field = self.wait(
            "GTK file location",
            lambda n: (
                n.get_role_name() in ("text", "entry")
                and n.get_state_set().contains(ui.Atspi.StateType.EDITABLE)
                and n.get_state_set().contains(ui.Atspi.StateType.FOCUSED)
            ),
            dialog,
        )
        if not field.set_text_contents(target):
            raise RuntimeError("GTK refused the fixture path")
        self.wait(
            "selected file",
            lambda n: n.get_text_iface() and ui.Atspi.Text.get_text(n, 0, 4096) == target,
            dialog,
        )
        self.action("Open", dialog)
        self.label(target)

    def choose_table(self, name):
        combo = self.wait(
            "Table to preview",
            lambda n: (
                n.get_role_name() == "combo box"
                and (n.get_name() or "").startswith("Table to preview")
            ),
        )
        if not combo.grab_focus():
            raise RuntimeError("Could not focus Table to preview")
        # The deterministic main schema contains these two base tables in native order.
        self.keyboard.keys(
            {"main.materialized_customers": "Home", "main.type_samples": "End"}[name]
        )
        self.label(name)

    def cell(self, label):
        table = self.wait(
            "Preview rows",
            lambda n: n.get_name() == "Preview rows" and n.get_table_iface(),
        )
        return self.wait(
            label,
            lambda n: (
                n.get_name() == label and n.get_role_name() in ("table cell", "cell")
            ),
            table,
        )

    def read_receipt(self, database):
        receipt = self.wait(
            "DuckDB connection receipt",
            lambda n: n.get_name() == "DuckDB connection receipt",
        )
        access = "Read-only database" if database else "Read-only source file"

        def named_access_group(node):
            if node.get_name() != access:
                return False
            role = (node.get_attributes() or {}).get("xml-roles", "").split()
            return "group" in role or node.get_role_name() in (
                "panel",
                "grouping",
                "group",
            )

        self.wait(access, named_access_group, receipt)
        details = (
            ("User database", "Selected database only", "Opened from file")
            if database
            else (
                "In-memory analytics",
                "Selected Parquet file only",
                "Temporary workspace",
            )
        )
        for detail in details:
            self.label(detail, receipt)

    def execute(self, op, args):
        if op == "press":
            self.action(args[0])
        elif op == "pick":
            self.pick_source(*args)
        elif op == "table":
            self.choose_table(args[0])
        elif op == "text":
            if args[0] in ("Read-only database", "Selected Parquet file only"):
                self.read_receipt(args[0] == "Read-only database")
            else:
                self.label(args[0])
        elif op == "cell":
            self.cell(args[0])
        elif op == "gone":
            label = args[0]
            self.wait(
                "withdrawn " + label,
                lambda n: (
                    n.get_role_name() == "application"
                    and all(
                        child.get_name() != label for child in ui.accessible_nodes(n)
                    )
                ),
            )
        elif op == "observe":
            phase = args[0]
            (self.root / (phase + ".request")).touch()
            deadline = time.monotonic() + 45
            while not (self.root / (phase + ".ok")).exists():
                if time.monotonic() > deadline or (self.root / "abort").exists():
                    raise RuntimeError(
                        "The independent file observation failed at " + phase
                    )
                time.sleep(0.08)
        elif op == "screenshot":
            self.wait(
                "paintable preview",
                lambda n: n.get_name() == "Preview rows" and n.get_table_iface(),
            )
            self.capture_window(str(self.root / "source.png"))
        else:
            raise ValueError("Unknown DuckDB acceptance action " + op)

    def run(self):
        self.launch()
        for op, *args in json.loads((self.root / "steps.json").read_text()):
            print("GTK DuckDB:", op, *args, flush=True)
            self.execute(op, args)


if __name__ == "__main__":
    app = Sources(sys.argv[1], Path(sys.argv[2]))
    try:
        app.run()
    except Exception:
        if app.application:
            app.dump()
        raise
    finally:
        app.stop()
        app.keyboard.close()
