"""Use the installed WebKitGTK workbench and its GTK file chooser in the isolated test desktop."""

import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import time

spec = importlib.util.spec_from_file_location("profile", Path(__file__).with_name("profile-ui.py"))
profile = importlib.util.module_from_spec(spec)
spec.loader.exec_module(profile)
Atspi = profile.Atspi


class LocalFile(profile.Surface):
    def __init__(self, binary, root):
        super().__init__(binary)
        self.root = root

    def launch(self):
        self.process = subprocess.Popen([self.binary], stdin=subprocess.DEVNULL,
                                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.application = self.wait("owned GTK application", lambda n: n.get_role_name() == "application"
                                     and n.get_process_id() == self.process.pid)
        self.disconnected()
        (self.root / "product.pid").write_text(str(self.process.pid))

    def pick(self, control, target, kind):
        self.key_action(control)
        create = kind == "create"
        title = "Choose new SQLite database location" if create else "Choose SQLite database"
        def native(node):
            if node.get_role_name() not in ("dialog", "file chooser") or node.get_name() != title:
                return False
            ancestor = node.get_parent()
            while ancestor is not None:
                if ancestor.get_role_name() == "document web":
                    return False
                ancestor = ancestor.get_parent()
            return True
        dialog = self.wait(title, native)
        if kind == "cancel":
            self.action("Cancel", dialog)
            self.label("File selection cancelled.")
            return
        self.keyboard.keys("ctrl+l")
        field = self.wait("GTK location entry", lambda n: n.get_role_name() in ("entry", "text")
                          and n.get_state_set().contains(Atspi.StateType.EDITABLE)
                          and n.get_state_set().contains(Atspi.StateType.FOCUSED), dialog)
        if not field.set_text_contents(target):
            raise RuntimeError("GTK refused the disposable fixture path")
        self.wait("chosen file location", lambda n: n.get_text_iface() is not None and Atspi.Text.get_text(n, 0, 1024) == target, dialog)
        self.action("Choose location" if create else "Open", dialog)
        self.label("Private DataStratum file" if kind == "protected" else target)

    def file_details(self):
        scope = self.wait("SQLite receipt region", lambda n: n.get_name() == "SQLite connection receipt")
        # WebKitGTK may expose HTML summary with no named AT-SPI action.
        self.wait("focus file details", lambda n: n.get_name() == "Connection details" and n.grab_focus(), scope)
        self.keyboard.keys("space")
        self.label("SQLite runtime", scope)
        return scope

    def run(self):
        self.launch()
        for op, *args in json.loads((self.root / "steps.json").read_text()):
            print("GTK:", op, *args, flush=True)
            if op == "press":
                self.action(args[0])
            elif op == "pick":
                self.pick(*args)
            elif op == "checked":
                self.wait("checked " + args[0], lambda n: n.get_name() == args[0] and n.get_role_name() == "radio button"
                          and n.get_state_set().contains(Atspi.StateType.CHECKED))
            elif op == "text":
                self.label(args[0])
            elif op == "retired":
                self.label("Session closed")
            elif op == "receipt":
                title, path, mode, phase = args
                scope = self.file_details()
                for value in (title, path, mode):
                    self.label(value, scope)
                labels = set()
                for node in profile.accessible_nodes(scope):
                    if node.get_name():
                        labels.add(node.get_name())
                    if node.get_text_iface() is not None:
                        labels.add(Atspi.Text.get_text(node, 0, 1024))
                (self.root / (phase + ".json")).write_text(json.dumps(sorted(labels)))
            elif op == "observe":
                (self.root / (args[0] + ".request")).touch()
                deadline = time.monotonic() + 30
                while not (self.root / (args[0] + ".ok")).exists():
                    if time.monotonic() >= deadline or (self.root / "abort").exists():
                        raise RuntimeError("No independent file observation for " + args[0])
                    time.sleep(.09)
            elif op == "screenshot":
                self.capture_window(str(self.root / "receipt.png"))
            elif op == "restart":
                self.stop()
                self.launch()
            else:
                raise RuntimeError("Unknown SQLite workflow action")


if __name__ == "__main__":
    app = LocalFile(sys.argv[1], Path(sys.argv[2]))
    try:
        app.run()
    except Exception:
        if app.application:
            print("Owned workbench headings, alerts and dialogs:", [(n.get_role_name(), n.get_name())
                  for n in profile.accessible_nodes(app.application)
                  if n.get_role_name() in ("dialog", "heading", "alert", "file chooser")], flush=True)
        raise
    finally:
        app.stop()
        app.keyboard.close()
