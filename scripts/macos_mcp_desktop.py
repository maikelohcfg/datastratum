"""Pair and revoke stock Codex through the workbench in a mounted macOS package."""

import argparse
import json
import os
from pathlib import Path
import select
import subprocess
import tempfile
from mac_mongo_acceptance import package_executable
from mcp_codex_acceptance import Codex, pairing_code, ROOT


def run(package, screenshot):
    with (
        tempfile.TemporaryDirectory(dir="/private/tmp", prefix="ds-mcp-ui-") as temp,
        package_executable(package) as binary,
    ):
        root = Path(temp)
        for name, source in [
            ("workbench", "macos-mcp-clients-ui.m"),
            ("read-local-code", "macos-mcp-pairing-code.m"),
        ]:
            subprocess.run(
                [
                    "xcrun",
                    "clang",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-fobjc-arc",
                    "-framework",
                    "Cocoa",
                    "-framework",
                    "ApplicationServices",
                    str(ROOT / "scripts" / source),
                    "-o",
                    str(root / name),
                ],
                check=True,
            )
        desktop = subprocess.Popen(
            [root / "workbench", binary, screenshot or root / "paired.png"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            env=dict(os.environ, DATASTRATUM_STATE_DIR=str(root / "state")),
        )

        def receive():
            if select.select([desktop.stdout], [], [], 55)[0]:
                line = desktop.stdout.readline()
                if line:
                    return line.strip()
            raise RuntimeError(
                "The mounted desktop did not complete the requested UI step."
            )

        def send(value):
            desktop.stdin.write(value + "\n")
            desktop.stdin.flush()

        client = None
        try:
            config = json.loads(receive())
            assert Path(
                config["mcpServers"]["datastratum"]["command"]
            ) == binary.with_name("datastratum-mcp")
            client = Codex(root, config)
            client.start(root)
            send(pairing_code(client.proc.pid, root / "read-local-code"))
            assert receive() == "paired"
            assert client.call("public.orders", ["id"])["isError"]
            send("revoke")
            assert receive() == "revoked"
            assert client.call("public.orders", ["id"])["isError"]
            send("done")
            assert desktop.wait(timeout=6) == 0
            print(
                "Mounted macOS desktop paired and revoked a stock Codex session. Pairing alone disclosed no metadata."
            )
        finally:
            desktop.stdin.close()
            if client:
                client.close()
            if desktop.poll() is None:
                desktop.wait(timeout=20)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    run(
        args.package.resolve(strict=True),
        args.screenshot.resolve() if args.screenshot else None,
    )
