"""Inspect the packaged GTK catalog through its actual file picker and accessible table cells."""

import importlib.util
import json
import re
import sqlite3
from contextlib import closing
from pathlib import Path
import sys
import time

spec = importlib.util.spec_from_file_location("sqlite_files", Path(__file__).with_name("sqlite-file-ui.py"))
sqlite_files = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sqlite_files)
ui = sqlite_files.profile


def label_text(value):
    return value.replace("  ", " ") if " · 2 spaces at character " in value else value


class Catalog(sqlite_files.LocalFile):
    def receipt(self, filename):
        def available(node):
            label = node.get_name() or ""
            return node.get_role_name() in ("button", "push button", "page tab", "radio button") and (
                label in ("Browse tables", "Connection details", "Connection")
                or label == filename
                or label.startswith(filename + " Open")
            )

        control = self.wait("SQLite receipt or Explorer file", available)
        label = control.get_name()
        if label == "Browse tables":
            return
        if label == filename or label.startswith(filename + " Open"):
            if not control.get_state_set().contains(ui.Atspi.StateType.EXPANDED):
                self.action(label)
            label = "Connection details"
        self.action(label)

    def catalog_text(self, expected):
        page = re.fullmatch(r"(Objects|Columns) (\d+)–(\d+)", expected)
        if page:
            label, start, end = page.groups()
            limit = 25 if label == "Objects" else 50
            # WebKitGTK can omit an unlabelled range span from AT-SPI.
            # Exact visible object names or the grid rows are checked by the next recipe action.
            for name, enabled in (("Previous", int(start) > 1), ("Next", (int(end) - int(start) + 1) == limit)):
                control = name + " " + label.lower()
                self.wait(
                    control + " enabled=" + str(enabled),
                    lambda node: (
                        node.get_name() == control
                        and node.get_role_name() in ("button", "push button")
                        and node.get_state_set().contains(ui.Atspi.StateType.ENABLED) == enabled
                    ),
                )
            return
        if expected.startswith("Schema version "):
            # This package exposes the version visually; GTK omits the inline span.
            # Independently read the file's version and verify each new column through its native table.
            source = self.root / "files" / "inventory.sqlite3"
            with closing(sqlite3.connect(source.as_uri() + "?mode=ro", uri=True)) as db:
                observed = db.execute("PRAGMA schema_version").fetchone()[0]
            if expected != "Schema version " + str(observed):
                raise RuntimeError("The independent file schema version did not match the expected change")
            return
        self.wait(
            expected,
            lambda node: (
                node.get_name() == expected
                or (node.get_text_iface() is not None and expected in ui.Atspi.Text.get_text(node, 0, -1))
            ),
        )

    def catalog_snapshot(self):
        pending = [self.application]
        headings, names, columns = set(), [], False
        while pending:
            node = pending.pop()
            if node is None:
                return None
            node.clear_cache()
            role = node.get_role_name()
            label = node.get_name() or ""
            if role == "heading":
                headings.add(label)
            elif role in ("button", "push button") and label.startswith("Inspect "):
                names.append(label_text(label))
            if label == "Column definitions":
                columns = True
            pending.extend(node.get_child_at_index(i) for i in reversed(range(node.get_child_count())))
        if {"Database catalog", "Objects"} <= headings:
            return names, columns
        return None

    def assert_objects(self, expected, columns_absent=False):
        expected = [label_text(name) for name in expected]
        deadline = time.monotonic() + ui.WAIT
        observed = None
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise RuntimeError("The desktop exited while reading the SQLite catalog")
            while ui.GLib.MainContext.default().iteration(False):
                pass
            try:
                # A retired AT-SPI node invalidates the entire sample, including an
                # apparently empty catalog. Start again with the live application tree.
                snapshot = self.catalog_snapshot()
            except ui.GLib.Error:
                snapshot = None
            if snapshot is not None:
                observed = snapshot
                names, columns = snapshot
                if names == expected and (not columns_absent or not columns):
                    return
            time.sleep(0.12)
        raise RuntimeError(f"Catalog objects or columns differ from the fixture. Expected names: {expected}. Last complete sample: {observed}.")

    def rows(self, count, expected):
        last = {}

        def populated(n):
            if n.get_name() != "Column definitions" or n.get_table_iface() is None:
                return False
            table = n.get_table_iface()
            first = table.get_accessible_at(0, 0)
            if not first:
                return False
            header = int(first.get_role_name() == "table column header" or ui.text_runs(first).strip() == "#")
            last["size"] = (table.get_n_rows() - header, table.get_n_columns())
            if last["size"] != (count, 6):
                return False
            for columns in expected:
                offset = (int(columns[0]) - 1) % 50 + header
                values = [ui.text_runs(table.get_accessible_at(offset, i)).removesuffix("\n") for i in range(6)]
                last["row"] = values
                if columns != values:
                    return False
            return True

        try:
            self.wait("native SQLite column definitions", populated)
        except RuntimeError:
            print("Last fixture table observation:", last, flush=True)
            raise

    def run(self):
        self.launch()
        for op, *args in json.loads((self.root / "steps.json").read_text()):
            print("GTK catalog:", op, *args, flush=True)
            if op == "press":
                self.action(args[0])
            elif op == "spaced":
                control = self.wait(
                    args[0],
                    lambda n: (
                        n.get_role_name() in ("button", "push button") and label_text(n.get_name() or "") == label_text(args[0])
                    ),
                )
                self.action(control.get_name())
            elif op == "cell-labels":
                table = self.wait("Column definitions", lambda n: n.get_name() == "Column definitions")
                names = {label_text(n.get_name() or "") for n in ui.accessible_nodes(table)}
                if any(label_text(value) not in names for value in args):
                    raise RuntimeError("The column name or declared type lost its significant whitespace in AT-SPI")
            elif op == "pick":
                self.pick("Choose file…", args[0], "open")
            elif op == "text":
                self.catalog_text(args[0])
            elif op == "receipt":
                self.receipt(args[0])
            elif op == "objects":
                self.assert_objects(args[0])
            elif op == "rows":
                self.rows(*args)
            elif op == "facts":
                detail = self.wait("Object structure region", lambda n: n.get_name() == "Object structure")
                content = "".join(ui.text_runs(detail).split())
                if any("".join((label + value).split()) not in content for label, value in args[0]):
                    raise RuntimeError("Native SQLite table flags differ from the expected object metadata")
            elif op == "withdrawn":
                self.assert_objects([], columns_absent=True)
            elif op == "screenshot":
                self.capture_window(str(self.root / "catalog.png"))
            elif op == "observe":
                (self.root / (args[0] + ".request")).touch()
                deadline = time.monotonic() + 30
                while not (self.root / (args[0] + ".ok")).exists():
                    if time.monotonic() > deadline or (self.root / "abort").exists():
                        raise RuntimeError("Missing external catalog observation " + args[0])
                    time.sleep(0.1)
            else:
                raise RuntimeError("Unknown SQLite catalog proof step")


if __name__ == "__main__":
    app = Catalog(sys.argv[1], Path(sys.argv[2]))
    try:
        app.run()
    except Exception:
        if app.application:
            # Only this disposable application's visible catalog messages and controls.
            for node in ui.accessible_nodes(app.application):
                role = node.get_role_name()
                if role in ("heading", "alert", "status bar", "page tab", "button", "push button"):
                    print("GTK catalog state:", role, node.get_name() or ui.text_runs(node)[:220], flush=True)
        raise
    finally:
        app.stop()
        app.keyboard.close()
