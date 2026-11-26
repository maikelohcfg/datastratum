#!/usr/bin/env bash
set -euo pipefail

[[ $(id -u) != 0 && $(dpkg --print-architecture) == amd64 ]]
[[ $(dpkg-deb --field /input/desktop.deb Architecture) == amd64 ]]
work=$(mktemp -d)
export XDG_RUNTIME_DIR="$work/runtime" XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config"
export DATASTRATUM_STATE_DIR="$work/state" GTK_MODULES=atk-bridge
unset NO_AT_BRIDGE
mkdir -m 0700 "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME"
dpkg-deb --extract /input/desktop.deb "$work/payload"
dpkg-query -W libwebkit2gtk-4.1-0
xvfb-run -a dbus-run-session -- /usr/bin/python3 /input/scale-ui.py "$work/payload/usr/bin/datastratum-desktop"

# The stopped app's two journals are inspected independently on the host.
mkdir /capture/state
for name in activity.sqlite exports.sqlite; do
    file="$DATASTRATUM_STATE_DIR/$name"
    install -m 0644 "$file" "/capture/state/$name"
    for suffix in -wal -shm -journal; do
        if [[ -f "$file$suffix" ]]; then
            install -m 0644 "$file$suffix" "/capture/state/$name$suffix"
        fi
    done
done
