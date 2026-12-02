"""Verify private profile, keyring and trusted SQL content across a real dpkg replacement."""

from contextlib import closing
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import sqlite3
import tempfile
import time

spec = importlib.util.spec_from_file_location(
    "portable", "/input/portable-workspace-ui.py"
)
portable = importlib.util.module_from_spec(spec)
spec.loader.exec_module(portable)
ui = portable.ui
SHARED = Path("/shared")


def overlay():
    path = (
        Path(os.environ["DATASTRATUM_STATE_DIR"])
        / "portable-workspaces/overlays.sqlite"
    )
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as conn:
        (trust,) = conn.execute(
            "SELECT folder, fingerprint, valid FROM workspace_trust"
        ).fetchall()
        (mapping,) = conn.execute(
            "SELECT folder,reference,profile_id,profile_revision,name,db_name,environment,driver FROM workspace_mapping"
        ).fetchall()
    if (
        trust[0] != mapping[0]
        or trust[1] != portable.REVIEWED
        or trust[2] != 1
        or mapping[3] != 1
    ):
        raise RuntimeError(
            "Missing the expected original reviewed fingerprint and profile revision"
        )
    return trust, mapping


def run():
    collection = ui.start_private_keyring()
    registration = ui.enable_accessibility()
    app = portable.Workspace("/usr/bin/datastratum-desktop")
    try:
        with tempfile.TemporaryDirectory(
            dir=Path.home(), prefix="upgrade-workspace-"
        ) as raw:
            folder = Path(raw)
            shutil.copytree("/input/example", folder, dirs_exist_ok=True)
            app.launch()
            app.save_disconnected(persist_credential=True)
            app.choose_folder(folder)
            app.press("Review workspace trust…")
            app.press("Trust these reviewed workspace files on this device.")
            app.press("Trust reviewed files")
            app.press("Resolve connection…")
            app.select("Local profile", "Development · PostgreSQL · Development")
            app.press("Save local mapping")
            app.enabled("Connect saved profile", True)
            app.stop()
            before = overlay()
            keyring = ui.collection_property(collection, "Items")
            if len(keyring) != 1:
                raise RuntimeError("Expected one native device credential")
            (SHARED / "replace.request").touch()
            start = time.monotonic()
            while not (SHARED / "replace.done").exists():
                if time.monotonic() - start > 90:
                    raise RuntimeError(
                        "dpkg did not finish replacing the installed application"
                    )
                time.sleep(0.1)
            app.launch()
            app.choose_folder(folder)
            app.enabled("Forget workspace trust", True)
            app.enabled("Connect saved profile", True)
            if (
                overlay() != before
                or ui.collection_property(collection, "Items") != keyring
            ):
                raise RuntimeError(
                    "Trusted fingerprint, saved profile revision, keyring or mapping changed"
                )
            app.press("Connect saved profile")
            app.enabled("Open as SQL draft", True)
            execution = portable.sql_receipts()
            app.press("Open as SQL draft")
            app.label("No query results.")
            editor = app.wait(
                "visible unsent workspace SQL",
                lambda n: (
                    (n.get_name() or "").startswith("SQL editor ")
                    and n.get_state_set().contains(ui.Atspi.StateType.EDITABLE)
                ),
            )
            contents = (folder / portable.QUERY).read_bytes()
            if (
                not editor.grab_focus()
                or app.copy_focused_sql().encode() != contents
                or portable.sql_receipts() != execution
            ):
                raise RuntimeError(
                    "The upgraded desktop did not preserve the exact query as an unsent draft"
                )
            receipt = dict(
                profileRevision=1,
                keyringItems=len(keyring),
                mappingAndTrustPreserved=True,
                workspaceFingerprint=before[0][1],
                querySha256=hashlib.sha256(contents).hexdigest(),
                connectedWithOriginalDeviceCredential=True,
                unsentDraftVerified=True,
            )
            (SHARED / "upgrade.json").write_text(json.dumps(receipt, indent=2) + "\n")
            ui.progress(
                "Upgraded desktop reused device credential and preserved original mapping, trust and SQL draft"
            )
    except Exception:
        if app.application:
            visible = set()
            for node in ui.accessible_nodes(app.application):
                if node.get_role_name() in (
                    "heading",
                    "push button",
                    "paragraph",
                    "alert",
                    "status bar",
                ):
                    name = node.get_name() or ""
                    if name and "password" not in name.lower():
                        visible.add(name[:160])
            print(
                "Visible workspace actions and headings:", sorted(visible), flush=True
            )
        raise
    finally:
        app.stop()
        app.keyboard.close()
        del registration


if __name__ == "__main__":
    run()
