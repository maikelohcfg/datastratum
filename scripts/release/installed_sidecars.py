"""Check the installed CLI and MCP companion under an isolated user state directory."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]


def output(*argv, **kwargs):
    return subprocess.check_output(argv, text=True, **kwargs).strip()


def check(directory, state):
    suffix = ".exe" if os.name == "nt" else ""
    cli = directory / ("datastratum" + suffix)
    mcp = directory / ("datastratum-mcp" + suffix)
    example = ROOT / "docs/design/workspace-schedules-v1/example"
    env = dict(os.environ, DATASTRATUM_STATE_DIR=str(state))
    version = output(cli, "--version", env=env)
    job = json.loads(
        output(
            cli,
            "job",
            "inspect",
            "--workspace",
            example,
            "--job",
            "daily-development-backup",
            env=env,
        )
    )
    assert job["job"] == "daily-development-backup"
    hello = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "clientInfo": {"name": "Package check", "version": "1"},
            "capabilities": {},
        },
    }
    result = subprocess.run(
        [mcp, "serve", "--transport", "stdio", "--state-dir", str(state)],
        input=json.dumps(hello) + "\n",
        capture_output=True,
        text=True,
        timeout=15,
        env=env,
    )
    assert (
        result.returncode == 1
        and json.loads(result.stdout)["error"]["message"] == "application_not_running"
    )
    assert not result.stderr
    return {"cliVersion": version, "job": job["job"], "closedDesktopMcp": True}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as state:
        print(json.dumps(check(args.directory.resolve(strict=True), Path(state))))
