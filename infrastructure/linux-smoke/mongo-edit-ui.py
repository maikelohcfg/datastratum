"""Use GTK, its secure field and the packaged WebKit accessibility tree for a guarded MongoDB edit."""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import sys
import time


spec = importlib.util.spec_from_file_location("saved_profile", Path(__file__).with_name("mongo-profile-ui.py"))
saved = importlib.util.module_from_spec(spec)
spec.loader.exec_module(saved)
pg = saved.pg
Atspi = pg.Atspi
BRIDGE = Path("/capture")
WRITER = "ds_edit_one"
PROFILE = "Guarded editing fixture"
RENAMED = "Reviewed editing fixture"
ORIGINAL, COMPETING, PROPOSED, UNCERTAIN = (str(i) for i in range(9007199254740993, 9007199254740997))


def sync(name):
    (BRIDGE / (name + ".request")).touch()
    deadline = time.monotonic() + 40
    while not (BRIDGE / (name + ".ok")).is_file():
        if time.monotonic() > deadline:
            raise RuntimeError("No independent database observation for " + name)
        time.sleep(.08)


def enabled(node):
    return node.get_state_set().contains(Atspi.StateType.ENABLED)


def rendered_text(node, depth=0):
    if depth > 20:
        return ""
    text = Atspi.Text.get_text(node, 0, 4096) if node.get_text_iface() is not None else ""
    if text and "\ufffc" not in text:
        return text
    children = [rendered_text(node.get_child_at_index(i), depth + 1) for i in range(node.get_child_count())]
    if text and text.count("\ufffc") == len(children):
        parts = text.split("\ufffc")
        return parts[0] + "".join(value + after for value, after in zip(children, parts[1:]))
    return "".join(children) or text or node.get_name() or ""


class Editor(saved.Profile):
    def command(self, name):
        node = self.wait(name, lambda n: n.get_name() == name and n.get_n_actions() > 0 and enabled(n))
        if name.startswith("Select field "):
            saved.check(node.do_action(0), "The native BSON field selection did not accept its accessibility action")
        elif node.get_role_name() == "combo box":
            self.key_action(name)
        else:
            self.action(name)

    def saved_writer(self, secret, ca):
        self.launch()
        self.action("New connection")
        self.action("MongoDB")
        self.field("Profile name", "profile-name", PROFILE)
        self.field("Database host", "db-host", "127.0.0.1")
        self.field("Database", "db-name", saved.DATABASE)
        self.field("Database user", "db-user", WRITER)
        self.action("Same as database")
        self.field("Authentication database", "auth-db", saved.AUTH)
        digest = hashlib.sha256(ca.read_bytes()).hexdigest()
        self.chooser(ca, digest)
        self.key_action("Enter password…")
        self.enter_secret(secret, True, ("MongoDB", PROFILE, "127.0.0.1:27017", saved.DATABASE, saved.AUTH, WRITER, digest))
        self.command("Save profile")
        self.label("Profile saved on this device")
        self.connect_collection(PROFILE)

    def connect_collection(self, name):
        self.command("Connect")
        self.open_collection_catalog(name)
        self.command("Open activity collection")
        self.command("Document 1, _id 000000000000000000000001")
        self.command("Select field wide")

    def number(self, value):
        self.field("New Int64 value", None, value)

    def stage(self, value, overflow=False):
        self.command("Select field wide")
        self.command("Edit field…")
        if overflow:
            self.number("9223372036854775808")
            self.wait("overflow disables staging", lambda n: n.get_name() == "Stage change" and not enabled(n))
        self.number(value)
        self.command("Stage change")

    def compared(self, values):
        group = self.wait("typed review comparison", lambda n: n.get_name() == "Typed value comparison")
        # Changed digits can be a separate accessibility child because the review highlights them.
        for exact in values:
            self.wait("complete exact Int64 in the comparison", lambda n: exact in rendered_text(n), group)

    def review(self, previous, proposed, profile, staged_canonical=False):
        if staged_canonical:
            self.command("Canonical Extended JSON")
            self.wait("database BSON still contains the captured value after Stage", saved.browser.canonical_document)
            self.command("Fields")
        self.command("Review change")
        self.label("Review field change")
        self.compared((previous, proposed))
        for part in (WRITER, saved.DATABASE, profile, "activity", "000000000000000000000001"):
            self.label(part)
        self.wait("native reviewed Apply", lambda n: n.get_name() == "Apply change" and enabled(n))

    def stale_review(self):
        pg.progress("Reviewing a guarded Int64 before a second desktop process changes its saved profile")
        self.stage(PROPOSED, overflow=True)
        self.review(ORIGINAL, PROPOSED, PROFILE, staged_canonical=True)
        sync("stale-reviewed")
        other = saved.Profile(self.binary)
        try:
            other.launch()
            other.edit_saved_profile(PROFILE)
            other.field("Profile name", "profile-name", RENAMED)
            other.action("Save profile")
            other.label("Profile revision 2")
        finally:
            other.stop()
            other.keyboard.close()
        possible = [n for n in pg.accessible_nodes(self.application) if n.get_name() == "Apply change" and enabled(n)]
        if possible:
            # A visible review from the older process must still fail its native dispatch check.
            possible[0].do_action(0)
        self.wait("changed profile blocks the prior review", lambda n: any(pg.visible_text(n, message) for message in
                  ("Profile changed. Reopen it to reconnect.", "Collection session changed", "This review belongs to an earlier session.")))
        saved.check(not any(n.get_name() == "Apply change" and enabled(n) for n in pg.accessible_nodes(self.application)),
                    "The earlier profile retained an authorized Apply control")
        sync("stale-refused")
        self.stop()
        self.launch()
        self.edit_saved_profile(RENAMED)
        self.label("Device credential attached")
        self.connect_collection(RENAMED)

    def edit_cases(self, screenshot):
        pg.progress("Reviewing the exact guarded change before a different writer edits the selected field")
        self.stage(PROPOSED)
        self.review(ORIGINAL, PROPOSED, RENAMED, staged_canonical=True)
        if screenshot:
            self.capture_window(screenshot)
        sync("first-review")
        self.command("Apply change")
        self.label("Field changed")
        self.compared((ORIGINAL, COMPETING, PROPOSED))
        sync("conflict")
        self.command("Reload and edit")
        self.wait("rebase retains the exact proposed digits", lambda n: n.get_state_set().contains(Atspi.StateType.EDITABLE)
                  and n.get_text_iface() is not None and Atspi.Text.get_text(n, 0, 80) == PROPOSED)
        self.command("Stage change")
        self.review(COMPETING, PROPOSED, RENAMED)
        sync("rebased-review")
        self.command("Apply change")
        self.label("Change applied")
        sync("applied")
        self.command("Reload document")
        self.stage(UNCERTAIN)
        self.review(PROPOSED, UNCERTAIN, RENAMED)
        sync("uncertain-review")
        self.command("Apply change")
        self.label("Write outcome unknown")
        self.label("MongoDB could not confirm the write concern (code 64).")
        saved.check(not any(n.get_name() == "Apply change" and enabled(n) for n in pg.accessible_nodes(self.application)),
                    "The uncertain attempt exposed an enabled Apply control")
        sync("unknown")
        self.command("Verify on fresh session")
        self.wait("completed independent verification", lambda n: n.get_name() == "Start fresh read" and enabled(n))
        self.label("The field matched the staged value on read-only session")
        sync("verified")
        self.command("Start fresh read")
        denied_value = str(int(UNCERTAIN) + 1)
        self.stage(denied_value)
        self.review(UNCERTAIN, denied_value, RENAMED)
        sync("deny-review")
        self.command("Apply change")
        self.label("Update permission denied")
        self.wait("native MongoDB code 13", lambda n: any(pg.visible_text(n, phrase) for phrase in
                  ("code 13", "Code 13", "MongoDB 13")))
        sync("denied")
        self.command("Reopen collection")
        confirm = self.wait("clear the denied review", lambda n: n.get_role_name() in ("dialog", "alert") and n.get_name() == "Reopen collection?")
        self.action("Reopen collection", confirm)
        self.command("Select field wide")
        self.label("The current account is read only for this collection.")
        self.wait("further guarded edits unavailable", lambda n: n.get_name() == "Edit field…" and not enabled(n))


def main():
    if len(sys.argv) not in (3, 4) or os.geteuid() == 0:
        raise RuntimeError("Supply the unprivileged package and its fixture CA")
    _, binary, path, *shot = sys.argv
    secret = bytearray(sys.stdin.buffer.readline(256))
    saved.check(8 < len(secret) < 256 and secret[-1] == 10, "Missing protected fixture input")
    secret[-1] = 0
    listener = pg.enable_accessibility()
    keyring = pg.start_private_keyring()
    ui = Editor(binary)
    try:
        ui.saved_writer(secret, Path(path))
        ui.stale_review()
        ui.edit_cases(shot[0] if shot else None)
        saved.check(len(pg.collection_property(keyring, "Items")) == 1, "Unexpected number of disposable device credentials")
    finally:
        ui.stop()
        ui.keyboard.close()
        listener.deregister("object:children-changed")
        listener.deregister("object:state-changed")
        secret[:] = bytes(len(secret))
    identity, = saved.profiles()
    (BRIDGE / "profile.json").write_text(json.dumps(identity))
    state = Path(os.environ["DATASTRATUM_STATE_DIR"])
    for path in state.glob("activity.sqlite*"):
        if path.is_file():
            shutil.copyfile(path, BRIDGE / path.name)


if __name__ == "__main__":
    main()
