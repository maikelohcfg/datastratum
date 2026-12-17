"""Drive a comparison grant and land its external handoff in the installed migration plan."""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import sys

spec = importlib.util.spec_from_file_location(
    "mcp_clients", Path(__file__).with_name("mcp-clients-ui.py")
)
mcp = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mcp)
ui = mcp.ui


class ComparisonSurface(mcp.Surface):
    def capture(self, name, database, secret):
        self.save_profile(
            "PostgreSQL",
            name,
            "postgres.datastratum.test",
            database,
            "ds_shell_reader",
            secret,
            environment=name,
        )
        ui.progress("Connected saved " + database)
        self.open_schema_overview("dispatch")
        self.press("Capture snapshot…")
        self.press("Capture snapshot")
        self.wait(
            "persisted schema fingerprint", lambda n: "SHA-256 " in (n.get_name() or "")
        )

    def review_bytes(self):
        summary = self.wait(
            "exact comparison result",
            lambda n: (
                (n.get_name() or "").startswith("Exact comparison result")
                and n.get_n_actions() > 0
            ),
        )
        assert summary.grab_focus()
        self.keyboard.keys("space")

        def payload(node):
            if node.get_text_iface() is None:
                return None
            value = ui.Atspi.Text.get_text(node, 0, 8192)
            return (
                value
                if value.startswith("{")
                and '"observations"' in value
                and value.endswith("}")
                else None
            )

        result = payload(self.wait("reviewed structural comparison", payload))
        assert str(len(result.encode())) in summary.get_name()
        self.keyboard.keys("space")
        return result

    def exercise_comparison(self):
        self.launch()
        secret = bytearray(os.environ.pop("PGPASSWORD").encode())
        try:
            self.capture("Development", "orders_dev", secret)
            self.keyboard.keys("ctrl+k")
            self.field("Search commands", None, "Disconnect current session")
            self.press("Disconnect current session")
            self.disconnected()
            self.capture("Staging", "orders_staging", secret)
        finally:
            secret[:] = bytes(len(secret))
        self.key_action("Find a command")
        self.key_action("App access (MCP)")
        config = self.read_config()
        client = mcp.ExternalClient(config)

        def tool(name, arguments):
            return client.send("tools/call", {"name": name, "arguments": arguments})[
                "result"
            ]

        try:
            names = self.pair(client)
            assert {
                "list_comparison_grants",
                "compare_schemas",
                "propose_migration",
            } <= set(names)
            self.press("Review comparison grant")
            self.select(
                "Reference capture", "reference", ("orders_dev", "ds_shell_reader")
            )
            self.select(
                "Target capture", "target", ("orders_staging", "ds_shell_reader")
            )
            self.press("Review selected captures")
            expected = self.review_bytes()
            assert len(json.loads(expected)["observations"]) == 8
            self.press("Allow the client to open a migration proposal in DataStratum")
            self.press("Allow this session to receive the exact comparison result.")
            self.capture_window("/shared/grant.png")
            self.press("Grant comparison access")
            self.label("Schema comparison grant")
            [grant] = json.loads(
                tool("list_comparison_grants", {})["content"][0]["text"]
            )["grants"]
            args = {
                "grant": grant["grant"],
                "comparison": hashlib.sha256(expected.encode()).hexdigest(),
            }
            assert tool("propose_migration", args)["isError"]
            comparison = tool("compare_schemas", {"grant": args["grant"]})
            assert comparison["content"][0]["text"] == expected
            assert (
                comparison["_meta"]["io.datastratum/comparison"] == args["comparison"]
            )
            assert json.loads(
                tool("propose_migration", args)["content"][0]["text"]
            ) == {"opened": True}
            self.label("Migration plan")
            packing = self.wait("plan step to add packing_slot", lambda node:
                                node.get_role_name() == "toggle button"
                                and (node.get_name() or "").endswith("· Add column · packing_slot"))
            self.press(packing.get_name())
            self.label("ADD COLUMN")
            self.key_action("Find a command")
            self.key_action("App access (MCP)")
            self.press("Revoke comparison grant…")
            self.press("Revoke comparison access")
            assert tool("compare_schemas", {"grant": args["grant"]})["isError"]
        finally:
            client.close()
        print(
            "Received the 8 reviewed differences via the installed STDIO companion, opened the local migration plan, and checked revocation.",
            flush=True,
        )


if __name__ == "__main__":
    listener = ui.enable_accessibility()
    surface = ComparisonSurface(sys.argv[1])
    try:
        surface.exercise_comparison()
    finally:
        surface.stop()
        surface.keyboard.close()
