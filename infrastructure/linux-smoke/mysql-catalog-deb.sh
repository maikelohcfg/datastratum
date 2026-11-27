#!/usr/bin/env bash
set -euo pipefail
[[ $(id -u) != 0 && $(dpkg-deb --field /proof/app.deb Architecture) == amd64 ]]
[[ ( $# == 5 || $# == 6 ) && ( $1 == mysql || $1 == mariadb ) ]]
workflow=${6:-catalog}
[[ $workflow == catalog || $workflow == sql || $workflow == table ]]
umask 077
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export DATASTRATUM_STATE_DIR="$work/state" XDG_RUNTIME_DIR="$work/runtime"
export XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config" GTK_MODULES=atk-bridge
unset NO_AT_BRIDGE
mkdir -m 0700 "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME"
cp /proof/ca.crt "$work/selected-fixture.pem"
dpkg-deb --extract /proof/app.deb "$work/extracted"
cat /etc/debian_version
uname -m
dpkg-query -W libwebkit2gtk-4.1-0 gnome-keyring
xvfb-run -a --server-args="-screen 0 1440x900x24" dbus-run-session -- /usr/bin/python3 \
    "/proof/mysql-$workflow-ui.py" "$work/extracted/usr/bin/datastratum-desktop" "${@:1:5}" "$work/selected-fixture.pem"
cp -R -- "$DATASTRATUM_STATE_DIR" /capture/state
sha256sum /proof/app.deb
