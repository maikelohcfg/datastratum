#!/usr/bin/env bash
set -euo pipefail
engine=${1:?expected local database engine}
workspace=${2:?expected workspace}
case "$engine/$workspace" in sqlite/sql|sqlite/table|duckdb/source|duckdb/sql|duckdb/analytics) ;; *) exit 2 ;; esac
shift 2
if [[ $# == 0 ]]; then
    [[ $(id -u) == 0 && $(dpkg-deb --field /proof/app.deb Architecture) == amd64 ]]
    package=$(dpkg-deb --field /proof/app.deb Package)
    dpkg --install /proof/app.deb
    [[ $(dpkg-query -W -f='${Status}' "$package") == 'install ok installed' ]]
    [[ $(dpkg-query --search /usr/bin/datastratum-desktop) == "$package: /usr/bin/datastratum-desktop" ]]
    dpkg-query -W -f='${binary:Package} ${Version} ${Status}\n' "$package"
    exec runuser -u smoketest -- bash /proof/local-database-deb.sh "$engine" "$workspace" --run-ui
fi

[[ $# == 1 && $1 == --run-ui && $(id -un) == smoketest && $(id -u) != 0 ]]
umask 077
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export XDG_RUNTIME_DIR="$work/runtime" XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config" GTK_MODULES=atk-bridge
unset NO_AT_BRIDGE
mkdir -m 0700 "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME"
cat /etc/debian_version
uname -m
id -un
dpkg-query -W libwebkit2gtk-4.1-0
sha256sum /usr/bin/datastratum-desktop
xvfb-run -a --server-args="-screen 0 1440x900x24" dbus-run-session -- /usr/bin/python3 \
    "/proof/${engine}_${workspace}_acceptance.py" /usr/bin/datastratum-desktop --inside-guest --screenshot "/capture/$workspace.png"
chmod 0644 "/capture/$workspace.png"
sha256sum /proof/app.deb
