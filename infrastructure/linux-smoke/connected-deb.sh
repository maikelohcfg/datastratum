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
import { readdirSync, readFileSync } from "node:fs";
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
  const estimates = db.prepare(`SELECT id, session_id, connection_id, revision, state
                                FROM operation WHERE action='estimate' AND actor='desktop' ORDER BY rowid`).all();
  const owner = db.prepare(`SELECT session_id, connection_id, revision FROM operation
                            WHERE action='sql' AND actor='desktop' GROUP BY session_id HAVING count(*)=10`).get();
  const history = new DatabaseSync(join(process.env.DATASTRATUM_STATE_DIR, "query-history.sqlite"), { readOnly: true });
  const policies = history.prepare("SELECT connection, revision, enabled, days FROM policy").all();
  const empty = history.prepare("SELECT (SELECT count(*) FROM entry) AS entries, (SELECT count(*) FROM template) AS templates").get();
  history.close();
  if (policies.length !== 1 || policies[0].connection !== owner.connection_id || policies[0].revision !== owner.revision
      || policies[0].enabled !== 0 || policies[0].days !== 7 || empty.entries !== 0 || empty.templates !== 0)
    throw new Error("The final private store did not clear and disable the original connection revision.");
  if (estimates.length !== 2 || estimates.map(row => row.state).join(",") !== "completed,failed"
      || estimates.some(row => row.session_id !== owner.session_id || row.connection_id !== owner.connection_id
                           || row.revision !== owner.revision))
    throw new Error("The two estimate receipts did not belong to the original SQL editor.");
  for (const record of estimates) {
    const events = db.prepare("SELECT state,affected_rows FROM event WHERE operation_id=? ORDER BY rowid").all(record.id);
    if (events.map(item => item.state).join(",") !== "queued,running," + record.state
        || events.some(item => item.affected_rows !== null))
      throw new Error("The estimate audit recorded unexpected events or affected rows.");
  }
  const directory = process.env.DATASTRATUM_STATE_DIR;
  const privateDrafts = new DatabaseSync(join(directory, "private-drafts.sqlite"), { readOnly: true });
  if (privateDrafts.prepare("SELECT count(*) AS count FROM draft").get().count !== 0)
    throw new Error("Removing the restored private draft did not empty the local store.");
  privateDrafts.close();
  for (const file of readdirSync(directory).filter(name => /^(activity|private-drafts|query-history)\.sqlite(?:-(?:wal|shm|journal))?$/.test(name))) {
    const bytes = readFileSync(join(directory, file));
    for (const marker of ["private-draft-note-68", "private-draft-edit-72", "9007199254740993.0700"]) {
      if (bytes.includes(Buffer.from(marker))) throw new Error("Private draft source or a bound value remained in " + file);
    }
  }
  console.log("Confirmed removal of the private draft and verified its source and bound value were absent from all three local stores.");
  for (const file of readdirSync(directory).filter(name => /^activity\.sqlite(?:-(?:wal|shm|journal))?$/.test(name))) {
    const contents = readFileSync(join(directory, file));
    for (const word of ["ds-estimate-private-selection", "ds-estimate-private-invalid", "unselected-estimate-marker"]) {
      if (contents.includes(Buffer.from(word))) throw new Error("The estimate SQL or supplied value appeared in activity storage.");
    }
  }
  console.log("Verified separate completed and failed estimates on the same SQL session, with zero affected-row events and no submitted values in the journal.");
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
// Both normal paths reconnect after restart; the session fixture also reads builder metadata on the existing Data tab.
const metadataSessions = { launcher: 1, device: 2, session: 3 }[process.argv[2]];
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
