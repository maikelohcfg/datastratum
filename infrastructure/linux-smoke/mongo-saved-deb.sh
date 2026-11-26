#!/usr/bin/env bash
set -euo pipefail
[[ $(id -u) != 0 && $(dpkg-deb --field /proof/product.deb Architecture) == amd64 ]]
umask 077
work=$(mktemp -d)
export DATASTRATUM_STATE_DIR="$work/state" XDG_RUNTIME_DIR="$work/runtime"
export XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config" GTK_MODULES=atk-bridge
unset NO_AT_BRIDGE
mkdir -m 0700 "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME"
cp /proof/ca.crt "$work/selected-fixture.pem"
cp /proof/unrelated.crt "$work/unrelated.pem"
dpkg-deb --extract /proof/product.deb "$work/payload"
dpkg-query -W libwebkit2gtk-4.1-0 gnome-keyring
xvfb-run -a dbus-run-session -- /usr/bin/python3 /proof/mongo-profile-ui.py \
    "$work/payload/usr/bin/datastratum-desktop" "$work/selected-fixture.pem" "$work/unrelated.pem" "$@"
sha256sum /proof/product.deb
