"""Exercise the SQLite sample in a private Xvfb display and D-Bus session.

This uses X11 keyboard input and the clipboard. Never run on a shared display.
"""

import argparse
from contextlib import closing
import ctypes
import importlib.util
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time


spec = importlib.util.spec_from_file_location("profile", Path(__file__).with_name("profile-ui.py"))
profile = importlib.util.module_from_spec(spec)
spec.loader.exec_module(profile)
Atspi = profile.Atspi
# What the app asks when the last workbench window closes with unfinished work.
QUIT_TITLE = "Quit DataStratum?"
LAST_WINDOW = "Closing the last window quits DataStratum."
QUIT_ACTION = "Discard and quit"


class SampleShop(profile.Surface):
    def __init__(self, binary, root, screenshots):
        super().__init__(binary)
        self.root = root
        self.screenshots = screenshots

    def launch(self):
        env = {key: value for key, value in os.environ.items() if not key.startswith(("PG", "DATASTRATUM_"))}
        env.update(DATASTRATUM_STATE_DIR=str(self.root / "state"), TMPDIR=str(self.root))
        self.process = subprocess.Popen([self.binary], env=env, stdin=subprocess.DEVNULL)
        self.application = self.wait(
            "sample workbench",
            lambda node: node.get_role_name() == "application" and node.get_process_id() == self.process.pid,
        )
        self.disconnected()

    def snapshot(self, name):
        if self.screenshots:
            # The accessibility tree can be ready one frame before the WebKit paint.
            time.sleep(0.25)
            self.capture_window(str(self.screenshots / (name + ".png")))
        profile.progress(name)

    def order_status(self, number, status):
        label = f"status, row {number}, {status} · TEXT"
        return self.wait(label, lambda node: node.get_name() == label)

    def choose_filter_column(self, number, column, others):
        # The picker is a button with aria-haspopup="listbox". WebKitGTK exposes it
        # as a push button or a combo box, and names its action "press" or "select"
        # depending on the version, so open it from the keyboard as a person would.
        name = f"Filter column {number}"
        choices = name + " choices"
        self.key_action(name)

        def listing(present, absent):
            # The popup's option list, named "<picker> choices". The search box points
            # at the active option with aria-activedescendant, so WebKitGTK may report
            # focus on that option and not on the box: rely on the list, not on focus.
            def matches(node):
                if not (node.get_name() or "").startswith(choices):
                    return False
                shown = [item.get_name() or profile.text_runs(item)
                         for item in list(profile.accessible_nodes(node))[1:]]
                return (all(any(text.startswith(want) for text in shown) for want in present)
                        and not any(text.startswith(other) for text in shown for other in absent))
            return matches

        # The popup is open once its list shows every column.
        self.wait(choices + " listing " + ", ".join((column, *others)), listing((column, *others), ()))
        # The component puts the document focus in the search box as the popup opens,
        # so the keys go there whatever AT-SPI reports as focused.
        self.keyboard.enter(ctypes.create_string_buffer(column.encode("utf-8")))
        self.wait(choices + " narrowed to " + column, listing((column,), others))
        # Enter chooses the only match, closes the popup and focuses the picker again.
        self.keyboard.keys("Return")

        def chosen(node):
            if node.get_name() != name or not node.get_state_set().contains(Atspi.StateType.FOCUSED):
                return False
            # The popup is the picker's sibling, so it would be under the same parent.
            parent = node.get_parent()
            return parent is not None and not any((item.get_name() or "").startswith(choices)
                                                  for item in profile.accessible_nodes(parent))
        self.wait(name + " closed on " + column, chosen)

    def check_file(self, expected):
        # Use a separate read-only connection. An open cell edit must leave
        # the original order in place for other readers.
        with closing(sqlite3.connect(self.database.as_uri() + "?mode=ro", uri=True)) as db:
            row = db.execute("SELECT status FROM orders WHERE id = 101").fetchone()
        if row != (expected,):
            raise AssertionError(f"Expected order 101 to be {expected} on disk")

    def open_sample(self):
        self.action("Try a sample database")
        self.label("Explore your first order")
        self.database, = self.root.glob("datastratum-sample-*/shop.sqlite")
        self.check_file("Shipped")

    def discard(self):
        self.action("Close Sample shop")
        dialog = self.wait("sample confirmation", lambda node: node.get_name() == "Disconnect Sample shop?")
        self.action("Disconnect", dialog)
        self.disconnected()
        if self.database.parent.exists():
            raise AssertionError("The sample folder remained after confirmed disconnect")

    def request_close(self):
        # Xvfb does not have a window manager to turn Alt+F4 into WM_DELETE_WINDOW.
        # Only ever address the fixture process, even on a private display.
        from Xlib import X, display, error, protocol
        server = display.Display()
        try:
            pid = server.intern_atom("_NET_WM_PID")
            delete = server.intern_atom("WM_DELETE_WINDOW")
            windows = []
            for window in server.screen().root.query_tree().children:
                try:
                    prop = window.get_full_property(pid, X.AnyPropertyType)
                    if not prop or prop.value[0] != self.process.pid:
                        continue
                    if window.get_attributes().map_state == X.IsViewable and delete in (window.get_wm_protocols() or []):
                        windows.append(window)
                except error.BadWindow:
                    continue  # A transient popup closed while inspecting the children.
            if len(windows) != 1:
                raise AssertionError("Expected one visible workbench for this process")
            window, = windows
            window.send_event(protocol.event.ClientMessage(
                window=window, client_type=server.intern_atom("WM_PROTOCOLS"),
                data=(32, [delete, X.CurrentTime, 0, 0, 0]),
            ))
            server.sync()
        finally:
            server.close()

    def check_close(self):
        self.open_sample()
        self.action("View orders")
        if not self.order_status(1, "Shipped").grab_focus():
            raise RuntimeError("Could not focus order status")
        self.keyboard.keys("F2")
        self.field("Value for status", None, "Pending")
        self.request_close()
        self.wait("safe default on close", lambda node: node.get_name() == "Keep editing"
                  and node.get_state_set().contains(Atspi.StateType.FOCUSED))
        self.snapshot("window-close")
        self.keyboard.keys("Escape")
        self.wait("original edit and focus", lambda node: node.get_name().startswith("Value for status")
                  and node.get_state_set().contains(Atspi.StateType.FOCUSED)
                  and Atspi.Text.get_text(node, 0, 512) == "Pending")
        self.check_file("Shipped")
        self.request_close()
        # Closing the last workbench window quits DataStratum, so the question is asked
        # as a quit (window-close-review.tsx; ask_natively in changes.rs words the
        # native fallback the same way).
        dialog = self.wait("quit question", lambda node: node.get_role_name() in ("dialog", "alert")
                           and node.get_name() == QUIT_TITLE, hints=("Quit", "Discard"))
        # The dialog describes itself with its body; read it as text, or as that description.
        self.wait("last window sentence", lambda node: profile.visible_text(node, LAST_WINDOW)
                  or LAST_WINDOW in (node.get_description() or ""), dialog, hints=("Quit", "Discard"))
        self.check_file("Shipped")
        self.action(QUIT_ACTION, dialog)
        if self.process.wait(timeout=15) != 0 or self.database.parent.exists():
            raise AssertionError("Discard did not close the workbench and clean up the sample")
        profile.progress("Confirmed window close review, focus restoration and discard")

    def query(self):
        self.action("New SQL editor")
        field = self.wait("SQL document", lambda node: node.get_name().startswith("SQL editor")
                          and node.get_state_set().contains(Atspi.StateType.EDITABLE))
        if not field.grab_focus():
            raise RuntimeError("Could not focus the SQL document")
        self.wait("active SQL editor", lambda node: node.get_name().startswith("SQL editor")
                  and node.get_state_set().contains(Atspi.StateType.FOCUSED))
        lines = [
            "select o.id, c.name",
            "from orders as o",
            "join customers as c on c.id = o.customer_id",
            "where o.id = 101;",
        ]
        for index, line in enumerate(lines):
            if index:
                self.keyboard.keys("Return")
            self.keyboard.enter(ctypes.create_string_buffer(line.encode("utf-8")))
            # X11 can deliver keystrokes before WebKit publishes the edit.
            # Verify each line without retrying, rewriting or pasting SQL.
            self.label(f"Ln {index + 1}, Col {len(line) + 1}")
            self.keyboard.keys("Escape")  # Dismiss any completion before the next line.
        if self.copy_focused_sql() != "\n".join(lines):
            raise AssertionError("The multiline SQL draft differs from the text typed")
        self.keyboard.keys("ctrl+End")
        self.snapshot("typed")
        self.action("Run statement")
        grid = self.wait("query results", lambda node: node.get_name() == "Read-only query result"
                         and node.get_role_name() in ("table", "tree table"))
        self.label("name, row 1, Maya Chen · TEXT", grid)
        self.snapshot("query")

    def run(self):
        self.launch()
        self.snapshot("start")
        self.keyboard.keys("Tab")
        self.wait("workspace shortcut", lambda node: node.get_name() == "Skip to workspace"
                  and node.get_state_set().contains(Atspi.StateType.FOCUSED))
        self.keyboard.keys("Return")
        # Skip moves to the first setup action. Traverse every engine without opening one.
        for engine in ("PostgreSQL", "MySQL", "MariaDB", "SQL Server", "MongoDB", "Redis", "Valkey"):
            name = "Set up " + engine
            self.wait(name, lambda node: node.get_name() == name
                      and node.get_state_set().contains(Atspi.StateType.FOCUSED))
            self.keyboard.keys("Tab")
        self.wait("sample button", lambda node: node.get_name() == "Try a sample database"
                  and node.get_state_set().contains(Atspi.StateType.FOCUSED))
        self.open_sample()
        self.snapshot("sample")
        self.action("View orders")
        self.order_status(1, "Shipped")
        self.order_status(2, "Processing")
        self.snapshot("orders")
        # The filter form opens with one filter row on its first column.
        self.action("Filter rows")
        self.wait("focused filter column", lambda node: node.get_name().startswith("Filter column 1")
                  and node.get_state_set().contains(Atspi.StateType.FOCUSED))
        self.choose_filter_column(1, "status", ("id", "customer_id", "ordered_on"))
        self.field("Filter value 1", None, "Shipped")
        self.action("Apply filter")
        self.wait("two shipped orders", lambda node: node.get_name() == "id, row 2, 103 · INTEGER")
        self.snapshot("filtered-orders")
        for cancel in (True, False):
            if not self.order_status(1, "Shipped").grab_focus():
                raise RuntimeError("Could not focus order status")
            self.keyboard.keys("F2")
            self.field("Value for status", None, "Pending")
            self.check_file("Shipped")
            if cancel:
                # Escape closes the editor without writing anything.
                self.keyboard.keys("Escape")
                self.order_status(1, "Shipped")
                self.check_file("Shipped")
        self.snapshot("cell-edit")
        self.action("Save cell")
        self.wait("only order 103 remains", lambda node: node.get_name() == "id, row 1, 103 · INTEGER")
        self.check_file("Pending")
        self.action("Database diagram")
        self.label("4 tables · 3 foreign keys")
        self.snapshot("diagram")
        self.query()
        self.discard()
        self.open_sample()
        self.discard()
        profile.progress("Confirmed cancel, Save cell, cleanup and sample reset")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--screenshots", type=Path)
    parser.add_argument("--check-close", action="store_true", help="Exercise the X11 window close request with python3-xlib")
    args = parser.parse_args()
    if args.screenshots:
        args.screenshots.mkdir(parents=True, exist_ok=False, mode=0o700)
    with tempfile.TemporaryDirectory(prefix="ds-first-use-") as root:
        # Keep the AT-SPI settings and the app's desktop state out of the
        # contributor's normal desktop profile.
        os.environ.update(GSETTINGS_BACKEND="keyfile", XDG_CONFIG_HOME=str(Path(root) / "config"),
                          XDG_DATA_HOME=str(Path(root) / "data"), XDG_CACHE_HOME=str(Path(root) / "cache"),
                          XDG_STATE_HOME=str(Path(root) / "state"))
        listener = profile.enable_accessibility()
        app = SampleShop(args.binary.resolve(strict=True), Path(root), args.screenshots)
        try:
            app.run()
            if args.check_close:
                app.check_close()
        finally:
            app.stop()
            app.keyboard.close()
            del listener


if __name__ == "__main__":
    main()
