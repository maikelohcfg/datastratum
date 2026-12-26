"""Copy between disposable SQLite files in the packaged desktop.

Run on a dedicated Xvfb display and a private D-Bus session. The GTK file
chooser and the workbench both take keyboard input from this display.
"""

import argparse
from contextlib import closing
import importlib.util
import os
from pathlib import Path
import sqlite3
import tempfile
import time

spec = importlib.util.spec_from_file_location("local", Path(__file__).with_name("sqlite-file-ui.py"))
local = importlib.util.module_from_spec(spec)
spec.loader.exec_module(local)
profile = local.profile
Atspi = profile.Atspi

TABLES = [f"orders_{number:02d}" for number in range(1, 21)]
NEW_ROWS = [(2, "Mérida", b"\x00\xff"), (9007199254740993, "Order", b"")]
# The review bar identifies the missing side before its database is selected.
CHOOSE_ENDPOINT = {
    "Source": "Choose the source connection and database to read from.",
    "Destination": "Choose the destination connection and database to write to.",
}
# The status of a table the plan skips, in its row and the mapping button's description.
EXCLUDED = "Excluded from transfer"


def focused(node):
    return node.get_state_set().contains(Atspi.StateType.FOCUSED)


def seed(path, source):
    rows = [(1, "Source", None), *NEW_ROWS] if source else [(1, "Keep", None)]
    with closing(sqlite3.connect(path)) as db:
        for table in TABLES:
            db.execute(f"CREATE TABLE {table} (id INTEGER PRIMARY KEY, status TEXT NOT NULL, payload BLOB) STRICT")
            db.executemany(f"INSERT INTO {table} VALUES (?, ?, ?)", rows)
        db.commit()


def read(path):
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        return {table: db.execute(f"SELECT id, status, payload FROM {table} ORDER BY id").fetchall()
                for table in TABLES}


class Transfer(local.LocalFile):
    def open_database(self, path, writable=False):
        self.action("New connection")
        self.action("SQLite")
        self.label("Open database file")
        self.pick("Choose file…", str(path), "open")
        if writable:
            self.action("Read and write")
        self.action("Open database")
        # Files open in Explorer. The detailed connection receipt is optional.
        self.wait("open file " + path.name, lambda node: node.get_role_name() in ("button", "push button")
                  and node.get_name() == path.name + " Open" and node.get_state_set().contains(Atspi.StateType.ENABLED))

    def select(self, label, *keys):
        # A database list stays disabled until its connection is chosen.
        control = self.wait(label, lambda node: node.get_role_name() in ("combo box", "list box")
                            and (node.get_name() or "").startswith(label)
                            and node.get_state_set().contains(Atspi.StateType.ENABLED))
        if not control.grab_focus():
            raise RuntimeError(f"Could not focus {label}")
        for key in keys:
            self.keyboard.keys(key)

    def endpoint(self, side, *keys):
        # Each side has a connection list and a database list. Choosing a file's
        # connection only lists its one database, main; choosing that database is
        # what binds the side to the file.
        self.select(side + " connection", *keys)
        # Choosing a connection leaves the side without an endpoint until its database
        # is chosen. On a side that is already bound the database list is enabled before
        # the change, so wait for the change before that list takes focus. Elsewhere the
        # list is still disabled, and the request is already shown before the keys.
        self.label(CHOOSE_ENDPOINT[side])
        self.select(side + " database", "End")

    def focused(self, name):
        self.wait("focus on " + name, lambda node: (node.get_name() or "").startswith(name)
                  and node.get_state_set().contains(Atspi.StateType.FOCUSED))

    def check_exclusion(self):
        # The last table's row, the list item holding its mapping button, must say
        # the table is excluded. The button reads Hide mapping while its editor is
        # open and Edit mapping once the list is drawn again, collapsed, after a
        # connection is chosen. WebKitGTK names the list item from the row's visible
        # text, "— Skipped Excluded from transfer"; the button's description and
        # the row's text nodes are read too, in case a version exposes those instead.
        names = (f"main.{TABLES[-1]} Hide mapping", f"main.{TABLES[-1]} Edit mapping")

        def excluded(node):
            if node.get_role_name() != "list item":
                return False
            inside = list(profile.accessible_nodes(node))[1:]
            buttons = [item for item in inside if item.get_name() in names]
            if len(buttons) != 1:
                return False
            return (EXCLUDED in (node.get_name() or "")
                    or EXCLUDED in (buttons[0].get_description() or "")
                    or any(item is not buttons[0] and profile.visible_text(item, EXCLUDED) for item in inside))
        self.wait(f"row of main.{TABLES[-1]} saying {EXCLUDED}", excluded, hints=(TABLES[-1], "Excluded"))

    def summary(self, text):
        # The review heading is described by the summary paragraph, so either the
        # paragraph's text or the heading's description shows it.
        self.wait(text, lambda node: profile.visible_text(node, text)
                  or (node.get_role_name() == "heading" and text in (node.get_description() or "")),
                  hints=("reviewed", "Review ready"))

    def run_transfer(self, screenshots):
        def stage(name):
            if screenshots:
                time.sleep(0.25)
                self.capture_window(str(screenshots / (name + ".png")))
            profile.progress(name)

        source = self.root / "orders-source.sqlite3"
        target = self.root / "orders-target.sqlite3"
        seed(source, True)
        seed(target, False)
        original = read(source)
        before = read(target)

        self.launch()
        self.open_database(source)
        self.open_database(target, writable=True)
        profile.progress("Opened a read-only source and a writable destination")
        self.action("Transfer data…")
        self.endpoint("Source", "Home", "Down")
        self.label("Select matching")
        self.endpoint("Destination", "End")
        self.key_action("Select matching")
        self.label("20 selected")
        self.focused("Select matching")
        self.keyboard.keys("Tab")
        self.focused("Go to write mode")
        self.keyboard.keys("Return")
        self.focused("Default write mode")
        self.keyboard.keys("Home")
        self.keyboard.keys("Down")
        self.keyboard.keys("Tab")
        self.focused("Go to review")
        self.keyboard.keys("space")
        self.focused("Review transfer")
        profile.progress("Reached review by keyboard without walking each table or opening a review")
        self.action(f"main.{TABLES[-1]} Edit mapping")
        self.select("Destination action", "End")
        self.check_exclusion()
        # The question about replacing the plan comes when the new source's database is chosen.
        self.endpoint("Source", "End")
        self.wait("safe source change", lambda node: node.get_name() == "Keep current work"
                  and node.get_state_set().contains(Atspi.StateType.FOCUSED))
        self.keyboard.keys("Escape")
        self.check_exclusion()
        # With no destination the review bar asks for one and Review transfer is disabled.
        # Choosing the same file again restores it without a notice, since no review exists
        # yet; the plan's exclusion must still be there.
        self.select("Destination connection", "Home")
        self.label(CHOOSE_ENDPOINT["Destination"])
        self.endpoint("Destination", "End")
        self.check_exclusion()
        profile.progress("Preserved the mapping after canceling a source change and restoring the destination")

        self.key_action("Review transfer")
        # The app focuses the review heading; WebKitGTK has not yet been seen to
        # report FOCUSED on a heading with tabindex -1, so that part is deferred.
        self.expect_soon("focus on the Review ready heading",
                         lambda node: node.get_role_name() == "heading" and node.get_name() == "Review ready", focused)
        self.summary("19 tables in the reviewed plan · 19 Insert missing · 1 skipped")
        stage("review")
        self.action("Close transfer data")
        self.wait("safe close option", lambda node: node.get_name() == "Keep tab open"
                  and node.get_state_set().contains(Atspi.StateType.FOCUSED))
        self.keyboard.keys("Escape")
        self.action("Approve transfer…")
        dialog = self.wait("confirmation", lambda node: node.get_role_name() == "dialog"
                           and node.get_name() == "Copy data to this destination?")
        self.label("19 tables in the reviewed plan · 19 Insert missing.", dialog)
        if read(source) != original or read(target) != before:
            raise AssertionError("A database changed before Start copy")
        stage("confirmation")
        self.action("Start copy", dialog)
        result = self.wait("transfer outcome", lambda node: node.get_role_name() == "heading"
                           and node.get_name() in ("Verified", "Failed", "Partial", "Stopped", "Outcome unknown"))
        if result.get_name() != "Verified":
            raise AssertionError(f"Unexpected transfer outcome {result.get_name()}")
        self.expect_soon("focus on the Verified heading",
                         lambda node: node.get_role_name() == "heading" and node.get_name() == "Verified", focused)
        stage("receipt")
        expected = {table: before[table] + (NEW_ROWS if table != TABLES[-1] else []) for table in TABLES}
        if read(target) != expected or read(source) != original:
            raise AssertionError("Independent readback did not match the reviewed plan")
        self.succeed("Confirmed 38 inserts, 19 preserved rows, one skipped table and an unchanged source")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--screenshots", type=Path)
    args = parser.parse_args()
    if args.screenshots:
        args.screenshots.mkdir(parents=True, exist_ok=False, mode=0o700)
    with tempfile.TemporaryDirectory(prefix="ds-transfer-") as directory:
        root = Path(directory).resolve()
        for name in list(os.environ):
            if name.startswith(("PG", "DATASTRATUM_")):
                del os.environ[name]
        os.environ.update(GSETTINGS_BACKEND="keyfile", DATASTRATUM_STATE_DIR=str(root / "state"),
                          XDG_CONFIG_HOME=str(root / "config"), XDG_DATA_HOME=str(root / "data"),
                          XDG_CACHE_HOME=str(root / "cache"), XDG_STATE_HOME=str(root / "state"))
        listener = profile.enable_accessibility()
        app = Transfer(args.binary.resolve(strict=True), root)
        try:
            with profile.deferred_failures(app):
                app.run_transfer(args.screenshots)
        finally:
            app.stop()
            app.keyboard.close()
            del listener


if __name__ == "__main__":
    main()
