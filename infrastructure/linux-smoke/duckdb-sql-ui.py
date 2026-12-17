"""Exercise source-bound DuckDB queries in the installed Debian desktop."""

import importlib.util
import json
from pathlib import Path
import sys


def load_ui(filename, module):
    spec = importlib.util.spec_from_file_location(
        module, Path(__file__).with_name(filename)
    )
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded


sources = load_ui("duckdb-source-ui.py", "source_ui")
sql = load_ui("sqlite-sql-ui.py", "sql_ui")


class DuckQuery(sql.SqlWorkspace):
    pick_source = sources.Sources.pick_source

    def choose_table(self, name):
        combo = self.wait(
            "Table to preview",
            lambda n: (
                n.get_role_name() == "combo box" and n.get_name() == "Table to preview"
            ),
        )
        option = self.wait(
            name,
            lambda n: n.get_role_name() == "menu item" and n.get_name() == name,
            combo,
        )
        index = option.get_index_in_parent()
        if index < 0 or not combo.grab_focus():
            raise RuntimeError("Could not focus the source's table selector")
        self.keyboard.keys("Home")
        for _ in range(index):
            self.keyboard.keys("Down")

    def completed_statements(self, count):
        def matches(group):
            if group.get_name() != "Statement results":
                return False
            tabs = [
                node.get_name()
                for node in sql.ui.accessible_nodes(group)
                if node.get_role_name() == "page tab"
            ]
            return tabs == [f"Statement {i + 1} · Completed" for i in range(count)]

        self.wait(f"{count} completed statements", matches)

    def run(self):
        self.launch()
        for op, *args in json.loads((self.root / "steps.json").read_text()):
            print("GTK DuckDB SQL:", op, *args, flush=True)
            if op == "table":
                self.choose_table(args[0])
            elif op == "pick":
                self.pick_source("Choose file…", args[0], args[1])
            elif op == "count":
                self.completed_statements(args[0])
            else:
                self.execute_step(op, args)


if __name__ == "__main__":
    guest = DuckQuery(sys.argv[1], Path(sys.argv[2]))
    try:
        guest.run()
    except Exception:
        if guest.application:
            for node in sql.ui.accessible_nodes(guest.application):
                if node.get_role_name() in (
                    "heading",
                    "alert",
                    "page tab",
                    "button",
                    "push button",
                    "table",
                    "status bar",
                ):
                    print(
                        "Installed workspace:",
                        node.get_role_name(),
                        node.get_name() or sql.ui.text_runs(node)[:120],
                        flush=True,
                    )
        raise
    finally:
        guest.stop()
        guest.keyboard.close()
