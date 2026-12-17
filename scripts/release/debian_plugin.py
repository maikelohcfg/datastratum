#!/usr/bin/env python3
"""Install a separately built Go formatter and export one real packaged PostgreSQL result page."""

import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import uuid

SQL = """SELECT 9223372036854775807::bigint AS id, 1900.030::numeric AS amount,
         E'A|B\\nC'::text AS label, NULL::text AS missing;"""
EXPECTED = b"| id | amount | label | missing |\n| --- | --- | --- | --- |\n| 9223372036854775807 | 1900.030 | A\\|B<br>C | *NULL* |\n"


def guest():
    spec = importlib.util.spec_from_file_location(
        "surface", "/input/portable-workspace-ui.py"
    )
    driver = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(driver)
    ui = driver.ui
    registration = ui.enable_accessibility()
    app = driver.Workspace("/usr/bin/datastratum-desktop")

    def pick(button, title, accept, path):
        app.key_action(button)
        dialog = app.toplevel(("dialog", "file chooser"), title)
        app.keyboard.keys("ctrl+l")
        entry = app.wait(
            "focused native location",
            lambda n: (
                n.get_role_name() in ("entry", "text")
                and n.get_state_set().contains(ui.Atspi.StateType.EDITABLE)
                and n.get_state_set().contains(ui.Atspi.StateType.FOCUSED)
            ),
            dialog,
        )
        if not entry.set_text_contents(str(path)):
            raise RuntimeError("GTK refused the file location")
        app.action(accept, dialog)

    out = Path.home() / "result.md"
    try:
        app.open_connection()
        # The launch option connects asynchronously after the first workbench render.
        # Wait for the selected target before navigating away from its initial tab.
        app.enabled("New SQL editor", True)
        app.key_action("Find a command")
        app.key_action("Export formatters")
        app.label("No local export plugins installed.")
        pick(
            "Choose plugin package…",
            "Choose formatter plugin",
            "Open",
            Path("/input/markdown.dsplugin"),
        )
        app.label("Unsigned package")
        app.enabled("Install formatter", False)
        app.press("I trust this native formatter on this device.")
        app.press("Install formatter")
        app.press("Disable formatter")
        app.press("Enable formatter")
        app.press("New SQL editor")
        editor = app.wait(
            "editable SQL document",
            lambda n: (
                (n.get_name() or "").startswith("SQL editor ")
                and n.get_state_set().contains(ui.Atspi.StateType.EDITABLE)
            ),
        )
        if not editor.grab_focus():
            raise RuntimeError("Could not focus the native result's SQL editor")
        ui.Gtk.Clipboard.get(ui.Gdk.SELECTION_CLIPBOARD).set_text(SQL, -1)
        app.keyboard.keys("ctrl+v")
        app.keyboard.keys("ctrl+Return")
        grid = app.wait(
            "native query result",
            lambda n: (
                n.get_name() == "Read-only result"
                and n.get_role_name() in ("table", "tree table")
            ),
        )
        app.label("9223372036854775807", grid)
        app.press("Export page with plugin…")
        pick("Choose output file…", "Export result page", "Choose", out)
        app.enabled("Export reviewed page", True)
        if out.exists():
            raise RuntimeError("Output was written before confirmation")
        app.press("Export reviewed page")
        app.label("File published")
        if out.read_bytes() != EXPECTED:
            raise RuntimeError(
                "The native Go formatter did not preserve the expected typed values and escaping"
            )
        app.press("Close receipt")
        app.key_action("Find a command")
        app.key_action("Export formatters")
        app.press("Remove formatter…")
        app.press("Remove formatter")
        app.label("No local export plugins installed.")
        receipt = dict(
            outputBytes=len(EXPECTED),
            outputSha256=hashlib.sha256(EXPECTED).hexdigest(),
            installedThroughNativePicker=True,
            disabledAndEnabled=True,
            removed=True,
            sqlRows=1,
            sqlColumns=4,
        )
        Path("/shared/plugin.json").write_text(json.dumps(receipt, indent=2) + "\n")
    finally:
        app.stop()
        app.keyboard.close()
        del registration


def host(package, output):
    from debian_workflow import ROOT, run_guest, sha

    sys.path.insert(0, str(ROOT / "scripts"))
    from postgres_desktop_fixture import database_fixture
    from postgres_snapshot_acceptance import sql

    SH = """
set -euo pipefail
dpkg -i /input/app.deb
IFS= read -r PGPASSWORD
export PGPASSWORD GTK_MODULES=atk-bridge PGHOST=postgres.datastratum.test PGPORT=5432 PGDATABASE=postgres PGUSER=ds_shell_reader PGSSLROOTCERT=/input/ca.crt
unset NO_AT_BRIDGE
runuser -u smoketest -- bash -ec '
   DATASTRATUM_STATE_DIR=$(mktemp -d)
   XDG_RUNTIME_DIR=$(mktemp -d)
   export DATASTRATUM_STATE_DIR XDG_RUNTIME_DIR
   xvfb-run -a dbus-run-session -- /usr/bin/python3 /input/plugin.py --guest
'
"""
    checksum = sha(package)
    output.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="ds-rc-plugin-") as raw:
        root = Path(raw)
        plugin = root / "markdown.dsplugin"
        subprocess.run(
            [
                sys.executable,
                str(ROOT / "examples/markdown-export/package.py"),
                str(plugin),
                "--os",
                "linux",
                "--arch",
                "x86_64",
            ],
            check=True,
        )
        shared = root / "shared"
        shared.mkdir()
        shared.chmod(0o777)
        with database_fixture(root, True) as (db, network):
            password = secrets.token_hex(32)
            sql(db, f"CREATE ROLE ds_shell_reader LOGIN PASSWORD '{password}'")
            run_guest(
                network,
                root / "ca.crt",
                shared,
                password,
                [
                    (package, "/input/app.deb"),
                    (Path(__file__).resolve(), "/input/plugin.py"),
                    (plugin, "/input/markdown.dsplugin"),
                ],
                SH,
            )
            data = json.loads((shared / "plugin.json").read_bytes())
            if sha(package) != checksum:
                raise RuntimeError("The package changed during the workflow")
            data.update(
                package=package.name,
                packageSha256=checksum,
                pluginPackageSha256=sha(plugin),
                postgres=sql(db, "SHOW server_version"),
                platform="Debian 12 amd64",
                goVersion=subprocess.check_output(["go", "version"], text=True).strip(),
            )
            (output / "receipt.json").write_text(json.dumps(data, indent=2) + "\n")
            print(json.dumps(data, indent=2))


if __name__ == "__main__":
    if sys.argv[1:] == ["--guest"]:
        if os.geteuid() == 0:
            raise RuntimeError("Use an unprivileged desktop")
        guest()
    else:
        p = argparse.ArgumentParser(description=__doc__)
        p.add_argument("package", type=Path)
        p.add_argument("--output", type=Path)
        a = p.parse_args()
        host(
            a.package.resolve(strict=True),
            a.output
            or Path(__file__).resolve().parents[2]
            / "target/verification/plugin-release"
            / str(uuid.uuid4()),
        )
