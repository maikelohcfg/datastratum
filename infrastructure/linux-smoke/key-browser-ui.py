"""Check actual returned Redis or Valkey entries and their original bytes through GTK."""

import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time


spec = importlib.util.spec_from_file_location("native_ui", Path(__file__).with_name("profile-ui.py"))
ui = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ui)
BRIDGE = Path("/capture")


def dom(node, identifier):
    return (node.get_attributes() or {}).get("id") == identifier


class Keys(ui.Surface):
    def press(self, label):
        item = self.wait(label, lambda n: n.get_name() == label and n.get_n_actions() > 0
                         and n.get_state_set().contains(ui.Atspi.StateType.ENABLED))
        if item.get_role_name() == "combo box":
            self.key_action(label)
        elif label == "Key bytes":
            if not item.do_action(0):
                raise RuntimeError("Could not expand the real key bytes disclosure")
        else:
            self.action(label)

    def select(self, label):
        item = self.wait("returned key " + label, lambda n: n.get_name() == label and n.get_n_actions() > 0)
        if not item.grab_focus():
            raise RuntimeError("The returned key did not accept keyboard focus")
        self.keyboard.keys("Return")

    def inspector(self):
        heading = self.wait("Key inspector heading", lambda n: n.get_role_name() == "heading"
                            and (n.get_name() == "Key inspector" or ui.visible_text(n, "Key inspector")))
        parent = heading.get_parent()
        while parent and parent.get_role_name() != "document web":
            if parent.get_name() == "Key inspector" or dom(parent, "evidence"):
                return parent
            parent = parent.get_parent()
        # WebKit sometimes flattens the header but retains the named section's visible content.
        return heading.get_parent().get_parent()

    def shown(self, identifier, expected):
        scope = None if identifier in ("batch-label", "cursor-label", "page-count") else self.inspector()
        if identifier in ("cursor-label", "page-count"):
            next_button = self.wait("scan pagination control", lambda n: n.get_name() == "Scan next" and n.get_n_actions())
            scope = next_button.get_parent()

        def matches(node):
            if dom(node, identifier):
                return ui.text_runs(node).strip() == expected
            text = node.get_text_iface()
            part = ui.Atspi.Text.get_text(node, 0, 8192).strip() if text is not None else ""
            if identifier in ("cursor-label", "page-count") and expected in ((node.get_name() or "") + " " + part):
                return True
            if identifier == "key-size" and "selected key" in part.casefold():
                return part.endswith(expected)
            return (node.get_name() or "") == expected or part == expected
        if identifier == "cursor-label" and expected == "Cursor available":
            # The GTK strong element containing the decorative icon may omit its child text.
            # The actual operable Next button and the live scan announcement both expose this same state.
            self.wait("enabled Next on a real server continuation", lambda n: n.get_name() == "Scan next"
                      and n.get_state_set().contains(ui.Atspi.StateType.ENABLED), scope)
            self.wait("announced current scan continuation", lambda n: expected in (n.get_name() or "") or
                      (n.get_text_iface() is not None and expected in ui.Atspi.Text.get_text(n, 0, 1024)))
            return
        try:
            self.wait("the exact native value in " + identifier, matches, scope)
        except RuntimeError:
            if scope:
                for node in ui.accessible_nodes(scope):
                    role = node.get_role_name()
                    text = node.get_text_iface()
                    value = (ui.Atspi.Text.get_text(node, 0, 90) if text else "") or node.get_name() or ""
                    if value and role in ("heading", "paragraph", "section", "status bar", "label", "text", "static", "code"):
                        print(f"Inspector {role}: {value[:90]}", flush=True)
            raise

    def key_list(self, expected, batch=0):
        allowed = set(expected)
        def same(node):
            if not dom(node, "key-list") and not (node.get_name() == "Returned keys" and node.get_role_name() == "list box"):
                return False
            entries = [child.get_name() for child in ui.accessible_nodes(node)
                       if re.search(r", [0-9]+ bytes?$", child.get_name() or "") and child.get_n_actions() > 0]
            if not batch:
                return sorted(entries) == sorted(expected)
            if not entries or not set(entries) <= allowed:
                return False
            footer = f"{len(entries)} key {'entry' if len(entries) == 1 else 'entries'} returned"
            return any(candidate.get_name() == footer or ui.visible_text(candidate, footer) or
                       (dom(candidate, "page-count") and ui.text_runs(candidate).strip() == footer)
                       for candidate in ui.accessible_nodes(self.application))
        if batch:
            self.shown("batch-label", f"Batch {batch} · Server return order")
            if batch == 1:
                self.shown("cursor-label", "Cursor available")
        self.wait("fixture key membership and the current displayed batch count", same)

    def exercise(self, engine):
        self.process = subprocess.Popen([self.binary, "--connect-env", "--engine", engine], stdin=subprocess.DEVNULL)
        self.application = self.wait("the packaged key browser window", lambda n: n.get_role_name() == "application"
                                     and n.get_process_id() == self.process.pid)
        self.press("Browse keys")
        for op, *args in json.loads((BRIDGE / "steps.json").read_text()):
            if op == "press":
                self.press(args[0])
            elif op == "select":
                self.select(args[0])
            elif op == "text":
                self.wait(args[0], lambda n: args[0] in (n.get_name() or "") or ui.visible_text(n, args[0]))
            elif op == "value":
                self.shown(*args)
            elif op == "positive-ttl":
                def positive(node):
                    if not dom(node, "ttl-reply"):
                        return False
                    match = re.fullmatch(r"PTTL → (\d+)", ui.text_runs(node).strip())
                    return match and 0 < int(match[1]) <= 600000
                self.wait("a positive remaining TTL on the actual expiring fixture key", positive)
            elif op == "disabled":
                self.wait(args[0] + " disabled", lambda n: n.get_name() == args[0]
                          and not n.get_state_set().contains(ui.Atspi.StateType.ENABLED))
            elif op == "absent":
                if any(dom(n, args[0]) or n.get_name() == "Returned hexadecimal bytes" for n in ui.accessible_nodes(self.application)):
                    raise RuntimeError("A denied or non-string value retained previous bytes")
            elif op in ("list", "members"):
                self.key_list(args[0])
            elif op == "batch":
                self.key_list(json.loads((BRIDGE / "allowed.json").read_text()),args[0])
            elif op == "checkpoint":
                phase = args[0]
                (BRIDGE / (phase + ".request")).touch()
                deadline = time.monotonic() + 36
                while not (BRIDGE / (phase + ".ok")).exists():
                    if (BRIDGE / "abort").exists() or time.monotonic() >= deadline:
                        raise RuntimeError("No independent key-server observation for " + phase)
                    time.sleep(.1)
            elif op == "screenshot":
                self.capture_window(str(BRIDGE / "keys.png"))
            else:
                raise RuntimeError("Unknown key-browser accessibility action")


if __name__ == "__main__":
    if len(sys.argv) != 3 or sys.argv[2] not in ("redis", "valkey") or os.geteuid() == 0:
        raise RuntimeError("Supply the local binary and a supported disposable engine as the smoke user")
    listener = ui.enable_accessibility()
    keys = Keys(sys.argv[1])
    try:
        keys.exercise(sys.argv[2])
    finally:
        keys.stop()
        keys.keyboard.close()
        listener.deregister("object:children-changed")
        listener.deregister("object:state-changed")
