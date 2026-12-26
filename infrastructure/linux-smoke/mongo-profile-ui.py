"""Drive a normal Debian launch through MongoDB profile creation, native dialogs and restart."""

import hashlib
import importlib.util
import os
from pathlib import Path
import subprocess
import sys


def load(name, filename):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


pg = load("profile_ui", "profile-ui.py")
browser = load("document_ui", "mongo-ui.py")
Atspi = pg.Atspi
PROFILE = "Saved MongoDB fixture"
DATABASE = "ds_collection_proof"
AUTH = "ds_identity_proof"
USER = "ds_find_only"


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def profile_tables(db):
    version = db.execute("PRAGMA user_version").fetchone()[0]
    if version == 3:
        return "connection_profile", "mongo_profile"
    return ("server_profile" if version >= 6 else "saved_profile"), "direct_profile"


def profiles():
    with pg.state_database("profiles.sqlite") as db:
        table, _ = profile_tables(db)
        return db.execute(f"SELECT id,revision FROM {table} ORDER BY id").fetchall()


def document_reads():
    if not (Path(os.environ["DATASTRATUM_STATE_DIR"]) / "activity.sqlite").exists():
        return []
    with pg.state_database("activity.sqlite") as db:
        return db.execute("SELECT connection_id,revision,session_id,state FROM operation "
                          "WHERE actor='desktop' AND action='document_browse' ORDER BY rowid").fetchall()


class Profile(pg.Surface):
    def launch(self):
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(("DS_MONGO_", "PG", "SSL_CERT_", "DATASTRATUM_FIXTURE_"))}
        self.process = subprocess.Popen([self.binary], env=env, stdin=subprocess.DEVNULL,
                                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.application = self.wait("normal, disconnected package", lambda n: n.get_role_name() == "application"
                                     and n.get_process_id() == self.process.pid)
        self.disconnected()

    def chooser(self, path, digest):
        self.action("Transport & trust")
        self.key_action("Choose CA file…")

        def native(node):
            if node.get_role_name() not in ("dialog", "file chooser") or node.get_name() != "Choose CA certificate":
                return False
            ancestor = node.get_parent()
            while ancestor is not None:
                if ancestor.get_role_name() == "document web":
                    return False
                ancestor = ancestor.get_parent()
            return True

        dialog = self.wait("the application's native GTK certificate Open dialog", native)
        self.keyboard.keys("ctrl+l")
        field = self.wait("native certificate location", lambda n: n.get_role_name() in ("entry", "text")
                          and n.get_state_set().contains(Atspi.StateType.EDITABLE)
                          and n.get_state_set().contains(Atspi.StateType.FOCUSED), dialog)
        check(field.set_text_contents(str(path)), "GTK did not accept the selected certificate in its native location control")
        self.wait("exact selected certificate path", lambda n: n.get_state_set().contains(Atspi.StateType.EDITABLE)
                  and n.get_text_iface() is not None and Atspi.Text.get_text(n, 0, 512) == str(path), dialog)
        self.action("Open", dialog)
        def rendered_choice(node):
            if not pg.visible_text(node, path.name):
                return False
            ancestor = node.get_parent()
            while ancestor is not None:
                if ancestor.get_role_name() == "document web":
                    return True
                ancestor = ancestor.get_parent()
            return False
        try:
            self.wait("imported " + path.name + " in the connection form", rendered_choice)
        except RuntimeError:
            heading = [(n.get_role_name(), n.get_name()) for n in pg.accessible_nodes(self.application)
                       if n.get_role_name() in ("dialog", "file chooser", "heading", "alert")]
            raise RuntimeError(f"Native Open did not deliver the selected certificate. Visible dialogs and headings: {heading}") from None
        control = self.wait("certificate fingerprint disclosure", lambda n: n.get_name() == "Certificate authority details")
        if not control.get_state_set().contains(Atspi.StateType.EXPANDED):
            check(control.grab_focus(), "Could not focus the certificate disclosure")
            self.keyboard.keys("space")
        self.label(digest)
        self.action("Profile")
        pg.progress("Imported the selected public CA through GTK and verified its full SHA-256")

    def credential(self, value, device, ca):
        self.key_action("Enter password…")
        self.enter_secret(value, device, ("MongoDB", PROFILE, "127.0.0.1:27017", DATABASE, "Authentication database",
                                          AUTH, USER, ca.name, hashlib.sha256(ca.read_bytes()).hexdigest()))

    def open_collection_catalog(self, name):
        self.expand_explorer_branch(name)
        self.expand_explorer_branch(DATABASE)
        self.action("Collection catalog")

    def open_document(self):
        self.action("Connect")
        self.open_collection_catalog(PROFILE)
        self.action("Open activity collection")
        self.page_range("1–6 of 6")
        self.action("Inspect document")
        self.wait("Int64 and exact 9007199254740993 in the same field row", browser.has_int64_row)
        self.action("Canonical Extended JSON")
        self.wait("original ObjectId, Int64, Decimal128 scale and subtype-128 binary", browser.canonical_document)

    def disconnect(self, name=PROFILE):
        self.edit_saved_profile(name)
        self.action("Disconnect")
        self.label("Session disconnected")
        self.action("Close connection setup")
        self.disconnected()

    def staged_check(self, secret, good_ca, other_ca, keyring, screenshot):
        good_hash = hashlib.sha256(good_ca.read_bytes()).hexdigest()
        other_hash = hashlib.sha256(other_ca.read_bytes()).hexdigest()
        self.launch()
        self.action("New connection")
        self.action("MongoDB")
        self.field("Profile name", "profile-name", PROFILE)
        self.field("Database host", "db-host", "127.0.0.1")
        self.field("Database", "db-name", DATABASE)
        self.field("Database user", "db-user", USER)
        same = self.wait("authentication database initially follows the working database",
                         lambda n: n.get_name() == "Same as database" and n.get_state_set().contains(Atspi.StateType.CHECKED))
        self.action(same.get_name())
        self.field("Authentication database", "auth-db", AUTH)
        self.chooser(other_ca, other_hash)
        self.credential(secret, False, other_ca)
        self.action("Test connection")
        self.label("Database TLS verification failed")
        pg.progress("The unrelated private CA produced a TLS verification failure")
        check(not profiles() and not pg.collection_property(keyring, "Items"), "Failed TLS test persisted a draft")

        self.chooser(good_ca, good_hash)
        wrong = bytearray(b"incorrect-fixture-input\0")
        try:
            self.credential(wrong, False, good_ca)
        finally:
            wrong[:] = bytes(len(wrong))
        self.action("Test connection")
        self.label("Database authentication failed")
        self.label("Server code 18")
        pg.progress("The server rejected the wrong protected password with MongoDB code 18")
        self.credential(secret, True, good_ca)
        self.action("Test connection")
        self.label("Connection test passed")
        check(not profiles() and not pg.collection_property(keyring, "Items") and not document_reads(),
              "Test persisted the profile, wrote a keyring item, or opened a document read")
        if screenshot:
            self.capture_window(screenshot)
        self.action("Save profile")
        self.label("Profile saved on this device")
        saved = profiles()
        check(len(saved) == 1 and saved[0][1] == 1 and len(pg.collection_property(keyring, "Items")) == 1,
              "Explicit Save did not persist exactly one first-revision profile and one scoped device credential")
        with pg.state_database("profiles.sqlite") as db:
            profile_table, direct_table = profile_tables(db)
            binding = db.execute("SELECT m.auth_database,m.ca_name,m.ca_sha256,m.ca_pem,c.storage "
                                 f"FROM {direct_table} m JOIN {profile_table} c ON c.id=m.profile_id "
                                 "WHERE c.id=?", (saved[0][0],)).fetchone()
        check(binding == (AUTH, good_ca.name, good_hash, good_ca.read_bytes(), "native"),
              "The durable profile did not bind the precise native selection and separate authentication database")
        pg.progress("Forced unrelated-CA and wrong-password failures, passed Test, then explicitly saved to the isolated keyring")
        good_ca.rename(good_ca.with_name("moved-after-save.pem"))
        self.stop()
        return saved[0]

    def reconnected_check(self, saved, other_ca, keyring):
        self.launch()
        self.edit_saved_profile(PROFILE)
        self.label("Device credential attached")
        self.open_document()
        self.disconnect()
        first = document_reads()
        check(len(first) == 2 and first[0][2] == first[1][2],
              "Expected the first page and count on a single lease before reconnecting")
        self.edit_saved_profile(PROFILE)
        self.chooser(other_ca, hashlib.sha256(other_ca.read_bytes()).hexdigest())
        self.label("Entry needed for this target")
        self.action("Test connection")
        self.label("Credential required")
        check(profiles() == [saved] and len(pg.collection_property(keyring, "Items")) == 1,
              "An unsaved trust edit changed the durable profile or keyring")
        self.action("Close connection setup")
        self.action("Discard changes")
        self.edit_saved_profile(PROFILE)
        self.open_document()
        self.disconnect()
        receipts = document_reads()
        check(len(receipts) == 4 and receipts[:2] == first
              and all((r[0], r[1], r[3]) == (*saved, "completed") for r in receipts)
              and receipts[2][2] == receipts[3][2] != first[0][2],
              "Expected the page and count on a fresh lease for the same saved ID and revision")
        pg.progress("Reconnected through the stored CA after its source file moved and opened the same exact BSON on two independent leases")

    def stale_check(self, saved, keyring):
        self.edit_saved_profile(PROFILE)
        self.label("Profile revision 1")
        second = Profile(self.binary)
        try:
            second.launch()
            second.edit_saved_profile(PROFILE)
            second.field("Profile name", "profile-name", "Renamed MongoDB fixture")
            second.action("Save profile")
            second.label("Profile saved on this device")
            second.label("Profile revision 2")
        finally:
            second.stop()
            second.keyboard.close()
        self.action("Test connection")
        self.label("Profile revision changed")
        self.action("Reload revision")
        confirm = self.wait("reload confirmation", lambda n: n.get_role_name() == "dialog"
                            and n.get_name() == "Reload saved revision?")
        self.action("Reload revision", confirm)
        self.label("Profile revision 2")
        self.label("Device credential attached")
        check(profiles() == [(saved[0], 2)] and len(pg.collection_property(keyring, "Items")) == 1,
              "A stale draft replaced the newer profile or changed its scoped credential")
        pg.progress("A separately launched package saved revision 2. The older window refused to Test until the saved revision was reloaded")


def main():
    if len(sys.argv) not in (4, 5) or os.geteuid() == 0:
        raise RuntimeError("Use an unprivileged extracted package, a trusted certificate, and an unrelated certificate")
    _, binary, selected, other, *capture = sys.argv
    secret = bytearray(sys.stdin.buffer.readline(256))
    check(8 < len(secret) < 256 and secret[-1] == 10, "Missing private fixture input")
    secret[-1] = 0
    keyring = pg.start_private_keyring()
    listener = pg.enable_accessibility()
    ui = Profile(binary)
    try:
        saved = ui.staged_check(secret, Path(selected), Path(other), keyring, capture[0] if capture else None)
        ui.reconnected_check(saved, Path(other), keyring)
        ui.stale_check(saved, keyring)
        for path in Path(os.environ["DATASTRATUM_STATE_DIR"]).rglob("*"):
            if path.is_file():
                contents = path.read_bytes()
                check(bytes(secret[:-1]).strip() not in contents, "Database password appeared in private profile or activity storage")
                if path.name.startswith("activity.sqlite"):
                    forbidden = (DATABASE, AUTH, USER, PROFILE, str(selected), "9007199254740993", "private-document-sentinel")
                    check(all(item.encode() not in contents for item in forbidden), "The activity journal retained target or document data")
        check(len(pg.collection_property(keyring, "Items")) == 1, "The disposable keyring contains unexpected entries")
    finally:
        secret[:] = bytes(len(secret))
        ui.stop()
        ui.keyboard.close()
        listener.deregister("object:children-changed")
        listener.deregister("object:state-changed")


if __name__ == "__main__":
    main()
