"""Exercise the command palette and the native GTK picker in the installed analytics workspace."""

import importlib.util
import json
from pathlib import Path
import sys

spec = importlib.util.spec_from_file_location(
    "duck_sources", Path(__file__).with_name("duckdb-source-ui.py")
)
sources = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sources)
ui = sources.ui


class Analytics(sources.Sources):
    def option(self, label, name):
        combo = self.wait(
            label,
            lambda n: (
                n.get_role_name() == "combo box" and n.get_name().startswith(label)
            ),
        )
        option = self.wait(
            name,
            lambda n: n.get_role_name() == "menu item" and n.get_name() == name,
            combo,
        )
        index = option.get_index_in_parent()
        if index < 0 or not combo.grab_focus():
            raise RuntimeError("Could not focus " + label)
        # The two fixture tables follow the empty placeholder. Reading a table
        # disables the control, so navigate directly to the final option.
        if name == "main.type_samples" and index == 2:
            self.keyboard.keys("End")
        elif name == "main.materialized_customers" and index == 1:
            self.keyboard.keys("Home")
            self.keyboard.keys("Down")
        else:
            raise RuntimeError("The fixture table order changed")

    def run(self):
        self.launch()
        for op, *args in json.loads((self.root / "steps.json").read_text()):
            print("GTK analytics:", op, *args, flush=True)
            if op == "press" and args == ["Find a command"]:
                self.key_action(args[0])
            elif op == "option":
                self.option(*args)
            elif op == "expand":
                self.expand_explorer_branch(args[0])
            elif op == "enabled":
                self.wait(
                    args[0],
                    lambda n: (
                        n.get_name() == args[0]
                        and n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
                    ),
                )
            elif op == "disabled":
                if args[0] == "Run join":
                    self.label("Choose Parquet file")
                if any(
                    n.get_name() == args[0]
                    and n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
                    for n in ui.accessible_nodes(self.application)
                ):
                    raise RuntimeError(
                        "An action was available before its required inputs were confirmed"
                    )
            elif op == "dialog":
                modal = self.wait(
                    args[0],
                    lambda n: (
                        n.get_name() == args[0]
                        and n.get_role_name() in ("dialog", "alert", "panel")
                    ),
                )
                self.action(args[1], modal)
            elif op == "field":
                self.field(args[0], None, args[1])
            elif op == "contains":
                self.label(args[0])
            elif op == "screenshot":
                self.capture_window(str(self.root / "analytics.png"))
            elif op == "restart":
                self.stop()
                self.launch()
            else:
                self.execute(op, args)


if __name__ == "__main__":
    guest = Analytics(sys.argv[1], Path(sys.argv[2]))
    try:
        guest.run()
    except Exception:
        if guest.application:
            guest.dump()
        raise
    finally:
        guest.stop()
        guest.keyboard.close()
