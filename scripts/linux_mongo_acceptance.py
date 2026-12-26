"""Browse the disposable MongoDB TLS fixture using the packaged Debian workbench."""

import argparse
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from fixtures.mongo_browse import AUTH_DATABASE, DATABASE, READER, REPO, start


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


def saved_profile(fixture, package, screenshot):
    capture = fixture.root / "capture"
    capture.mkdir()
    capture.chmod(0o777)  # Guest UID 1000 writes here inside the host's private temporary directory.
    files = [(package, "product.deb"), (fixture.root / "ca.crt", "ca.crt"),
             (fixture.root / "unrelated.crt", "unrelated.crt")]
    for name in ("mongo-saved-deb.sh", "mongo-profile-ui.py", "mongo-ui.py", "profile-ui.py"):
        files.append((REPO / "infrastructure/linux-smoke" / name, name))
    command = ["docker", "run", "--rm", "--init", "-i", "--pull=never", "--platform", "linux/amd64",
               "--network", f"container:{fixture.container}", "--user", "smoketest", "--shm-size=256m",
               "--label", "org.datastratum.test=mongo-saved-profile",
               "--mount", f"type=bind,src={capture},dst=/capture"]
    for source, target in files:
        command.extend(("--mount", f"type=bind,src={source},dst=/proof/{target},readonly"))
    command.extend(("datastratum-linux-smoke-env:1.96.1-amd64", "timeout", "--kill-after=5s", "300s",
                    "bash", "/proof/mongo-saved-deb.sh"))
    if screenshot:
        command.append("/capture/profile.png")
    initial_pass, initial_fail = fixture.auth_counts()
    _, initial_open = fixture.cursor_counts()
    subprocess.run(command, input=(fixture.root / "reader").read_bytes(), timeout=320, check=True)
    passed, failed = fixture.auth_counts()
    _, after_open = fixture.cursor_counts()
    if passed < initial_pass + 3 or failed <= initial_fail or after_open != initial_open:
        raise RuntimeError("Expected distinct native Test/Connect logins, a rejected SCRAM login, and no residual cursors")
    if screenshot:
        image = capture / "profile.png"
        if not image.is_file() or image.stat().st_size < 5000:
            raise RuntimeError("The packaged GUI did not produce the expected screenshot")
        shutil.copyfile(image, screenshot)
    print(f"Saved Debian profile, MongoDB {fixture.version}: {passed - initial_pass} independent accepted "
          f"connections in the separate authentication database, {failed - initial_fail} rejected and all cursors released.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("deb", type=Path)
    parser.add_argument("--server", choices=("7.0", "8.0"), default="8.0")
    parser.add_argument("--saved-profile", action="store_true", help="create and reconnect a profile through GTK")
    parser.add_argument("--screenshot", type=Path, help="capture the verified saved-profile form")
    args = parser.parse_args()
    package = args.deb.resolve(strict=True)
    screenshot = args.screenshot.resolve() if args.screenshot else None
    if screenshot and (not args.saved_profile or screenshot.suffix.lower() != ".png" or not screenshot.parent.is_dir()):
        parser.error("--screenshot requires --saved-profile and a PNG path in an existing directory")
    with tempfile.TemporaryDirectory(prefix="datastratum-deb-mongo-") as directory:
        with start(Path(directory).resolve(), args.server, auth_database=AUTH_DATABASE if args.saved_profile else DATABASE) as fixture:
            if args.saved_profile:
                saved_profile(fixture, package, screenshot)
                return
            initial_finds, initial_get_more, initial_open = fixture.browse_counts()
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
            finds, get_more, opened = fixture.browse_counts()
            while opened > initial_open and time.monotonic() < deadline:
                time.sleep(0.3)
                finds, get_more, opened = fixture.browse_counts()
            # The desktop pages by key. The CLI streaming test separately proves getMore.
            if finds - initial_finds < 3 or opened != initial_open:
                raise RuntimeError("Expected native finds for the collection and both pages, and no open cursors")
            print(f"Verified Debian amd64 with MongoDB {fixture.version}. "
                  f"Observed {finds - initial_finds} finds, {get_more - initial_get_more} server getMore operations "
                  f"and {opened - initial_open} remaining cursors.")


if __name__ == "__main__":
    main()
