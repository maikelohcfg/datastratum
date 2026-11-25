#!/usr/bin/env bash
set -euo pipefail

package=/input/desktop.deb
[[ $(id -u) != 0 && $(dpkg --print-architecture) == amd64 ]]
[[ $(dpkg-deb --field "$package" Architecture) == amd64 ]]
work=$(mktemp -d)
export HOME=/home/smoketest XDG_RUNTIME_DIR="$work/runtime" XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config"
export DATASTRATUM_STATE_DIR="$work/state"
mkdir -m 0700 "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME"
dpkg-deb --extract "$package" "$work/payload"
dpkg-query -W libwebkit2gtk-4.1-0

# Each path has its own container and private state. The host supplies only the
# fixture reader's password over stdin. The normal-launch path types it into GTK.
case "${1:-launcher}" in
    launcher)
        IFS= read -r PGPASSWORD
        export PGPASSWORD
        xvfb-run -a dbus-run-session -- node /input/native-smoke.mjs \
            "$work/payload/usr/bin/datastratum-desktop" --connect-env
        unset PGPASSWORD
        ;;
    session|device)
        export GTK_MODULES=atk-bridge
        unset NO_AT_BRIDGE
        if [[ $1 == device ]]; then dpkg-query -W gnome-keyring; fi
        xvfb-run -a dbus-run-session -- /usr/bin/python3 /input/profile-ui.py \
            "$work/payload/usr/bin/datastratum-desktop" "$1"
        ;;
    *) exit 2 ;;
esac

node --disable-warning=ExperimentalWarning --input-type=module - "${1:-launcher}" <<'JS'
import { DatabaseSync } from "node:sqlite";
import { join } from "node:path";
const db = new DatabaseSync(join(process.env.DATASTRATUM_STATE_DIR, "activity.sqlite"), { readOnly: true });
const { count } = db.prepare(
  "SELECT count(DISTINCT session_id) AS count FROM operation WHERE actor='desktop' AND action='metadata' AND state='completed'"
).get();
db.close();
const expected = process.argv[2] === "device" ? 2 : 1;
if (count !== expected) throw new Error(`Expected metadata reads in ${expected} distinct desktop sessions, saw ${count}.`);
console.log(`Verified completed metadata reads in ${count} distinct desktop session(s) under the fixture reader.`);
JS
sha256sum "$package"
