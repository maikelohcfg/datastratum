"""Drive two ordinary application launches with a disposable Secret Service keyring."""

import hashlib
import importlib.util
import os
from pathlib import Path
import sys
import time
from uuid import UUID


def module(name, filename):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename))
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded


saved = module("native_saved", "mongo-profile-ui.py")
keys = module("native_keys", "key-browser-ui.py")
ui = keys.ui
BRIDGE = Path("/capture")


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def observe(phase):
    (BRIDGE / (phase + ".request")).touch()
    deadline = time.monotonic() + 30
    while not (BRIDGE / (phase + ".ok")).is_file():
        if (BRIDGE / "abort").exists() or time.monotonic() >= deadline:
            raise RuntimeError("No server-side observation at " + phase)
        time.sleep(.08)


def receipts():
    if not (Path(os.environ["DATASTRATUM_STATE_DIR"]) / "activity.sqlite").exists():
        return []
    with ui.state_database("activity.sqlite") as db:
        return db.execute("SELECT id,actor,connection_id,revision,session_id,action,state FROM operation ORDER BY rowid").fetchall()


def check_discovery():
    # Expanding the server lists logical databases. Only Browse keys may read the first batch.
    rows = receipts()
    check(len(rows) == 1 and rows[0][1] == "desktop" and rows[0][3] == 1
          and rows[0][5:] == ("metadata", "completed"),
          "Expected only database discovery before the explicit key scan")
    return rows[0][2], rows[0][4]


class Profile(keys.Keys):
    launch = saved.Profile.launch
    chooser = saved.Profile.chooser

    def __init__(self, binary, engine, version):
        super().__init__(binary)
        self.engine = engine
        self.family = {"redis": "Redis", "valkey": "Valkey"}[engine]
        self.name = self.family + " saved fixture"
        self.user = "ds_reader" if engine == "redis" else "ds_noinfo"
        self.server = self.family + " " + version if engine == "redis" else self.family + " (configured)"
        self.identity = self.family + " " + version + " · reported" if engine == "redis" else "Configured only · INFO denied"
        self.success = "Test passed · " + (self.family + " " + version if engine == "redis" else "Configured engine only")

    def credential(self, secret, db, ca, device=False):
        self.key_action("Enter password…")
        self.enter_secret(secret, device, (self.family, self.name, "127.0.0.1:6379", self.user, "ACL user",
                                          "Logical database    DB " + db, ca.name, hashlib.sha256(ca.read_bytes()).hexdigest()))

    def test(self, outcome):
        self.action("Test connection")
        self.label(outcome)
        ui.progress(outcome)

    def create(self, secret, good, other, keyring):
        self.launch()
        self.action("New connection")
        self.action(self.family)
        self.field("Profile name", "profile-name", self.name)
        self.field("Database host", "db-host", "127.0.0.1")
        self.field("ACL user", "db-user", self.user)
        self.field("Logical database", "db-name", "1")
        self.chooser(other, hashlib.sha256(other.read_bytes()).hexdigest())
        self.credential(secret, "1", other)
        self.test("TLS verification failed")
        pem = good.read_bytes()
        digest = hashlib.sha256(pem).hexdigest()
        self.chooser(good, digest)
        wrong = bytearray(b"invalid-disposable-credential\0")
        try:
            self.credential(wrong, "1", good)
        finally:
            wrong[:] = bytes(len(wrong))
        self.test("ACL authentication rejected · WRONGPASS")
        self.credential(secret, "1", good)
        self.test("Database selection denied · NOPERM")
        observe("select-denied")
        self.field("Logical database", "db-name", "16")
        self.credential(secret, "16", good)
        self.test("Database index rejected · ERR")
        self.field("Logical database", "db-name", "1")
        self.credential(secret, "1", good, device=True)
        self.test(self.success)
        self.label(self.identity)
        check(not saved.profiles() and not ui.collection_property(keyring, "Items") and not receipts(),
              "A temporary test saved a profile, a keyring item or a key operation")
        observe("tested")
        self.capture_window(str(BRIDGE / "receipt.png"))
        self.action("Save profile")
        self.label("Profile saved")
        self.label("Revision 1 is saved on this device.")
        with ui.state_database("profiles.sqlite") as db:
            rows = db.execute("SELECT p.id,p.revision,p.engine,p.db_name,p.storage,p.native_ref,d.ca_sha256,d.ca_pem,"
                              "d.ca_name,d.auth_database FROM server_profile p JOIN direct_profile d ON p.id=d.profile_id").fetchall()
        check(len(rows) == 1 and rows[0][1:5] == (1, self.engine, "1", "native") and
              (rows[0][5] or "").startswith("native:") and rows[0][6:] == (digest, pem, good.name, None),
              "Save did not bind exactly the selected logical database, device credential and native CA bytes")
        check(len(ui.collection_property(keyring, "Items")) == 1 and not receipts(), "Expected one isolated OS credential and no reads")
        observe("saved")
        good.rename(good.with_name("moved-after-save.pem"))
        self.stop()
        return rows[0][0]

    def connect_browser(self):
        self.action("Connect")
        self.expand_explorer_branch(self.name)
        self.expand_explorer_branch("Database 1")
        self.label("Browse keys")

    def reopen(self, profile_id):
        self.launch()
        self.edit_saved_profile(self.name)
        self.label("Profile revision 1")
        self.label("Device credential attached")
        self.connect_browser()
        check(check_discovery()[0] == profile_id, "Database discovery used the wrong saved connection")
        observe("connected")
        self.press("Browse keys")
        self.label(self.server)
        self.key_list(["db-one-only, 11 bytes"])
        observe("scanned")
        self.select("db-one-only, 11 bytes")
        self.shown("key-name", "db-one-only")
        self.shown("type-reply", "TYPE → string")
        self.shown("ttl-reply", "PTTL → -1")
        self.shown("value-caption", "6 bytes returned")
        self.press("UTF-8")
        self.shown("bytes-panel", "hidden")
        self.edit_saved_profile(self.name)
        self.action("Disconnect")
        self.label("Session disconnected")
        self.action("Close connection setup")
        self.disconnected()
        observe("disconnected")
        rows = receipts()
        check(len({r[0] for r in rows}) == 3 and len({r[4] for r in rows}) == 1 and
              [r[5] for r in rows] == ["metadata", "key_scan", "key_inspect"] and
              all(r[1:4] == ("desktop", profile_id, 1) and r[6] == "completed" for r in rows),
              "The explicit scan and inspection did not bind to one lease on the saved revision")
        for row in rows:
            for value in (row[0], row[2], row[4]):
                UUID(value)


def main():
    if len(sys.argv) != 6 or os.geteuid() == 0 or any(k.startswith("DS_KEY_") for k in os.environ):
        raise RuntimeError("Use an unprivileged ordinary package with no environment connection settings")
    _, binary, engine, version, selected, unrelated = sys.argv
    secret = bytearray(sys.stdin.buffer.readline(256))
    check(8 < len(secret) < 256 and secret[-1] == 10, "Expected a private fixture credential on standard input")
    secret[-1] = 0
    keyring = ui.start_private_keyring()
    listener = ui.enable_accessibility()
    app = Profile(binary, engine, version)
    try:
        profile = app.create(secret, Path(selected), Path(unrelated), keyring)
        app.reopen(profile)
        app.stop()
        check(len(ui.collection_property(keyring, "Items")) == 1, "Restart or Connect duplicated the private keyring item")
        for path in Path(os.environ["DATASTRATUM_STATE_DIR"]).rglob("*"):
            if path.is_file():
                contents = path.read_bytes()
                check(bytes(secret[:-1]).strip() not in contents, "Credential appeared in application storage")
                if path.name.startswith("activity.sqlite"):
                    markers = (b"db-one-only", b"hidden", b"127.0.0.1", app.user.encode(), app.name.encode(),
                               b"BEGIN CERTIFICATE", b"ds:fixture:", b"selected-fixture.pem")
                    check(all(m not in contents for m in markers), "Key, profile, certificate or endpoint data reached the private activity journal")
        ui.progress("Restored device credential and captured CA after restart. Verified discovery, scan and inspection receipts")
    finally:
        secret[:] = bytes(len(secret))
        app.stop()
        app.keyboard.close()
        listener.deregister("object:children-changed")
        listener.deregister("object:state-changed")


if __name__ == "__main__":
    main()
