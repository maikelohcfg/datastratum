"""Use the actual WebKitGTK controls of the saved MySQL/MariaDB catalog."""

import importlib.util
import json
import os
from pathlib import Path
import sys


spec = importlib.util.spec_from_file_location("mysql_profile", Path(__file__).with_name("mysql-profile-ui.py"))
profile = importlib.util.module_from_spec(spec)
spec.loader.exec_module(profile)
ui = profile.ui
check = profile.check
BRIDGE = Path("/capture")


def cell_text(cell):
    # WebKitGTK may append a presentation newline. Keep significant whitespace in SQL identifiers.
    return ui.text_runs(cell).removesuffix("\n")


def key_position(cell, position):
    labels = []
    for n in ui.accessible_nodes(cell):
        labels.extend([n.get_name() or "", n.get_description() or "", cell_text(n)])
    if position is None:
        return any(label == "—" or label.lower() == "no visible primary-key membership" for label in labels)
    expected = "primary key · position " + str(position)
    return any(label.lower() == expected for label in labels)


def grid_rows(table):
    if table is None or table.get_n_rows() == 0:
        return 0, 0
    first = table.get_accessible_at(0, 0)
    if first is None:
        return 0, 0
    header = int(first.get_role_name() == "table column header" or cell_text(first) in ("#", "Ordinal"))
    return table.get_n_rows() - header, header


def named_group(node, label):
    if node.get_name() != label:
        return False
    roles = ((node.get_attributes() or {}).get("xml-roles") or "").split()
    return "group" in roles or node.get_role_name() in ("group", "grouping", "panel", "section")


class Catalog(profile.Profile):
    def pager(self, expected):
        area = "columns" if "visible column" in expected else "objects"
        previous, following = "Previous " + area, "Next " + area
        number = int(expected.split(" ", 1)[0])
        page = int(expected.rsplit(" ", 1)[-1])
        bounds = 25 if area == "objects" else 50
        check(page in (1, 2), "The fixture covers exactly two native pages")
        seen = {}

        def counts_match(group):
            if not named_group(group, expected):
                return False
            seen.clear()
            enabled = lambda node: node.get_state_set().contains(ui.Atspi.StateType.ENABLED)
            controls = {n.get_name(): n for n in ui.accessible_nodes(group) if n.get_role_name() in ("button", "push button")}
            if set(controls) != {previous, following}:
                return False
            seen["named " + group.get_role_name()] = group.get_name()
            seen["enabled"] = (enabled(controls[previous]), enabled(controls[following]))
            if seen["enabled"] != (page == 2, page == 1 and number == bounds):
                return False
            container = group.get_parent()
            for _ in range(3):
                if not container:
                    return False
                nodes = list(ui.accessible_nodes(container))
                if area == "objects":
                    found = sum(n.get_role_name() in ("button", "push button") and
                                (n.get_name() or "").startswith(("Inspect table ", "Inspect view ")) for n in nodes)
                else:
                    table = next((n for n in nodes if n.get_role_name() == "table" and
                                  (n.get_name() or "").startswith("Column structure of ")), None)
                    found = grid_rows(table.get_table_iface())[0] if table else 0
                if found:
                    seen["returned rows"] = found
                    return found == number
                container = container.get_parent()
            return False

        try:
            self.wait(expected, counts_match)
            print("Native pager " + expected + " " + repr(seen), flush=True)
        except RuntimeError:
            print("Native pager next to " + following + ": " + repr(seen), flush=True)
            raise

    def page_button(self, label, group_name):
        group = self.wait(group_name, lambda n: named_group(n, group_name) and
                          any(c.get_name() == label and c.get_role_name() in ("button", "push button")
                              for c in ui.accessible_nodes(n)))
        self.action(label, group)

    def rows(self, name, count, expected):
        table_name = "Column structure of " + name
        if name == "fixture  tag":
            table_name += " · 2 spaces at character 8"
        table = self.wait(table_name, lambda n: n.get_name() in (table_name, table_name.replace("  ", " "))
                          and n.get_table_iface() is not None)
        last = {}

        def exact_rows(node):
            if node != table:
                return False
            grid = node.get_table_iface()
            data_count, header = grid_rows(grid)
            last["dimensions"] = (data_count, grid.get_n_columns())
            if last["dimensions"] != (count, 5):
                return False
            for ordinal, column, column_type, nullable, membership in expected:
                # The column ordinal is absolute and the table row index is local to one 50-row page.
                index = (ordinal - 1) % 50 + header
                cells = [grid.get_accessible_at(index, i) for i in range(5)]
                values = [cell_text(c) for c in cells]
                last["row"] = (ordinal, values)
                last["key labels"] = [n.get_name() for n in ui.accessible_nodes(cells[4])]
                if (values[:4] != [str(ordinal), column, column_type, nullable]
                        or not key_position(cells[4], membership)):
                    return False
                if column == "field  label" and not any(n.get_name() in (
                    "field label · 2 spaces at character 6", "field  label · 2 spaces at character 6"
                ) for n in ui.accessible_nodes(cells[1])):
                    return False
            return True

        try:
            self.wait("exact ordinal, SQL type, nullability and primary key for " + name, exact_rows, table)
        except RuntimeError:
            print("Last returned fixture table:", last, flush=True)
            raise

    def tab(self, label):
        target = f"{self.name} / {self.database}"
        if label == "Connection":
            label = f"{label} {target}"
        elif label.startswith("Query "):
            label = f"{label} · {target}"
        tab = self.wait(label + " workspace tab", lambda n: n.get_name() == label and n.get_role_name() == "page tab")
        check(tab.grab_focus(), "The native workspace tab could not receive focus")
        self.keyboard.keys("space")
        self.wait(label + " selected", lambda n: n.get_name() == label and n.get_role_name() == "page tab"
                  and n.get_state_set().contains(ui.Atspi.StateType.SELECTED))

    def run(self):
        pager_names = {}
        for op, *args in json.loads((BRIDGE / "steps.json").read_text()):
            if op == "text":
                if " · Page " in args[0]:
                    self.pager(args[0])
                    pager_names["columns" if "visible column" in args[0] else "objects"] = args[0]
                else:
                    self.label(args[0])
            elif op == "open-spaced":
                ordinary = self.wait("table with one space", lambda n: n.get_role_name() in ("button", "push button")
                                     and n.get_name() == "Inspect table fixture tag")
                precise = self.wait("table with two spaces at character 8", lambda n: n.get_role_name() in ("button", "push button")
                                    and n.get_name() in ("Inspect table fixture tag · 2 spaces at character 8",
                                                         "Inspect table fixture  tag · 2 spaces at character 8"))
                check(ordinary != precise, "The one- and two-space names share a single native control")
                check(precise.grab_focus(), "Could not focus the double-spaced table row")
                self.keyboard.keys("space")
            elif op == "heading":
                self.wait("the exact selected object heading", lambda n: n.get_role_name() == "heading"
                          and n.get_name() in ("fixture tag · 2 spaces at character 8", "fixture  tag · 2 spaces at character 8")
                          and cell_text(n) == args[0])
            elif op == "press":
                if args[0].startswith(("Previous ", "Next ")):
                    self.page_button(args[0], pager_names[args[0].split()[-1]])
                else:
                    self.action(args[0])
            elif op == "tab":
                self.tab(args[0])
            elif op == "present":
                self.wait(args[0], lambda n: n.get_name() == args[0] and n.get_n_actions())
            elif op == "absent":
                check(not any(n.get_name() == args[0] for n in ui.accessible_nodes(self.application)),
                      "A retired, hidden or out-of-page object remained in the active view: " + args[0])
            elif op == "rows":
                self.rows(*args)
            elif op == "checkpoint":
                profile.observe(args[0])
            elif op == "screenshot":
                self.capture_window(str(BRIDGE / ("identifiers.png" if args == ["identifiers"] else "catalog.png")))
            else:
                raise RuntimeError("Unknown catalog proof step")


def saved_profile_workflow(surface):
    if len(sys.argv) != 8 or os.geteuid() == 0:
        raise RuntimeError("Use an unprivileged package with private fixture input")
    _, binary, engine, version, comment, user, database, source = sys.argv
    ca = Path(source)
    secret = bytearray(sys.stdin.buffer.readline(256))
    check(8 < len(secret) < 256 and secret[-1] == 10, "Missing private fixture credential")
    secret[-1] = 0
    ring = ui.start_private_keyring()
    listener = ui.enable_accessibility()
    app = surface(binary, engine, version, comment, user, database)
    try:
        app.launch()
        app.new(app.family, app.name)
        app.chooser(ca, profile.sha256(ca))
        app.credential(secret, app.family, app.name, database, ca, device=True)
        app.test("Test passed · " + app.family)
        app.action("Save profile")
        app.label("Profile saved")
        app.label("Profile revision 1")
        app.stop()
        ca.rename(ca.with_suffix(".moved"))
        app.launch()
        app.edit_saved_profile(app.name)
        app.label("Device credential attached")
        app.action("Connect")
        app.select_server_action(app.name, "Connection details")
        app.run()
        check(len(ui.collection_property(ring, "Items")) == 1, "Expected a single application credential after restart")
    finally:
        secret[:] = bytes(len(secret))
        app.stop()
        app.keyboard.close()
        listener.deregister("object:children-changed")
        listener.deregister("object:state-changed")


if __name__ == "__main__":
    saved_profile_workflow(Catalog)
