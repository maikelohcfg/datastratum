import { useContext, useLayoutEffect, useRef, useState } from "react";
import type {
  McpAccessProfile, McpAccessReview, McpAccessScope, McpProfileEntry, McpSetReview,
} from "../../../packages/contracts/src/index";
import {durationLabel} from "./ai-access-duration";
import { AiAccessConnections } from "./ai-access-connections";
import { aiAccessNative, accessSetNative } from "./ai-access-native";
import { accessError, AccessTarget, AccessWarnings, MetadataScope, SqlDatabaseBoundary, SqlReleasePolicy } from "./ai-access-review";
import { ServerSummary, sqlBlocked } from "./ai-access-server-review";
import { databaseModes } from "./ai-access-selection";
import { PolicySummary } from "./ai-permissions-editor";
import type { DatabaseSource } from "./explorer";
import { text } from "./mcp-grant-review";
import { kib } from "./mcp-sql-native";
import { invoke } from "./native";

// A profile contains preferences only. Each item uses the same native
// inspection, live review ID and final permission checks as a new grant.
type Checked = { source: DatabaseSource } & (
  { kind: "one"; review: McpAccessReview } |
  { kind: "set"; review: McpSetReview; systems: Set<string> }
);
type Props = {
  clientId: string;
  clientLabel: string;
  canPersist: boolean;
  profile: McpAccessProfile;
  close: () => void;
  granted: () => void;
  onIssuing?: (issuing: boolean) => void;
};

function verifyScope(entry: McpProfileEntry, scope: McpAccessScope) {
  if (entry.connectionId !== scope.connectionId || entry.connectionRevision !== scope.connectionRevision
    || entry.connectionName !== scope.connectionName || entry.engine !== scope.engine || entry.environment !== scope.environment
    || (entry.database !== null && entry.database !== scope.database)) {
    throw Error("The connection, environment or database changed. Choose database access again.");
  }
}

async function inspect(entry: McpProfileEntry, clientId: string, source: DatabaseSource): Promise<Checked> {
  const target = { workspaceId: source.workspace, sessionId: source.target.sessionId };
  if (entry.selection) {
    const scope = await accessSetNative.inspect(clientId, target);
    verifyScope(entry, scope.server);
    const review = await accessSetNative.review(scope, entry.selection);
    const systems = new Set(scope.databases.filter(db => db.system).map(db => db.name));
    return { kind: "set", source, review, systems };
  }
  if (!entry.options || !entry.database) throw Error("Choose a saved database before sharing access.");
  const scope = await aiAccessNative.inspect(clientId, target);
  verifyScope(entry, scope);
  const review = await aiAccessNative.review(scope, entry.options);
  return { kind: "one", source, review };
}

function ReviewedItem({ item }: { item: Checked }) {
  if (item.kind === "set") return <section className="mcp-card">
    <header><h2>Database set · {durationLabel(item.review.selection.defaults.minutes)}</h2></header>
    <ServerSummary review={item.review} systems={item.systems}/>
  </section>;
  const { scope, options, sql, warnings, operations } = item.review;
  return <section className="mcp-card">
    <header><h2><bdi>{text(scope.database)}</bdi> · {durationLabel(options.minutes)}</h2></header>
    <div className="mcp-section ai-access-summary">
      <AccessTarget scope={scope}/>
      <PolicySummary permissions={options.permissions}/>
      <MetadataScope options={options} scope={scope}/>
      <details open={!options.permissions}><summary>Permitted operations</summary><code>{operations.map(text).join(", ")}</code></details>
      {sql && !sql.grantable && scope.environment==="production" && !scope.productionEnabled && <p role="alert">Enable production SQL on this saved connection, then review these preferences again.</p>}
      {sql && <div className="mcp-disclosure">
        <h3>Read-only SQL</h3>
        <p>Login <code>{text(sql.identity.login)}</code> · Role <code>{text(sql.identity.role)}</code></p>
        <p>{options.caps.maxRows} rows · {kib(options.caps.maxBytes)} · {options.caps.timeoutSeconds} seconds per statement</p>
        <SqlDatabaseBoundary engine={scope.engine} identity={sql.identity}/><SqlReleasePolicy automatic={options.automaticRelease}/>
        {!!sql.identity.writePrivileges.length && <p>Database write privileges · {sql.identity.writePrivileges.map(text).join(", ")}</p>}
      </div>}
      <AccessWarnings warnings={[...scope.warnings, ...warnings, ...sql?.warnings ?? []]}/>
    </div>
  </section>;
}

export function SavedAccessReview({ clientId, clientLabel, canPersist, profile, close, granted, onIssuing }: Props) {
  const connections = useContext(AiAccessConnections);
  const current = useRef(connections);
  current.current = connections;
  const alive = useRef(false);
  const working = useRef(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const [items, setItems] = useState<Checked[]>([]);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [uncertain, setUncertain] = useState(false);
  const unsupportedDuration = !canPersist && profile.entries.some(entry=>(entry.options?.minutes ?? entry.selection?.defaults.minutes)==="persistent");
  const [future, setFuture] = useState(false);
  const saved = (entry: McpProfileEntry) => current.current?.saved?.find(p => p.id === entry.connectionId && p.revision === entry.connectionRevision);
  const missing = profile.entries.some(entry => !saved(entry));
  const expired = items.some(item => !connections?.current?.(item.source));
  const hasFuture = items.some(item => item.kind === "set" && item.review.selection.mode === "future");
  const roles = [...new Set(items.flatMap(item=>(item.kind==="set" ? item.review.members : [item.review]).flatMap(member=>member.sql ? [member.sql.identity.role || member.sql.identity.login] : [])))];
  const elevated = (member:McpAccessReview) => !!member.sql && (member.sql.identity.canWrite || member.sql.identity.superuser || member.sql.identity.readsOtherSessions);
  const writable = items.some(item=>item.kind==="set" ? item.review.members.some(elevated) : elevated(item.review));
  const blocked = items.some(item => item.kind === "set"
    ? item.review.members.some(sqlBlocked)
    : sqlBlocked(item.review));
  const ready = !!items.length && !busy && !uncertain && !missing && !expired && !blocked
    && !connections?.disconnecting && !unsupportedDuration && (!hasFuture || future);

  useLayoutEffect(() => {
    alive.current = true;
    heading.current?.focus();
    return () => { alive.current = false; };
  }, [items]);

  async function checkProfile() {
    const profiles = await invoke<McpAccessProfile[]>("mcp_preferences_list");
    const refreshed = profiles.find(p => p.id === profile.id);
    if (!refreshed || JSON.stringify(refreshed) !== JSON.stringify(profile) || !profile.entries.length) {
      throw Error("These saved preferences changed. Return to the client and choose them again.");
    }
  }

  async function prepare() {
    if (working.current || missing || unsupportedDuration || uncertain) return;
    working.current = true;
    setError("");
    setFuture(false);
    setBusy("Checking saved preferences…");
    try {
      await checkProfile();
      const reviews: Checked[] = [];
      for (const entry of profile.entries) {
        if (!alive.current) return;
        const p = saved(entry);
        if (!p || current.current?.disconnecting) throw Error("The saved connection changed. Choose database access again.");
        setBusy("Checking " + text(entry.connectionName) + "…");
        const server = await current.current?.connect?.(p);
        if (!alive.current) return;
        if (!server || !current.current?.current?.(server) || server.target.environmentLaunched
          || server.target.connectionId !== p.id || server.target.connectionRevision !== p.revision) throw Error("The saved server is unavailable.");
        const source = entry.database && entry.database !== server.target.database
          ? await current.current?.open?.(server, entry.database) : server;
        if (!alive.current) return;
        if (!source || !current.current?.current?.(source)) throw Error("The database closed. Connect and review again.");
        reviews.push(await inspect(entry, clientId, source));
      }
      if (alive.current) setItems(reviews);
    } catch (reason) {
      if (alive.current) setError(accessError(reason, "Could not review these preferences. Check the saved servers and database permissions."));
    } finally {
      working.current = false;
      if (alive.current) setBusy("");
    }
  }

  async function issue() {
    if (!ready || working.current) return;
    working.current = true;
    onIssuing?.(true);
    setBusy("Confirming reviewed access…");
    setError("");
    let issued = 0;
    let dispatched = false;
    try {
      await checkProfile();
      for (const item of items) {
        if (!alive.current) return;
        if (!current.current?.current?.(item.source) || current.current.disconnecting) {
          throw Error("The connection changed during review.");
        }
        dispatched = true;
        if (item.kind === "one") await aiAccessNative.grant(item.review, true, elevated(item.review));
        else await accessSetNative.grant(item.review, true, item.review.members.some(elevated),
          future && item.review.selection.mode === "future");
        issued++;
      }
      if (alive.current) granted();
    } catch (reason) {
      if (alive.current) {
        setUncertain(dispatched);
        setError(dispatched ? `Confirmed ${issued} of ${items.length} grants. Check active access before trying again. Earlier grants may still be active.`
          : accessError(reason, "These preferences could not be confirmed. Refresh the review."));
      }
    } finally {
      working.current = false;
      onIssuing?.(false);
      if (alive.current) setBusy("");
    }
  }

  return <div className="mcp-scroll"><section className="mcp-layout ai-access-layout" aria-label="Review saved preferences">
    <div className="ai-access-title"><h1 tabIndex={-1} ref={heading}>{items.length ? "Review database access" : "Saved access preferences"}</h1>
      <button disabled={!!busy} onClick={uncertain ? granted : close}>{uncertain ? "Check active access" : "Back to client"}</button>
    </div>
    <p><strong>{text(profile.name)}</strong> · Share with <bdi>{text(clientLabel)}</bdi> · Session <code>{text(clientId.slice(0, 8))}</code></p>
    {!items.length ? <section className="mcp-card">
      <header><h2>Saved connections</h2><p>Connect to check current access. The assistant receives no access until you confirm the review.</p></header>
      {profile.entries.map((entry, i) => <div key={i} className="mcp-section ai-access-summary">
        <h3><bdi>{text(entry.connectionName)}</bdi> · {text(entry.environment)}</h3>
        <p>{entry.selection ? databaseModes[entry.selection.mode] : text(entry.database ?? "")} · {durationLabel(entry.selection?.defaults.minutes ?? entry.options?.minutes ?? 15)}</p>
        {entry.selection?.mode === "selected" && <p>{entry.selection.databases.map(text).join(", ")}</p>}
        {entry.selection && entry.selection.mode !== "selected" && <p>The fresh review will include user databases visible today.</p>}
        <PolicySummary permissions={entry.selection?.defaults.permissions ?? entry.options?.permissions}/>
      </div>)}
      {unsupportedDuration && <p className="mcp-section" role="alert">Until revoked needs an assistant with its own security key, and this one has none. Choose database access to grant a session duration.</p>}
      {missing && <p role="alert" className="mcp-section">A saved connection is missing or its revision changed.
        {connections?.more ? <button disabled={connections.loading || !!busy} onClick={connections.more}>Load more connections</button> : " Choose database access again."}</p>}
      <div className="mcp-actions"><button className="mcp-primary" disabled={!!busy || missing || unsupportedDuration || connections?.disconnecting}
        onClick={() => void prepare()}>Connect and review</button></div>
    </section> : <>
      {items.map(item => <ReviewedItem key={item.review.id} item={item}/>)}
      <section className="mcp-card">
        <div className="mcp-section">
          <p>The assistant may send shared results to its provider. Drafts open unsent. Each database uses its reviewed duration. Until revoked access can resume only for the same assistant reconnecting with its saved key while the connection is open.</p>
          {hasFuture && <label className="mcp-check"><input type="checkbox" checked={future} disabled={!!busy || uncertain} onChange={e => setFuture(e.target.checked)}/>
            Include newly visible user databases on the connections marked for future access. {items.some(item=>item.kind==="set" && item.review.selection.mode==="future" && item.review.selection.defaults.automaticRelease) && "This includes automatic release of SQL results where shown."}</label>}
          {writable && <p className="mcp-notice">Privileged login · Review the SQL restrictions shown for each role.</p>}
          {blocked && <p role="alert">A login is ineligible for SQL. Check the database role and production access settings before reviewing again.</p>}
          {(expired || missing) && <p role="alert">A reviewed connection changed. Check the saved preferences again.</p>}
        </div>
        {!uncertain && <div className="mcp-actions">
          <button className="mcp-primary" disabled={!ready} onClick={() => void issue()}>{roles.length===1 ? "Grant access as "+text(roles[0]) : roles.length ? "Grant access using reviewed roles" : "Grant reviewed access"}</button>
          <button disabled={!!busy} onClick={() => { setItems([]); setError(""); }}>Back to preferences</button>
        </div>}
      </section>
    </>}
    {busy && <p role="status">{busy}</p>}
    {error && <p className="mcp-notice" role="alert">{error}</p>}
  </section></div>;
}
