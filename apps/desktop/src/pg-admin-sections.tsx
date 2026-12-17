import { useEffect, useLayoutEffect, useRef, useState, type ReactNode, type Ref } from "react";
import type { AdminData, AdminError, AdminScope, AdminSession } from "../../../packages/contracts/src/index";
import { catalogText, displayPgIdentifier } from "./catalog-identifier";
import { scopeId } from "./pg-admin-native";

export const safe = (s: string) => catalogText(s).text;
const pageSize = 4;
export function instant(s: string) {
  const stamp = Date.parse(s);
  if (!Number.isFinite(stamp)) return safe(s);
  return new Intl.DateTimeFormat("en-GB",{day:"2-digit",month:"short",year:"numeric",hour:"2-digit",minute:"2-digit",second:"2-digit",timeZone:"UTC"}).format(stamp) + " UTC";
}
function Lead({title,children}: {title:string; children:ReactNode}) {
  return <header className="adm-lead"><h2>{title}</h2><p>{children}</p></header>;
}
function Facts({items}: {items:[string,string | number][]}) {
  return <dl className="adm-facts">{items.map(([k,v])=><div key={k}><dt>{k}</dt><dd>{v}</dd></div>)}</dl>;
}
function Card({title,items}: {title:string; items:[string,string][]}) {
  return <section className="adm-card"><h3>{title}</h3><Facts items={items}/></section>;
}
export function Failure({title,error}: {title:string; error:AdminError}) {
  return <div role="status" className="adm-empty"><h3>{title}</h3><p>{safe(error.message)}
    {error.sqlstate && <> · SQLSTATE <code>{safe(error.sqlstate)}</code></>}</p></div>;
}
export function Server({data}: {data:AdminData}) {
  const s = data.server;
  return <><Lead title="Server overview">PostgreSQL reported these values on the selected database connection.</Lead>
    <div className="adm-cards"><Card title="PostgreSQL server" items={[["Version",safe(s.version)],["Version number",s.versionNumber],
      ["In recovery",s.inRecovery ? "Yes" : "No"],["Server started",instant(s.startedAt)]]}/>
      <Card title="Observation session" items={[["Database",safe(s.database)],["Login role",safe(s.login)],["Effective role",safe(s.role)],["Metadata transaction",s.readOnly ? "Read only" : "Read/write"]]}/>
      <Card title="Database settings" items={[["Database encoding",safe(s.encoding)],["Session time zone",safe(s.timeZone)]]}/></div></>;
}
function field(row: AdminSession, value: string | null) {
  if (!row.readable) return "Restricted";
  return value === null ? "None reported" : safe(value);
}
function Inspector({row,reset,role,heading}: {row?:AdminSession; reset:boolean; role:string; heading:Ref<HTMLHeadingElement>}) {
  return <aside className="adm-detail" aria-label="Session details">
    {row ? <><p className="adm-caption">Session details</p><h3 ref={heading} tabIndex={-1}>PID {row.pid}</h3>
      <Facts items={[["Backend PID",row.pid],["Login role",safe(row.login)],["State",field(row,row.state)],["Wait type",field(row,row.waitType)],
        ["Wait event",field(row,row.waitEvent)],["Backend started",row.readable && row.startedAt ? instant(row.startedAt) : field(row,null)]]}/>
      <p>{!row.readable ? "PostgreSQL exposes the PID and login role for this backend. Its state, waits and start time are restricted for " + safe(role) + "." :
        row.isSelf ? "This backend was active while it read the metadata." : "State and waits describe the instant of observation."}</p></> :
      <><h3>Session details</h3><p>{reset ? "The selected session ended or its identity could no longer be confirmed in this observation." : "Select a visible PID to inspect its observation."}</p></>}
  </aside>;
}
export function Sessions({data,id}: {data:AdminData; id:string}) {
  const [query,setQuery] = useState("");
  const [filter,setFilter] = useState("all");
  const [offset,setOffset] = useState(0);
  const [selection,select] = useState<{pid:number;start:string|null;id:string}|null>(null);
  const [removed,setRemoved] = useState(false);
  const search = useRef<HTMLInputElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  // Move focus as part of inspection. A refresh must leave it where the user moved it.
  useLayoutEffect(() => {
    if (selection) heading.current?.focus();
  }, [selection]);
  const match = data.sessions.find(row=>row.pid === selection?.pid);
  const selected = match && (id === selection?.id || (match.readable && !!match.startedAt && match.startedAt === selection?.start)) ? match : undefined;
  useEffect(() => {
    if (selection && !selected) { select(null); setRemoved(true); }
  }, [selection,selected]);
  const rows = data.sessions.filter(r=>(filter === "all" || (filter === "mine" ? r.login === data.server.login : !r.readable)) &&
    (r.login.toLowerCase().includes(query.trim().toLowerCase()) || String(r.pid).includes(query.trim())));
  const first = Math.min(offset, Math.floor(Math.max(0,rows.length-1)/pageSize)*pageSize);
  const page = rows.slice(first,first+pageSize);
  const clear = () => { select(null); setRemoved(false); };
  const move = (next:number) => { setOffset(next); clear(); search.current?.focus(); };
  const lead = <Lead title="Database sessions">Backends observed in {safe(data.server.database)}. Select a PID to inspect its state and waits.</Lead>;
  if (data.sessionsError) return <>{lead}<Failure title={data.sessionsError.kind === "denied" ? "Session metadata denied" : "Session metadata unavailable"} error={data.sessionsError}/></>;
  return <div className="adm-split"><div className="adm-list">{lead}
    <div className="adm-tools"><label>Find <input ref={search} type="search" placeholder="PID or login role" value={query} onChange={e=>{setQuery(e.target.value);setOffset(0);clear();}}/></label>
      <label>Show <select aria-label="Session filter" value={filter} onChange={e=>{setFilter(e.target.value);setOffset(0);clear();}}>
        <option value="all">All visible rows</option><option value="mine">My login role</option><option value="hidden">Restricted details</option></select></label>
      <span>{rows.length} observed {rows.length === 1 ? "row" : "rows"}</span></div>
    {data.sessionsLimited && <div className="adm-note adm-warn"><strong>Observation limit reached</strong><p>{data.sessions.length} rows fit in this observation. Search and filters apply within this sample.</p></div>}
    <table className="adm-table adm-roster"><thead><tr>{["PID","Login role","State","Wait event"].map(n=><th key={n} scope="col">{n}</th>)}</tr></thead><tbody>
      {page.map(r=><tr key={r.pid} aria-current={selected?.pid === r.pid}><td><button aria-label={"Inspect PID " + r.pid}
        onClick={()=>{select({pid:r.pid,start:r.startedAt,id});setRemoved(false);}}>{r.pid}</button>
        {r.isSelf && <small>This observation</small>}</td><td><code>{safe(r.login)}</code></td>
        <td><span className={"adm-badge " + (!r.readable ? "adm-restricted" : r.state === "active" ? "adm-positive" : r.state === "idle" ? "adm-idle" : "")}>
          {r.readable && r.state ? safe(r.state[0].toUpperCase()+r.state.slice(1)) : field(r,null)}</span></td>
        <td>{field(r,r.waitEvent)}</td></tr>)}</tbody></table>
    {!rows.length && <div className="adm-empty"><h3>No matching sessions</h3><p>{data.sessions.length ? "Change the search or visibility filter." : "No backends with a reported login were returned for this database."}</p></div>}
    <nav className="adm-pages" aria-label="Session pages"><button disabled={!first} onClick={()=>move(first-pageSize)}>Previous</button>
      <span aria-live="polite">{rows.length ? (first+1) + "–" + (first+page.length) + " of " + rows.length : "0 rows"}</span>
      <button disabled={first+pageSize >= rows.length} onClick={()=>move(first+pageSize)}>Next</button></nav>
    <div className="adm-note"><strong>Statistics visibility</strong><p>PostgreSQL reports activity according to the effective role. Other logins may expose only their PID and role.</p></div>
    </div><Inspector row={selected} reset={removed || (!!selection && !selected)} role={data.server.role} heading={heading}/></div>;
}
const scopeName = (s:AdminScope) => (s.kind === "table" ? "Table · " + displayPgIdentifier(s.schema!) + "." : s.kind === "database" ? "Database · " : "Schema · ") + displayPgIdentifier(s.name);
function privilegeDescription(s:AdminScope, name:string, granted:boolean, columnGrant:boolean) {
  if (s.kind === "table") {
    if (!granted && columnGrant) return "One or more columns have an effective " + name + " privilege.";
    return "Table-wide " + name + " privilege.";
  }
  if (s.kind === "schema") return name === "USAGE" ? "Resolve objects in this schema." : "Create objects in this schema.";
  if (name === "CONNECT") return "Connect to this database.";
  if (name === "CREATE") return "Create schemas in this database.";
  return "Create temporary tables.";
}
export function Privileges({data}: {data:AdminData}) {
  const [chosen,choose] = useState("");
  const scope = data.scopes.find(s=>scopeId(s) === chosen) ?? data.scopes.find(s=>s.kind === "database");
  useEffect(() => { if (chosen && (!scope || scopeId(scope) !== chosen)) choose(""); }, [scope,chosen]);
  return <><Lead title="Effective privileges">Effective privileges for {safe(data.server.role)} on the selected object, including inherited grants and PUBLIC.</Lead>
    {data.scopesError ? <Failure title={data.scopesError.kind === "denied" ? "Privilege metadata denied" : "Privilege metadata unavailable"} error={data.scopesError}/> :
      <>{data.scopesLimited && <div className="adm-note adm-warn"><strong>Scope limit reached</strong><p>The picker shows objects within this observation’s size limit.</p></div>}
        <div className="adm-tools"><label>Inspect scope <select value={scope ? scopeId(scope) : ""} onChange={e=>choose(e.target.value)} disabled={!data.scopes.length}>
          {!data.scopes.length && <option value="">No visible scopes</option>}{data.scopes.map(s=><option key={scopeId(s)} value={scopeId(s)}>{scopeName(s)}</option>)}</select></label></div>
        {scope && <><table className="adm-table adm-grants"><thead><tr>{["Privilege","Effective result","Scope"].map(n=><th scope="col" key={n}>{n}</th>)}</tr></thead>
          <tbody>{scope.privileges.map(p=><tr key={p.name}><td><code>{safe(p.name)}</code></td><td><span className={"adm-badge" + (p.granted ? " adm-positive" : "")}>
            {p.granted ? "Granted" : "Not granted"}</span></td><td>{privilegeDescription(scope,p.name,p.granted,p.columnGrant)}</td></tr>)}</tbody></table>
          <p className="adm-note">{scope.kind === "table" ? "These results describe table-wide privileges. Column grants and row-level policies can further affect an individual statement." :
            "The available scopes come from objects visible through this connection."}</p></>}</>}</>;
}
