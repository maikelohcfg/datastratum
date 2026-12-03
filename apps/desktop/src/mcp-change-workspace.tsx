import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { McpChangeGrant, McpChangeReceipt, McpChangeScope, McpClient } from "../../../packages/contracts/src/index";
import { ExactDisclosureBody } from "./exact-disclosure-body";
import { captureChange, observations, type ProposalCell } from "./mcp-change-native";
import { mcpNative } from "./mcp-clients-native";
import { objectName, text, type Run } from "./mcp-grant-review";
import { Heading } from "./mcp-table-scope";
import "./mcp-change.css";

type Props={busy:boolean;run:Run};
const headings:Record<string,[string,string]>={
  granted:["Proposal scope active","The paired client may propose one replacement for the selected staging cell."],
  proposed:["Row change proposed","The replacement is sealed. The client can request a desktop decision."],
  review:["Review staging row change","The paired client has requested approval to change one field in PostgreSQL."],
  running:["Applying approved change","The desktop consumed the one-time approval and admitted the transaction."],
  committed:["Staging change committed","PostgreSQL acknowledged the commit for one affected row."],
  failed:["Staging change rolled back","PostgreSQL confirmed that the transaction rolled back."],
  conflict:["Row changed before apply","The guarded update matched zero rows. The transaction rolled back."],
  archived:["Conflict reviewed","The database value was kept. A different change requires a fresh selection and approval."],
  unknown:["Commit outcome unknown","Verify on a fresh session before considering a new change. The original request cannot be replayed."],
  declined:["Request declined","The desktop declined this proposal."],denied:["Request denied","The proposal no longer authorizes a change to this cell."],
  expired:["Proposal expired","The scope or decision deadline passed."],revoked:["Proposal scope revoked","The client’s remaining proposal permissions have ended."],
};
function CellValue({value}:{value:string}){
  return <span className="mch-value"><code dir="ltr">{text(value)}</code>{(value==="" || /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(value)) &&
    <details><summary>Exact UTF-8 · {new TextEncoder().encode(value).length} bytes</summary>
      <code>{value ? Array.from(new TextEncoder().encode(value),b=>b.toString(16).padStart(2,"0")).join(" ") : "Empty text"}</code></details>}</span>;
}
function Source({scope:s}:{scope:McpChangeScope}){
  return <dl className="mr-source"><div><dt>Saved staging connection</dt><dd>{text(s.connectionName)} · revision {s.connectionRevision}</dd></div>
    <div><dt>Database and table</dt><dd>{text(s.database)} · {objectName(s.schema,s.table)}</dd></div>
    <div><dt>Write role</dt><dd><code>{text(s.writer)}</code></dd></div></dl>;
}
function Identity({scope:s}:{scope:McpChangeScope}){
  return <header><h2>{objectName(s.schema,s.table)} · {text(s.column)}</h2><p>Primary key · <code>{text(s.keyColumn)} = {s.keyValue}</code> · bigint</p></header>;
}
function Difference({grant:g}:{grant:McpChangeGrant}){
  return <div className="mch-diff"><div><small>Expected · text</small><CellValue value={g.scope.expected}/></div>
    {g.replacement!==null && <div><small>Proposed · text</small><CellValue value={g.replacement}/></div>}</div>;
}
function ExactChange({grant:g,expanded=false}:{grant:McpChangeGrant;expanded?:boolean}){
  const s=g.scope;
  const parameters=[["$1 · text",g.replacement],["$2 · bigint",s.keyValue],["$3 · text",s.expected],["$4 · oid",s.relationOid],["$5 · xid",s.xmin],["$6 · numeric",s.wrapBoundary]];
  const content=<><ExactDisclosureBody body={s.sql} multiline/><dl className="mch-bindings">{parameters.map(([k,v])=><div key={k}><dt>{k}</dt>
    <dd>{v!==null && <CellValue value={v}/>}</dd></div>)}</dl></>;
  return expanded ? <section><h3>Exact SQL and six typed parameters</h3>{content}</section> :
    <details><summary>Exact SQL and six typed parameters</summary>{content}</details>;
}
function ChangeDecision({grant:g,revoke,close}:{grant:McpChangeGrant;revoke:boolean;close:(apply:boolean)=>void}){
  const modal=useRef<HTMLDialogElement>(null),back=useRef<HTMLButtonElement>(null),id=useId();
  useLayoutEffect(()=>{const dialog=modal.current!,origin=document.activeElement;dialog.showModal();back.current?.focus();return ()=>{
    dialog.close();if(origin instanceof HTMLElement && origin.isConnected)origin.focus();
  };},[]);
  return <dialog ref={modal} aria-labelledby={id} className="mcp-modal mch-modal" onCancel={e=>{e.preventDefault();close(false);}}>
    <h2 id={id}>{revoke ? "Revoke proposal scope?" : "Approve this staging change?"}</h2>
    <p>{revoke ? g.phase==="running" ? "End this client’s access to the receipt. The desktop can still stop work before commit dispatch. A commit already sent to PostgreSQL can finish. Check the local job receipt for its outcome." : g.jobId ? "End this client’s access to the job status. The local receipt remains available." : "End the remaining permissions for this cell and paired client." : "This decision allows one guarded UPDATE in one transaction."}</p>
    <Source scope={g.scope}/><Identity scope={g.scope}/>
    {!revoke && <><Difference grant={g}/><ExactChange grant={g} expanded/></>}
    <div className="mcp-actions"><button ref={back} onClick={()=>close(false)}>Back to review</button>
      <button className="mcp-primary" onClick={()=>close(true)}>{revoke ? "Revoke scope" : "Approve and apply once"}</button></div></dialog>;
}
function Scope({cell,client,consume,...props}:Props & {cell:ProposalCell;client:McpClient;consume:()=>void}){
  const [scope,setScope]=useState<McpChangeScope|null>(null),[error,setError]=useState(""),[allowed,allow]=useState(false),[attempt,setAttempt]=useState(0);
  useEffect(()=>{
    let live=true;setScope(null);allow(false);setError("");
    captureChange(client.id,cell).then(s=>{if(live)setScope(s);},e=>{if(live)setError(typeof e==="string" ? text(e) : "The selection no longer matches this cell. Select it again in Table Data.");});
    return ()=>{live=false;};
  },[cell,client.id,attempt]);
  return <><Heading title="Allow a row change proposal" description="Choose whether this paired client can propose one replacement for the selected staging cell."/>
    {scope ? <><Source scope={scope}/><div className="mcg-columns"><section className="mcp-card"><Identity scope={scope}/>
      <div className="mcp-section"><h3>Selected cell</h3><p>Current value · text</p><CellValue value={scope.expected}/></div></section>
      <section className="mcp-card"><header><h2>Grant to {text(client.label)}</h2><p>Current STDIO session · 15 minutes · 1 proposal</p></header>
        <div className="mcp-section"><p>The client receives an opaque handle, the field type and its available operations. The table, key and current value stay local.</p>
        <label className="mcp-check"><input type="checkbox" checked={allowed} disabled={props.busy} onChange={e=>allow(e.target.checked)}/>Allow this client to submit one replacement text value.</label></div>
        <div className="mcp-actions"><button className="mcp-primary" disabled={!allowed || props.busy} onClick={()=>{allow(false);consume();void props.run(()=>mcpNative.grantChange(client.id,scope.id));}}>Allow one proposal</button></div></section></div></> :
      <p role="status">{error || "Checking the saved staging target and restricted write role…"} {error && <button onClick={()=>setAttempt(n=>n+1)}>Check selected cell</button>}</p>}</>;
}
export function ChangeHistory({items,busy,run}:{items:McpChangeReceipt[]}&Props) {
  if(!items.length)return null;
  return <section className="mcp-card mch-history"><header><h2>Local row change receipts</h2><p>Desktop job status and fresh-session observations</p></header>
    {items.map(r=><div className="mcp-section" key={r.jobId}><b>{headings[r.status]?.[0] ?? text(r.status)}</b><p>Job <code>{text(r.jobId)}</code></p>
      {r.sqlstate && <p>PostgreSQL · SQLSTATE <code>{text(r.sqlstate)}</code></p>}
      {r.observation && <p role="status">{observations[r.observation] ?? text(r.observation)}</p>}
      {r.canVerify && <button disabled={busy} onClick={()=>void run(()=>mcpNative.verifyChange(r.jobId))}>Verify on fresh session</button>}
      {r.status==="conflict" && <button disabled={busy} onClick={()=>void run(()=>mcpNative.archiveChange(r.jobId))}>Keep database value</button>}</div>)}</section>;
}
function Grant({grant:g,client,receipts,reviewFresh,...props}:Props & {grant:McpChangeGrant;client:McpClient;receipts:McpChangeReceipt[];reviewFresh:(()=>void)|null}){
  const [dialog,show]=useState<"approve"|"revoke"|null>(null),deadline=Date.parse(g.decisionExpiresAt ?? g.expiresAt);
  const decision=g.canRevoke && g.phase==="review" && !!g.approvalId && !!g.digest && Date.now()<deadline;
  const sameValue=g.replacement===g.scope.expected;
  const pending=["granted","proposed","review"].includes(g.phase);
  const receipt=receipts.find(r=>r.jobId===g.jobId);
  const [title,description]=headings[g.phase];
  const observation=g.observation ?? receipt?.observation;
  const decide=(approve:boolean)=>{if(decision && g.approvalId && g.digest && Date.now()<deadline)void props.run(()=>mcpNative.decideChange(client.id,g.approvalId!,g.digest!,approve));};
  return <><Heading title={title} description={description}/><Source scope={g.scope}/><div className="mcg-columns">
    <section className="mcp-card"><Identity scope={g.scope}/><div className="mcp-section"><Difference grant={g}/>
      <p>Requires the original key, value, physical relation and row version to match.</p></div>
      {g.replacement!==null && <div className="mcp-section"><ExactChange grant={g}/></div>}
      {observation && <div className="mcp-section"><h3>{observations[observation]}</h3>{observation!=="oversized" && g.observed!==null && <CellValue value={g.observed}/>}
        {g.phase==="unknown" && <p>The original commit remains unconfirmed.</p>}</div>}
    </section><section className="mcp-card"><header><h2>{g.phase==="review" ? "Desktop decision" : "Request receipt"}</h2><p>{text(client.label)} · Staging</p></header>
      <div className="mcp-section"><p>{g.phase==="review" && sameValue ? "The proposed text matches the current value. Decline this request." : "One guarded UPDATE holds the row lock until commit or rollback."}</p>
        {pending && <p>{g.phase==="review" ? "Decision expires" : "Scope expires"} · {new Date(deadline).toLocaleString()}</p>}
        {g.jobId && <p>Job <code>{text(g.jobId)}</code></p>}{receipt?.sqlstate && <p>PostgreSQL · SQLSTATE <code>{text(receipt.sqlstate)}</code></p>}</div>
      <div className="mcp-actions">{g.phase==="review" && <><button className="mcp-primary" disabled={props.busy || !decision || sameValue} onClick={()=>show("approve")}>Review approval…</button>
        <button disabled={props.busy || !decision} onClick={()=>decide(false)}>Decline</button></>}
        {g.canRevoke && <button disabled={props.busy} onClick={()=>show("revoke")}>Revoke scope…</button>}
        {receipt?.canVerify && g.jobId && <button disabled={props.busy} onClick={()=>void props.run(()=>mcpNative.verifyChange(g.jobId!))}>Verify on fresh session</button>}
        {g.phase==="conflict" && g.jobId && <button disabled={props.busy} onClick={()=>void props.run(()=>mcpNative.archiveChange(g.jobId!))}>Keep database value</button>}
        {!pending && g.phase!=="running" && (reviewFresh || !["unknown","conflict"].includes(g.phase) || receipt?.canVerify===false) && (reviewFresh ? <button disabled={props.busy} onClick={reviewFresh}>Review selected cell</button> : <p>Select the current cell in Table Data to start a new proposal.</p>)}
      </div></section></div>
    {((dialog==="approve" && decision) || (dialog==="revoke" && g.canRevoke)) && <ChangeDecision grant={g} revoke={dialog==="revoke"}
      close={yes=>{show(null);if(yes && !props.busy){if(dialog==="revoke")void props.run(()=>mcpNative.revokeChange(client.id,g.id));else decide(true);}}}/>}</>;
}

export function McpChangeWorkspace({cell,usedCells,clients,initialClient,receipts,busy,run,back,notice}:Props & {cell:ProposalCell|null;usedCells:WeakSet<ProposalCell>;clients:McpClient[];initialClient:string|null;receipts:McpChangeReceipt[];back:()=>void;notice:string}){
  const candidates=clients.filter(c=>c.change || c.connected && ["paired","active"].includes(c.status));
  const [choice,choose]=useState(initialClient ?? ""),[skip,setSkip]=useState("");
  const selected=candidates.find(c=>c.id===choice) ?? (!choice && candidates.length===1 ? candidates[0] : null);
  const grant=selected?.change,props={busy,run};
  const pendingCell=cell && grant && ["unknown","conflict"].includes(grant.phase) && receipts.some(r=>r.jobId===grant.jobId && r.canVerify) &&
    cell.target.connectionId===grant.scope.connectionId && cell.schema===grant.scope.schema && cell.table===grant.scope.table &&
    cell.field===grant.scope.column && cell.keyValue===grant.scope.keyValue;
  return <div className="mcp-scroll"><div className="mcp-layout mcg-layout"><div className="mcp-crumb">Workspace / <button disabled={busy} onClick={back}>External clients</button> / Staging row proposal</div>
    {notice && <p className="mcp-notice" role="status">{notice}</p>}
    {candidates.length>1 && <label>Paired client<select value={selected?.id ?? ""} disabled={busy} onChange={e=>{choose(e.target.value);setSkip("");}}>
      <option value="">Choose a client</option>{candidates.map(c=><option key={c.id} value={c.id}>{text(c.label)} · {text(c.id.slice(0,8))}</option>)}</select></label>}
    {selected && grant && grant.id!==skip ? <Grant {...props} key={JSON.stringify([grant.id,grant.approvalId,grant.digest,grant.phase,grant.canRevoke])} grant={grant} client={selected} receipts={receipts}
      reviewFresh={cell && !pendingCell && !usedCells.has(cell) && selected.connected ? ()=>setSkip(grant.id) : null}/> :
      selected?.connected && cell ? <Scope {...props} key={selected.id} client={selected} cell={cell} consume={()=>usedCells.add(cell)}/> : <><Heading title="Proposal scope" description={candidates.length ? selected ? "Select an eligible staging cell in PostgreSQL Table Data." : "Choose the paired client that can propose one replacement." : "Pair a local MCP client to review this staging cell."}/>
        {!candidates.length && <button onClick={back}>Configure a client</button>}<ChangeHistory items={receipts} {...props}/></>}
  </div></div>;
}
