import { useEffect, useId, useRef, useState, type FocusEvent } from "react";
import type { McpAccessGrant, McpAssistantSummary, McpClient, McpClientsState, McpInbox, McpPersistentAccess } from "../../../packages/contracts/src/index";
import { LoadedSearch, matchesLoaded } from "./loaded-search";
import { expiryLabel } from "./ai-access-duration";
import { live, paired } from "./ai-integration-prompts";
import { catalogText } from "./catalog-identifier";
import "./ai-assistants.css";

const text = (value: string) => catalogText(value).text;
const capabilityNames: Record<string, string> = { schema: "Schema", monitoring: "Monitoring", navigate: "Navigation", propose: "Proposals" };

// An assistant is the app the operator installed, such as Codex. Several
// transport sessions can belong to one assistant. A verified client key
// identifies it across sessions, and so does the trust it signed in with;
// otherwise its label groups the sessions. A label never joins a signed-in
// assistant: one that only uses the same name has its own card.
export type Assistant = {
  key: string;
  label: string;
  // Set only for sessions that the host reports as signed in under this trust.
  trustId?: string;
  registrations: McpClient[];
  sessions: McpClient[];
  summaries: McpAssistantSummary[];
  primary: McpClient;
  verified: boolean;
  paused: boolean;
  // Clients that Pause applies to: each live session, and each remembered
  // assistant, which the host can pause while it is disconnected.
  pauseTargets: string[];
  // Databases approved until revoked, available again when it reconnects.
  rememberedScopes: string[];
  grants: McpAccessGrant[];
  persistent: McpPersistentAccess[];
  databases: string[];
  permissions: string[];
  sharing: string;
  lastActivity?: string;
};

function activeSql(summary: McpAssistantSummary, grant: McpAccessGrant) {
  const sql = summary.sql.find(item => item.id === grant.sqlGrantId);
  return !!sql && sql.status === "active" && live(sql.expiresAt);
}

// The latest time per client id prefix in the host's recent activity (the
// last 48 journal events, each "<UTC time> · Client <first 8 characters of
// the id> · …"). A prefix counts only if exactly one known client has it.
function lastSeen(state: McpClientsState) {
  const owners = new Map<string, number>();
  for (const c of state.clients) owners.set(c.id.slice(0, 8), (owners.get(c.id.slice(0, 8)) ?? 0) + 1);
  const latest = new Map<string, string>();
  for (const line of state.activity) {
    const m = eventLine.exec(line);
    if (!m || owners.get(m[2]) !== 1 || !Number.isFinite(Date.parse(m[1]))) continue;
    const seen = latest.get(m[2]);
    if (!seen || Date.parse(m[1]) > Date.parse(seen)) latest.set(m[2], m[1]);
  }
  return latest;
}

export function assistantsFrom(state: McpClientsState, inbox?: McpInbox): Assistant[] {
  const seen = lastSeen(state);
  const byKey = new Map<string, McpClient[]>();
  for (const client of state.clients) {
    const key = client.signedIn ? "trust:" + client.signedIn.trustId : client.clientKeyFingerprint ? "key:" + client.clientKeyFingerprint : "label:" + client.label;
    byKey.set(key, [...byKey.get(key) ?? [], client]);
  }
  const assistants = [...byKey].map(([key, registrations]) => {
    const ids = new Set(registrations.map(c => c.id));
    const sessions = registrations.filter(paired);
    const summaries = (inbox?.clients ?? []).filter(s => ids.has(s.clientId) && sessions.some(c => c.id === s.clientId));
    const grants = summaries.flatMap(s => s.access.filter(g => g.clientId === s.clientId && live(g.expiresAt)));
    const databases = new Set(grants.map(g => text(g.scope.connectionName) + " / " + text(g.scope.database)));
    const permissions = new Set<string>();
    const sharing = new Set<boolean>();
    for (const summary of summaries) for (const grant of grants.filter(g => g.clientId === summary.clientId)) {
      for (const cap of grant.options.capabilities) if (cap !== "sql") permissions.add(capabilityNames[cap] ?? text(cap));
      if (activeSql(summary, grant)) {
        if (grant.options.permissions?.sql !== "block") permissions.add("Read-only SQL");
        sharing.add(grant.options.automaticRelease);
      }
    }
    for (const client of sessions) if (client.grant && client.status === "active" && live(client.grant.expiresAt)) {
      permissions.add("Table metadata");
      databases.add(text(client.grant.connectionName) + " / " + text(client.grant.database));
    }
    const remembered = (state.persistent ?? []).filter(item => ids.has(item.clientId));
    const pauseState = new Map(summaries.map(s => [s.clientId, s.paused]));
    for (const item of remembered) if (!pauseState.has(item.clientId)) pauseState.set(item.clientId, item.paused);
    const times = registrations.map(c => seen.get(c.id.slice(0, 8)))
      .filter((t): t is string => !!t).sort((x, y) => Date.parse(x) - Date.parse(y));
    return {
      key, trustId: registrations[0].signedIn?.trustId, registrations, sessions, summaries, grants, label: registrations[registrations.length - 1].label,
      primary: sessions[sessions.length - 1] ?? registrations[registrations.length - 1],
      verified: registrations.some(c => !!c.clientKeyFingerprint),
      paused: pauseState.size > 0 && [...pauseState.values()].every(Boolean),
      pauseTargets: [...pauseState.keys()],
      persistent: remembered,
      rememberedScopes: [...new Set(remembered.flatMap(item => {
        const server = text(item.connectionName);
        if (item.future) return [server + " / all user databases"];
        const names = item.database !== null ? [item.database] : item.databases;
        return names.length ? names.map(db => server + " / " + text(db)) : [server];
      }))],
      databases: [...databases], permissions: [...permissions],
      sharing: !sharing.size ? "No SQL results" : sharing.size > 1 ? "Depends on the database"
        : sharing.has(true) ? "Sent automatically within limits" : "Held for your review",
      lastActivity: times[times.length - 1],
    };
  });
  return assistants;
}

// Cards keep their place under the pointer. The host lists clients by id,
// so the order is kept here: the assistants present when the list opens are
// ordered by name once, and every later arrival is added at the end. While
// the pointer or keyboard focus is in the list, an assistant that leaves the
// host's list stays as an ended placeholder until both have left.
export function useSteadyAssistants(assistants: Assistant[]) {
  const rank = useRef(new Map<string, number>());
  const last = useRef<{ assistant: Assistant; ended: boolean }[]>([]);
  const inside = useRef({ pointer: false, focus: false });
  const list = useRef<HTMLElement>(null);
  const [holding, setHolding] = useState(false);
  const fresh = assistants.filter(a => !rank.current.has(a.key));
  if (!rank.current.size) fresh.sort((a, b) => text(a.label).localeCompare(text(b.label)));
  for (const a of fresh) rank.current.set(a.key, rank.current.size);
  const present = new Set(assistants.map(a => a.key));
  const kept = holding ? last.current.filter(item => !present.has(item.assistant.key)).map(item => ({ assistant: item.assistant, ended: true })) : [];
  const cards = [...assistants.map(assistant => ({ assistant, ended: false })), ...kept]
    .sort((x, y) => rank.current.get(x.assistant.key)! - rank.current.get(y.assistant.key)!);
  last.current = cards;
  const update = () => {
    // A focused button that becomes disabled can lose the focus without a blur
    // event, so a remembered focus counts only while it is still in the list.
    if (!list.current?.contains(document.activeElement)) inside.current.focus = false;
    setHolding(inside.current.pointer || inside.current.focus);
  };
  useEffect(() => { if (holding) update(); });
  const hold = {
    ref: list,
    onPointerEnter: () => { inside.current.pointer = true; update(); },
    onPointerLeave: () => { inside.current.pointer = false; update(); },
    onFocus: () => { inside.current.focus = true; update(); },
    onBlur: (event: FocusEvent<HTMLElement>) => {
      if (!event.currentTarget.contains(event.relatedTarget as Node | null)) { inside.current.focus = false; update(); }
    },
  };
  return { cards, hold };
}

export function forgettable(a: Assistant) {
  return a.registrations.some(c => ["active", "paired"].includes(c.status)) || a.persistent.length > 0;
}

function sessionStatus(c: McpClient) {
  return paired(c) ? "Connected" : c.status === "revoked" ? "Access revoked" : c.status === "expired" ? "Grant expired" : "Ended";
}

// A label that takes the space of the longest of its alternatives, so a
// button keeps its width, and the row its wrapping, when the label changes.
function Steady({ shown, others }: { shown: React.ReactNode; others: React.ReactNode[] }) {
  return <span className="ai-steady"><span>{shown}</span>{others.map((other, i) => <span key={i} aria-hidden="true">{other}</span>)}</span>;
}

export function AssistantCard({ assistant: a, trust, busy, manage, pause, forget, ended = false }: {
  assistant: Assistant; trust: string; busy: boolean; manage: (id: string) => void;
  pause: (a: Assistant, paused: boolean) => void; forget: (a: Assistant) => void;
  // A placeholder for an assistant that left the list under the pointer.
  ended?: boolean;
}) {
  const heading = useId(), list = useId();
  const [showSessions, setShowSessions] = useState(false);
  const name = text(a.label);
  const connection = ended ? "Ended" : a.paused ? "Paused" : a.sessions.length ? "Connected" : "Offline";
  const off = busy || ended;
  return <article className="ai-assistant" aria-labelledby={heading} data-ended={ended || undefined}>
    <header>
      <h3 id={heading} tabIndex={-1}><bdi>{name}</bdi></h3>
      <span className="ai-access-tag" data-live={connection === "Connected"}>{connection}</span>
    </header>
    <dl className="ai-assistant-facts">
      {/* The tag says Connected or Offline; this row only counts, so it fits one line either way. */}
      <div><dt>Active sessions</dt><dd>{a.sessions.length ? a.sessions.length : "None"}</dd></div>
      <div><dt>Databases</dt><dd>{a.databases.length ? a.databases.map(d => <bdi key={d}>{d}</bdi>) : a.sessions.length ? "None shared" : "None while offline"}</dd></div>
      <div><dt>Permissions</dt><dd>{a.permissions.length ? a.permissions.join(" · ") : "None"}</dd></div>
      {/* The same rows whether connected or not, so cards never move. */}
      {a.trustId ? <div><dt>Trust</dt><dd>{trust}<small>Connects without a code. Each session starts without database access.</small></dd></div> :
      <div><dt>Remembered access</dt><dd>{a.rememberedScopes.length ? <>{a.rememberedScopes.map(d => <bdi key={d}>{d}</bdi>)}
        {/* One sentence whether connected or offline, so the card keeps its height. */}
        {(() => {
          const resumes = <>Resumes without asking you when <bdi>{name}</bdi> reconnects with its saved key. Pause or Forget to stop that.</>;
          const stays = <>Paused. It stays paused when <bdi>{name}</bdi> reconnects with its saved key. Resume or Forget to change that.</>;
          return <small><Steady shown={a.paused ? stays : resumes} others={[a.paused ? resumes : stays]}/></small>;
        })()}</>
        : "None"}</dd></div>}
      <div><dt>Result sharing</dt><dd>{a.sharing}</dd></div>
      <div><dt>Last activity</dt><dd>{a.lastActivity ? <time dateTime={a.lastActivity}>{when(a.lastActivity)}</time> : "None in recent activity"}</dd></div>
    </dl>
    <div className="ai-buttons">
      {/* Every button is always present, so the row never rewraps. */}
      <button type="button" className="mcp-primary" disabled={off} aria-label={`${a.label} · Manage permissions`} onClick={() => manage(a.primary.id)}>Manage permissions</button>
      <button type="button" disabled={off} aria-expanded={showSessions} aria-controls={list} onClick={() => setShowSessions(v => !v)}>View sessions</button>
      <button type="button" disabled={off || !a.pauseTargets.length} onClick={() => pause(a, !a.paused)}>
        <Steady shown={a.paused ? "Resume access" : "Pause access"} others={[a.paused ? "Pause access" : "Resume access"]}/></button>
      <button type="button" disabled={off || !forgettable(a)} onClick={() => forget(a)}>{a.trustId ? "Revoke trust…" : "Forget assistant…"}</button>
    </div>
    <ul className="ai-assistant-sessions" id={list} hidden={!showSessions} aria-label="Sessions">
      {[...a.registrations].reverse().map(c => <li key={c.id}>
        <span>Session …{text(c.keyFingerprint.slice(-6))} · {sessionStatus(c)}</span>
        <button type="button" disabled={busy} aria-label={`Manage session …${text(c.keyFingerprint.slice(-6))}`} onClick={() => manage(c.id)}>Manage</button>
      </li>)}
    </ul>
  </article>;
}

// The host records each event as one line:
// "<UTC time> · Client <id prefix> · <what happened>[ · Grant <id prefix> · …]".
// Before them it may report what retention removed and a total for each
// grant. Name the assistant and the database, show when, and say the rest in
// plain words. A line in another form is shown as it is.
const eventLine = /^(\S+) · Client (\S+) · (.+?)(?: · (.*))?$/;
const retentionLine = /^Retention removed (\d+) earlier activity row\(s\) and (\d+) SQL journal row\(s\), older than (\d+) days or beyond (.+?)\./;
const totalLine = /^Summary · Grant (\S+) · Client (\S+) · (\d+) disclosure\(s\) · (\d+) row\(s\) · (\d+) bytes · first (\S+) · last (\S+)$/;
type ActivityEntry = { what: string; who?: string; where?: string; details: string[]; at?: string; raw?: string };
type ActivityTotal = { who: string; where: string; shares: number; rows: number; bytes: number; first?: string; last?: string };
type Retention = { events: number; sql: number; days: number; limit: string };

const count = (n: number, one: string, many: string) => `${n.toLocaleString()} ${n === 1 ? one : many}`;
function size(bytes: number) {
  if (bytes < 1024) return count(bytes, "byte", "bytes");
  const [value, unit] = bytes < 1024 * 1024 ? [bytes / 1024, "KB"] : [bytes / 1024 / 1024, "MB"];
  return `${value.toLocaleString([], { maximumFractionDigits: 1 })} ${unit}`;
}
const validTime = (t: string) => Number.isFinite(Date.parse(t)) ? t : undefined;

export function activityFrom(state: McpClientsState, inbox?: McpInbox) {
  const labels = new Map<string, string>();
  for (const c of state.clients) labels.set(c.id, c.label);
  for (const s of inbox?.clients ?? []) labels.set(s.clientId, s.clientLabel);
  const grants = (inbox?.clients ?? []).flatMap(s => s.access);
  const unique = <T,>(items: T[]) => items.length === 1 ? items[0] : undefined;
  const who = (client: string) => {
    const label = unique([...labels].filter(([id]) => id.startsWith(client)).map(([, label]) => label));
    return label ? text(label) : "An assistant that is no longer listed";
  };
  const where = (grantId: string) => {
    const grant = unique(grants.filter(g => g.id.startsWith(grantId)));
    return grant ? text(grant.scope.connectionName) + " / " + text(grant.scope.database) : undefined;
  };
  let retention: Retention | undefined;
  const totals: ActivityTotal[] = [], entries: ActivityEntry[] = [];
  for (const line of state.activity) {
    const kept = retentionLine.exec(line);
    if (kept) { retention = { events: +kept[1], sql: +kept[2], days: +kept[3], limit: kept[4] }; continue; }
    const total = totalLine.exec(line);
    if (total) {
      totals.push({ who: who(total[2]), where: where(total[1]) ?? "Access that has ended", shares: +total[3], rows: +total[4], bytes: +total[5],
        first: validTime(total[6]), last: validTime(total[7]) });
      continue;
    }
    const m = eventLine.exec(line);
    if (!m) { entries.push({ what: text(line), details: [], raw: line }); continue; }
    const [, time, client, what, rest = ""] = m;
    const parts = rest ? rest.split(" · ") : [];
    const grantId = parts.find(p => p.startsWith("Grant "))?.slice(6);
    const details = parts.flatMap(p => {
      const n = /^(\d+) (column\(s\)|row\(s\)|bytes)$/.exec(p);
      if (!n) return [];
      return [n[2] === "bytes" ? size(+n[1]) : n[2] === "row(s)" ? count(+n[1], "row", "rows") : count(+n[1], "column", "columns")];
    });
    entries.push({ what: text(what), details, who: who(client), where: grantId ? where(grantId) : undefined, at: validTime(time) });
  }
  return { retention, totals, entries };
}

function when(at: string) {
  const date = new Date(at), today = new Date().toDateString() === date.toDateString();
  return today ? date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
    : date.toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
}
function span(first?: string, last?: string) {
  const day = (t: string) => new Date(t).toLocaleDateString([], { month: "short", day: "numeric" });
  if (!first || !last) return first ? "Since " + day(first) : last ? "Until " + day(last) : "";
  return day(first) === day(last) ? day(last) : `${day(first)} to ${day(last)}`;
}

export function RecentActivity({ state, inbox }: { state: McpClientsState; inbox?: McpInbox }) {
  const [all, setAll] = useState(false);
  const { retention, totals, entries } = activityFrom(state, inbox);
  const shown = (all ? entries : entries.slice(-5)).reverse();
  return <section className="mcp-card"><header><h2>Recent activity</h2></header><div className="mcp-section">
    {entries.length ? <ol className="ai-events">{shown.map((e, i) => <li key={i}>
      {e.raw !== undefined ? e.what : <>
        <span className="ai-event-head"><strong>{e.what}</strong>{e.at && <time dateTime={e.at}>{when(e.at)}</time>}</span>
        <small><bdi>{e.who}</bdi>{e.where && <> · <bdi>{e.where}</bdi></>}{e.details.map(d => " · " + d).join("")}</small>
      </>}
    </li>)}</ol> : <p>No activity recorded yet.</p>}
    {entries.length > 5 && <button type="button" aria-expanded={all} onClick={() => setAll(!all)}>{all ? "Show latest five" : "Show all activity (" + entries.length + ")"}</button>}
    {totals.length > 0 && <>
      <h3 className="ai-events-title">What each assistant received</h3>
      <ul className="ai-events" aria-label="What each assistant received">{totals.map((t, i) => <li key={i}>
        <span className="ai-event-head"><strong><bdi>{t.who}</bdi></strong><span>{span(t.first, t.last)}</span></span>
        <small><bdi>{t.where}</bdi> · Shared {count(t.shares, "time", "times")} · {count(t.rows, "row", "rows")} · {size(t.bytes)}</small>
      </li>)}</ul>
    </>}
    {retention && <p className="ai-events-note">History older than {retention.days} days, or beyond {retention.limit}, was removed:{" "}
      {count(retention.events, "event", "events")} and {count(retention.sql, "SQL result record", "SQL result records")}.
      {totals.length > 0 ? " The totals above still include them." : ""}</p>}
  </div></section>;
}

export function DatabaseGrants({ assistants, busy, manage }: { assistants: Assistant[]; busy: boolean; manage: (id: string) => void }) {
  const rows = assistants.flatMap(a => a.grants.map(g => ({ a, g, summary: a.summaries.find(s => s.clientId === g.clientId) })));
  const [query, setQuery] = useState("");
  const visible = query.trim() ? rows.filter(({ a, g }) =>
    matchesLoaded([a.label, g.scope.connectionName, g.scope.database].map(text).join(" "), query)) : rows;
  return <section className="mcp-card" aria-labelledby="ai-grants-heading">
    <header><h2 id="ai-grants-heading">Database grants · {rows.length}</h2></header>
    {(rows.length > 5 || (rows.length > 0 && query)) && <LoadedSearch label="Find database grants"
      placeholder="Assistant, connection or database" value={query} count={visible.length}
      total={rows.length} disabled={busy} change={setQuery}/>}
    {rows.length ? <ul className="ai-grant-list">{visible.map(({ a, g, summary }) => {
      const target = text(g.scope.connectionName) + " / " + text(g.scope.database);
      const sql = summary && activeSql(summary, g);
      return <li key={g.id}>
        <div><strong><bdi>{target}</bdi></strong>
          <small><bdi>{text(a.label)}</bdi> · {[...g.options.capabilities.filter(c => c !== "sql").map(c => capabilityNames[c] ?? text(c)),
            ...(sql ? ["Read-only SQL"] : [])].join(" · ") || "No active permissions"}</small>
          <small>{sql ? (g.options.automaticRelease ? "Results sent automatically within limits" : "Results held for your review") + " · " : ""}{expiryLabel(g.expiresAt, g.options.minutes)}</small></div>
        <button type="button" disabled={busy} aria-label={`Manage ${target} for ${a.label}`} onClick={() => manage(g.clientId)}>Manage</button>
      </li>;
    })}</ul> : <p className="mcp-section">No database is shared with an assistant.</p>}
  </section>;
}

export function ActiveSessions({ state, busy, manage, status }: {
  state: McpClientsState; busy: boolean; manage: (id: string) => void; status: (c: McpClient) => string;
}) {
  const sessions = state.clients.filter(paired);
  return <section className="mcp-card" aria-labelledby="ai-sessions-heading">
    <header><h2 id="ai-sessions-heading">Active sessions · {sessions.length}</h2></header>
    {sessions.length ? <ul className="ai-grant-list">{sessions.map(c => <li key={c.id}>
      <div><strong><bdi>{text(c.label)}</bdi></strong><small>Session …{text(c.keyFingerprint.slice(-6))} · {status(c)}</small></div>
      <button type="button" disabled={busy} aria-label={`Manage session …${text(c.keyFingerprint.slice(-6))}`} onClick={() => manage(c.id)}>Manage</button>
    </li>)}</ul> : <p className="mcp-section">No assistant session is connected. A session starts when an assistant asks DataStratum for data.</p>}
  </section>;
}
