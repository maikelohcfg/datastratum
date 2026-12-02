import { useEffect, useRef, useState } from "react";
import type { McpClient, McpQueryGrant, McpQueryReview, McpRowScope } from "../../../packages/contracts/src/index";
import { ExactDisclosureBody } from "./exact-disclosure-body";
import { RevokeDialog } from "./mcp-client-panels";
import { mcpNative } from "./mcp-clients-native";
import { text, type CatalogProps, type Run } from "./mcp-grant-review";
import { projectedPlan, queryApi } from "./mcp-query-native";
import { bigintKey } from "./mcp-row-native";
import { Heading, LoadScope, Projection, Source } from "./mcp-table-scope";

type Props={client:McpClient;busy:boolean;run:Run};
function Estimate({review}:{review:McpQueryReview}) {
  const {nodes,bytes}=projectedPlan(review);
  return <section className="mcp-card"><header><h2>Estimate the client can receive</h2>
    <p>{nodes.length} {nodes.length===1?"plan node":"plan nodes"} · PostgreSQL planner units</p></header>
    <table className="mcp-table" aria-label="Exact structural fields offered to the client in tree order"><thead><tr>
      {["Plan node","Startup","Total cost","Est. rows","Width (B)"].map(name=><th scope="col" key={name}>{name}</th>)}
    </tr></thead><tbody>{nodes.map((n,i)=><tr key={i}><th scope="row"><span aria-label={"Depth "+n.depth}>{n.depth>0 && "↳ "}</span>{n.type}
      {n.depth>1 && <small> · level {n.depth+1}</small>}</th><td>{n.startupCost}</td><td>{n.totalCost}</td><td>{n.rows}</td><td>{n.width}</td></tr>)}</tbody></table>
    <div className="mcp-section"><details><summary>Exact client response · {bytes} UTF-8 bytes</summary><ExactDisclosureBody body={review.resultJson}/></details></div>
    <div className="mcp-section"><h3>Local query</h3><ExactDisclosureBody body={review.sql} multiline/>
      <p><b>Planner binding</b> · <code>$1</code> · bigint · <code>{review.afterKey}</code></p>
      <p>The binding stays on this device. A new editor starts with the parameter empty.</p></div>
  </section>;
}
function QueryReview({client,review,run,busy,back,reload}:Props & {review:McpQueryReview;back:()=>void;reload:()=>void}) {
  const [allowEditor,allow]=useState(false),[consent,setConsent]=useState(false),[ended,end]=useState(false);
  if(ended)return <><Heading title="Review required" description="Check the current target and estimate before granting access."/>
    <button disabled={busy} onClick={reload}>Check selected table</button></>;
  return <><Heading title="Review query plan access" description="Let this paired client read one PostgreSQL estimate and choose whether it can open the query in DataStratum."/>
    <Source scope={review.scope}/><div className="mcg-columns"><Estimate review={review}/>
    <form className="mcp-card" onSubmit={e=>{e.preventDefault();if(!consent || busy)return;setConsent(false);
      void run(async()=>{try{return await mcpNative.grantQuery(client.id,review.id,allowEditor);}catch(error){end(true);throw error;}});}}>
      <header><h2>Grant to {text(client.label)}</h2><p>Current STDIO session · 15 minutes</p></header>
      <div className="mcp-section"><h3>Plan delivery</h3><p>Estimated row counts can reveal table size or selectivity. The client can forward the plan fields shown.
        Names, predicates, bindings and data rows stay on this device.</p></div>
      <div className="mcp-section"><label className="mcp-check"><input type="checkbox" disabled={busy} checked={allowEditor} onChange={e=>{allow(e.target.checked);setConsent(false);}}/>
        Also allow opening this SQL as an unsent desktop draft.</label><p>One new tab on this saved connection after plan delivery.</p></div>
      <div className="mcp-section"><label className="mcp-check"><input type="checkbox" disabled={busy} checked={consent} onChange={e=>setConsent(e.target.checked)}/>
        Share this exact estimate with {text(client.label)}.</label></div>
      <div className="mcp-actions"><button className="mcp-primary" disabled={busy || !consent}>Grant access</button>
        <button type="button" disabled={busy} onClick={back}>Change scope</button></div>
    </form></div></>;
}
function Configure({scope,reload,...props}:Props & {scope:McpRowScope;reload:()=>void}) {
  const [cols,setCols]=useState([scope.primaryKey]),[after,setAfter]=useState(""),[error,setError]=useState("");
  const [review,setReview]=useState<McpQueryReview|null>(null),[reading,setReading]=useState(false);
  const alive=useRef(false),pending=useRef(false),input=useRef<HTMLInputElement>(null);
  useEffect(()=>{alive.current=true;return ()=>{alive.current=false;};},[]);
  async function preview(){
    if(pending.current || props.busy)return;
    const boundary=after.trim();
    if(!bigintKey(boundary)){setError("Enter the exclusive starting key as a signed 64-bit integer.");input.current?.focus();return;}
    setError("");setReading(true);pending.current=true;
    try{const next=await queryApi.review(props.client.id,scope,cols,String(BigInt(boundary)));if(alive.current)setReview(next);}
    catch(error){if(alive.current)setError(typeof error==="string" ? text(error) : "The desktop could not validate this estimate. Check the target and its scope.");}
    finally{pending.current=false;if(alive.current)setReading(false);}
  }
  if(review)return <QueryReview {...props} review={review} back={()=>setReview(null)} reload={reload}/>;
  return <><Heading title="Review the generated query" description="Choose the columns and typed parameter for a local, five-row PostgreSQL estimate."/><Source scope={scope}/>
    <form className="mcp-card mr-setup" onSubmit={e=>{e.preventDefault();void preview();}}><header><h2>Query and binding</h2>
      <p>PostgreSQL estimates the generated statement without executing the query.</p></header>
      <fieldset className="mcp-section" disabled={props.busy || reading}><legend>Projected columns</legend><Projection scope={scope} cols={cols} setCols={setCols}/>
        <label>Start after {text(scope.primaryKey)}<input type="text" ref={input} maxLength={20} value={after}
          onChange={e=>{setAfter(e.target.value);setError("");}} placeholder="Exclusive bigint boundary" spellCheck={false}/></label>
        <p><code>$1</code> · bigint · {text(scope.primaryKey)} ascending · limit 5</p></fieldset>
      {error && <p className="mcp-notice" role="alert">{error}</p>}
      <div className="mcp-actions"><button className="mcp-primary" disabled={props.busy || reading}>{reading ? "Preparing estimate…" : "Preview estimate locally"}</button></div>
    </form></>;
}
const states:Record<string,[string,string]>={
  active:["Query grant active","The paired client can request the exact reviewed estimate once."],
  pendingEstimate:["Sending estimate","The bridge is waiting for the estimate’s STDIO receipt. You can revoke the remaining permissions."],
  delivered:["Estimate delivered","The bridge wrote the estimate to the client’s STDIO stream."],
  pendingEditor:["Opening SQL draft","The bridge is waiting for the desktop and the client to confirm the handoff. You can revoke the remaining permissions."],
  opened:["SQL draft opened","The desktop confirmed a new, unsent query tab on the reviewed connection."],
  revoked:["Query grant revoked","Remaining permissions have ended. The client may retain an earlier disclosure."],
  expired:["Query grant expired","The 15-minute deadline passed. Review a fresh estimate to authorize another request."],
  changed:["Review required","The target, privileges or reviewed estimate changed. The pending call was denied."],
  uncertainEstimate:["Plan delivery unconfirmed","The estimate may have reached the client. The grant has ended."],
  uncertainEditor:["Handoff unconfirmed","The opening receipt could not be confirmed. Check the desktop tabs before reviewing another estimate."],
};
function Receipt({client,grant,busy,run,again}:Props & {grant:McpQueryGrant;again:()=>void}) {
  const [dialog,confirm]=useState(false);
  const [title,description]=states[grant.status];
  const pending=["active","pendingEstimate","pendingEditor"].includes(grant.status) || grant.status==="delivered" && grant.allowEditor;
  return <><Heading title={title} description={description}/><Source scope={grant.review.scope}/>
    <section className="mcp-card mr-setup"><header><h2>Reviewed permissions</h2><p>{text(client.label)} · Current paired session</p></header>
    <div className="mcp-section"><p><b>Estimate</b> · {grant.review.nodeCount} {grant.review.nodeCount===1?"plan node":"plan nodes"}</p>
      <p><b>Open in desktop</b> · {grant.allowEditor ? "One fresh SQL draft after plan delivery" : "Estimate only"}</p>
      <p><b>Expires</b> · {new Date(grant.expiresAt).toLocaleString()}</p>
      {grant.status==="active" && <details><summary>Exact client response · {projectedPlan(grant.review).bytes} UTF-8 bytes</summary>
        <ExactDisclosureBody body={grant.review.resultJson}/></details>}</div>
      <div className="mcp-actions">{pending ? <button disabled={busy} onClick={()=>confirm(true)}>Revoke grant…</button> :
        <button disabled={busy || !client.connected} onClick={again}>Review another estimate</button>}</div></section>
    {dialog && pending && <RevokeDialog scope="query" label={client.label} close={yes=>{confirm(false);if(yes)void run(()=>mcpNative.revokeQuery(client.id,grant.id));}}/>}</>;
}
export function McpQueryWorkspace({client,busy,run,back,notice,...catalog}:CatalogProps & Props & {back:()=>void;notice:string}) {
  const [previous,setPrevious]=useState<string|null>(null);
  const grant=client.query, props={client,busy,run};
  return <div className="mcp-scroll"><main className="mcp-layout mcg-layout mr-layout">
    <div className="mcp-crumb">Workspace / <button disabled={busy} onClick={back}>External clients</button> / {text(client.label)}</div>
    {notice && <p className="mcp-notice" role="status">{notice}</p>}
    {grant && grant.id!==previous ? <Receipt {...props} key={grant.id} grant={grant} again={()=>setPrevious(grant.id)}/> :
      <LoadScope {...catalog} key={JSON.stringify([catalog.target?.sessionId,catalog.target?.connectionRevision,catalog.preferred?.schema,catalog.preferred?.name])}
        client={client} title="Review the generated query" load={queryApi.scope}>
        {(scope,reload)=><Configure {...props} key={scope.id} scope={scope} reload={reload}/>}</LoadScope>}
  </main></div>;
}
