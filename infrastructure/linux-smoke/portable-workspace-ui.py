"""Operate the installed workbench and its native folder chooser over GTK accessibility."""

import importlib.util
import os
from pathlib import Path
import shutil
import sys
import tempfile
import time

spec = importlib.util.spec_from_file_location("snapshot", Path(__file__).with_name("postgres-snapshot-ui.py"))
snapshot = importlib.util.module_from_spec(spec)
spec.loader.exec_module(snapshot)
ui = snapshot.ui
REVIEWED = "b914c8754f6cf6f234268e9dad03d84ff20f442c3a965e05ac35be526a652178"
CHANGED = "1cf4ec3ceac716b96e74b1ea88987656d2920fd00d270df3467025809b5889cd"
QUERY = "queries/monthly-revenue.sql"


def checkpoint(name):
    shared = Path("/shared")
    (shared / (name + ".request")).touch()
    deadline = time.monotonic() + 45
    while not (shared / (name + ".observed")).exists():
        if time.monotonic() >= deadline:
            raise RuntimeError("The database observer did not acknowledge " + name)
        time.sleep(.1)


class Workspace(snapshot.SnapshotSurface):
    def toplevel(self, roles, title=None):
        def active(node):
            if node.get_role_name() not in roles or title and node.get_name() != title:
                return False
            parent = node.get_parent()
            if parent is None or parent.get_role_name() != "application":
                return False
            if node.get_state_set().contains(ui.Atspi.StateType.ACTIVE):
                return True
            # Xvfb may have no WM to publish ACTIVE. GTK still publishes the actual
            # focused control under its owning native top-level, including modal dialogs.
            return any(n.get_state_set().contains(ui.Atspi.StateType.FOCUSED) for n in ui.accessible_nodes(node))
        return self.wait("active native " + (title or "workbench window"), active)

    def save_disconnected(self):
        name, host, database, role = "Development", "postgres.datastratum.test", "postgres", "ds_portable_reader"
        self.action("New connection")
        self.action("PostgreSQL")
        for label, field, value in [("Profile name", "profile-name", name), ("Database host", "db-host", host),
                                    ("Database", "db-name", database), ("Database user", "db-user", role)]:
            self.field(label, field, value)
        self.key_action("Open native entry")
        secret = bytearray(os.environ.pop("PGPASSWORD").encode())
        try:
            self.enter_secret(secret, False, (name, host, database, role))
        finally:
            secret[:] = bytes(len(secret))
        self.label("Credential ready for this target")
        self.action("Save profile")
        self.label("Profile saved on this device")
        self.action("Close connection setup")
        self.disconnected()

    def choose_folder(self, directory):
        self.key_action("Open workspace…")
        dialog = self.wait("native workspace directory chooser", lambda n: n.get_name() == "Open workspace folder"
                           and n.get_role_name() in ("file chooser", "dialog"))
        self.keyboard.keys("ctrl+l")
        entry = self.wait("focused native folder location entry", lambda n: n.get_role_name() in ("entry", "text")
                          and n.get_state_set().contains(ui.Atspi.StateType.FOCUSED)
                          and n.get_state_set().contains(ui.Atspi.StateType.EDITABLE), dialog)
        active = self.toplevel(("dialog", "file chooser"), "Open workspace folder")
        if entry.set_text_contents(str(directory)) is False:
            raise RuntimeError("GTK refused the disposable workspace path")
        self.wait("exact folder location", lambda n: n.get_text_iface() and n.get_text(0, 2048) == str(directory), active)
        self.action("Open", active)
        self.label("Portable files")
        self.toplevel(("window", "frame"))
        ui.progress("Selected the disposable workspace through the active native GTK folder chooser")

    def enabled(self, name, enabled):
        return self.wait(("enabled " if enabled else "disabled ") + name, lambda n: n.get_name() == name
                         and n.get_role_name() == "push button"
                         and n.get_state_set().contains(ui.Atspi.StateType.ENABLED) == enabled)

    def reviewed_digest(self, fingerprint):
        summary = self.wait("reviewed contents fingerprint disclosure", lambda n: n.get_name() == "Reviewed contents fingerprint"
                            and n.get_n_actions() > 0)
        if not summary.grab_focus():
            raise RuntimeError("Could not focus the fingerprint disclosure")
        self.keyboard.keys("space")
        self.label(fingerprint)

    def exercise(self, folder):
        self.launch()
        self.save_disconnected()
        self.choose_folder(folder)
        self.label("Inspection only")
        self.enabled("Open as SQL draft", False)
        self.label("LIMIT 12;")
        self.press("Review workspace trust…")
        self.enabled("Trust reviewed files", False)
        self.reviewed_digest(REVIEWED)
        self.press("Trust these reviewed workspace files on this device.")
        self.press("Trust reviewed files")
        self.label("Trusted on this device")
        self.press("Resolve connection…")
        self.select("Local profile", "Development · PostgreSQL · Development")
        self.label("Development · revision 1")
        self.press("Save local mapping")
        self.enabled("Connect saved profile", True)
        checkpoint("before-connect")
        ui.progress("Trusted the exact reviewed digest and mapped the saved profile while PostgreSQL remained disconnected")
        before = ui.sql_receipts()
        self.press("Connect saved profile")
        self.enabled("Open as SQL draft", True)
        self.toplevel(("window", "frame"))
        self.capture_window("/shared/workspace.png")
        self.press("Open as SQL draft")
        self.label("No query results.")
        editor = self.wait("workspace SQL editor", lambda n: (n.get_name() or "").startswith("SQL editor ") and
                           n.get_state_set().contains(ui.Atspi.StateType.EDITABLE))
        if not editor.grab_focus() or self.copy_focused_sql().encode() != (folder / QUERY).read_bytes():
            raise RuntimeError("Unsent editor content differs from the reviewed workspace bytes")
        if ui.sql_receipts() != before:
            raise RuntimeError("Opening the workspace draft created SQL execution activity")
        checkpoint("unsent-draft")
        ui.progress("Opened the exact reviewed SQL in an idle editor without submitting it")
        self.key_action("Workspace")
        self.label("Workspace access")
        path = folder / QUERY
        path.write_bytes(path.read_bytes().replace(b"LIMIT 12", b"LIMIT 24"))
        self.label("Workspace contents changed.")
        self.enabled("Open as SQL draft", False)
        self.press("Review workspace trust…")
        self.reviewed_digest(CHANGED)
        self.press("Keep inspecting")
        if ui.sql_receipts() != before:
            raise RuntimeError("Workspace invalidation created SQL execution activity")
        ui.progress("Detected a changed query and required consent for its new fingerprint")


if __name__ == "__main__":
    if os.geteuid() == 0 or len(sys.argv) != 2:
        raise RuntimeError("Run inside the unprivileged desktop fixture")
    listener = ui.enable_accessibility()
    surface = Workspace(sys.argv[1])
    try:
        with tempfile.TemporaryDirectory(prefix="ds-reviewed-") as root:
            folder = Path(root) / "ecommerce-database"
            shutil.copytree("/input/example", folder)
            surface.exercise(folder)
    finally:
        surface.stop()
        surface.keyboard.close()
