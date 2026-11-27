#!/bin/bash
set -euo pipefail
[[ $(id -u) == 0 && $(dpkg --print-architecture) == amd64 && $(dpkg-deb -f /input/app.deb Architecture) == amd64 ]]
dpkg -i /input/app.deb
[[ $(dpkg-query -S /usr/bin/datastratum-desktop) == 'data-stratum: /usr/bin/datastratum-desktop' ]]
dpkg-query -W -f='${Package} ${Version} ${Status}\n' data-stratum libwebkit2gtk-4.1-0
cat /etc/debian_version
uname -m
sha256sum /usr/bin/datastratum-desktop
IFS= read -r PGPASSWORD
export PGPASSWORD GTK_MODULES=atk-bridge
unset NO_AT_BRIDGE
runuser --preserve-environment -u smoketest -- bash -c '
  set -euo pipefail
  [[ $(id -un) == smoketest && $(id -u) != 0 ]]
  id -un
  export HOME=/home/smoketest
  DATASTRATUM_STATE_DIR=$(mktemp -d)
  XDG_RUNTIME_DIR=$(mktemp -d)
  export DATASTRATUM_STATE_DIR XDG_RUNTIME_DIR
  xvfb-run -a dbus-run-session -- python3 /input/postgres-snapshot-ui.py /usr/bin/datastratum-desktop
  [[ $(stat -c %a "$DATASTRATUM_STATE_DIR") == 700 && $(stat -c %a "$DATASTRATUM_STATE_DIR/snapshots.sqlite") == 600 ]]
  cp "$DATASTRATUM_STATE_DIR/snapshots.sqlite" /shared/snapshots.sqlite
'
