"""Operate the packaged WebKitGTK hash browser through its native accessible controls."""

import base64
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import sys

spec = importlib.util.spec_from_file_location("saved_keys", Path(__file__).with_name("key-profile-ui.py"))
saved = importlib.util.module_from_spec(spec)
spec.loader.exec_module(saved)
ui = saved.ui
sys.path.insert(0, "/proof/scripts")
from fixtures import key_hash_gui as data  # noqa: E402


def hex_bytes(value):
    return value.hex(" ").upper()


class HashBrowser(saved.Profile):
    def connect_profile(self, secret, ca):
        self.name = "Warehouse hash fields"
        self.launch()
        self.action("New connection")
        self.action(self.family)
        for label, identifier, value in (
            ("Profile name", "profile-name", self.name),
            ("Database host", "db-host", "127.0.0.1"),
            ("ACL user", "db-user", self.user),
            ("Logical database", "db-name", "1"),
        ):
            self.field(label, identifier, value)
        self.chooser(ca, hashlib.sha256(ca.read_bytes()).hexdigest())
        self.credential(secret, "1", ca, device=True)
        self.action("Save profile")
        self.label("Profile saved")
        self.stop()
        ca.rename(ca.with_suffix(".moved"))
        self.launch()
        self.edit_saved_profile(self.name)
        self.label("Device credential attached")
        self.connect_browser()
        self.profile_id, self.lease = saved.check_discovery()
        self.press("Browse keys")
        self.select(data.field_label(data.KEY))
        self.shown("type-reply", "TYPE → hash")
        scan = [r for r in saved.receipts() if r[5] == "key_scan"]
        saved.check(len(scan) == 1, "Expected a single explicit key scan")
        saved.check((scan[0][2], scan[0][4]) == (self.profile_id, self.lease),
                    "Scan did not use the discovered database session")
        saved.observe("inspected")

    def option_list(self):
        return self.wait(
            "returned field list", lambda n: n.get_name() == "Returned fields" and n.get_role_name() == "list box"
        )

    def options(self):
        return [
            n
            for n in ui.accessible_nodes(self.option_list())
            if n.get_n_actions() > 0 and (n.get_name() or "").endswith((" byte", " bytes"))
        ]

    def names(self, fields):
        expected = sorted(data.field_label(f) for f in fields)
        group = self.option_list()
        self.wait(
            "the complete on-screen hash field names",
            lambda n: n == group and sorted(o.get_name() for o in self.options()) == expected,
            group,
        )

    def option(self, field):
        return self.wait(
            "selectable returned hash field",
            lambda n: n.get_name() == data.field_label(field) and n.get_n_actions() > 0,
            self.option_list(),
        )

    def read_field(self, field):
        item = self.option(field)
        saved.check(item.grab_focus(), "Could not focus the requested field occurrence")
        self.keyboard.keys("Return")

    def region(self, name, root=None):
        return self.wait(name, lambda n: n.get_name() == name, root)

    def exact(self, root, value):
        return self.wait(
            value,
            lambda n: n.get_name() == value or n.get_text_iface() and ui.Atspi.Text.get_text(n, 0, 4096).strip() == value,
            root,
        )

    def source(self, lease):
        self.press("Source")
        dialog = self.wait(
            "Hash source dialog", lambda n: n.get_name() == "Hash source" and n.get_role_name() == "dialog"
        )
        identity = self.identity if self.engine == "redis" else "Valkey · configured only"
        entries = {
            "Profile": self.name + " · revision 1",
            "Environment": "Development",
            "TLS endpoint": "127.0.0.1:6379",
            "Server identity": identity,
            "Logical database": "DB 1",
            "ACL user": self.user,
            "Key session": "Session " + lease,
            "Field scan": "HSCAN NOVALUES · COUNT 50 hint",
            "Key · escaped bytes": data.escaped(data.KEY),
            "Key · Hex": hex_bytes(data.KEY),
            "Key · Base64": base64.b64encode(data.KEY).decode(),
        }
        for label, val in entries.items():
            self.region(label + " · " + val, dialog)
        self.action("Close", dialog)

    def visible_tab(self, name):
        title = name if name == "Keys" else name + " · " + data.escaped(data.KEY)
        label = f"{title} · {self.name} / 1"

        def matches(node):
            return node.get_role_name() == "page tab" and node.get_name() == label

        tab = self.wait(label + " workspace tab", matches)
        saved.check(tab.grab_focus(), "Could not focus the saved database tab")
        self.keyboard.keys("space")
        self.wait(label + " selected", lambda node: matches(node)
                  and node.get_state_set().contains(ui.Atspi.StateType.SELECTED))

    def first_scan(self):
        self.press("Browse fields")
        self.names(data.FIELDS)
        self.label("Select a field")
        self.source(self.lease)
        saved.check(self.option(data.FIELD).grab_focus(), "A real hash row did not accept keyboard focus")
        self.keyboard.keys("Home")
        self.keyboard.keys("Down")
        self.label("Select a field")
        saved.observe("names")
        self.visible_tab("Keys")
        self.select("db-one-only, 11 bytes")
        self.shown("type-reply", "TYPE → string")
        self.visible_tab("Hash fields")
        self.names(data.FIELDS)
        self.source(self.lease)
        self.label("Select a field")
        saved.observe("pinned")

    def binary_value(self):
        self.read_field(data.FIELD)
        returned = self.region("Returned field value")
        latest = [row for row in saved.receipts() if row[5] == "key_hash_read"][-1]
        self.region(f"Read source · Key session {latest[4]} · ACL user {self.user} · DB 1")
        details = self.wait(
            "selected field's binary identity",
            lambda n: (n.get_name() or "").startswith("Field name bytes") and n.get_n_actions() > 0,
        )
        saved.check(details.do_action(0), "Could not expand the selected field's identity")
        self.region("Hex · " + hex_bytes(data.FIELD))
        self.region("Base64 · " + base64.b64encode(data.FIELD).decode())
        saved.check(details.do_action(0), "Could not collapse the selected field's identity")
        self.action("Hex", self.region("Field value encoding", returned))
        self.exact(self.region("Returned hexadecimal field value", returned), hex_bytes(data.VALUE))
        self.wait(
            "UTF-8 unavailable for invalid binary",
            lambda n: n.get_name() == "UTF-8" and not n.get_state_set().contains(ui.Atspi.StateType.ENABLED),
            returned,
        )
        self.action("Base64", self.region("Field value encoding", returned))
        self.exact(returned, base64.b64encode(data.VALUE).decode())
        self.action("Hex", self.region("Field value encoding", returned))
        self.exact(self.region("Returned hexadecimal field value", returned), hex_bytes(data.VALUE))

    def without_value(self, title):
        self.label(title)
        saved.check(
            not any(
                n.get_name() in ("Returned field value", "Returned hexadecimal field value")
                for n in ui.accessible_nodes(self.application)
            ),
            "An unavailable read retained earlier field bytes",
        )

    def values(self):
        self.binary_value()
        if self.engine == "redis":
            self.capture_window(str(saved.BRIDGE / "hash.png"))
        saved.observe("binary")
        self.read_field(b"")
        self.label("Empty value · 0 bytes", self.region("Returned field value"))
        saved.observe("empty")
        self.read_field(b"message")
        encoding = self.region("Field value encoding")
        self.action("UTF-8", encoding)
        self.exact(self.region("Returned field value"), data.UTF8.decode())
        saved.observe("utf8")
        self.read_field(data.TRANSIENT)
        self.without_value("No value returned · nil")
        saved.observe("nil")
        self.press("Read again")
        self.action("UTF-8", self.region("Field value encoding"))
        self.exact(self.region("Returned field value"), data.RESTORED.decode())
        saved.observe("read-again")
        self.read_field(data.FIELD)
        self.without_value("Field value denied · NOPERM")
        self.names(data.FIELDS)
        saved.observe("read-denied")
        self.press("Read again")
        self.without_value("Key type changed · WRONGTYPE")
        self.label("Batch 1 · Earlier field names")
        self.names(data.FIELDS)
        saved.observe("wrongtype")
        self.press("Restart scan")
        self.without_value("Field scan denied · NOPERM")
        self.names([])
        saved.observe("scan-denied")
        self.press("Restart scan")
        self.names(data.FIELDS)
        saved.observe("scanned-again")

    def limits(self):
        self.read_field(data.LARGE)
        self.without_value("Value exceeds the preview limit")
        self.region("Declared reply length · 4,097 bytes")
        self.region("Preview limit · 4,096 bytes")
        saved.observe("oversize")
        if self.engine == "valkey":
            self.capture_window(str(saved.BRIDGE / "hash.png"))
            self.wait(
                "disabled field read on retired shared socket",
                lambda n: (
                    n.get_name() == "Read again" and not n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
                ),
            )
            self.press("Reopen key session")
            self.label("Start a fresh field scan")
            self.names([])
            saved.observe("reopened")
            self.press("Start field scan")
            self.names(data.FIELDS)
            sessions = {r[4] for r in saved.receipts() if r[5] == "key_hash_scan"}
            saved.check(self.lease in sessions and len(sessions) == 2, "Reopen did not create a fresh hash lease")
            self.source((sessions - {self.lease}).pop())
            saved.observe("fresh-scan")
        self.binary_value()
        saved.observe("continued")

    def pages(self):
        self.press("Restart scan")
        pages = []
        for batch in range(1, 13):
            self.label(f"Batch {batch} · Server return order")
            names = [n.get_name() for n in self.options()]
            self.label(f"{len(names)} field " + ("entry" if len(names) == 1 else "entries") + " returned")
            pages.append(names)
            next_button = self.wait(
                "field scan continuation", lambda n: n.get_name() == "Scan next" and n.get_n_actions()
            )
            if not next_button.get_state_set().contains(ui.Atspi.StateType.ENABLED):
                break
            self.press("Scan next")
        else:
            raise RuntimeError("The field cursor did not terminate within the fixture bound")
        saved.check(len(pages) >= 2, "The real field cursor did not produce multiple batches")
        (saved.BRIDGE / "pages.json").write_text(json.dumps(pages))
        saved.observe("pages")
        self.press("Restart scan")
        self.label("Field scan stopped")
        limited = [n.get_name() for n in self.options()]
        allowed = {data.field_label(name) for name in data.LIMIT_FIELDS}
        saved.check(
            len(limited) == 256 and len(set(limited)) == 256 and set(limited) <= allowed,
            "A field-count limit did not preserve its 256 complete field names",
        )
        self.wait(
            "disabled continuation after field-count bound",
            lambda n: n.get_name() == "Scan next" and not n.get_state_set().contains(ui.Atspi.StateType.ENABLED),
        )
        if self.engine == "valkey":
            self.region("Reopen session")
        else:
            self.label("256 field entries retained")
        saved.observe("name-limit")
        return len(pages)

    def journal(self, page_count, secret):
        operations = [r for r in saved.receipts() if r[5].startswith("key_hash_")]
        reads = [r for r in operations if r[5] == "key_hash_read"]
        scans = [r for r in operations if r[5] == "key_hash_scan"]
        saved.check(
            len(scans) == 4 + page_count + (self.engine == "valkey") and len(reads) == 9,
            "Unexpected native hash-read or scan operation count",
        )
        saved.check(
            [r[6] for r in reads] == ["completed"] * 5 + ["failed"] * 3 + ["completed"],
            "Hash read outcomes did not preserve nil, denial, changed type and oversized reply",
        )
        saved.check(
            scans[1][6] == scans[-1][6] == "failed" and sum(r[6] != "completed" for r in scans) == 2,
            "The native journal did not distinguish the denied and bounded HSCAN outcomes",
        )
        saved.check(
            all(r[1:4] == ("desktop", self.profile_id, 1) for r in operations)
            and len({r[0] for r in operations}) == len(operations),
            "A hash receipt changed target or identity",
        )
        saved.check(
            len({r[4] for r in operations}) == (2 if self.engine == "valkey" else 1),
            "Unexpected hash observation leases",
        )
        markers = [
            data.KEY,
            data.FIELD,
            data.VALUE,
            data.UTF8,
            data.RESTORED,
            b"native-hash-value-private-proof!",
            base64.b64encode(data.VALUE),
            self.name.encode(),
            self.user.encode(),
            b"127.0.0.1",
            bytes(secret[:-1]).strip(),
        ]
        for item in Path(os.environ["DATASTRATUM_STATE_DIR"]).glob("activity.sqlite*"):
            if item.is_file():
                audit = item.read_bytes()
                saved.check(
                    all(marker not in audit for marker in markers),
                    "Hash data or credentials reached the native journal",
                )


def main():
    if len(sys.argv) != 5 or os.geteuid() == 0 or any(key.startswith("DS_KEY_") for key in os.environ):
        raise RuntimeError("Use an unprivileged ordinary packaged launch without connection environment settings")
    _, binary, engine, version, certificate = sys.argv
    secret = bytearray(sys.stdin.buffer.readline(256))
    saved.check(8 < len(secret) < 256 and secret[-1] == 10, "A private fixture credential is required")
    secret[-1] = 0
    keyring = ui.start_private_keyring()
    listener = ui.enable_accessibility()
    app = HashBrowser(binary, engine, version)
    try:
        app.connect_profile(secret, Path(certificate))
        app.first_scan()
        app.values()
        app.limits()
        app.journal(app.pages(), secret)
        saved.check(len(ui.collection_property(keyring, "Items")) == 1, "Expected one bound system credential")
        ui.progress("Verified every hash activity receipt and the private saved-profile journal")
    finally:
        secret[:] = bytes(len(secret))
        app.stop()
        app.keyboard.close()
        listener.deregister("object:children-changed")
        listener.deregister("object:state-changed")


if __name__ == "__main__":
    main()
