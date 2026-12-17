"""Use the installed workbench to authorize exactly one page for the bundled MCP companion."""
import importlib.util
import json
import os
from pathlib import Path
import sys

spec = importlib.util.spec_from_file_location("paired", Path(__file__).with_name("mcp-clients-ui.py"))
paired = importlib.util.module_from_spec(spec)
spec.loader.exec_module(paired)


class RowSurface(paired.Surface):
    def exercise(self):
        self.launch()
        secret = bytearray(os.environ.pop("PGPASSWORD").encode())
        try:
            self.save_profile("PostgreSQL", "Development", "postgres.datastratum.test",
                              "postgres", "ds_shell_reader", secret)
        finally:
            secret[:] = bytes(len(secret))
        self.press_schema_action("public", "orders")
        self.key_action("Find a command")
        self.key_action("App access (MCP)")
        client = paired.ExternalClient(self.read_config())
        def tool(name, args):
            return client.send("tools/call", {"name":name,"arguments":args})["result"]
        try:
            assert {"list_row_read_grants","execute_read_query"} <= set(self.pair(client))
            assert json.loads(tool("list_row_read_grants", {})["content"][0]["text"]) == {"grants":[]}
            self.press("Review row-read grant")
            self.press("status · text")
            self.press("is_gift · boolean")
            self.press("Preview rows locally")
            self.label("Rows the client can receive")
            summary = self.wait("exact row result", lambda n: (n.get_name() or "").startswith("Exact result") and n.get_n_actions() > 0)
            assert summary.grab_focus()
            self.keyboard.keys("space")
            def exact(n):
                if n.get_text_iface() is None:
                    return None
                value = paired.ui.Atspi.Text.get_text(n, 0, 8192)
                return value if value.startswith("{") and '"rows"' in value and value.endswith("}") else None
            expected = exact(self.wait("reviewed JSON", exact))
            assert len(json.loads(expected)["rows"]) == 5
            assert json.loads(expected)["rows"][2] == ["9007199254740997",None,False]
            self.keyboard.keys("space")
            self.press("Allow this client to receive the exact result shown.")
            self.capture_window("/shared/grant.png")
            self.press("Grant one row read")
            self.label("Active row grant")
            grant, = json.loads(tool("list_row_read_grants", {})["content"][0]["text"])["grants"]
            args = {"grant":grant["grant"]}
            result = tool("execute_read_query", args)
            assert result["content"][0]["text"] == expected
            self.label("Page delivered")
            assert tool("execute_read_query", args)["isError"]
            assert json.loads(tool("list_row_read_grants", {})["content"][0]["text"]) == {"grants":[]}
        finally:
            client.close()

if __name__ == "__main__":
    listener = paired.ui.enable_accessibility()
    surface = RowSurface(sys.argv[1])
    try:
        surface.exercise()
        print("Installed desktop and companion delivered the five reviewed rows once and rejected replay.")
    finally:
        surface.stop()
        surface.keyboard.close()
