#!/usr/bin/env python3
"""Install one local native package in a clean, network-isolated x64 distribution."""

import argparse
import hashlib
import json
from pathlib import Path
import platform
import subprocess
import tempfile
import uuid

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS = ROOT / "scripts/release"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("distro", choices=("ubuntu", "fedora"))
    p.add_argument("package", type=Path)
    p.add_argument(
        "--desktop-only",
        action="store_true",
        help="Inspect an older package that predates the bundled CLI",
    )
    p.add_argument("--output", type=Path)
    a = p.parse_args()
    package = a.package.resolve(strict=True)
    deb = a.distro == "ubuntu"
    if package.suffix != (".deb" if deb else ".rpm"):
        p.error("Use the corresponding native package format")
    output = a.output or ROOT / "target" / "verification" / "distribution" / str(
        uuid.uuid4()
    )
    output.mkdir(parents=True, exist_ok=False)
    with package.open("rb") as f:
        expected = hashlib.file_digest(f, "sha256").hexdigest()
    image = "datastratum-release-" + a.distro + ":qa"
    identifier = subprocess.check_output(
        ["docker", "image", "inspect", "--format", "{{.Id}}", image], text=True
    ).strip()
    with tempfile.TemporaryDirectory(prefix="ds-distro-") as temp:
        state = Path(temp)
        state.chmod(0o777)
        package_in = "/input/app" + package.suffix
        install = (
            "dpkg -i /input/app.deb; dpkg-query -W -f='${Version}' libwebkit2gtk-4.1-0 > /output/webkit"
            if deb
            else "rpm -i /input/app.rpm; rpm -q --qf '%{VERSION}-%{RELEASE}' webkit2gtk4.1 > /output/webkit"
        )

        def mount(src, dst, readonly):
            return [
                "--mount",
                f"type=bind,src={src},dst={dst}" + (",readonly" if readonly else ""),
            ]

        cmd = [
            "docker",
            "run",
            "--rm",
            "--init",
            "--pull=never",
            "--platform",
            "linux/amd64",
            "--network",
            "none",
            "--shm-size=512m",
        ]
        cmd += mount(package, package_in, True) + mount(
            SCRIPTS / "distro_guest.py", "/input/distro_guest.py", True
        )
        # The guest runs the same closed-desktop companion check as macOS and Windows.
        cmd += mount(
            SCRIPTS / "installed_sidecars.py", "/input/installed_sidecars.py", True
        )
        cmd += mount(
            ROOT / "infrastructure/linux-smoke/profile-ui.py",
            "/input/profile-ui.py",
            True,
        ) + mount(state, "/output", False)
        cmd += [
            identifier,
            "timeout",
            "180",
            "bash",
            "-ec",
            install
            + """
            Xvfb :99 -screen 0 1280x800x24 -ac -nolisten tcp >/tmp/qa-xvfb.log 2>&1 &
            export DISPLAY=:99 GDK_BACKEND=x11 GTK_MODULES=atk-bridge LIBGL_ALWAYS_SOFTWARE=1 WEBKIT_DISABLE_DMABUF_RENDERER=1
            unset NO_AT_BRIDGE
            for n in $(seq 1 100); do test -S /tmp/.X11-unix/X99 && break; sleep .1; done
            runuser -u qa -- bash -ec '
                XDG_RUNTIME_DIR=$(mktemp -d)
                export XDG_RUNTIME_DIR
                exec dbus-run-session -- /usr/bin/python3 /input/distro_guest.py "$@"
            ' _ "$@"
        """,
            "_",
        ] + (["--desktop-only"] if a.desktop_only else [])
        result = subprocess.run(cmd)
        data = (
            json.loads((state / "distro.json").read_text())
            if (state / "distro.json").exists()
            else {}
        )
        data.update(
            host=platform.platform(),
            image=identifier,
            packageName=package.name,
            packageSha256=expected,
            packageBytes=package.stat().st_size,
            returnCode=result.returncode,
        )
        if (state / "webkit").exists():
            data["webKitVersion"] = (state / "webkit").read_text().strip()
        with package.open("rb") as f:
            data["unchanged"] = hashlib.file_digest(f, "sha256").hexdigest() == expected
        (output / "receipt.json").write_text(json.dumps(data, indent=2) + "\n")
        print(output / "receipt.json", flush=True)
        if result.returncode or not data["unchanged"]:
            raise SystemExit(1)


if __name__ == "__main__":
    main()
