"""Drive the packaged MySQL-family editor with native keyboard and WebKitGTK accessibility."""

import importlib.util
import json
from pathlib import Path


spec = importlib.util.spec_from_file_location("catalog", Path(__file__).with_name("mysql-catalog-ui.py"))
catalog = importlib.util.module_from_spec(spec)
spec.loader.exec_module(catalog)
ui = catalog.ui


class Editor(catalog.Catalog):
    def editor(self, number):
        name = f"SQL editor Query {number}"
        field = self.wait(name, lambda n: (n.get_name() or "").startswith(name)
                          and n.get_state_set().contains(ui.Atspi.StateType.EDITABLE))
        catalog.check(field.grab_focus(), "Could not focus the actual query editor")
        return field

    def cell(self, label):
        grid = self.wait("read-only query result", lambda n: n.get_name() == "Read-only query result"
                         and n.get_table_iface() is not None)
        return self.wait("selected native cell " + label, lambda n: n.get_name() == label
                         and n.get_role_name() in ("table cell", "cell"), grid)

    def run(self):
        clipboard = ui.Gtk.Clipboard.get(ui.Gdk.SELECTION_CLIPBOARD)
        for op, *args in json.loads((catalog.BRIDGE / "steps.json").read_text()):
            if op == "write":
                self.editor(args[0])
                self.keyboard.keys("ctrl+a")
                self.keyboard.keys("BackSpace")
                self.label("Unsent draft")
                clipboard.set_text(args[1], -1)
                self.keyboard.keys("ctrl+v")
                # WebKit requests clipboard data asynchronously from this GTK process.
                # Serve the paste until the native planner enables Run before replacing
                # the clipboard with the independent readback sentinel.
                self.wait("Run all enabled for the pasted draft", lambda n: n.get_name() == "Run all"
                          and n.get_state_set().contains(ui.Atspi.StateType.ENABLED))
                self.editor(args[0])
                catalog.check(self.copy_focused_sql() == args[1], "Monaco did not receive the exact fixture input")
                self.keyboard.keys("ctrl+Home")
            elif op in ("source", "formatted"):
                self.editor(args[0])
                value = self.copy_focused_sql()
                if op == "source":
                    catalog.check(value == args[1], "The query tab did not retain the original SQL")
                else:
                    catalog.check(value != args[1] and value.count("\n") > 2 and "fixture_type_samples" in value,
                                  "Format SQL did not reflow the native query tab")
                self.keyboard.keys("ctrl+Home")
            elif op in ("end", "select"):
                self.editor(args[0])
                if op == "end":
                    self.keyboard.keys("ctrl+End")
                else:
                    self.keyboard.keys("ctrl+Home")
                    for _ in range(args[1]):
                        self.keyboard.keys("shift+Down")
            elif op == "text":
                self.label(args[0])
            elif op == "press":
                if args[0].startswith("Transaction · "):
                    self.key_action(args[0])
                else:
                    self.action(args[0])
            elif op == "tab":
                self.tab(args[0])
            elif op == "cell":
                self.cell(args[0])
            elif op == "inspect":
                catalog.check(self.cell(args[0]).grab_focus(), "Could not focus the selected SQL result value")
                self.keyboard.keys("Return")
                dialog = self.wait("exact SQL value dialog", lambda n: n.get_name() == "Inspect value"
                                   and n.get_role_name() == "dialog")
                self.label(args[1], dialog)
            elif op == "checkpoint":
                catalog.profile.observe(args[0])
            elif op == "screenshot":
                self.capture_window(str(catalog.BRIDGE / "sql.png"))
            else:
                raise RuntimeError("Unknown packaged SQL editor proof step")


if __name__ == "__main__":
    catalog.saved_profile_workflow(Editor)
