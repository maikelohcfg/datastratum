"""Browse the disposable MongoDB TLS fixture using the packaged Debian workbench."""

import argparse
from pathlib import Path
import subprocess
import tempfile
import time

from fixtures.mongo_browse import DATABASE, READER, REPO, start


SMOKE = """
set -euo pipefail
[[ $(id -u) != 0 && $(dpkg-deb --field /proof/product.deb Architecture) == amd64 ]]
umask 077
work=$(mktemp -d)
export DATASTRATUM_STATE_DIR="$work/state" XDG_RUNTIME_DIR="$work/runtime"
export XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config" GTK_MODULES=atk-bridge
export DS_MONGO_PASSWORD_FILE="$work/reader"
unset NO_AT_BRIDGE
mkdir -m 0700 "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME"
cat > "$DS_MONGO_PASSWORD_FILE"
dpkg-deb --extract /proof/product.deb "$work/payload"
dpkg-query -W libwebkit2gtk-4.1-0
xvfb-run -a dbus-run-session -- node /proof/smoke.mjs "$work/payload/usr/bin/datastratum-desktop" --connect-env --engine mongodb
python3 -c 'import os, sqlite3
with sqlite3.connect(os.path.join(os.environ["DATASTRATUM_STATE_DIR"], "activity.sqlite")) as db:
    rows = db.execute("SELECT actor, action, state FROM operation").fetchall()
    assert rows == [("desktop", "metadata", "completed")], "Missing collection discovery receipt"'
xvfb-run -a dbus-run-session -- /usr/bin/python3 /proof/mongo-ui.py "$work/payload/usr/bin/datastratum-desktop"
sha256sum /proof/product.deb
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("deb", type=Path)
    parser.add_argument("--server", choices=("7.0", "8.0"), default="8.0")
    args = parser.parse_args()
    package = args.deb.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="datastratum-deb-mongo-") as directory:
        with start(Path(directory).resolve(), args.server) as fixture:
            initial_get_more, initial_open = fixture.cursor_counts()
            command = ["docker", "run", "--rm", "--init", "-i", "--platform", "linux/amd64",
                       "--network", f"container:{fixture.container}", "--user", "smoketest",
                       "--shm-size=256m", "-e", "DS_MONGO_HOST=127.0.0.1", "-e", "DS_MONGO_PORT=27017",
                       "-e", f"DS_MONGO_DATABASE={DATABASE}", "-e", f"DS_MONGO_USERNAME={READER}",
                       "-e", "DS_MONGO_CA_FILE=/proof/ca.crt"]
            for source, target in ((package, "product.deb"), (fixture.root / "ca.crt", "ca.crt"),
                                   (REPO / "apps/desktop/scripts/native-smoke.mjs", "smoke.mjs"),
                                   (REPO / "infrastructure/linux-smoke/mongo-ui.py", "mongo-ui.py"),
                                   (REPO / "infrastructure/linux-smoke/profile-ui.py", "profile-ui.py")):
                command.extend(["--mount", f"type=bind,src={source},dst=/proof/{target},readonly"])
            command.extend(["datastratum-linux-smoke-env:1.96.1-amd64",
                            "timeout", "--kill-after=5s", "150s", "bash", "-c", SMOKE])
            subprocess.run(command, input=(fixture.root / "reader").read_bytes(), timeout=180, check=True)
            deadline = time.monotonic() + 10
            get_more, opened = fixture.cursor_counts()
            while opened > initial_open and time.monotonic() < deadline:
                time.sleep(0.3)
                get_more, opened = fixture.cursor_counts()
            if get_more <= initial_get_more or opened != initial_open:
                raise RuntimeError("The paged read did not advance and release its server cursor")
            print(f"Verified Debian amd64 with MongoDB {fixture.version}. "
                  f"Observed {get_more - initial_get_more} server getMore operations and {opened - initial_open} remaining cursors.")


if __name__ == "__main__":
    main()
