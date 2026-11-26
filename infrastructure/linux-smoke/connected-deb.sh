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
if (process.argv[2] === "session") {
  const sql = db.prepare(`SELECT count(*) AS total, count(*) FILTER (WHERE state = 'completed') AS completed,
                             count(*) FILTER (WHERE state = 'failed') AS failed, count(*) FILTER (WHERE state = 'cancelled') AS cancelled,
                             count(DISTINCT session_id) AS sessions
                          FROM operation WHERE actor='desktop' AND action='sql'`).get();
  const perEditor = db.prepare(`SELECT count(*) AS runs FROM operation WHERE actor='desktop' AND action='sql'
                                GROUP BY session_id ORDER BY runs`).all().map(row => row.runs);
  if (sql.total !== 11 || sql.completed !== 9 || sql.failed !== 1 || sql.cancelled !== 1 || sql.sessions !== 2 || perEditor.join(",") !== "1,10") {
    throw new Error(`Unexpected SQL journal states across the workspace and builder editors: ${JSON.stringify(sql)}, runs ${perEditor}.`);
  }
  if (JSON.stringify(db.prepare("SELECT * FROM operation").all()).includes("9007199254740993.0700"))
    throw new Error("The supplied decimal appeared in the activity journal.");
  console.log("Verified six plain and two bound successes, a failed statement and its skipped successor, and one separate builder execution.");
}
const dataSessions = process.argv[2] === "device" ? 2 : 1;
if (process.argv[2] !== "launcher") {
  const data = db.prepare(`SELECT count(*) AS total, count(*) FILTER (WHERE state='completed') AS completed,
                                  count(DISTINCT session_id) AS sessions
                           FROM operation WHERE actor='desktop' AND action='table_browse'`).get();
  const reads = process.argv[2] === "session" ? 3 : 2;
  if (data.total !== reads || data.completed !== reads || data.sessions !== dataSessions) {
    throw new Error(`Expected ${reads} completed Data reads on ${dataSessions} sessions. Saw ${JSON.stringify(data)}.`);
  }
  console.log(`Verified ${data.completed} completed Data reads across ${data.sessions} Data session(s).`);
}
// The session-only workflow also records the builder's catalog work on the open Data tab.
const metadataSessions = process.argv[2] === "launcher" ? 1 : 2;
if (process.argv[2] === "session") {
  const shared = db.prepare(`SELECT count(DISTINCT m.session_id) AS count FROM operation m JOIN operation t
                             ON t.session_id=m.session_id WHERE m.actor='desktop' AND m.action='metadata'
                             AND m.state='completed' AND t.action='table_browse' AND t.state='completed'`).get();
  if (shared.count !== 1) throw new Error("Expected builder metadata on the original Data session.");
}
db.close();
if (count !== metadataSessions) throw new Error(`Expected metadata reads in ${metadataSessions} distinct desktop sessions, saw ${count}.`);
console.log(`Verified completed metadata reads in ${count} distinct desktop session(s) under the fixture reader.`);
JS
sha256sum "$package"
