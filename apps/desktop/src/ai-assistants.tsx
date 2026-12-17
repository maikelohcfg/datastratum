import { useId, useState } from "react";
import type { McpAccessGrant, McpAssistantSummary, McpClient, McpClientsState, McpInbox, McpPersistentAccess } from "../../../packages/contracts/src/index";
import { expiryLabel } from "./ai-access-duration";
import { live, paired } from "./ai-integration-prompts";
import { catalogText } from "./catalog-identifier";
import "./ai-assistants.css";

const text = (value: string) => catalogText(value).text;
const capabilityNames: Record<string, string> = { schema: "Schema", monitoring: "Monitoring", navigate: "Navigation", propose: "Proposals" };

// An assistant is the app the operator installed, such as Codex. Several
// transport sessions can belong to one assistant. A verified client key
// identifies it across sessions; otherwise its label groups the sessions.
export type Assistant = {
  key: string;
  label: string;
  registrations: McpClient[];
  sessions: McpClient[];
  summaries: McpAssistantSummary[];
  primary: McpClient;
  verified: boolean;
  paused: boolean;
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

export function assistantsFrom(state: McpClientsState, inbox?: McpInbox): Assistant[] {
  const byKey = new Map<string, McpClient[]>();
  for (const client of state.clients) {
    const key = client.clientKeyFingerprint ? "key:" + client.clientKeyFingerprint : "label:" + client.label;
    byKey.set(key, [...byKey.get(key) ?? [], client]);
  }
  return [...byKey].map(([key, registrations]) => {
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
    const times = summaries.map(s => (s as { lastActivityAt?: unknown }).lastActivityAt)
      .filter((t): t is string => typeof t === "string" && Number.isFinite(Date.parse(t))).sort();
    return {
      key, registrations, sessions, summaries, grants, label: registrations[registrations.length - 1].label,
      primary: sessions[sessions.length - 1] ?? registrations[registrations.length - 1],
      verified: registrations.some(c => !!c.clientKeyFingerprint),
      paused: !!summaries.length && summaries.every(s => s.paused),
      persistent: (state.persistent ?? []).filter(item => ids.has(item.clientId)),
      databases: [...databases], permissions: [...permissions],
      sharing: !sharing.size ? "No SQL results" : sharing.size > 1 ? "Depends on the database"
        : sharing.has(true) ? "Sent automatically within limits" : "Held for your review",
      lastActivity: times[times.length - 1],
    };
  }).sort((a, b) => Number(b.sessions.length > 0) - Number(a.sessions.length > 0));
}

export function forgettable(a: Assistant) {
  return a.registrations.some(c => ["active", "paired"].includes(c.status)) || a.persistent.length > 0;
}

function sessionStatus(c: McpClient) {
  return paired(c) ? "Connected" : c.status === "revoked" ? "Access revoked" : c.status === "expired" ? "Grant expired" : "Ended";
}

export function AssistantCard({ assistant: a, busy, manage, pause, forget }: {
  assistant: Assistant; busy: boolean; manage: (id: string) => void;
  pause: (a: Assistant, paused: boolean) => void; forget: (a: Assistant) => void;
}) {
  const heading = useId(), list = useId();
  const [showSessions, setShowSessions] = useState(false);
  const name = text(a.label);
  const connection = a.paused ? "Paused" : a.sessions.length ? "Connected" : "Offline";
  return <article className="ai-assistant" aria-labelledby={heading}>
    <header>
      <h3 id={heading}><bdi>{name}</bdi></h3>
      <span className="ai-access-tag" data-live={connection === "Connected"}>{connection}</span>
    </header>
    <dl className="ai-assistant-facts">
      <div><dt>Connection</dt><dd>{a.sessions.length ? `Connected · ${a.sessions.length} active ${a.sessions.length === 1 ? "session" : "sessions"}` : "Offline · No active sessions"}</dd></div>
      <div><dt>Databases</dt><dd>{a.databases.length ? a.databases.map(d => <bdi key={d}>{d}</bdi>) : a.sessions.length ? "None shared" : "None while offline"}</dd></div>
      <div><dt>Permissions</dt><dd>{a.permissions.length ? a.permissions.join(" · ") : "None"}</dd></div>
      <div><dt>Result sharing</dt><dd>{a.sharing}</dd></div>
      {a.lastActivity && <div><dt>Last activity</dt><dd><time dateTime={a.lastActivity}>{new Date(a.lastActivity).toLocaleString()}</time></dd></div>}
    </dl>
    <div className="ai-buttons">
      <button type="button" className="mcp-primary" disabled={busy} aria-label={`${a.label} · Manage permissions`} onClick={() => manage(a.primary.id)}>Manage permissions</button>
      <button type="button" disabled={busy} aria-expanded={showSessions} aria-controls={list} onClick={() => setShowSessions(v => !v)}>View sessions</button>
      {a.summaries.length > 0 && <button type="button" disabled={busy} onClick={() => pause(a, !a.paused)}>{a.paused ? "Resume access" : "Pause access"}</button>}
      {forgettable(a) && <button type="button" disabled={busy} onClick={() => forget(a)}>Forget assistant…</button>}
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
// Name the assistant and the database it concerns, and show when. A line in
// another form is shown as it is.
const eventLine = /^(\S+) · Client (\S+) · (.+?)(?: · (.*))?$/;
type ActivityEntry = { what: string; who?: string; where?: string; details: string[]; at?: string; raw?: string };

export function activityEntries(state: McpClientsState, inbox?: McpInbox): ActivityEntry[] {
  const labels = new Map<string, string>();
  for (const c of state.clients) labels.set(c.id, c.label);
  for (const s of inbox?.clients ?? []) labels.set(s.clientId, s.clientLabel);
  const grants = (inbox?.clients ?? []).flatMap(s => s.access);
  const unique = <T,>(items: T[]) => items.length === 1 ? items[0] : undefined;
  return state.activity.map(line => {
    const m = eventLine.exec(line);
    if (!m) return { what: text(line), details: [], raw: line };
    const [, time, client, what, rest = ""] = m;
    const who = unique([...labels].filter(([id]) => id.startsWith(client)).map(([, label]) => label));
    const parts = rest ? rest.split(" · ") : [];
    const grantId = parts.find(p => p.startsWith("Grant "))?.slice(6);
    const grant = grantId ? unique(grants.filter(g => g.id.startsWith(grantId))) : undefined;
    const details = parts.filter(p => /^\d+ (column\(s\)|row\(s\)|bytes)$/.test(p))
      .map(p => p.replace("column(s)", Number.parseInt(p) === 1 ? "column" : "columns").replace("row(s)", Number.parseInt(p) === 1 ? "row" : "rows"));
    return {
      what: text(what), details,
      who: who ? text(who) : "Client " + text(client),
      where: grant ? text(grant.scope.connectionName) + " / " + text(grant.scope.database) : undefined,
      at: Number.isFinite(Date.parse(time)) ? time : undefined,
    };
  });
}

function when(at: string) {
  const date = new Date(at), today = new Date().toDateString() === date.toDateString();
  return today ? date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
    : date.toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
}

export function RecentActivity({ state, inbox }: { state: McpClientsState; inbox?: McpInbox }) {
  const [all, setAll] = useState(false);
  const entries = activityEntries(state, inbox);
  const shown = (all ? entries : entries.slice(-5)).reverse();
  return <section className="mcp-card"><header><h2>Recent activity</h2></header><div className="mcp-section">
    {entries.length ? <ol className="ai-events">{shown.map((e, i) => <li key={i}>
      {e.raw !== undefined ? e.what : <>
        <span className="ai-event-head"><strong>{e.what}</strong>{e.at && <time dateTime={e.at}>{when(e.at)}</time>}</span>
        <small><bdi>{e.who}</bdi>{e.where && <> · <bdi>{e.where}</bdi></>}{e.details.map(d => " · " + d).join("")}</small>
      </>}
    </li>)}</ol> : <p>No activity recorded yet.</p>}
    {entries.length > 5 && <button type="button" aria-expanded={all} onClick={() => setAll(!all)}>{all ? "Show latest five" : "Show all activity (" + entries.length + ")"}</button>}
  </div></section>;
}

export function DatabaseGrants({ assistants, busy, manage }: { assistants: Assistant[]; busy: boolean; manage: (id: string) => void }) {
  const rows = assistants.flatMap(a => a.grants.map(g => ({ a, g, summary: a.summaries.find(s => s.clientId === g.clientId) })));
  return <section className="mcp-card" aria-labelledby="ai-grants-heading">
    <header><h2 id="ai-grants-heading">Database grants · {rows.length}</h2></header>
    {rows.length ? <ul className="ai-grant-list">{rows.map(({ a, g, summary }) => {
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
