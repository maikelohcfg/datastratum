"""Drive the installed GTK key editor through a real saved, verified-TLS profile."""

import base64
from contextlib import nullcontext
import ctypes
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import ssl
import sys
import time
from types import SimpleNamespace

spec = importlib.util.spec_from_file_location("saved_key", Path(__file__).with_name("key-profile-ui.py"))
saved = importlib.util.module_from_spec(spec)
spec.loader.exec_module(saved)
ui = saved.ui
sys.path.insert(0, "/proof/scripts")
fixture = importlib.import_module("fixtures.key_edit")

BRIDGE = Path("/capture")
NAME = "Guarded key editing"
KEY_LABEL = r"ds:edit:proof:\x00\xFF"


def exact_hex(value):
    return value.hex(" ").upper()


class Editor(saved.Profile):
    def connect(self, port, ca, secret):
        self.name = NAME
        self.port = port
        self.launch()
        self.action("New connection")
        self.action(self.family)
        self.field("Profile name", "profile-name", self.name)
        self.field("Database host", "db-host", "127.0.0.1")
        if port != 6379:
            item = self.wait(
                "standalone port",
                lambda n: (
                    (n.get_attributes() or {}).get("id") == "db-port"
                    or n.get_name() == "Port"
                    and n.get_role_name() == "spin button"
                ),
            )
            saved.check(item.grab_focus(), "The native Port control did not accept focus")
            self.keyboard.select_all()
            self.keyboard.enter(ctypes.create_string_buffer(str(port).encode()))
        self.field("ACL user", "db-user", self.user)
        self.field("Logical database", "db-name", "1")
        digest = hashlib.sha256(ca.read_bytes()).hexdigest()
        self.chooser(ca, digest)
        self.key_action("Open native entry")
        self.enter_secret(
            secret, True, (NAME, self.family, f"127.0.0.1:{port}", self.user, "Logical database    DB 1", digest)
        )
        self.action("Save profile")
        self.label("Profile saved")
        self.action("Connect")
        self.label("Ready to scan")
        self.label(self.identity)
        self.press("Start scan")
        self.select(KEY_LABEL + ", " + str(len(fixture.KEY)) + " bytes")
        self.shown("value-caption", "5 bytes returned")
        with ui.state_database("activity.sqlite") as db:
            ((lease, revision),) = db.execute(
                "SELECT DISTINCT session_id,revision FROM operation WHERE action='key_scan' AND actor='desktop'"
            ).fetchall()
        identity = self.identity if self.engine == "redis" else "Valkey · configured only"
        self.target_label = (
            f"Reviewed target · Development · {NAME} · DB 1 · ACL user {self.user} · "
            f"Key session {lease} · revision {revision} · {identity}"
        )
        ui.progress("Opened the exact binary string through the saved DB 1 profile")

    def button_state(self, label, enabled):
        self.wait(
            label + (" enabled" if enabled else " disabled"),
            lambda n: (
                n.get_name() == label
                and n.get_n_actions()
                and n.get_state_set().contains(ui.Atspi.StateType.ENABLED) == enabled
            ),
        )

    def stage(self, proposal, initial=False):
        if initial:
            self.press("Edit string…")
        self.label("Edit string value")
        if initial:
            self.field("Replacement bytes", "replacement", "F")
            self.button_state("Stage change", False)
        self.field("Replacement bytes", "replacement", exact_hex(proposal))
        encoding = self.wait("input encoding control", lambda n: n.get_name() == "Input encoding")
        self.action("Base64", encoding)
        self.wait(
            "identical replacement bytes after switching encodings",
            lambda n: (
                (n.get_attributes() or {}).get("id") == "replacement"
                and n.get_text_iface() is not None
                and n.get_text(0, 256) == base64.b64encode(proposal).decode()
            ),
        )
        self.press("Stage change")
        self.label("String change staged")
        self.press("Review change")
        self.label("Review string change")
        self.button_state("Apply change", True)

    def review(self, original, proposal):
        comparison = self.wait(
            "native reviewed byte comparison", lambda n: n.get_name() == "Reviewed byte comparison"
        )
        self.label("Captured value", comparison)
        self.label("Proposed value", comparison)
        for value in (original, proposal):
            self.wait(
                "complete reviewed hex " + exact_hex(value),
                lambda n: exact_hex(value) in ui.text_runs(n),
                comparison,
            )
        pane = self.wait(
            "review pane", lambda n: n.get_name() == "Review string change" and n.get_role_name() != "heading"
        )
        if not (BRIDGE / "review.png").exists():
            self.capture_window(str(BRIDGE / "review.png"))

        target = self.wait(
            "reviewed target, ACL and native lease",
            lambda n: (n.get_name() or "").startswith("Reviewed target ·"),
            pane,
        )
        saved.check(
            target.get_name() == self.target_label, "The accessible review differs from the saved target and lease"
        )
        self.label("Keep existing expiry", pane)
        details = self.wait(
            "verified key and endpoint disclosure",
            lambda n: (n.get_name() or "").startswith("Key and endpoint details") and n.get_n_actions() > 0,
        )
        saved.check(details.do_action(0), "Could not expand the reviewed endpoint disclosure")
        self.wait("expanded key and endpoint details", lambda n: "Verified TLS endpoint" in ui.text_runs(n), pane)
        for expected in (exact_hex(fixture.KEY), base64.b64encode(fixture.KEY).decode(), f"127.0.0.1:{self.port}"):
            self.wait("reviewed key and endpoint " + expected, lambda n: expected in ui.text_runs(n), pane)
        saved.check(details.do_action(0), "Could not collapse the reviewed endpoint disclosure")

    def observed(self, value, result):
        group = self.wait("fresh server observation", lambda n: n.get_name() == "Fresh key observation")
        self.wait("observed exact bytes", lambda n: exact_hex(value) in ui.text_runs(n), group)
        self.label(result, group)

    def guarded(self):
        self.stage(fixture.PROPOSED, initial=True)
        self.review(fixture.ORIGINAL, fixture.PROPOSED)
        saved.observe("original-reviewed")
        self.press("Apply change")
        self.label("String change conflicted")
        self.label("Original bytes changed")
        saved.observe("conflict")
        self.press("Inspect again")
        self.observed(fixture.RIVAL, "Differs from both values")
        self.press("Use fresh read for new edit")
        self.stage(fixture.PROPOSED)
        self.review(fixture.RIVAL, fixture.PROPOSED)
        saved.observe("rebased-reviewed")
        self.press("Apply change")
        self.label("String change applied")
        saved.observe("applied")
        self.press("Inspect again")
        self.label("Key inspector")
        self.press("Edit string…")
        self.stage(fixture.ORIGINAL)
        self.review(fixture.PROPOSED, fixture.ORIGINAL)
        saved.observe("deny-watch")
        self.press("Apply change")
        self.label("Write permission denied")
        self.label("WATCH denied · NOPERM")
        saved.observe("denied")

    def uncertain(self, gate):
        self.stage(fixture.UNCERTAIN, initial=True)
        self.review(fixture.ORIGINAL, fixture.UNCERTAIN)
        saved.observe("drop-exec-reply")
        self.press("Apply change")
        self.label("Write outcome unknown")
        saved.check(gate.dropped.is_set(), "The fixture did not withhold a successful server EXEC reply")
        saved.observe("unknown")
        self.press("Verify in fresh session")
        self.observed(fixture.UNCERTAIN, "Matches proposed bytes")
        self.label("Write outcome unknown")
        if self.engine == "valkey":
            self.label("Original server identity unavailable")
        saved.check(
            not any(
                n.get_name() in ("Apply change", "Use fresh read for new edit")
                and n.get_n_actions()
                and n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
                for n in ui.accessible_nodes(self.application)
            ),
            "The unconfirmed result offered to replay its write",
        )
        group = self.wait("fresh server observation", lambda n: n.get_name() == "Fresh key observation")
        read_bytes = self.wait(
            "observed complete byte sequence",
            lambda n: n.get_text_iface() and n.get_text(0, 128).strip() == exact_hex(fixture.UNCERTAIN),
            group,
        )
        footer = self.wait(
            "explicit verification control",
            lambda n: n.get_name() == "Verify again in fresh session" and n.get_n_actions() > 0,
        )
        # Native accessibility scroll coordinates can update before WebKit
        # repaints its nested scroll area. A real wheel gesture also exposes
        # the observation to a sighted user while the fixed footer stays put.
        bounds = footer.get_extents(ui.Atspi.CoordType.SCREEN)
        lib, handle = self.keyboard.lib, self.keyboard.handle
        lib.xdo_move_mouse.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_int, ctypes.c_int]
        lib.xdo_click_window.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int]
        saved.check(
            lib.xdo_move_mouse(handle, bounds.x + bounds.width // 2, bounds.y - 75, 0) == 0,
            "The result panel did not receive the pointer",
        )
        for _ in range(10):
            saved.check(lib.xdo_click_window(handle, 0, 5) == 0, "Could not scroll the native result panel")
        time.sleep(0.5)  # Wait for native scrolling and WebKit composition before capturing pixels.

        def visible_observation(node):
            if node != read_bytes:
                return False
            bounds = node.get_extents(ui.Atspi.CoordType.SCREEN)
            return (
                bounds.height > 0
                and 0 < bounds.y
                and bounds.y + bounds.height <= footer.get_extents(ui.Atspi.CoordType.SCREEN).y
            )

        self.wait("observed bytes visible above the fixed footer", visible_observation, group)
        self.capture_window(str(BRIDGE / "verification.png"))
        saved.observe("verified")

    def journal(self, mode, secret):
        with ui.state_database("profiles.sqlite") as db:
            (profile,) = db.execute("SELECT id,revision FROM saved_profile").fetchall()
        with ui.state_database("activity.sqlite") as db:
            writes = db.execute(
                "SELECT o.connection_id,o.revision,o.session_id,o.state,e.affected_rows "
                "FROM operation o JOIN event e ON e.operation_id=o.id AND e.state=o.state "
                "WHERE o.action='key_edit_apply' AND o.actor='desktop' ORDER BY o.rowid"
            ).fetchall()
            verifications = db.execute(
                "SELECT connection_id,revision,session_id,state FROM operation "
                "WHERE action='key_edit_verify' AND actor='desktop'"
            ).fetchall()
        expected = (
            [("completed", "0"), ("completed", "1"), ("failed", "0")]
            if mode == "guarded"
            else [("outcome_unknown", None)]
        )
        saved.check(
            [r[3:] for r in writes] == expected and all(r[:2] == profile for r in writes),
            "Unexpected revision or outcome in the native write receipts",
        )
        saved.check(len({r[2] for r in writes}) == 1, "A reviewed replacement did not use its original lease")
        if mode == "unknown":
            saved.check(
                len(verifications) == 1
                and verifications[0][:2] == profile
                and verifications[0][2] != writes[0][2]
                and verifications[0][3] == "completed",
                "The unconfirmed result was not independently verified on a fresh lease",
            )
        else:
            saved.check(not verifications, "An ordinary outcome implicitly requested verification")
        values = (fixture.KEY, fixture.ORIGINAL, fixture.RIVAL, fixture.PROPOSED, fixture.UNCERTAIN)
        markers = [
            NAME.encode(),
            self.user.encode(),
            b"127.0.0.1",
            bytes(secret[:-1]).strip(),
        ]
        for value in values:
            markers.extend(
                (
                    value,
                    exact_hex(value).encode(),
                    base64.b64encode(value),
                    json.dumps(list(value), separators=(",", ":")).encode(),
                )
            )
        for file in Path(os.environ["DATASTRATUM_STATE_DIR"]).glob("activity.sqlite*"):
            if not file.is_file():
                continue
            contents = file.read_bytes()
            saved.check(
                all(v not in contents for v in markers), "The edit journal retained private target or byte data"
            )


def main():
    if len(sys.argv) != 6 or os.geteuid() == 0 or any(k.startswith("DS_KEY_") for k in os.environ):
        raise RuntimeError("Use an unprivileged ordinary launch on the dedicated fixture")
    _, binary, engine, version, mode, selected = sys.argv
    secret = bytearray(sys.stdin.buffer.readline(256))
    saved.check(8 < len(secret) < 256 and secret[-1] == 10, "Missing protected fixture input")
    secret[-1] = 0
    keyring = ui.start_private_keyring()
    listener = ui.enable_accessibility()
    app = Editor(binary, engine, version)
    backend = SimpleNamespace(
        root=Path("/proof/relay"), port=6379, context=ssl.create_default_context(cafile=selected)
    )
    try:
        with fixture.lost_reply_relay(backend) if mode == "unknown" else nullcontext(None) as gate:
            app.connect(gate.port if gate else 6379, Path(selected), secret)
            if mode == "guarded":
                app.guarded()
            else:
                app.uncertain(gate)
            app.journal(mode, secret)
            saved.check(
                len(ui.collection_property(keyring, "Items")) == 1, "Expected one isolated profile credential"
            )
            ui.progress("Verified saved-target edit receipts and protected audit contents")
    finally:
        secret[:] = bytes(len(secret))
        app.stop()
        app.keyboard.close()
        listener.deregister("object:children-changed")
        listener.deregister("object:state-changed")


if __name__ == "__main__":
    main()
