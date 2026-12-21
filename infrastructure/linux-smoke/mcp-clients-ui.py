"""Verify the installed bridge, second pairing window and desktop grant at their normal entry points."""

import importlib.util
import json
import os
from pathlib import Path
import re
import select
import subprocess
import sys

spec = importlib.util.spec_from_file_location(
    "transfer", Path(__file__).with_name("customer-transfer-ui.py")
)
transfer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(transfer)
ui = transfer.ui


class ExternalClient:
    def __init__(self, config):
        (service,) = config["mcpServers"].values()
        assert service["command"] == "/usr/bin/datastratum-mcp"
        self.bridge = subprocess.Popen(
            [service["command"], *service["args"]],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        self.counter = 0

    def send(self, method, params, notification=False):
        message = {"jsonrpc": "2.0", "method": method, "params": params}
        if not notification:
            self.counter += 1
            message["id"] = self.counter
        self.bridge.stdin.write(json.dumps(message) + "\n")
        self.bridge.stdin.flush()
        if not notification:
            while select.select([self.bridge.stdout], [], [], 70)[0]:
                line = self.bridge.stdout.readline()
                if not line:
                    raise RuntimeError("Installed bridge exited unexpectedly")
                answer = json.loads(line)
                if answer.get("id") == self.counter:
                    return answer
            raise TimeoutError(method)

    def start(self):
        return self.send(
            "initialize",
            {
                "protocolVersion": "2025-11-25",
                "clientInfo": {"name": "GTK fixture client", "version": "1"},
                "capabilities": {},
            },
        )

    def describe(self, columns):
        response = self.send(
            "tools/call",
            {
                "name": "describe_object",
                "arguments": {"object": "public.orders", "columns": columns},
            },
        )
        return response["result"]

    def close(self):
        self.bridge.stdin.close()
        try:
            self.bridge.wait(timeout=4)
        except subprocess.TimeoutExpired:
            self.bridge.terminate()
            self.bridge.wait(timeout=3)


class Surface(transfer.TransferSurface):
    def save_profile(self, engine, name, host, database, role, secret, environment=None):
        super().save_profile(engine, name, host, database, role, secret, environment)
        if engine == "PostgreSQL":
            self.open_database_tree(name, database)

    def read_config(self):
        def config_text(node):
            if node.get_text_iface() is None:
                return None
            text = ui.Atspi.Text.get_text(node, 0, 8192)
            return text if text.startswith("{") and '"mcpServers"' in text else None

        block = self.wait("installed client configuration", config_text)
        config = json.loads(config_text(block))
        return config

    def pair(self, client):
        assert "result" in client.start()
        client.send("notifications/initialized", {}, True)
        names = [x["name"] for x in client.send("tools/list", {})["result"]["tools"]]
        assert "describe_object" in names
        assert client.describe(["id"])["isError"]
        pick = self.wait(
            "authenticated pairing request",
            lambda n: (
                n.get_role_name() in ("button", "push button")
                and "GTK fixture client" in n.get_name()
                and "Confirm pairing code" in n.get_name()
            ),
        )
        self.action(pick.get_name(), pick)

        # Read the separate UI only in the fixture bridge's own helper process.
        def window_pid(node):
            proc_stat = Path("/proc", str(node.get_process_id()), "stat").read_text()
            return proc_stat.rsplit(")", 1)[1].split()[1]

        def code_text(n):
            if n.get_role_name() != "label":
                return None
            match = re.search(r"(?<![0-9])([0-9]{6})(?![0-9])", n.get_name() or "")
            return (
                match.group(1)
                if match and window_pid(n) == str(client.bridge.pid)
                else None
            )

        node = self.wait("native local code", code_text, ui.Atspi.get_desktop(0))
        code = code_text(node)
        dialog = node
        while dialog is not None and dialog.get_role_name() not in (
            "dialog",
            "alert",
            "frame",
        ):
            dialog = dialog.get_parent()
        if dialog is None:
            raise RuntimeError("Pairing dialog was unavailable")
        self.action("Close", dialog)
        self.field("One-time code", None, code)
        self.press("Confirm pairing")
        return names

    def exercise_mcp(self):
        self.launch()
        secret = bytearray(os.environ.pop("PGPASSWORD").encode())
        try:
            self.save_profile(
                "PostgreSQL",
                "Development",
                "postgres.datastratum.test",
                "postgres",
                "ds_shell_reader",
                secret,
            )
        finally:
            secret[:] = bytes(len(secret))
        self.press("orders")
        self.key_action("Find a command")
        self.key_action("App access (MCP)")

        config = self.read_config()
        client = ExternalClient(config)
        try:
            self.pair(client)
            self.press("Review metadata grant")
            assert client.describe(["id"])["isError"]
            self.press("id")
            self.press("placed_at")
            self.press("Allow this client to receive the selected metadata.")
            self.press("Grant metadata access")
            self.label("Active metadata grant")
            result = json.loads(
                client.describe(["id", "placed_at"])["content"][0]["text"]
            )
            assert result["columns"] == [
                {"name": "id", "native_type": "bigint", "nullable": False},
                {
                    "name": "placed_at",
                    "native_type": "timestamp with time zone",
                    "nullable": False,
                },
            ]
            assert client.describe(["customer_id"])["isError"]
            self.capture_window("/shared/grant.png")
            self.press("Revoke client access…")
            self.press("Revoke access")
            self.label("Client access revoked")
            assert client.describe(["id"])["isError"]
        finally:
            client.close()
        self.stop()
        # The companion starts without the desktop (ADR 0025) and refuses a
        # protected call with authorization_required, reporting the desktop as
        # unavailable.
        closed = ExternalClient(config)
        try:
            assert "result" in closed.start()
            closed.send("notifications/initialized", {}, True)
            failure = closed.describe(["id"])
            assert failure["isError"]
            assert failure["structuredContent"]["code"] == "authorization_required"
            assert failure["structuredContent"]["authorization"] == "unavailable"
        finally:
            closed.close()


if __name__ == "__main__":
    listener = ui.enable_accessibility()
    surface = Surface(sys.argv[1])
    try:
        surface.exercise_mcp()
        print(
            "Installed DEB pairing, grant, bounded metadata, revocation and closed desktop verified."
        )
    finally:
        surface.stop()
        surface.keyboard.close()
