"""Inspect the disposable MongoDB fixture through the packaged Debian workbench."""

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys


spec = importlib.util.spec_from_file_location("profile_ui", Path(__file__).with_name("profile-ui.py"))
profile_ui = importlib.util.module_from_spec(spec)
spec.loader.exec_module(profile_ui)


def cell_matches(node, expected):
    if node is None:
        return False
    for child in profile_ui.accessible_nodes(node):
        text = child.get_text_iface()
        if child.get_name() == expected or (text is not None and profile_ui.Atspi.Text.get_text(child, 0, 128).strip() == expected):
            return True
    return False


def has_int64_row(node):
    if node.get_name() != "BSON fields and exact values":
        return False
    table = node.get_table_iface()
    return table is not None and any(
        all((cell_matches(table.get_accessible_at(row, column), expected) or
             (column == 0 and cell_matches(table.get_accessible_at(row, column), "Select field wide")))
            for column, expected in enumerate(("wide", "Int64", "9007199254740993")))
        for row in range(table.get_n_rows())
    )


def canonical_document(node):
    if (node.get_attributes() or {}).get("id") != "canonical":
        return False
    text = node.get_text_iface()
    if text is None:
        return False
    try:
        result = json.loads(profile_ui.Atspi.Text.get_text(node, 0, 8192))
    except ValueError:
        return False
    return (isinstance(result, dict)
            and result.get("_id") == {"$oid": "000000000000000000000001"}
            and result.get("wide") == {"$numberLong": "9007199254740993"}
            and result.get("amount") == {"$numberDecimal": "12345678901234567890.2300"}
            and result.get("opaque") == {"$binary": {"base64": "AP8q", "subType": "80"}})


def verify_receipts():
    with profile_ui.state_database("activity.sqlite") as db:
        reads = db.execute("SELECT actor, action, state, session_id FROM operation ORDER BY rowid").fetchall()
    if ([row[:3] for row in reads] != [("desktop", "metadata", "completed")] * 2
            + [("desktop", "document_browse", "completed")] * 3 + [("desktop", "document_browse", "failed")]):
        raise RuntimeError("The private journal did not record the two launches and four document reads")
    sessions = [row[3] for row in reads]
    if not all(sessions) or sessions[3] != sessions[4] or len(set(sessions)) != 5:
        raise RuntimeError("Only the two consecutive pages should share a read session")
    print("6 terminal desktop receipts, including two consecutive pages on the same native session", flush=True)


def main():
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_file() or os.geteuid() == 0:
        raise RuntimeError("Pass the extracted desktop executable as the unprivileged smoke user")
    listener = profile_ui.enable_accessibility()
    ui = profile_ui.Surface(sys.argv[1])
    try:
        ui.process = subprocess.Popen([ui.binary, "--connect-env", "--engine", "mongodb"], stdin=subprocess.DEVNULL)
        ui.application = ui.wait("packaged MongoDB workbench", lambda n: n.get_role_name() == "application"
                                 and n.get_process_id() == ui.process.pid)
        ui.action("Collection catalog")
        ui.action("Open activity collection")
        ui.action("Document 1, _id 000000000000000000000001")
        ui.wait("exact 64-bit value in its BSON field row", has_int64_row)
        ui.action("Canonical Extended JSON")
        ui.wait("exact Int64, Decimal128 and binary subtype in canonical Extended JSON", canonical_document)
        print("Verified the native field row and parsed canonical Extended JSON for the selected document", flush=True)
        ui.action("multi_batch")
        ui.label("Document 1, _id 000000000000000000000001")
        ui.action("Next row page")
        ui.label("Document 26, _id 00000000000000000000001a")
        ui.action("counts_only")
        ui.label("Read permission denied")
        ui.label("Server code 13")
        verify_receipts()
    finally:
        ui.stop()
        ui.keyboard.close()
        listener.deregister("object:children-changed")
        listener.deregister("object:state-changed")


if __name__ == "__main__":
    main()
