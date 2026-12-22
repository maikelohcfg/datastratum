"""Check the installed CLI and MCP companion under an isolated user state directory."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading


def output(*argv, **kwargs):
    # The CLI writes UTF-8; Windows would otherwise decode it with the locale code page.
    return subprocess.check_output(argv, text=True, encoding="utf-8", **kwargs).strip()


def closed_desktop(companion, state, env=None):
    """Run the MCP companion with no desktop behind `state` and check what it reports.

    The companion starts without the desktop (ADR 0025): initialize answers,
    get_session_context reports that the desktop is unreachable, and a
    protected tool is refused with authorization_required. It must exit 0
    when its input closes, write nothing to stderr, ask for no pairing window
    and finish within 15 seconds. The Fedora guest imports this function.
    """
    with tempfile.TemporaryDirectory() as windows:
        # The companion's own test seam: a pairing window would leave a marker
        # here instead of drawing, and none may be asked for.
        env = dict(
            env or os.environ,
            DATASTRATUM_STATE_DIR=str(state),
            DATASTRATUM_MCP_TEST_WINDOW_DIR=windows,
        )
        child = subprocess.Popen(
            [companion, "serve", "--transport", "stdio", "--state-dir", str(state)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
        )
        watchdog = threading.Timer(15, child.kill)
        watchdog.start()
        try:

            def send(message):
                child.stdin.write(json.dumps(message).encode() + b"\n")
                child.stdin.flush()

            def ask(number, method, params):
                send(
                    {"jsonrpc": "2.0", "id": number, "method": method, "params": params}
                )
                line = child.stdout.readline()
                assert line, (
                    f"the companion stopped or timed out before answering {method}"
                )
                reply = json.loads(line)
                assert reply.get("id") == number and "result" in reply, reply
                return reply["result"]

            hello = ask(
                1,
                "initialize",
                {
                    "protocolVersion": "2025-11-25",
                    "clientInfo": {"name": "Package check", "version": "1"},
                    "capabilities": {},
                },
            )
            assert hello["serverInfo"]["name"] == "datastratum-mcp", hello
            send({"jsonrpc": "2.0", "method": "notifications/initialized"})
            context = ask(
                2, "tools/call", {"name": "get_session_context", "arguments": {}}
            )
            status = context["structuredContent"]
            assert context["isError"] is False, context
            assert status["status"] == "authorization_required", context
            assert status["authorization"] == "unavailable", context
            assert status["desktopReachable"] is False, context
            refused = ask(
                3, "tools/call", {"name": "list_connections", "arguments": {}}
            )
            assert refused["isError"] is True, refused
            assert refused["structuredContent"]["code"] == "authorization_required", (
                refused
            )
            assert refused["structuredContent"]["authorization"] == "unavailable", (
                refused
            )
            child.stdin.close()
            code = child.wait()
            errors = child.stderr.read()
        finally:
            watchdog.cancel()
            if child.poll() is None:
                child.kill()
                child.wait()
            for pipe in (child.stdin, child.stdout, child.stderr):
                pipe.close()
        assert code == 0, f"the companion exited with {code}"
        assert not errors, errors
        assert not os.listdir(windows), "the companion asked for a pairing window"
    return {
        "companion": hello["serverInfo"]["version"],
        "sessionContext": "authorization_required: unavailable, desktop unreachable",
        "protectedTool": "authorization_required",
    }


def check(directory, state):
    root = Path(__file__).resolve().parents[2]
    suffix = ".exe" if os.name == "nt" else ""
    cli = directory / ("datastratum" + suffix)
    mcp = directory / ("datastratum-mcp" + suffix)
    example = root / "examples/workspaces/ecommerce-jobs"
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
    return {
        "cliVersion": version,
        "job": job["job"],
        "closedDesktopMcp": closed_desktop(mcp, state, env),
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as state:
        print(json.dumps(check(args.directory.resolve(strict=True), Path(state))))
