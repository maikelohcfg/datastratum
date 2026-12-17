"""Exercise the selected catalog object's Table Data tab through WebKitGTK accessibility."""

import importlib.util
import json
from pathlib import Path


spec = importlib.util.spec_from_file_location(
    "catalog", Path(__file__).with_name("mysql-catalog-ui.py")
)
catalog = importlib.util.module_from_spec(spec)
spec.loader.exec_module(catalog)
ui = catalog.ui


class TableData(catalog.Catalog):
    def cell(self, label):
        table = self.wait(
            "native Table Data grid",
            lambda n: (
                n.get_name() == "Table data rows" and n.get_table_iface() is not None
            ),
        )
        return self.wait(
            label,
            lambda n: (
                n.get_name() == label and n.get_role_name() in ("cell", "table cell")
            ),
            table,
        )

    def modal(self, name):
        return self.wait(
            name, lambda n: n.get_name() == name and n.get_role_name() == "dialog"
        )

    def run(self):
        for op, *args in json.loads((catalog.BRIDGE / "steps.json").read_text()):
            if op == "press":
                self.action(args[0])
            elif op == "disclose":
                control = self.wait(args[0], lambda n: n.get_name() == args[0] and n.grab_focus())
                if not control.get_state_set().contains(ui.Atspi.StateType.EXPANDED):
                    self.keyboard.keys("space")
            elif op in ("cell", "inspect", "edit"):
                cell = self.cell(args[0])
                if op != "cell":
                    catalog.check(
                        cell.grab_focus(),
                        "Could not focus the selected Table Data cell",
                    )
                    self.keyboard.keys("F2" if op == "edit" else "Return")
            elif op == "cell-value":
                grid = self.wait(
                    "paged data",
                    lambda n: (
                        n.get_name() == "Table data rows"
                        and n.get_table_iface() is not None
                    ),
                )
                self.wait(
                    "the paged primary key " + args[1],
                    lambda n: (
                        n.get_role_name() in ("cell", "table cell")
                        and (n.get_name() or "").startswith(args[0] + ", row ")
                        and n.get_name().endswith(", " + args[1])
                    ),
                    grid,
                )
            elif op == "disconnect":
                state = self.wait(
                    "disconnect confirmation or completion",
                    lambda n: (
                        ui.visible_text(n, "Session disconnected")
                        or ui.visible_text(n, "Disconnect this session?")
                    ),
                )
                if not ui.visible_text(state, "Session disconnected"):
                    self.action("Disconnect")
                self.label("Session disconnected")
            elif op == "dialog":
                dialog = self.modal(args[0])
                for expected in args[1]:
                    self.wait(
                        expected,
                        lambda n: n.get_name() == expected
                        or ui.text_runs(n).removesuffix("\n") == expected,
                        dialog,
                    )
            elif op == "dialog-sql":
                dialog = self.modal(args[0])

                def has_sql(node):
                    statement = " ".join(ui.text_runs(node).split())
                    return all(fragment in statement for fragment in args[1])

                self.wait("the complete reviewed SQL statement", has_sql, dialog)
            elif op == "conflict":
                target = self.wait(
                    "conflict or its review action",
                    lambda n: (
                        (
                            n.get_name() == "Row conflict"
                            and n.get_role_name() == "dialog"
                        )
                        or (
                            n.get_name() == "Resolve conflict"
                            and n.get_role_name() in ("button", "push button")
                        )
                    ),
                )
                if target.get_role_name() != "dialog":
                    self.action("Resolve conflict")
                self.modal("Row conflict")
            elif op == "input":
                self.field(args[0], None, args[1])
            elif op == "escape":
                self.keyboard.keys("Escape")
            elif op == "text":
                self.label(args[0])
            elif op == "command":
                self.keyboard.keys("ctrl+k")
                palette = self.modal("Command palette")
                self.field("Search commands", None, args[0])
                self.action(args[0], palette)
            elif op == "checkpoint":
                catalog.profile.observe(args[0])
            elif op == "screenshot":
                self.capture_window(str(catalog.BRIDGE / "table.png"))
            else:
                raise RuntimeError("Unknown Table Data proof step")


if __name__ == "__main__":
    catalog.saved_profile_workflow(TableData)
