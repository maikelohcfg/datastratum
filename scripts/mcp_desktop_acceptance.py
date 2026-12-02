"""Run the installed desktop and STDIO companion in an isolated Debian desktop account."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile

from ai_context_acceptance import seed_ai, source_hash
from postgres_desktop_fixture import ROOT, database_fixture


def run(package, screenshot, comparison=False, row_read=False, query_plan=False, change=False):
    with tempfile.TemporaryDirectory(prefix="ds-mcp-gtk-") as temp:
        root = Path(temp)
        shared = root / "shared"
        shared.mkdir()
        shared.chmod(0o777)
        with database_fixture(root, True) as (db, network):
            if change:
                from mcp_change_codex import seed
                from postgres_snapshot_acceptance import sql

                password = seed(db)
                def observe(server):
                    return sql(server, "SELECT string_agg(status, ',' ORDER BY id), count(*) FILTER (WHERE private_note='private-only-31cd') FROM public.orders")
            elif row_read or query_plan:
                from mcp_row_read_codex import checksum, seed

                password = seed(db, query_plan=query_plan)
                observe = checksum
            elif comparison:
                from mcp_comparison_codex import comparison_baseline
                from postgres_migration_plan_acceptance import STAGE, drift, seed

                password = seed(db)
                drift(db, STAGE)
                observe = comparison_baseline
            else:
                password = seed_ai(db)
                observe = source_hash
            before = observe(db)
            args = [
                "docker",
                "run",
                "--rm",
                "--init",
                "-i",
                "--pull=never",
                "--platform",
                "linux/amd64",
                "--network",
                network,
                "--shm-size=256m",
            ]
            mounts = [(package, "/input/app.deb"), (root / "ca.crt", "/input/ca.crt")]
            if change:
                mounts.append((ROOT / "infrastructure/linux-smoke/mcp-change-ui.py", "/input/mcp-change-ui.py"))
            if query_plan:
                mounts.extend([
                    (ROOT / "infrastructure/linux-smoke/mcp-query-ui.py", "/input/mcp-query-ui.py"),
                    (ROOT / "docs/design/mcp-postgres-query-review-v1/query.sql", "/input/query.sql"),
                ])
            for file in [
                "mcp-clients-ui.py",
                "mcp-comparison-ui.py",
                "mcp-row-ui.py",
                "customer-transfer-ui.py",
                "postgres-snapshot-ui.py",
                "mongo-profile-ui.py",
                "mongo-ui.py",
                "profile-ui.py",
            ]:
                mounts.append(
                    (ROOT / "infrastructure/linux-smoke" / file, "/input/" + file)
                )
            for source, dest in mounts:
                args.extend(["--mount", f"type=bind,src={source},dst={dest},readonly"])
            ui_script = "mcp-clients-ui.py"
            if change:
                ui_script = "mcp-change-ui.py"
            elif query_plan:
                ui_script = "mcp-query-ui.py"
            elif row_read:
                ui_script = "mcp-row-ui.py"
            elif comparison:
                ui_script = "mcp-comparison-ui.py"
            args.extend(
                [
                    "--mount",
                    f"type=bind,src={shared},dst=/shared",
                    "datastratum-linux-smoke-env:1.96.1-amd64",
                    "timeout",
                    "360",
                    "bash",
                    "-ec",
                    """
                dpkg -i /input/app.deb
                dpkg-query -W data-stratum libwebkit2gtk-4.1-0
                test -x /usr/bin/datastratum-mcp
                export SSL_CERT_FILE=/input/ca.crt GTK_MODULES=atk-bridge
                IFS= read -r PGPASSWORD
                export PGPASSWORD
                unset NO_AT_BRIDGE
                runuser -u smoketest -- bash -ec '
                    DATASTRATUM_STATE_DIR=$(mktemp -d)
                    XDG_RUNTIME_DIR=$(mktemp -d)
                    export DATASTRATUM_STATE_DIR XDG_RUNTIME_DIR
                    xvfb-run -a dbus-run-session -- python3 /input/TEST_UI /usr/bin/datastratum-desktop
                '
            """.replace(
                        "TEST_UI",
                        ui_script,
                    ),
                ]
            )
            subprocess.run(
                args, input=(password + "\n").encode(), check=True, timeout=420
            )
            after = observe(db)
            if change:
                assert before == ",".join(["local-original-180a"] * 5) + "|5"
                assert after == "desktop-confirmed," + ",".join(["local-original-180a"] * 4) + "|5"
            else:
                assert before == after
            if screenshot:
                shutil.copyfile(shared / "grant.png", screenshot)
    with package.open("rb") as binary:
        print("Tested DEB SHA-256", hashlib.file_digest(binary, "sha256").hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--change", action="store_true", help="Propose a single staging cell and approve its guarded change on the installed desktop")
    mode.add_argument("--query-plan", action="store_true", help="Review one PostgreSQL estimate and open its SQL in a new editor")
    mode.add_argument("--row-read", action="store_true", help="Review and consume one PostgreSQL row window")
    mode.add_argument(
        "--comparison",
        action="store_true",
        help="Exercise two captured databases and the linked migration review",
    )
    args = parser.parse_args()
    run(args.package.resolve(strict=True), args.screenshot, args.comparison, args.row_read, args.query_plan, args.change)
