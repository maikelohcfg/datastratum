"""Drive the packaged PostgreSQL import tab and the native GTK file chooser."""

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import time

spec = importlib.util.spec_from_file_location(
    "profile", Path(__file__).with_name("profile-ui.py")
)
ui = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ui)
ROOT = Path("/shared")


class ImportSurface(ui.Surface):
    def launch(self):
        if (
            os.environ["PGUSER"] != "ds_table_writer"
            or os.environ["PGHOST"] != "postgres.datastratum.test"
        ):
            raise ValueError("Expected the disposable PostgreSQL writer")
        self.process = subprocess.Popen(
            [self.binary, "--connect-env"], stdin=subprocess.DEVNULL
        )
        self.application = self.wait(
            "packaged import window",
            lambda n: (
                n.get_role_name() == "application"
                and n.get_process_id() == self.process.pid
            ),
        )

    def pick(self, name):
        if Path(name).name != name:
            raise ValueError("Expected a fixture filename")
        path = str(Path("/input/files") / name)
        self.action("Choose file…")
        dialog = self.wait(
            "native import picker",
            lambda n: (
                n.get_name() == "Choose import file"
                and n.get_role_name() in ("dialog", "file chooser")
            ),
        )
        self.keyboard.keys("ctrl+l")
        field = self.wait(
            "GTK location",
            lambda n: (
                n.get_role_name() in ("entry", "text")
                and n.get_state_set().contains(ui.Atspi.StateType.FOCUSED)
                and n.get_state_set().contains(ui.Atspi.StateType.EDITABLE)
            ),
            dialog,
        )
        if not field.set_text_contents(path):
            raise RuntimeError("GTK refused the selected fixture path")
        self.wait(
            "fixture path",
            lambda n: n.get_text_iface() is not None and n.get_text(0, 2048) == path,
            dialog,
        )
        self.action("Open", dialog)
        self.label(name)

    def run(self):
        self.launch()
        for op, *args in json.loads((ROOT / "steps.json").read_text()):
            print("GTK import:", op, *args, flush=True)
            if op in ("press", "format"):
                self.action(args[0])
            elif op == "map":
                label, target = args
                combo = self.wait(
                    label,
                    lambda n: (
                        n.get_role_name() == "combo box"
                        and n.get_name().startswith(label)
                    ),
                )
                option = self.wait(
                    target,
                    lambda n: (
                        n.get_role_name() == "menu item" and n.get_name() == target
                    ),
                    combo,
                )
                if option.get_index_in_parent() != 1 or not combo.grab_focus():
                    raise RuntimeError(
                        "Expected the fixture primary key after Skip field"
                    )
                self.keyboard.keys("Home")
                self.keyboard.keys("Down")
            elif op == "pick":
                self.pick(args[0])
            elif op in ("text", "contains"):
                self.label(args[0])
            elif op == "screenshot":
                self.capture_window(str(ROOT / "import.png"))
            elif op == "checkpoint":
                name = args[0]
                (ROOT / (name + ".request")).touch(exist_ok=False)
                deadline = time.monotonic() + 50
                while not (ROOT / (name + ".ok")).exists():
                    if time.monotonic() > deadline or (ROOT / "abort").exists():
                        raise RuntimeError("PostgreSQL observation failed at " + name)
                    time.sleep(0.1)
            else:
                raise ValueError(op)


if __name__ == "__main__":
    surface = ImportSurface(sys.argv[1])
    try:
        surface.run()
    except Exception:
        if surface.application:
            print(
                [
                    (n.get_role_name(), n.get_name())
                    for n in ui.accessible_nodes(surface.application)
                    if n.get_name()
                ][:130],
                flush=True,
            )
        raise
    finally:
        surface.stop()
        surface.keyboard.close()
