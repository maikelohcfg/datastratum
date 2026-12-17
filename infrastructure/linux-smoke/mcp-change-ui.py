"""Apply one externally proposed staging cell change through the installed workbench."""
import importlib.util
import json
import os
from pathlib import Path
import sys

spec = importlib.util.spec_from_file_location("paired", Path(__file__).with_name("mcp-clients-ui.py"))
paired = importlib.util.module_from_spec(spec)
spec.loader.exec_module(paired)
ui = paired.ui


class ChangeSurface(paired.Surface):
    def exercise(self):
        self.launch()
        secret = bytearray(os.environ.pop("PGPASSWORD").encode())
        try:
            self.save_profile("PostgreSQL", "Staging", "postgres.datastratum.test",
                              "postgres", "ds_shell_reader", secret, environment="Staging")
        finally:
            secret[:] = bytes(len(secret))
        self.key_action("Find a command")
        self.key_action("App access (MCP)")
        client = paired.ExternalClient(self.read_config())

        def call(name, arguments):
            return client.send("tools/call", {"name": name, "arguments": arguments})["result"]

        def body(name, arguments):
            result = call(name, arguments)
            assert not result.get("isError"), result.get("content")
            return json.loads(result["content"][0]["text"])

        def denied(name, arguments):
            result = call(name, arguments)
            assert result.get("isError") is True, name
            assert result["content"] == [{"type": "text", "text": "permission_denied"}], name

        try:
            self.pair(client)
            assert body("list_change_grants", {}) == {"grants": []}
            advertised = client.send("tools/list", {})["result"]["tools"]
            assert {tool["name"] for tool in advertised}.isdisjoint({"get_credentials", "mcp_change_decide"})
            denied("describe_object", {"object": "public.orders", "columns": ["status"]})
            denied("propose_data_changes", {
                "grant": "00000000-0000-4000-8000-000000000001",
                "replacement": {"type": "text", "value": "ungranted"},
            })
            denied("get_credentials", {})
            print("Paired companion refused ungranted metadata, an ungranted write and a credential request.", flush=True)
            self.press_schema_action("public", "orders")
            grid = self.wait("Table Data grid", lambda n: n.get_name() == "Table data"
                             and n.get_role_name() in ("table", "tree table"))
            cell = self.wait("first row status", lambda n: n.get_role_name() == "table cell"
                             and n.get_attributes().get("rowindex") == "2"
                             and n.get_attributes().get("colindex") == "3", grid)
            assert cell.grab_focus()
            self.key_action("Allow a row change proposal…")
            self.label("Allow a row change proposal")
            self.press("Allow this client to submit one replacement text value.")
            self.press("Allow one proposal")
            self.label("Proposal scope active")
            granted, = body("list_change_grants", {})["grants"]
            proposed = body("propose_data_changes", {"grant": granted["grant"], "replacement": {"type":"text","value":"desktop-confirmed"}})
            request = body("request_execution", {"proposal": proposed["proposal"]})
            assert body("get_approval_status", {"approval": request["approval"]})["status"] == "pending"
            denied("mcp_change_decide", {"approvalId": request["approval"], "approve": True})
            assert body("get_approval_status", {"approval": request["approval"]})["status"] == "pending"
            print("The client's self-approval request was denied and the desktop decision remained pending.", flush=True)
            self.label("Review staging row change")
            self.key_action("Review approval…")
            dialog = self.wait("operation-specific approval", lambda n: n.get_role_name() == "dialog"
                               and n.get_name() == "Approve this staging change?")
            self.label("local-original-180a", dialog)
            self.label("desktop-confirmed", dialog)
            self.label("Exact SQL and six typed parameters", dialog)
            self.capture_window("/shared/grant.png")
            self.action("Approve and apply once", dialog)
            self.label("Staging change committed")
            decision = body("get_approval_status", {"approval": request["approval"]})
            assert decision["status"] == "approved"
            assert body("get_job_status", {"job": decision["job"]})["status"] == "committed"
            print("Installed desktop committed exactly one reviewed cell and the companion received its scoped job receipt.", flush=True)
        finally:
            client.close()


if __name__ == "__main__":
    listener = ui.enable_accessibility()
    surface = ChangeSurface(sys.argv[1])
    try:
        surface.exercise()
    finally:
        surface.stop()
        surface.keyboard.close()
