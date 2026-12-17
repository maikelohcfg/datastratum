"""Operate the installed schema snapshot inspector through GTK Accessibility."""

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import time

spec = importlib.util.spec_from_file_location(
    "profile", Path(__file__).with_name("profile-ui.py")
)
ui = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ui)
SHARED = Path("/shared")


class SnapshotSurface(ui.Surface):
    saved_database = None

    def open_migration_profile(self):
        self.open_test_profile("Staging migration", "orders_staging", "ds_migrator", "Staging")

    def open_reference_profile(self):
        self.open_test_profile("Reference migration", "orders_dev", "ds_shell_reader", "Development")

    def open_test_profile(self, name, database, user, environment):
        """Create one named migration profile in the dedicated TLS PostgreSQL fixture."""
        if os.environ.get("PGHOST") != "postgres.datastratum.test":
            raise ValueError("Expected the project-owned TLS fixture")
        self.stop()
        self.launch()
        self.action("New connection")
        self.action("PostgreSQL")
        self.field("Profile name", "profile-name", name)
        self.field("Database host", "db-host", os.environ["PGHOST"])
        self.field("Database", "db-name", database)
        self.field("Database user", "db-user", user)
        self.select("Environment", environment)
        self.attach_profile_credential(name, database, user)
        self.label("Credential ready for this target")
        self.action("Save profile")
        self.label("Profile saved on this device")
        self.action("Connect")
        self.label("Session connected")
        self.action("Close connection setup")
        self.open_database_tree(name, database)

    def attach_migration_credential(self):
        self.attach_profile_credential("Staging migration", "orders_staging", "ds_migrator")

    def attach_profile_credential(self, name, database, user):
        self.action("Open native entry")
        secret = bytearray(os.environ["PGPASSWORD"].encode())
        try:
            self.enter_secret(
                secret,
                False,
                (
                    name,
                    os.environ["PGHOST"],
                    database,
                    user,
                ),
            )
        finally:
            secret[:] = bytes(len(secret))

    def open_connection(self, database="postgres", user="ds_shell_reader"):
        self.saved_database = None
        if os.environ["PGHOST"] != "postgres.datastratum.test" or (
            database,
            user,
        ) not in {
            ("postgres", "ds_shell_reader"),
            ("orders_dev", "ds_shell_reader"),
            ("orders_staging", "ds_shell_reader"),
            ("orders_staging", "ds_limited"),
        }:
            raise ValueError("Expected the disposable read-only PostgreSQL login")
        self.process = subprocess.Popen(
            [self.binary, "--connect-env"],
            stdin=subprocess.DEVNULL,
            env=dict(os.environ, PGDATABASE=database, PGUSER=user),
        )
        self.application = self.wait(
            "installed snapshot window",
            lambda n: (
                n.get_role_name() == "application"
                and n.get_process_id() == self.process.pid
            ),
        )

    def explorer(self):
        return self.wait("Explorer", lambda n: n.get_role_name() == "landmark" and n.get_name() == "Explorer")

    def explorer_branch(self, name, root=None):
        root = root if root is not None else self.explorer()
        def matches(node):
            label = node.get_name() or ""
            state = node.get_state_set()
            return (node.get_role_name() in ("button", "push button")
                    and (label == name or label.startswith(name + " "))
                    and state.contains(ui.Atspi.StateType.ENABLED)
                    and state.contains(ui.Atspi.StateType.EXPANDABLE))

        branch = self.unique_item("Explorer branch " + name, matches, root)
        if not branch.get_state_set().contains(ui.Atspi.StateType.EXPANDED):
            self.action(branch.get_name(), branch)
            branch = self.unique_item("expanded Explorer branch " + name, lambda node:
                                      matches(node) and node.get_state_set().contains(ui.Atspi.StateType.EXPANDED), root)
        return branch

    def unique_item(self, description, matches, root=None):
        def unique(node):
            if not matches(node):
                return False
            count = sum(matches(candidate) for candidate in ui.accessible_nodes(root if root is not None else self.application))
            if count > 1:
                raise RuntimeError(f"Ambiguous {description}: {count} matches in Explorer")
            return count == 1

        return self.wait(description, unique, root)

    def open_database_tree(self, profile, database):
        server = self.branch_item(self.explorer_branch(profile))
        database_branch = self.explorer_branch(database, server)
        self.saved_database = (profile, database)
        return self.branch_item(database_branch, server)

    def branch_item(self, branch, root=None):
        scope = branch.get_parent()
        while scope is not None and scope.get_role_name() != "list item":
            scope = scope.get_parent()
        if scope is not None:
            return scope
        # WebKitGTK can expose a button as a child of its list item while
        # reporting the document itself as the button's parent.
        name = branch.get_name()
        items = []
        for node in ui.accessible_nodes(root if root is not None else self.explorer()):
            try:
                if node.get_role_name() != "list item":
                    continue
                for index in range(node.get_child_count()):
                    child = node.get_child_at_index(index)
                    if child is not None and child.get_role_name() in ("button", "push button") and child.get_name() == name:
                        items.append(node)
                        break
            except ui.GLib.Error:
                continue
        if len(items) > 1:
            raise RuntimeError(f"Ambiguous Explorer container for {name}: {len(items)} matching rows")
        return items[0] if items else None

    def open_schema_tree(self, schema):
        root = self.open_database_tree(*self.saved_database) if self.saved_database else None
        return self.branch_item(self.explorer_branch(schema, root), root)

    def open_schema_overview(self, schema):
        self.press_schema_action(schema, "Schema overview")

    def press_schema_action(self, schema, name):
        root = self.open_schema_tree(schema) or self.explorer()
        button = self.unique_item(name, lambda n:
                                  n.get_role_name() in ("button", "push button") and n.get_name() == name
                                  and n.get_state_set().contains(ui.Atspi.StateType.ENABLED), root)
        self.action(name, button)

    def verify_observed_objects(self, expected):
        section = self.wait("Fresh target observation", lambda n: n.get_name() == "Fresh target observation"
                            and n.get_role_name() in ("panel", "landmark", "section", "region"))
        expected_labels = sorted(f'"{name}"' if " " in name else name for name in expected)

        def matches(node):
            if node.get_name() != "Fresh target observation":
                return False
            labels = []
            for cell in ui.accessible_nodes(node):
                if cell.get_role_name() != "table cell":
                    continue
                text = ui.text_runs(cell).strip()
                _, separator, name = text.partition('\n"Order Lines" · ')
                if not separator:
                    continue
                if name == '"Line price lookup"' and not all(
                    label in text for label in ("Build replacement index", "Drop index", "Rename replacement index")
                ):
                    return False
                labels.append(name)
            return sorted(labels) == expected_labels

        self.wait("exact fresh observation rows", matches, section)

    def press(self, name, root=None):
        button = self.wait(
            name,
            lambda n: (
                n.get_name() == name
                and n.get_role_name()
                in (
                    "button",
                    "push button",
                    "toggle button",
                    "radio button",
                    "page tab",
                    "check box",
                )
                and n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
            ),
            root,
        )
        self.action(name, button)

    def select(self, name, value, fields=()):
        combo = self.wait(
            name,
            lambda n: (
                n.get_role_name() == "combo box" and n.get_name().startswith(name)
            ),
        )

        def matches(n):
            if n.get_role_name() != "menu item":
                return False
            label = n.get_name()
            return all(field in label for field in fields) if fields else label == value

        option = self.wait(value, matches, combo)
        if fields and sum(matches(n) for n in ui.accessible_nodes(combo)) != 1:
            raise RuntimeError("Ambiguous saved capture option")
        index = option.get_index_in_parent()
        if not 0 <= index < 50 or not combo.grab_focus():
            raise RuntimeError("Saved capture selector was unavailable")
        self.keyboard.keys("Home")
        for _ in range(index):
            self.keyboard.keys("Down")

    def contains(self, expected):
        if expected != "Definition unavailable for this login":
            self.label(expected)
            return
        detail = self.wait(
            "captured table definition",
            lambda n: n.get_name() == "Captured table definition",
        )
        self.wait(expected, lambda n: ui.visible_text(n, expected), detail)
        if "Order Lines" in ui.text_runs(detail):
            raise RuntimeError("The accessible foreign key revealed its hidden target")

        # Inspect WebKit's rendered text as well as its accessibility tree.
        keys = self.wait(
            "Keys",
            lambda n: n.get_role_name() == "toggle button" and n.get_name() == "Keys",
            detail,
        )
        if not keys.grab_focus():
            raise RuntimeError("Could not focus the captured key definitions")
        rendered = self.copy_focused_sql()
        self.keyboard.keys("Escape")
        if expected not in rendered or "Order Lines" in rendered:
            raise RuntimeError("The visible foreign key did not mask its hidden target")
        print("GTK verified the restricted definition and hidden target.", flush=True)

    def run(self):
        actions = json.loads((SHARED / "steps.json").read_text())
        if actions[0][0] not in ("connect", "saved-reader", "saved-writer"):
            self.open_connection()
        for op, *args in actions:
            print("GTK snapshot:", op, *args, flush=True)
            if op == "press" and args == ["Find a command"]:
                self.key_action(args[0])
            elif op == "press":
                self.press(args[0])
            elif op == "expand":
                self.expand_explorer_branch(args[0])
            elif op == "disabled":
                self.wait("disabled " + args[0], lambda node:
                          node.get_name() == args[0] and node.get_role_name() in ("button", "push button")
                          and not node.get_state_set().contains(ui.Atspi.StateType.ENABLED))
            elif op == "schema-overview":
                self.open_schema_overview(args[0])
            elif op == "verified-objects":
                self.verify_observed_objects(args)
            elif op == "field":
                self.field(args[0], None, args[1])
            elif op == "select":
                self.select(*args)
            elif op == "receipt":
                self.select(args[0], "saved capture", args[1:])
            elif op == "connect":
                self.stop()
                self.open_connection(*args)
            elif op == "saved-reader":
                self.open_reference_profile()
            elif op == "saved-writer":
                self.open_migration_profile()
            elif op == "reattach-writer":
                self.edit_saved_profile("Staging migration")
                self.label("No credential attached")
                self.attach_migration_credential()
                self.label("Credential available until app exit.")
                self.action("Close connection setup")
            elif op == "evidence":
                scope = self.wait(args[0], lambda n: n.get_name() == args[0])
                self.label(args[1], scope)
            elif op == "read-script":
                label = args[0] if args else "Complete SQL script"
                scope = self.wait("complete SQL", lambda n: n.get_name() == label)

                def complete(node):
                    value = ui.text_runs(node)
                    return value.startswith("BEGIN;") and value.endswith("COMMIT;")

                node = self.wait("complete migration transaction", complete, scope)
                (SHARED / "reviewed.sql").write_text(
                    ui.text_runs(node), encoding="utf-8"
                )
            elif op == "contains":
                self.contains(args[0])
            elif op == "screenshot":
                self.capture_window(str(SHARED / "snapshot.png"))
            elif op == "offline":
                self.stop()
                self.launch()
            elif op == "checkpoint":
                name = args[0]
                (SHARED / (name + ".request")).touch(exist_ok=False)
                deadline = time.monotonic() + 50
                while not (SHARED / (name + ".ok")).exists():
                    if time.monotonic() > deadline or (SHARED / "abort").exists():
                        raise RuntimeError(
                            "Independent catalog check failed at " + name
                        )
                    time.sleep(0.1)
            else:
                raise ValueError(op)


if __name__ == "__main__":
    surface = SnapshotSurface(sys.argv[1])
    try:
        surface.run()
    finally:
        surface.stop()
        surface.keyboard.close()
