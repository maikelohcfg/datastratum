"""Inspect typed MongoDB group results through the real WebKitGTK accessibility tree."""

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import time


spec = importlib.util.spec_from_file_location("native_ui", Path(__file__).with_name("profile-ui.py"))
ui = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ui)
BRIDGE = Path("/capture")


class Aggregation(ui.Surface):
    def control(self, name):
        return self.wait(name, lambda n: n.get_name() == name and n.get_n_actions() and
                         n.get_state_set().contains(ui.Atspi.StateType.ENABLED))

    def press(self, name):
        control = self.control(name)
        if control.get_role_name() == "combo box":
            self.key_action(name)
        else:
            self.action(name)

    def choose(self, name, option):
        select = self.wait(name, lambda n: (n.get_name() or "").startswith(name)
                           and n.get_role_name() == "combo box" and n.grab_focus())
        # HTML select type-ahead keeps the action inside the focused WebKit node.
        self.keyboard.keys(option[0].lower())
        if not select.get_state_set().contains(ui.Atspi.StateType.FOCUSED):
            raise RuntimeError("The native stage select lost keyboard focus")

    def json(self, identifier, expected):
        def equal(node):
            if (node.get_attributes() or {}).get("id") != identifier:
                return False
            try:
                return json.loads(ui.text_runs(node)) == expected
            except ValueError:
                return False
        self.wait("exact canonical BSON in " + identifier, equal)

    def select(self, ordinal):
        prefix = f"Inspect group {ordinal},"
        pick = self.wait(prefix, lambda n: (n.get_name() or "").startswith(prefix) and n.get_n_actions())
        if not pick.do_action(0):
            raise RuntimeError("The selected output group rejected its accessibility action")

    def groups(self, documents):
        self.wait("exact typed output row count", lambda n: n.get_name() == "Typed aggregation output"
                  and n.get_table_iface() is not None and n.get_table_iface().get_n_rows() == len(documents) + 1)
        for ordinal, document in enumerate(documents, 1):
            self.select(ordinal)
            self.json("aggregation-output", document)

    def empty_table(self):
        if any(n.get_name() == "Typed aggregation output" for n in ui.accessible_nodes(self.application)):
            raise RuntimeError("Results persisted in a terminal output with no groups")

    def message(self, expected):
        target = expected.casefold()

        def contains(node):
            if target in (node.get_name() or "").casefold():
                return True
            if target in (node.get_description() or "").casefold():
                return True
            if node.get_role_name() == "status bar":
                return target in ui.text_runs(node).casefold()
            accessible = node.get_text_iface()
            return accessible is not None and target in ui.Atspi.Text.get_text(node, 0, 1024).casefold()

        try:
            self.wait(expected, contains)
        except RuntimeError:
            # Restrict diagnostics to a few semantic controls in the synthetic aggregation view.
            for node in ui.accessible_nodes(self.application):
                role = node.get_role_name()
                if role in ("status bar", "heading", "dialog", "alert"):
                    print(f"{role}: {(node.get_name() or ui.text_runs(node))[:150]}", flush=True)
                    if role == "status bar":
                        for child in ui.accessible_nodes(node):
                            interface = child.get_text_iface()
                            visible = ui.Atspi.Text.get_text(child, 0, -1)[:150] if interface is not None else ""
                            print(f"  {child.get_role_name()}: {child.get_name()!r} / {visible!r}", flush=True)
            raise

    def run_steps(self):
        if self.process is None:
            self.process = subprocess.Popen([self.binary, "--connect-env", "--engine", "mongodb"], stdin=subprocess.DEVNULL)
            self.application = self.wait("the owned packaged MongoDB window", lambda n: n.get_role_name() == "application"
                                         and n.get_process_id() == self.process.pid)
            self.press("Collection catalog")
        for op, *args in json.loads((BRIDGE / "steps.json").read_text()):
            if op == "press":
                self.press(args[0])
            elif op == "text":
                self.message(args[0])
            elif op == "fill":
                self.field(args[0], None, args[1])
            elif op == "choose":
                self.choose(*args)
            elif op == "pipeline":
                self.json("aggregation-code", args[0])
            elif op == "groups":
                self.groups(args[0])
            elif op == "select":
                self.select(args[0])
                self.json("aggregation-output", args[1])
            elif op == "screenshot":
                self.capture_window(str(BRIDGE / ("draft-notice.png" if args == ["draft-notice"] else "aggregation.png")))
            elif op == "no-groups":
                self.empty_table()
            elif op == "checkpoint":
                phase = args[0]
                (BRIDGE / (phase + ".request")).touch()
                deadline = time.monotonic() + 32
                while not (BRIDGE / (phase + ".ok")).is_file():
                    if time.monotonic() >= deadline or (BRIDGE / "abort").is_file():
                        raise RuntimeError("Missing independent server observation for " + phase)
                    time.sleep(.1)
                ui.progress("Independent MongoDB check passed for " + phase)
            else:
                raise ValueError("Unexpected aggregation acceptance action")


def open_saved(surface, ca, other):
    spec = importlib.util.spec_from_file_location("saved_profile", Path(__file__).with_name("mongo-profile-ui.py"))
    saved = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(saved)
    keyring = ui.start_private_keyring()
    profile = saved.Profile(surface.binary)
    secret = bytearray(Path(os.environ["DS_MONGO_PASSWORD_FILE"]).read_bytes())
    saved.check(secret and secret[-1] == 10, "Unexpected protected credential input")
    secret[-1] = 0
    try:
        identity = profile.staged_check(secret, ca, other, keyring, None)
        profile.launch()
        profile.edit_saved_profile(saved.PROFILE)
        profile.label("Device credential attached")
        profile.action("Connect")
        profile.open_collection_catalog(saved.PROFILE)
        profile.wait("saved collection catalog", lambda n: n.get_name() == "Open activity collection")
        (BRIDGE / "profile.json").write_text(json.dumps(identity))
        surface.process, surface.application = profile.process, profile.application
        profile.process = None
    finally:
        profile.stop()
        profile.keyboard.close()
        secret[:] = bytes(len(secret))


def main():
    if len(sys.argv) not in (2, 4) or os.geteuid() == 0 or not Path(sys.argv[1]).is_file():
        raise RuntimeError("Supply the extracted package for the unprivileged fixture")
    listener = ui.enable_accessibility()
    surface = Aggregation(sys.argv[1])
    try:
        if len(sys.argv) == 4:
            open_saved(surface, Path(sys.argv[2]), Path(sys.argv[3]))
        surface.run_steps()
    finally:
        surface.stop()
        surface.keyboard.close()
        listener.deregister("object:children-changed")
        listener.deregister("object:state-changed")


if __name__ == "__main__":
    main()
