"""Check the installed Linux workbench and sidecars in a disposable offline desktop."""

import importlib.util
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time

spec = importlib.util.spec_from_file_location("surface", "/input/profile-ui.py")
ui = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ui)
spec = importlib.util.spec_from_file_location(
    "installed_sidecars", "/input/installed_sidecars.py"
)
sidecars = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sidecars)


def main():
    state = Path(tempfile.mkdtemp())
    os.environ["DATASTRATUM_STATE_DIR"] = str(state)
    root = Path("/output")
    desktop = shutil.which("datastratum-desktop")
    companion = shutil.which("datastratum-mcp")
    cli = shutil.which("datastratum")
    if not desktop or not companion:
        raise RuntimeError("The desktop or its installed MCP companion is missing")
    info = {
        "os": Path("/etc/os-release").read_text(),
        "machine": platform.machine(),
        "desktop": desktop,
        "companion": companion,
        "cli": cli,
    }
    if cli:
        info["cliVersion"] = subprocess.check_output(
            [cli, "--version"], text=True
        ).strip()
        if not re.fullmatch(
            r"datastratum(?:-cli)? \d+\.\d+\.\d+(?:[-+][\w.+-]+)?", info["cliVersion"]
        ):
            raise RuntimeError("The installed CLI did not identify DataStratum")
    elif "--desktop-only" not in sys.argv:
        raise RuntimeError("The release package did not install the CLI on PATH")
    for binary in (desktop, companion, cli):
        if binary:
            libs = subprocess.check_output(
                ["ldd", binary], stderr=subprocess.STDOUT, text=True
            )
            if "not found" in libs:
                raise RuntimeError(f"Missing runtime dependency for {binary}")
    info["closedDesktopMcp"] = sidecars.closed_desktop(companion, state)
    registrations = ui.enable_accessibility()
    test_exe = desktop
    trace = state / "startup.trace"
    preflight = subprocess.run(
        ["strace", "-o", str(state / "preflight.trace"), "true"], capture_output=True
    )
    traced = preflight.returncode == 0
    if traced:
        wrapper = state / "observe-desktop"
        wrapper.write_text(
            "#!/bin/sh\nexec strace -D -f -s 0 -e trace=connect,sendto,sendmsg -o "
            + str(trace)
            + " "
            + desktop
            + "\n"
        )
        wrapper.chmod(0o700)
        test_exe = str(wrapper)

    class DistroSurface(ui.Surface):
        def disconnected(self):
            # The window shell's home screen has shown no execution target bar while
            # nothing is connected since 6afd0438 (workbench.tsx renders TargetBar only
            # when !home || !shared). The disconnected home says Disconnected in its
            # session status bar and offers Create a connection, which is what the
            # Ubuntu runs of the AT-SPI scripts read. The hints make a timeout show
            # whether the web document and the home screen are there at all.
            hints = ("DataStratum", "Session status", "Create connection", "Try sample")
            self.wait(
                "Disconnected",
                lambda n: ui.visible_text(n, "Disconnected"),
                hints=hints,
            )
            self.wait(
                "Create a connection",
                lambda n: (
                    n.get_name() == "Create a connection"
                    and n.get_role_name() in ("button", "push button")
                    and n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
                ),
                hints=hints,
            )

    surface = DistroSurface(test_exe)
    try:
        surface.launch()
        # Keep the disconnected product open through a full idle interval.
        time.sleep(6)
        surface.disconnected()
        info["disconnectedWorkbench"] = True
    finally:
        surface.stop()
        surface.keyboard.close()
        del registrations
    info["networkNamespace"] = "none"
    info["startupTraceAvailable"] = traced
    if traced:
        lines = trace.read_text(errors="replace").splitlines()
        if not lines:
            raise RuntimeError("The startup tracer produced no evidence")
        attempts = [line for line in lines if "sa_family=AF_INET" in line]
        info["inetDestinationCalls"] = len(attempts)
        if attempts:
            info["destinationFamilies"] = sorted(
                set(re.findall(r"sa_family=(AF_INET6?)", " ".join(attempts)))
            )
    (root / "distro.json").write_text(json.dumps(info, indent=2) + "\n")
    if info.get("inetDestinationCalls", 0):
        raise RuntimeError(
            "An IPv4 or IPv6 destination appeared in startup socket calls; inspect the behavior"
        )
    print("Launched installed workbench and exercised its MCP companion", flush=True)


if __name__ == "__main__":
    main()
