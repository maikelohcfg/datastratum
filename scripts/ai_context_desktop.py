"""Exercise installed PostgreSQL assistant workflows in a disposable Debian desktop account."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile

from postgres_desktop_fixture import ROOT, database_fixture
from postgres_snapshot_acceptance import sql
from ai_context_acceptance import seed_ai, source_hash


def run(package, screenshot, index=False, ollama=None, model=None):
    with tempfile.TemporaryDirectory(prefix="ds-ai-gtk-") as temporary:
        root = Path(temporary)
        shared = root / "shared"
        shared.mkdir()
        shared.chmod(0o777)  # Only the temporary desktop account and this harness share the mount.
        with database_fixture(root, True) as (db, network):
            if index:
                from ai_index_acceptance import seed_index
                password = seed_index(db)
                assert sql(db, "SELECT to_regclass('public.orders_customer_id_placed_at_idx') IS NULL") == "t"
            else:
                password = seed_ai(db)
            before = source_hash(db)
            gtk = ROOT / "infrastructure/linux-smoke"
            command = ["docker", "run", "--rm", "--init", "-i", "--pull=never", "--platform", "linux/amd64",
                       "--network", network, "--shm-size=256m", "-e", f"DS_INDEX_EXERCISE={int(index)}"]
            if ollama:
                command.extend(["-e", f"DS_INSTALLED_INDEX_MODEL={model}"])
            mounts = [(package, "/input/app.deb"), (root / "ca.crt", "/input/ca.crt"),
                      (root / "server/server.crt", "/input/server.crt"),
                      (root / "server/server.key", "/input/server.key")]
            for file in ["ai-context-ui.py", "customer-transfer-ui.py", "postgres-snapshot-ui.py",
                         "mongo-profile-ui.py", "mongo-ui.py", "profile-ui.py"]:
                mounts.append((gtk / file, "/input/" + file))
            mounts.append((ROOT / "scripts/ai_context_provider_fixture.py", "/input/ai_context_provider_fixture.py"))
            mounts.append((ROOT / "scripts/installed_model_relay.py", "/input/installed_model_relay.py"))
            for source, target in mounts:
                command.extend(["--mount", f"type=bind,src={source},dst={target},readonly"])
            command += ["--mount", f"type=bind,src={shared},dst=/shared",
                        "datastratum-linux-smoke-env:1.96.1-amd64", "timeout", "480", "bash", "-ec", """
                dpkg -i /input/app.deb
                dpkg-query -W -f='${Package} ${Version} ${Status}\\n' data-stratum libwebkit2gtk-4.1-0
                install -m 0600 -o smoketest /input/server.key /tmp/ds-test-team-server.key
                export SSL_CERT_FILE=/input/ca.crt
                IFS= read -r PGPASSWORD
                export PGPASSWORD GTK_MODULES=atk-bridge
                unset NO_AT_BRIDGE
                runuser -u smoketest -- bash -ec '
                    DATASTRATUM_STATE_DIR=$(mktemp -d)
                    XDG_RUNTIME_DIR=$(mktemp -d)
                    export DATASTRATUM_STATE_DIR XDG_RUNTIME_DIR
                    xvfb-run -a dbus-run-session -- python3 /input/ai-context-ui.py /usr/bin/datastratum-desktop
                '
            """]
            if ollama:
                from installed_model_relay import exercise
                def index_absent():
                    return sql(db, "SELECT to_regclass('public.orders_customer_id_placed_at_idx') IS NULL") == "t"
                exercise(command, password, ollama, model, index_absent)
            else:
                subprocess.run(command, input=(password+"\n").encode(), check=True, timeout=540)
            assert source_hash(db) == before
            if index:
                assert sql(db, """
                    SELECT i.indisvalid AND i.indisready AND pg_get_indexdef(i.indexrelid) =
                      'CREATE INDEX orders_customer_id_placed_at_idx ON public.orders USING btree (customer_id, placed_at DESC)'
                    FROM pg_index i WHERE i.indexrelid='public.orders_customer_id_placed_at_idx'::regclass
                """) == "t"
                print("PostgreSQL confirmed the exact valid, ready B-tree on customer_id and placed_at DESC.")
            if screenshot:
                shutil.copyfile(shared / "disclosure.png", screenshot)
        with package.open("rb") as stream:
            print("Installed package SHA-256", hashlib.file_digest(stream, "sha256").hexdigest())
        print("Both PostgreSQL source tables retained their original contents.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    parser.add_argument("--index", action="store_true", help="Run the proposed index and verify its definition")
    parser.add_argument("--ollama", help="Use a real model at this host-loopback Ollama URL")
    parser.add_argument("--model", help="Locally installed Ollama model for the index walkthrough")
    args = parser.parse_args()
    if bool(args.ollama) != bool(args.model) or (args.ollama and not args.index):
        parser.error("--ollama and --model must be used together with --index")
    run(args.package.resolve(strict=True), args.screenshot, args.index, args.ollama, args.model)
