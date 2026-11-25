"""Exercise the Rust status probe against a new bus and private GNOME collection."""

import os
from pathlib import Path
import re
import secrets
import socket
import subprocess
import sys
import tempfile
import time


def check_command(binary):
    return [binary, "--ignored", "--exact", "isolated_secret_service_access"]


def check_unresponsive(binary, root):
    # A private Unix socket accepts the bus connection and withholds the auth
    # reply. The complete open must return even before a provider exists.
    path = root / "bus"
    env = dict(os.environ, DBUS_SESSION_BUS_ADDRESS=f"unix:path={path}",
               DATASTRATUM_TEST_PRIVATE_COLLECTION_STATE="unresponsive")
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as endpoint:
        endpoint.bind(str(path))
        endpoint.listen(1)
        endpoint.settimeout(5)
        child = subprocess.Popen(check_command(binary), env=env)
        try:
            client, _ = endpoint.accept()
            with client:
                if child.wait(timeout=6) != 0:
                    raise RuntimeError("unresponsive provider check failed")
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()


def exercise(binary, root, *, create_collection):
    folders = {key: root / key.lower() for key in ("XDG_RUNTIME_DIR", "XDG_DATA_HOME", "XDG_CONFIG_HOME")}
    for folder in folders.values():
        folder.mkdir(mode=0o700)
    control = root / "control"
    control.mkdir(mode=0o700)
    socket = root / "bus"
    address = f"unix:path={socket}"
    env = dict(os.environ, **{key: str(folder) for key, folder in folders.items()})
    env.update(DBUS_SESSION_BUS_ADDRESS=address, GNOME_KEYRING_CONTROL=str(control))
    service = "org.freedesktop.secrets"
    path = "/org/freedesktop/secrets"
    interface = "org.freedesktop.Secret.Service"
    property_get = "org.freedesktop.DBus.Properties.Get"

    def call(object_path, method, *args):
        return subprocess.check_output(
            ["gdbus", "call", "--address", address, "--dest", service,
             "--object-path", object_path, "--method", method, *args],
            env=env, timeout=5, text=True,
        ).strip()

    def check(state):
        subprocess.run(check_command(binary),
                       env=dict(env, DATASTRATUM_TEST_PRIVATE_COLLECTION_STATE=state),
                       check=True, timeout=10)

    bus = subprocess.Popen(["dbus-daemon", "--session", "--nofork", "--address=" + address],
                           env=env, stdout=subprocess.DEVNULL)
    try:
        for _ in range(100):
            if socket.exists():
                break
            if bus.poll() is not None:
                raise RuntimeError("private D-Bus did not start")
            time.sleep(0.025)
        else:
            raise RuntimeError("private bus was unavailable")
        daemon = ["gnome-keyring-daemon", "--control-directory", str(control)]
        if create_collection:
            subprocess.run(daemon + ["--unlock"], input=secrets.token_urlsafe(32).encode(),
                           env=env, stdout=subprocess.DEVNULL, check=True, timeout=8)
        subprocess.run(daemon + ["--start", "--components=secrets"], env=env,
                       stdout=subprocess.DEVNULL, check=True, timeout=8)
        alias = call(path, interface + ".ReadAlias", "default")
        if not create_collection:
            if alias != "(objectpath '/',)":
                raise RuntimeError("fresh keyring already has a default collection")
            check("missing")
            if call(path, interface + ".ReadAlias", "default") != alias:
                raise RuntimeError("status check created a missing default alias")
            return
        match = re.fullmatch(r"\(objectpath '(/org/freedesktop/secrets/collection/[A-Za-z0-9_]+)',\)", alias)
        if not match:
            raise RuntimeError("private default collection unavailable")
        collection = match.group(1)
        check("unlocked")
        call(path, interface + ".Lock", f"['{collection}']")
        before = call(collection, property_get, "org.freedesktop.Secret.Collection", "Locked")
        if before != "(<true>,)":
            raise RuntimeError("fixture collection did not lock")
        check("locked")
        if call(collection, property_get, "org.freedesktop.Secret.Collection", "Locked") != before:
            raise RuntimeError("status check changed the collection lock")
    finally:
        bus.terminate()
        try:
            bus.wait(timeout=4)
        except subprocess.TimeoutExpired:
            bus.kill()
            bus.wait()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="datastratum-keyring-") as directory:
        check_unresponsive(sys.argv[1], Path(directory))
    for initialized in (False, True):
        with tempfile.TemporaryDirectory(prefix="datastratum-keyring-") as directory:
            exercise(sys.argv[1], Path(directory), create_collection=initialized)
