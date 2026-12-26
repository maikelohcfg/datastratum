"""Exercise saved MySQL-family profiles with real GTK dialogs and an isolated device keyring."""

import hashlib
import importlib.util
import ctypes
import os
from pathlib import Path
import sys
import time
from uuid import UUID


spec = importlib.util.spec_from_file_location("saved_profile", Path(__file__).with_name("mongo-profile-ui.py"))
saved = importlib.util.module_from_spec(spec)
spec.loader.exec_module(saved)
ui = saved.pg
check = saved.check
BRIDGE = Path("/capture")


def observe(phase):
    (BRIDGE / (phase + ".request")).touch()
    deadline = time.monotonic() + 30
    while not (BRIDGE / (phase + ".ok")).exists():
        if (BRIDGE / "abort").exists() or time.monotonic() >= deadline:
            raise RuntimeError("No independent database observation at " + phase)
        time.sleep(.1)


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def active_leases():
    directory = Path(os.environ["DATASTRATUM_STATE_DIR"]) / "activity.sqlite.sessions"
    return {UUID(item.name) for item in directory.iterdir() if item.name != "registry.lock"} if directory.exists() else set()


class Profile(saved.Profile):
    def __init__(self, binary, engine, version, comment, user, database):
        super().__init__(binary)
        self.engine = engine
        self.family = {"mysql": "MySQL", "mariadb": "MariaDB"}[engine]
        self.version, self.comment = version, comment
        self.user, self.database = user, database
        self.name = self.family + " reporting"
        self.leases = []

    def wait(self, description, predicate, root=None):
        try:
            return super().wait(description, predicate, root)
        except RuntimeError:
            if self.application:
                headings = [n.get_name() or ui.text_runs(n).strip() for n in ui.accessible_nodes(self.application)
                            if n.get_role_name() == "heading"]
                notices = [ui.text_runs(n).strip()[:400] for n in ui.accessible_nodes(self.application)
                           if (n.get_attributes() or {}).get("id") in ("feedback-title", "profile-note-message")
                           or n.get_role_name() in ("alert", "status bar")]
                print("Desktop headings at failed assertion:", headings[:18], flush=True)
                print("Desktop profile feedback:", notices[:8], flush=True)
            raise

    def new(self, family, name):
        self.action("New connection")
        self.action(family)
        self.field("Profile name", "profile-name", name)
        self.field("Database host", "db-host", "127.0.0.1")
        def default_port(node):
            if not ((node.get_attributes() or {}).get("id") == "db-port"
                    or node.get_role_name() == "spin button" and node.get_name() == "Port"):
                return False
            return ((node.get_value_iface() is not None and node.get_current_value() == 3306)
                    or (node.get_text_iface() is not None and ui.Atspi.Text.get_text(node, 0, 12) == "3306"))
        self.wait("default SQL port 3306", default_port)
        self.field("Target database", "db-name", self.database)
        self.field("Database user", "db-user", self.user)

    def credential(self, secret, family, name, db, ca, device=False):
        self.key_action("Enter password…")
        details = (family + " · " + name + " · Development", "Database user    " + self.user,
                   "Host and port    127.0.0.1:3306", "Target database    " + db,
                   "Route    Direct · verified TLS", "TLS trust    " + ca.name, "SHA-256    " + sha256(ca))
        self.enter_secret(secret, device, details)
        self.label("Credential ready for this draft")
        self.label("Held in native memory. Saves to Linux Secret Service with this profile."
                   if device else "Available in native memory for this app session.")

    def test(self, title, state=None):
        self.action("Test connection")
        self.label(title)
        if state:
            self.label("SQLSTATE " + state)
        ui.progress(title)

    def evidence(self, configured):
        heading = self.wait("Server identity card", lambda n: n.get_role_name() == "heading" and ui.visible_text(n, "Server identity"))
        card = heading.get_parent()
        self.label("Configured", card)
        self.label(configured, card)
        self.label("Reported", card)
        self.label(self.family, card)
        disclosure = self.wait("Identity details in the target summary", lambda n: n.get_name() == "Identity details"
                               and n.get_n_actions() > 0, card)
        if not disclosure.get_state_set().contains(ui.Atspi.StateType.EXPANDED):
            check(disclosure.grab_focus(), "Could not focus the server observations")
            self.keyboard.keys("space")
        for label, expected in (("VERSION()", self.version), ("@@version_comment", self.comment), ("DATABASE()", self.database)):
            self.label(label, card)
            self.label(expected, card)
        return card

    def capture_identity(self, card):
        receipt = self.label("Test passed · " + self.family)
        value = self.label(self.database, card)
        pointer = self.label("@@version_comment", card).get_extents(ui.Atspi.CoordType.SCREEN)
        lib, handle = self.keyboard.lib, self.keyboard.handle
        lib.xdo_move_mouse.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int]
        lib.xdo_click_window.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int]
        # A real wheel scroll waits for WebKit's compositor to paint the last observation above the fixed receipt.
        check(lib.xdo_move_mouse(handle, pointer.x + 30, pointer.y - 35, 0) == 0, "Could not reach the identity card")
        for _ in range(5):
            check(lib.xdo_click_window(handle, 0, 5) == 0, "Could not scroll the profile observations")
        time.sleep(.5)

        def above_receipt(node):
            if node != value:
                return False
            line = node.get_extents(ui.Atspi.CoordType.SCREEN)
            return line.height > 0 and 0 < line.y and line.y + line.height <= receipt.get_extents(ui.Atspi.CoordType.SCREEN).y

        self.wait("the observed database name visible above the receipt", above_receipt, card)
        self.capture_window(str(BRIDGE / "identity.png"))

    def create(self, secret, good, wrong_ca, denied, absent, keyring):
        self.launch()
        other = "MariaDB" if self.engine == "mysql" else "MySQL"
        self.new(other, "Family mismatch")
        self.chooser(good, sha256(good))
        self.credential(secret, other, "Family mismatch", self.database, good)
        self.test("Server family does not match")
        self.evidence(other)
        observe("mismatch")
        self.action("Close connection setup")
        self.action("Discard changes")
        self.new(self.family, self.name)
        self.chooser(wrong_ca, sha256(wrong_ca))
        self.credential(secret, self.family, self.name, self.database, wrong_ca)
        self.test("TLS verification failed")
        self.chooser(good, sha256(good))
        wrong = bytearray(b"wrong-disposable-credential\0")
        try:
            self.credential(wrong, self.family, self.name, self.database, good)
        finally:
            wrong[:] = bytes(len(wrong))
        self.test("Authentication rejected · 1045", "28000")
        for db, title in [(denied, "Database access denied · 1044"), (absent, "Unknown database · 1049")]:
            self.field("Target database", "db-name", db)
            self.credential(secret, self.family, self.name, db, good)
            self.test(title, "42000")
        observe("failed-checks")
        self.field("Target database", "db-name", self.database)
        self.credential(secret, self.family, self.name, self.database, good, device=True)
        self.test("Test passed · " + self.family)
        card = self.evidence(self.family)
        check(not saved.profiles() and not ui.collection_property(keyring, "Items") and not active_leases(),
              "Test left a saved profile, device credential or workspace lease")
        observe("tested")
        self.capture_identity(card)
        self.action("Save profile")
        self.label("Profile saved")
        self.label("Profile revision 1")
        with ui.state_database("profiles.sqlite") as db:
            rows = db.execute("SELECT p.id,p.revision,p.engine,p.db_name,p.username,p.port,p.storage,p.native_ref,"
                              "d.ca_name,d.ca_sha256,d.ca_pem,d.auth_database "
                              "FROM server_profile p JOIN direct_profile d ON p.id=d.profile_id").fetchall()
        check(len(rows) == 1 and rows[0][1:7] == (1, self.engine, self.database, self.user, 3306, "native")
              and (rows[0][7] or "").startswith("native:")
              and rows[0][8:] == (good.name, sha256(good), good.read_bytes(), None),
              "Save did not bind the configured family, database, login, credential and captured CA")
        check(len(ui.collection_property(keyring, "Items")) == 1, "Expected one isolated device credential")
        observe("saved")
        good.rename(good.with_name("moved-after-save.pem"))
        self.stop()
        return rows[0][0]

    def connect(self, revision, phase):
        self.action("Connect")
        self.select_server_action(self.name, "Connection details")
        self.label("Database connection")
        self.label("Session open")
        facts = self.wait("connected session details", lambda n: n.get_name() == "Connected session details")
        for label, value in [("Configured family", self.family), ("Server reported", self.family + " " + self.version),
                             ("Database user", self.user), ("Verified TLS hostname", "127.0.0.1"),
                             ("Profile revision", str(revision))]:
            self.label(label, facts)
            self.label(value, facts)
        leases = active_leases()
        check(len(leases) == 1 and leases.isdisjoint(self.leases), "Connect did not establish one fresh local session lease")
        self.leases.extend(leases)
        observe(phase)

    def disconnect(self, phase):
        self.action("Connection profile")
        self.action("Disconnect")
        self.label("Session disconnected")
        self.action("Close connection setup")
        self.disconnected()
        check(not active_leases(), "Disconnect left a local workbench lease")
        observe(phase)

    def reopen(self, profile_id, keyring):
        self.launch()
        self.edit_saved_profile(self.name)
        self.label("Device credential attached")
        self.label("Profile revision 1")
        self.connect(1, "connected")
        self.disconnect("disconnected")
        self.edit_saved_profile(self.name)
        self.label("Profile revision 1")
        second = saved.Profile(self.binary)
        try:
            second.launch()
            second.edit_saved_profile(self.name)
            revised = self.name + " revised"
            second.field("Profile name", "profile-name", revised)
            second.action("Save profile")
            second.label("Profile saved")
            second.label("Profile revision 2")
        finally:
            second.stop()
            second.keyboard.close()
        self.test("Profile revision changed")
        check(saved.profiles() == [(profile_id, 2)], "The stale owner overwrote the saved revision")
        observe("stale")
        self.action("Reload revision")
        modal = self.wait("reload confirmation", lambda n: n.get_role_name() == "dialog" and n.get_name() == "Reload saved revision?")
        self.action("Reload revision", modal)
        self.label("Profile revision 2")
        self.label("Device credential attached")
        self.name = revised
        self.connect(2, "reconnected")
        self.disconnect("closed")
        check(len(ui.collection_property(keyring, "Items")) == 1, "Changes to the display label duplicated the device credential")


def main():
    if len(sys.argv) != 11 or os.geteuid() == 0 or any(k.startswith(("DS_MYSQL_", "MYSQL_PWD")) for k in os.environ):
        raise RuntimeError("Use the ordinary unprivileged package with the private fixture credential on stdin")
    _, binary, engine, version, comment, user, database, denied, missing, selected, unrelated = sys.argv
    secret = bytearray(sys.stdin.buffer.readline(256))
    check(8 < len(secret) < 256 and secret[-1] == 10, "Missing native fixture input")
    secret[-1] = 0
    keyring = ui.start_private_keyring()
    listener = ui.enable_accessibility()
    app = Profile(binary, engine, version, comment, user, database)
    try:
        pid = app.create(secret, Path(selected), Path(unrelated), denied, missing, keyring)
        original = app.name
        app.reopen(pid, keyring)
        app.stop()
        state = Path(os.environ["DATASTRATUM_STATE_DIR"])
        with ui.state_database("activity.sqlite") as db:
            rows = db.execute("SELECT connection_id, revision, session_id, actor, action, state "
                              "FROM operation ORDER BY rowid").fetchall()
        expected = [(pid, revision, str(lease), "desktop", "metadata", "completed")
                    for revision, lease in enumerate(app.leases, 1) for _ in range(2)]
        check(len(app.leases) == 2 and rows == expected,
              "Expected only Explorer database and object discovery on each saved revision's own session")
        for path in state.rglob("*"):
            if path.is_file():
                content = path.read_bytes()
                check(bytes(secret[:-1]) not in content, "The native password appeared in local application storage")
                if path.name.startswith("activity.sqlite"):
                    markers = (database, user, original, app.name, version, "BEGIN CERTIFICATE", "127.0.0.1", "selected-fixture.pem")
                    check(all(value.encode() not in content for value in markers), "The activity journal retained target or login data")
        ui.progress("Confirmed revision-bound identity, credential and captured trust after restart, and two Explorer metadata reads per connection")
    finally:
        secret[:] = bytes(len(secret))
        app.stop()
        app.keyboard.close()
        listener.deregister("object:children-changed")
        listener.deregister("object:state-changed")


if __name__ == "__main__":
    main()
