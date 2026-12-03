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
    hello = {
        "jsonrpc": "2.0",
        "method": "initialize",
        "id": 1,
        "params": {
            "protocolVersion": "2025-11-25",
            "clientInfo": {"name": "Release test", "version": "1"},
            "capabilities": {},
        },
    }
    with subprocess.Popen(
        [companion, "serve", "--transport", "stdio", "--state-dir", str(state)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    ) as child:
        child.stdin.write(json.dumps(hello) + "\n")
        child.stdin.flush()
        reply = json.loads(child.stdout.readline())
        child.stdin.close()
        if (
            child.wait(timeout=10) != 1
            or reply.get("error", {}).get("message") != "application_not_running"
            or child.stderr.read()
        ):
            raise RuntimeError(
                "The bundled STDIO companion did not report the closed desktop"
            )
    info["closedDesktopMcp"] = "application_not_running"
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
            target = self.wait(
                "execution target", lambda n: n.get_name() == "Execution target"
            )

            def state_label(node):
                if node.get_name() == "Disconnected":
                    return True
                return "Text" in node.get_interfaces() and "Disconnected" in (
                    ui.Atspi.Text.get_text(node, 0, 512) or ""
                )

            self.wait("Disconnected", state_label, target)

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
