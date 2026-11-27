#!/usr/bin/env bash
set -euo pipefail
[[ $(id -u) != 0 && $(dpkg-deb --field /proof/app.deb Architecture) == amd64 ]]
umask 077
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export XDG_RUNTIME_DIR="$work/runtime" XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config" GTK_MODULES=atk-bridge
unset NO_AT_BRIDGE
mkdir -m 0700 "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME"
dpkg-deb --extract /proof/app.deb "$work/extracted"
cat /etc/debian_version
uname -m
dpkg-query -W libwebkit2gtk-4.1-0
xvfb-run -a --server-args="-screen 0 1440x900x24" dbus-run-session -- /usr/bin/python3     /proof/sqlite_file_acceptance.py "$work/extracted/usr/bin/datastratum-desktop" --inside-guest --screenshot /capture/receipt.png
chmod 0644 /capture/receipt.png
sha256sum /proof/app.deb
