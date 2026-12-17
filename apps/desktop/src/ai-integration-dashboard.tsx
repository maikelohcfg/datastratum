import {useState} from "react";
import type {McpAssistantRequest, McpAssistantSummary, McpClient, McpClientsState, McpInbox} from "../../../packages/contracts/src/index";
import {text} from "./mcp-grant-review";
import {statusName} from "./mcp-client-panels";
import {futurePolicies,live,paired} from "./ai-integration-prompts";
import {Icon} from "./icons";

const requestNames:Record<string,string>={
  execute_read_query:"Run a read-only query", explain_query:"Explain a query plan", list_objects:"List database objects",
  search_schema:"Search the schema", describe_object:"Describe an object", get_active_queries:"Inspect active queries",
  open_table:"Open table",open_diagram:"Open diagram",open_in_editor:"Open SQL draft",
  propose_index:"Index proposal",propose_migration:"Migration proposal",propose_data_changes:"Data change proposal",
};

export function interactionName(operation:string) {
  return Object.hasOwn(requestNames,operation) ? requestNames[operation] : text(operation).replaceAll("_"," ");
}

export function accessStatus(c:McpClient,s?:McpAssistantSummary) {
  if (paired(c) && s?.paused) return "Paused";
  if (!paired(c)) return c.status==="active" && !c.connected ?
    (c.grant?.reconnect && live(c.grant.expiresAt) ? "Offline · reconnect grant" : "Disconnected") :
    c.status==="paired" ? "Disconnected" : statusName[c.status] ?? "Status unavailable";
  const specialized = c.grant && c.status==="active" && live(c.grant.expiresAt)
    || c.rowRead?.status==="active" && live(c.rowRead.expiresAt)
    || c.query && live(c.query.expiresAt) && (c.query.status==="active" || (c.query.allowEditor && c.query.status==="delivered"))
    || c.comparison && live(c.comparison.expiresAt) && (!c.comparison.delivered || (c.comparison.allowProposal && !c.comparison.opened))
    || c.change && live(c.change.expiresAt) && ["granted","proposed","review"].includes(c.change.phase)
    || s?.catalog?.status==="active" && live(s.catalog.expiresUtc);
  const permissions = new Set(s?.access.filter(g=>g.clientId===c.id && live(g.expiresAt))
    .flatMap(g=>g.options.capabilities.filter(kind=>kind!=="sql")));
  const sql = s?.sql.filter(g=>g.clientId===c.id && live(g.expiresAt)) ?? [];
  const activeSql = sql.some(g=>g.status==="active");
  const future = futurePolicies(s?.clientId===c.id ? s : undefined);
  const withFutureNotice = (status:string) => future.needsCheck ? `${status} · Check future access` : status;
  if (sql.some(g=>g.status==="suspended")) {
    if (activeSql) return withFutureNotice("Some SQL grants suspended · Others active");
    if (!specialized && !future.active && permissions.size===1 && permissions.has("schema")) return withFutureNotice("Schema active · SQL suspended");
    return withFutureNotice(specialized || permissions.size || future.active ? "Other access active · SQL suspended" : "SQL access suspended");
  }
  if (specialized || permissions.size || activeSql || future.active) return withFutureNotice("Access active");
  if (future.needsCheck) return "Check future access";
  return s ? "No database access" : "Checking database access";
}

type Props = {
  state:McpClientsState; inbox?:McpInbox; busy:boolean; connect:()=>void; manage:(id:string)=>void;
  pair:(id:string)=>void; sql:(id:string)=>void; change:(id:string)=>void; reviewRequest?:(request:McpAssistantRequest)=>void;
};

export function PairingList({state,busy,pair}:Pick<Props,"state"|"busy"|"pair">) {
  return <>{state.pending.map(p=><button className="ai-registration" key={p.id} disabled={busy} onClick={()=>pair(p.id)}>
    <span><strong><bdi>{text(p.label)}</bdi></strong><small>Pairing · {p.keyFingerprint.slice(-6)} · {p.remainingSeconds}s remaining</small></span>
    <span>Confirm code</span>
  </button>)}</>;
}

export function Dashboard({state,inbox,busy,connect,manage,pair,sql,change,reviewRequest}:Props) {
  const [allActivity,setAllActivity]=useState(false);
  const summaries=new Map(inbox?.clients.map(s=>[s.clientId,s]));
  const waiting=state.clients.filter(c=>paired(c) && (c.change?.phase==="review" || summaries.get(c.id)?.pendingSql || summaries.get(c.id)?.requests.some(r=>!r.automatic)));
  const active=state.clients.filter(c=>paired(c));
  const inactive=state.clients.filter(c=>!paired(c));
  const registration=(c:McpClient)=>{
    const summary=summaries.get(c.id);
    const dormant = (state.persistent ?? []).some(item=>item.clientId===c.id && !item.active);
    const status=dormant ? accessStatus(c,summary)+" · Remembered access" : accessStatus(c,summary);
    return <button key={c.id} className="ai-registration" disabled={busy} onClick={()=>manage(c.id)}>
      <span><strong><bdi>{text(c.label)}</bdi></strong>
        <small>{paired(c) ? "Connected" : "Offline"} · {c.id.slice(0,8)}</small></span>
      <span className="ai-access-tag" data-live={status==="Access active"}>{status}</span>
      <span>Manage</span>
    </button>;
  };
  return <div className="ai-overview">
    <nav aria-label="Client registrations" className="ai-stack">
      <section className="mcp-card ai-inbox-list" aria-label="Approvals inbox">
        <header><h2>Requests to review</h2></header>
        <PairingList state={state} busy={busy} pair={pair}/>
        {waiting.map(c=>{
          const s=summaries.get(c.id);
          const assistant=<strong><bdi>{text(c.label)}</bdi> · {c.id.slice(0,8)}</strong>;
          return <div key={c.id}>
            {s?.paused && <p>Resume this assistant from Manage to review its requests.</p>}
            {c.change?.phase==="review" && <div className="ai-request">
              <div>{assistant}<p>Staging row change · {text(c.change.scope.connectionName)} / {text(c.change.scope.database)}</p></div>
              <button disabled={busy || s?.paused} onClick={()=>change(c.id)}>Review change</button></div>}
            {!!s?.pendingSql && <div className="ai-request">
              <div>{assistant}<p>{s.pendingSql} SQL {s.pendingSql===1?"result":"results"} awaiting release</p></div>
              <button disabled={busy || s?.paused} onClick={()=>sql(c.id)}>Review SQL results</button></div>}
            {s?.requests.filter(r=>!r.automatic).map(r=><div key={r.id} className="ai-request">
              <div>{assistant}<p>{r.preflight ? "Ask first · " + interactionName(r.operation) : Object.hasOwn(requestNames,r.operation)?requestNames[r.operation]:"Assistant request"} · {text(r.connectionName)} / {text(r.database)}</p>
                <small>Expires {new Date(r.expiresAt).toLocaleTimeString()}</small></div>
              <button disabled={busy || s?.paused || !reviewRequest || !live(r.expiresAt)} onClick={()=>reviewRequest?.(r)}>Review</button></div>)}
          </div>;
        })}
        {!inbox && <p className="mcp-section" role="status">Waiting for the desktop to confirm SQL results and assistant requests.</p>}
        {inbox && !waiting.length && !state.pending.length && <p className="mcp-section">No requests waiting. Pairing codes, held results and proposed actions appear here.</p>}
      </section>
      <section className="mcp-card">
        <header><h2>Connected assistants · {active.length}</h2></header>
        {active.map(registration)}
        {!active.length && <div className="mcp-section"><h3>{inactive.length?"Start another session":"Connect your first assistant"}</h3>
          <p>Ask your assistant to explain a schema, investigate a slow query or prepare a draft for review. Connect it first, then choose a database and permissions.</p>
          <p>Standard sessions end when the assistant disconnects. Restart its server to pair again.</p></div>}
      </section>
      {!!inactive.length && <section className="mcp-card"><header><h2>Previous sessions</h2></header>{inactive.map(registration)}</section>}
    </nav>
    <aside className="ai-stack">
      <section className="mcp-card"><header><h2>Recent activity</h2></header><div className="mcp-section">
        {state.activity.length ? <ol className="ai-events">{(allActivity ? [...state.activity] : state.activity.slice(-5)).reverse().map((entry,i)=><li key={i}>{text(entry)}</li>)}</ol>
          : <p>No activity recorded yet.</p>}
        {state.activity.length>5 && <button type="button" aria-expanded={allActivity} onClick={()=>setAllActivity(!allActivity)}>{allActivity ? "Show latest five" : "Show all activity ("+state.activity.length+")"}</button>}
      </div></section>
      <section className="ai-guide"><Icon name="database"/><h2>What can I share?</h2>
        <p>Choose Manage beside a connected assistant to grant access, copy a prompt for an available task or revoke access.</p>
        <p>Pairing alone grants no database access. Your assistant may send shared data to its provider or retain it.</p>
        <details><summary>How does this work?</summary><p>Connect assistant shows how to add DataStratum to Codex, Claude, Cursor, VS Code or another app that supports local MCP servers over STDIO. Your database credentials stay on this device.</p>
          <p>Start with schema access to ask which tables are related. For totals or trends, grant read-only SQL on a supported database and choose whether to review each result before sharing it.</p>
          <p>To find shared databases, ask the assistant to start with the first page of <code>get_session_context</code> or unfiltered <code>list_databases</code>. If it returns <code>nextAfter</code>, pass that value as <code>after</code> to the same tool.</p>
          <p>Return here to inspect proposals. Opening a draft leaves it unexecuted.</p>
          <button onClick={connect} disabled={busy}>See setup instructions</button></details>
      </section>
    </aside>
  </div>;
}
