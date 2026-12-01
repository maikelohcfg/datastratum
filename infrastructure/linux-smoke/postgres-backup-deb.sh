#!/bin/bash
set -euo pipefail
[[ $(id -u) == 0 && $(dpkg --print-architecture) == amd64 && $(dpkg-deb -f /input/app.deb Architecture) == amd64 ]]
dpkg -i /input/app.deb
dpkg-query -W -f='${Package} ${Version} ${Status}\n' data-stratum libwebkit2gtk-4.1-0
"$DATASTRATUM_POSTGRES_BIN/pg_dump" --version
"$DATASTRATUM_POSTGRES_BIN/pg_restore" --version
# Trust the disposable TLS issuer only inside this disposable container.
install -m 0644 /input/ca.crt /usr/local/share/ca-certificates/datastratum-restore-fixture.crt
update-ca-certificates >/dev/null
IFS= read -r PGPASSWORD
export PGPASSWORD GTK_MODULES=atk-bridge
unset NO_AT_BRIDGE
runuser --preserve-environment -u smoketest -- bash -c '
  set -euo pipefail
  export HOME=/home/smoketest
  DATASTRATUM_STATE_DIR=$(mktemp -d)
  XDG_RUNTIME_DIR=$(mktemp -d)
  export DATASTRATUM_STATE_DIR XDG_RUNTIME_DIR
  xvfb-run -a dbus-run-session -- python3 /input/postgres-backup-ui.py /usr/bin/datastratum-desktop "$@"
' backup "$@"
