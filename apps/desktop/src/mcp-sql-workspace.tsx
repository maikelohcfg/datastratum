import {restrictedSql,SqlDatabaseBoundary} from "./ai-access-review";
import {DurationPicker,expiryLabel,DurationEdit} from "./ai-access-duration";
import type {McpGrantDuration} from "../../../packages/contracts/src/index";
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { useOnScreen } from "./native";
import type { McpClient, McpSqlConnection, McpSqlGrant, McpSqlResult, McpSqlReview, McpSqlState, RestrictedReadCaps, Value } from "../../../packages/contracts/src/index";
import { ExactDisclosureBody } from "./exact-disclosure-body";
import { RevokeDialog } from "./mcp-client-panels";
import { text } from "./mcp-grant-review";
import { DEFAULT_CAPS, SQL_LIMITS, kib, payloadBytes, sqlNative, validCaps } from "./mcp-sql-native";
import "./mcp-sql.css";
import { REVOKED, RevokedUnread } from "./revoke-native";

type Act = (action: () => Promise<McpSqlState>, done?: (next: McpSqlState) => void) => Promise<void>;
const environmentName = { development: "Development", staging: "Staging", production: "Production" } as const;
const engineName: Record<string, string> = { postgresql: "PostgreSQL", mysql: "MySQL", mariadb: "MariaDB", sqlite: "SQLite" };
const grantStatus: Record<string, string> = {
  active: "Active", suspended: "Suspended after repeated failures", expired: "Expired", revoked: "Revoked", ended: "Session ended", stale: "Connection changed",
};
const resultStatus: Record<string, string> = {
  running: "Running", pendingReview: "Awaiting your review", released: "Released · waiting for the client", dispatched: "Sending to the client",
  delivered: "Delivered", declined: "Declined", withdrawn: "Withdrawn", failed: "Refused · codes only", uncertain: "Delivery unconfirmed",
};
function cell(v: Value) {
  switch (v.kind) {
    case "null": return "NULL";
    case "bool": return String(v.value);
    case "bytes": case "native_binary": return v.value.length + " bytes";
    default: return text(v.value);
  }
}

function Connections({ view, client, busy, act, inspect }: {view: McpSqlState; client: McpClient; busy: boolean; act: Act; inspect: (c: McpSqlConnection) => void}) {
  return <section className="mcp-card" aria-label="Saved connections">
    <header><h2>Saved connections</h2><p>Submitted SQL runs as the login saved on the connection. Choose one to inspect its role.</p></header>
    <table className="mcp-table msq-connections"><thead><tr><th scope="col">Connection</th><th scope="col">Engine</th><th scope="col">Environment</th><th scope="col"><span className="msq-hidden">Actions</span></th></tr></thead>
      <tbody>{view.connections.map(c => <tr key={c.id + ":" + c.revision}>
        <th scope="row"><bdi>{text(c.name)}</bdi><small>{text(c.database)} · Revision {c.revision}</small></th>
        <td>{engineName[c.engine] ?? text(c.engine)}</td>
        <td>{environmentName[c.environment]}{c.supported && c.environment === "production" && <><label className="mcp-check">
          <input type="checkbox" disabled={busy} checked={c.productionEnabled} aria-describedby={"msq-production-" + c.id}
            onChange={e => void act(() => sqlNative.production(c.id, c.revision, e.target.checked))}/>
          Allow SQL grants on <bdi>{text(c.name)}</bdi></label>
          <small id={"msq-production-" + c.id}>Not saved. Lasts until DataStratum restarts or the connection changes.</small></>}</td>
        <td>{c.supported ? <button disabled={busy || !client.connected} onClick={() => inspect(c)} aria-label={"Inspect role on " + c.name}>Inspect role</button>
          : <small>Structured reads only</small>}</td></tr>)}</tbody></table>
    {!view.connections.length && <p className="mcp-section">Save a PostgreSQL, MySQL or MariaDB connection first.</p>}
  </section>;
}

function Review({ review, productionOff, client, busy, act, back }: {productionOff:boolean; review: McpSqlReview; client: McpClient; busy: boolean; act: Act; back: () => void}) {
  const id = review.identity;
  const [minutes, setMinutes] = useState<McpGrantDuration>(15);
  const [caps, setCaps] = useState<RestrictedReadCaps>(DEFAULT_CAPS);
  const [automatic, setAutomatic] = useState(false);
  const elevated=id.canWrite || id.superuser || id.readsOtherSessions;

  const name = useId();
  const ready = review.grantable && validCaps(caps);
  const issue = () => {
    if (ready && !busy) void act(() => sqlNative.grant(client.id, review.id, minutes, caps, automatic, true, elevated), back);
  };
  const change = (next: Partial<RestrictedReadCaps>) => {setCaps({...caps, ...next}); };
  return <section className="mcp-card" aria-labelledby={name}>
    <header><h2 id={name}>Grant SQL access on <bdi>{text(review.connectionName)}</bdi></h2>
      <p>{engineName[id.engine]} {text(id.serverVersion)} · {text(id.database)} · {environmentName[review.environment]} · Revision {review.connectionRevision}</p></header>
    <div className="mcp-section"><p>Signed in as <strong>{text(id.role || id.login)}</strong></p><details><summary>Role details</summary><dl className="msq-facts">
      <div><dt>Login</dt><dd><code>{text(id.login)}</code></dd></div>
      <div><dt>Role</dt><dd><code>{text(id.role)}</code></dd></div>
      <div><dt>Superuser</dt><dd>{id.superuser ? "Yes" : "No"}</dd></div>
      <div><dt>Can change data or schema</dt><dd>{id.canWrite ? "Yes" : "No"}</dd></div></dl>
      {id.writePrivileges.length > 0 && <details><summary>Write privileges · {id.writePrivileges.length}</summary>
        <ul>{id.writePrivileges.map(p => <li key={p}><code>{text(p)}</code></li>)}</ul></details>}
      {id.assumableRoles.length > 0 && <p>Assumable roles · {id.assumableRoles.map(text).join(", ")}</p>}</details></div>
    {review.warnings.length > 0 && <div className="mcp-section"><ul className="msq-warnings" aria-label="Role warnings">
      {review.warnings.map(w => <li key={w} className={id.superuser || id.canWrite ? "msq-danger" : undefined}>{text(w)}</li>)}</ul></div>}
    {review.grantable ? <>
      <fieldset className="mcp-section" disabled={busy}><legend>Duration</legend>
        <DurationPicker value={minutes} change={setMinutes}/>{client.clientKeyFingerprint && <p>For Until revoked access, use Choose database access in Manage.</p>}</fieldset>
      <fieldset className="mcp-section msq-caps" disabled={busy}><legend>Limits per statement</legend>
        <label>Rows<input type="number" min={1} max={SQL_LIMITS.maxRows} value={caps.maxRows} onChange={e => change({maxRows: Number(e.target.value)})}/></label>
        <label>Result size<select value={caps.maxBytes} onChange={e => change({maxBytes: Number(e.target.value)})}>
          {[8, 16, 64, 128, 256].map(k => <option key={k} value={k * 1024}>{k} KiB</option>)}</select></label>
        <label>Time limit (seconds)<input type="number" min={1} max={SQL_LIMITS.maxSeconds} value={caps.timeoutSeconds} onChange={e => change({timeoutSeconds: Number(e.target.value)})}/></label>
        <p>Every statement runs alone in a read-only transaction on a fresh connection. Larger results are truncated and marked.</p></fieldset>
      <fieldset className="mcp-section" disabled={busy}><legend>Result release</legend>
        <label className="mcp-check"><input type="radio" name="release" checked={!automatic} onChange={() => {setAutomatic(false); }}/>Review each result before release</label>
        <label className="mcp-check"><input type="radio" name="release" checked={automatic} onChange={() => {setAutomatic(true); }}/>Release results automatically within the limits</label>
        {automatic && <p className="mcp-notice">Rows reach the client without a desktop review. Revoke the grant to stop further deliveries.</p>}</fieldset>
      <div className={"mcp-section "+(restrictedSql(id) ? "mcp-notice" : "mcp-disclosure")}>{restrictedSql(id) && <strong>{id.superuser ? "Administrator login" : "Privileged login"} · Restricted SQL</strong>}<SqlDatabaseBoundary engine={id.engine} identity={id}/><p>The assistant may retain results or send them to its provider.</p></div>
      <div className="mcp-actions"><button type="button" onClick={issue} className="mcp-primary" disabled={busy || !ready}>Grant access as {text(id.role || id.login)}</button>
        <button type="button" disabled={busy} onClick={back}>Cancel</button></div>
    </> : <div className="mcp-actions"><p role="status">{productionOff ? "SQL is unavailable on this connection. Go back, enable Allow SQL grants on this production profile, then inspect its role again." : "SQL is unavailable on this connection. Review the warnings above, or choose a different connection."}</p><button disabled={busy} onClick={back}>Back</button></div>}
  </section>;
}

function Grants({ linked,grants, busy, revoke, act }: {linked?:string[];grants: McpSqlGrant[]; busy: boolean; revoke: (g: McpSqlGrant) => void; act: Act}) {
  return <section className="mcp-card" aria-label="SQL grants">
    <header><h2>SQL grants</h2><p>Inspect the role, limits and result release for each grant.</p></header>
    {grants.length ? <table className="mcp-table msq-grants"><thead><tr><th scope="col">Connection</th><th scope="col">Role</th><th scope="col">Limits</th><th scope="col">Status</th></tr></thead>
      <tbody>{grants.map(g => <tr key={g.id}>
        <th scope="row"><bdi>{text(g.connectionName)}</bdi><small>{engineName[g.engine]} · {environmentName[g.environment]}</small></th>
        <td><code>{text(g.role)}</code>{g.warnings.map(w => <small key={w} className="msq-danger">{text(w)}</small>)}</td>
        <td>{g.caps.maxRows} rows · {kib(g.caps.maxBytes)} · {g.caps.timeoutSeconds} s<small>{g.automaticRelease ? "Automatic release" : "Review each result"}</small></td>
        <td>{grantStatus[g.status] ?? text(g.status)}{(g.status === "active" || g.status === "suspended") && <><small>{expiryLabel(g.expiresAt,g.duration)}</small>
          {linked?.includes(g.id) ? <small>Change duration in the owning database grant or set.</small> : linked &&
            <DurationEdit value={g.duration} disabled={busy} save={async duration=>{let confirmed=false;await act(()=>sqlNative.duration(g.clientId,g.id,duration),()=>{confirmed=true;});if(!confirmed)throw Error("Unconfirmed duration update");}}/>}
          {!g.automaticRelease && <small>{g.failures} of {g.failureBudget} failures before suspension</small>}
          {g.status === "suspended" && <><small>Error codes can reveal data. The client cannot run SQL until you resume this grant.</small>
            <button disabled={busy} onClick={() => void act(() => sqlNative.resume(g.id))} aria-label={"Resume SQL grant on " + g.connectionName}>Resume</button></>}
          <button disabled={busy} onClick={() => revoke(g)} aria-label={"Revoke SQL grant on " + g.connectionName}>Revoke…</button></>}</td>
      </tr>)}</tbody></table> : <p className="mcp-section">No SQL grants for this client.</p>}
  </section>;
}

function Result({ result, busy, act }: {result: McpSqlResult; busy: boolean; act: Act}) {
  const name = useId();
  const rows = result.result;
  const pending = result.status === "pendingReview";
  return <article className="mcp-card msq-result" aria-labelledby={name}>
    <header><h3 id={name}>{result.operation === "explain" ? "Estimated plan" : "Query"} on <bdi>{text(result.connectionName)}</bdi></h3>
      <p>{resultStatus[result.status] ?? text(result.status)} · <code>{result.statementDigest.slice(0, 19)}</code></p></header>
    <div className="mcp-section"><h4>Submitted SQL</h4><ExactDisclosureBody body={result.sql} multiline/></div>
    {result.error && <div className="mcp-section"><p className="mcp-notice">{text(result.error.message)}
      {result.error.sqlstate && <> · SQLSTATE <code>{text(result.error.sqlstate)}</code></>}
      {result.error.nativeCode !== null && <> · code <code>{result.error.nativeCode}</code></>}</p>
      <p>{pending ? "The client sees only that the statement failed. Releasing sends the error kind and native codes, which can reveal data."
        : "The client receives the error kind and native codes only."}</p></div>}
    {rows && <div className="mcp-section"><p>{rows.rowCount} {rows.rowCount === 1 ? "row" : "rows"}{rows.truncated && <> · truncated at the {rows.truncated === "rows" ? "row" : "size"} limit</>}</p>
      <div className="msq-grid" tabIndex={0} role="region" aria-label="Result preview"><table className="mcp-table"><thead><tr>
        {rows.columns.map((c, i) => <th scope="col" key={i}>{text(c.name)}<small>{text(c.nativeType)}</small></th>)}</tr></thead>
        <tbody>{rows.rows.slice(0, 20).map((r, i) => <tr key={i}>{r.map((v, j) => <td key={j}>{cell(v)}</td>)}</tr>)}</tbody></table></div>
      {rows.rows.length > 20 && <p>Showing 20 of {rows.rows.length} rows. The exact response lists all of them.</p>}</div>}
    {result.payloadJson && <div className="mcp-section"><details><summary>Exact client response · {payloadBytes(result.payloadJson)} UTF-8 bytes</summary>
      <ExactDisclosureBody body={result.payloadJson}/></details></div>}
    {pending && <div className="mcp-actions"><button className="mcp-primary" disabled={busy} onClick={() => void act(() => sqlNative.release(result.id))}>{result.error ? "Release codes to client" : "Release to client"}</button>
      <button disabled={busy} onClick={() => void act(() => sqlNative.decline(result.id))}>Decline</button></div>}
  </article>;
}

export function McpSqlWorkspace({ linked,client, back, active }: {linked?:string[];client: McpClient; back: () => void; active: boolean}) {
  const [view, setView] = useState<McpSqlState | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [review, setReview] = useState<McpSqlReview | null>(null);
  const [revoking, setRevoking] = useState<McpSqlGrant | null>(null);
  const mutating = useRef(false), mounted = useRef(false), sequence = useRef(0), heading = useRef<HTMLHeadingElement>(null);
  const pendingRead = useRef<Promise<McpSqlState> | null>(null);
  const readState = useCallback(() => {
    if (pendingRead.current) return pendingRead.current;
    const request = sqlNative.state();
    pendingRead.current = request;
    const settled = () => { pendingRead.current = null; };
    void request.then(settled, settled);
    return request;
  }, []);
  const refresh = useCallback(async () => {
    if (!mounted.current || mutating.current || pendingRead.current || document.visibilityState === "hidden") return;
    const id = sequence.current;
    try {const next = await readState(); if (mounted.current && id === sequence.current) {setView(next); setUnavailable(false);}}
    catch {if (mounted.current && id === sequence.current) setUnavailable(true);}
  }, [readState]);
  const onScreen = useOnScreen();
  useLayoutEffect(() => {
    if (!active || !onScreen) return;
    mounted.current = true;
    setBusy(mutating.current);
    void refresh();
    const timer = window.setInterval(refresh, 1000);
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      mounted.current = false;
      ++sequence.current;
      clearInterval(timer);
      window.removeEventListener("focus", refresh);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, [refresh, onScreen, active]);
  const act: Act = async (action, done) => {
    if (!mounted.current || mutating.current) return;
    const id = ++sequence.current;
    const current = () => mounted.current && id === sequence.current;
    mutating.current = true; setBusy(true); setNotice("");
    try {const next = await action(); if (current()) {setView(next); setUnavailable(false); done?.(next);}}
    catch (error) {
      if (!current()) return;
      setNotice(error instanceof RevokedUnread ? error.message : typeof error === "string" ? text(error) : "The action was not confirmed. Check the current grants below.");
      // The revoke was carried out but its list was not read: the list shown would still
      // call the grant active, so clear it while the state is read again.
      if (error instanceof RevokedUnread) setView(null);
      // A poll that started before the mutation cannot confirm its outcome.
      await pendingRead.current?.catch(() => {});
      if (!current()) return;
      try {const next = await readState(); if (current()) {setView(next); setUnavailable(false); if (error instanceof RevokedUnread) setNotice(REVOKED);}}
      catch {if (current()) setUnavailable(true);}
    } finally {mutating.current = false; if (mounted.current) setBusy(false);}
  };
  async function inspect(c: McpSqlConnection) {
    if (!mounted.current || mutating.current) return;
    const id = ++sequence.current;
    const current = () => mounted.current && id === sequence.current;
    mutating.current = true; setBusy(true); setNotice("");
    try {const next = await sqlNative.inspect(client.id, c.id); if (current()) setReview(next);}
    catch (error) {if (current()) setNotice(typeof error === "string" ? text(error) : "The connection review could not be completed.");}
    finally {
      mutating.current = false;
      if (mounted.current) setBusy(false);
      if (current()) requestAnimationFrame(() => {if (current()) heading.current?.focus();});
    }
  }
  const grants = view?.grants.filter(g => g.clientId === client.id) ?? [];
  const results = view?.results.filter(r => grants.some(g => g.id === r.grantId)) ?? [];
  const pending = results.filter(r => r.status === "pendingReview");
  const recent = results.filter(r => r.status !== "pendingReview").slice(0, 8);
  return <div className="mcp-scroll"><main className="mcp-layout msq-layout">
    <div className="mcp-crumb">Workspace / <button disabled={busy} onClick={back}>AI integrations</button> / <bdi>{text(client.label)}</bdi></div>
    <h1 ref={heading} tabIndex={-1}>SQL query grants</h1>
    <p>Let <bdi>{text(client.label)}</bdi> run its own read-only SQL with <code>execute_read_query</code> and <code>explain_query</code>. The database enforces read-only access natively, on a dedicated session for each statement.</p>
    {notice && <p className="mcp-notice" role="alert">{notice}</p>}
    {!client.connected && <p className="mcp-notice" role="status">The bridge session ended. Its SQL grants have ended too.</p>}
    {unavailable ? <section className="mcp-card"><header><h2>SQL grant state unavailable</h2></header>
      <div className="mcp-section"><button onClick={() => void refresh()}>Refresh SQL grants</button></div></section> :
      !view ? <p role="status">Checking SQL grants…</p> : <>
        {pending.length > 0 && <section className="msq-pending" aria-label="Results awaiting review"><h2>Awaiting your review · {pending.length}</h2>
          {pending.map(r => <Result key={r.id} result={r} busy={busy} act={act}/>)}</section>}
        <div className="msq-columns">
          {review ? <Review key={review.id} productionOff={view.connections.some(c=>c.id===review.connectionId && c.revision===review.connectionRevision && c.environment==="production" && !c.productionEnabled)} review={review} client={client} busy={busy} act={act} back={() => setReview(null)}/> :
            <Connections view={view} client={client} busy={busy} act={act} inspect={c => void inspect(c)}/>}
          <Grants linked={linked} grants={grants} busy={busy} revoke={setRevoking} act={act}/></div>
        {recent.length > 0 && <section className="msq-recent" aria-label="Recent results"><h2>Recent results</h2>
          {recent.map(r => <Result key={r.id} result={r} busy={busy} act={act}/>)}</section>}
        <details className="mcp-audit"><summary>SQL activity · {view.activity.length} {view.activity.length === 1 ? "event" : "events"}</summary>
          <ol>{view.activity.map((line, i) => <li key={i}>{text(line)}</li>)}</ol>
          <p>Recorded locally with statement digests, row counts and outcomes. SQL text and values are not recorded.</p></details></>}
    {revoking && <RevokeDialog scope="sql" label={client.label} close={yes => {
      const grant = revoking; setRevoking(null);
      if (yes) void act(() => sqlNative.revoke(grant.id), () => setNotice("SQL grant revoked."));
    }}/>}
  </main></div>;
}
