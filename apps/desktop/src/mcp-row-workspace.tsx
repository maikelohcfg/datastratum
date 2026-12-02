import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { McpClient, McpRowGrant, McpRowReview, McpRowScope } from "../../../packages/contracts/src/index";
import { ExactDisclosureBody } from "./exact-disclosure-body";
import { RevokeDialog } from "./mcp-client-panels";
import { mcpNative } from "./mcp-clients-native";
import { type CatalogProps, type Run, text, objectName } from "./mcp-grant-review";
import { bigintKey, reviewedRows, rowApi } from "./mcp-row-native";
import "./mcp-row.css";

function Heading({title,description}:{title:string;description:string}) {
  const h=useRef<HTMLHeadingElement>(null);
  useLayoutEffect(()=>{h.current?.focus({preventScroll:true});},[title]);
  return <><h1 tabIndex={-1} ref={h}>{title}</h1><p>{description}</p></>;
}
function Source({scope:s}:{scope:McpRowScope}) {
  return <dl className="mr-source"><div><dt>Saved connection</dt><dd>{text(s.connectionName)} · revision {s.connectionRevision}</dd></div>
    <div><dt>PostgreSQL table</dt><dd>{text(s.database)} · <code>{objectName(s.schema,s.table)}</code></dd></div>
    <div><dt>Read-only role</dt><dd><code>{text(s.role)}</code></dd></div></dl>;
}
function WindowFacts({review}:{review:McpRowReview}) {
  return <p><b>Window</b> · <code>{text(review.scope.primaryKey)} ASC</code> · {review.afterKey===null ? "from first key" : "after "+review.afterKey} · up to {review.limit} {review.limit===1 ? "row" : "rows"}</p>;
}

function Disclosure({review,client,busy,run,change,reload}:{review:McpRowReview; client:McpClient; busy:boolean; run:Run; change:()=>void;reload:()=>void}) {
  const {value,bytes}=reviewedRows(review);
  const [minutes,setMinutes]=useState(15),[consent,setConsent]=useState(false);
  const [ended,setEnded]=useState(false);
  if(ended)return <><Heading title="Check the row window" description="Review the current table and its values before granting access."/>
    <button disabled={busy} onClick={reload}>Check selected table</button></>;
  return <><Heading title="Review row-read grant" description="Allow this paired client to receive one exact page of PostgreSQL data."/><Source scope={review.scope}/>
    <div className="mcg-columns"><section className="mcp-card"><header className="mcg-heading"><div><h2>Rows the client can receive</h2>
      <p>{review.rowCount} {review.rowCount===1?"row":"rows"} · {review.columns.length} columns · {bytes} bytes</p></div>
      <button disabled={busy} onClick={change}>Change scope</button></header>
      <table className="mcp-table mr-table" aria-label="Exact rows offered to the client"><thead><tr>{value.columns.map(c=><th scope="col" key={c.name}>
        {text(c.name)}<small>{text(c.type)}</small></th>)}</tr></thead><tbody>{value.rows.map((row,i)=><tr key={i}>{row.map((v,j)=><td key={j}>
          {v===null ? <i>SQL NULL</i> : <code>{v==="SQL NULL" ? '"SQL NULL"' : typeof v==="string" ? text(v) : String(v)}</code>}</td>)}</tr>)}</tbody></table>
      {!review.rowCount && <p className="mcp-section">No rows match this window. The client can receive the column definitions and an empty rows array.</p>}
      <div className="mcp-section"><WindowFacts review={review}/></div><div className="mcp-section"><details><summary>Exact result · {bytes} UTF-8 bytes</summary>
        <ExactDisclosureBody body={review.resultJson}/></details></div></section>
      <form className="mcp-card" onSubmit={e=>{e.preventDefault();if(!consent || busy)return;
        setConsent(false);void run(async()=>{
          try{return await mcpNative.grantRow(client.id,review.id,minutes);}
          catch(error){setEnded(true);throw error;}
        });}}>
        <header><h2>Grant to {text(client.label)}</h2><p>Paired STDIO session · Local OS account</p></header>
        <div className="mcp-section"><label>Expires after<select value={minutes} disabled={busy} onChange={e=>{setMinutes(Number(e.target.value));setConsent(false);}}>
          <option value={15}>15 minutes</option><option value={60}>1 hour</option></select></label>
          <p>One delivery within this session. A changed row, scope or role requires a fresh review.</p></div>
        <div className="mcp-section"><label className="mcp-check"><input type="checkbox" checked={consent} disabled={busy} onChange={e=>setConsent(e.target.checked)}/>
          Allow this client to receive the exact result shown.</label><p>The client can retain or forward the values it receives.</p>
          <button className="mcp-primary" disabled={busy || !consent}>Grant one row read</button></div>
      </form></div></>;
}

function ChooseWindow({scope,client,busy,run,reload}:{scope:McpRowScope;client:McpClient;busy:boolean;run:Run;reload:()=>void}) {
  const [cols,setCols]=useState<string[]>([scope.primaryKey]),[after,setAfter]=useState(""),[limit,setLimit]=useState(5);
  const [review,setReview]=useState<McpRowReview|null>(null),[error,setError]=useState(""),[reading,setReading]=useState(false);
  const alive=useRef(false),pending=useRef(false),input=useRef<HTMLInputElement>(null),hint=useId();
  useEffect(()=>{alive.current=true;return ()=>{alive.current=false;};},[]);
  async function preview() {
    if(pending.current || busy)return;
    const boundary=after.trim();
    if(boundary && !bigintKey(boundary)){setError("Enter a signed 64-bit integer or leave the field empty.");input.current?.focus();return;}
    pending.current=true;setReading(true);setError("");
    try {
      const next=await rowApi.preview(client.id,scope,cols,boundary ? String(BigInt(boundary)) : null,limit);
      if(alive.current)setReview(next);
    } catch(e){if(alive.current)setError(typeof e==="string" ? text(e) : "The desktop could not prepare this row window. Check its scope and permissions.");}
    finally{pending.current=false;if(alive.current)setReading(false);}
  }
  if(review)return <Disclosure review={review} client={client} busy={busy} run={run} reload={reload} change={()=>setReview(null)}/>;
  return <><Heading title="Choose a row window" description="Select the values to preview on this device before granting access."/><Source scope={scope}/>
    <form className="mcp-card mr-setup" onSubmit={e=>{e.preventDefault();void preview();}}><header><h2>Read from {objectName(scope.schema,scope.table)}</h2>
      <p>Only supported columns visible to the restricted role are listed.</p></header>
      <fieldset className="mcp-section" disabled={busy || reading}><legend>Columns to share</legend>
        {scope.columns.map(c=><label className="mcp-check" key={c.name}><input type="checkbox" checked={cols.includes(c.name)}
          disabled={c.name===scope.primaryKey || (cols.length===3 && !cols.includes(c.name))}
          onChange={e=>{const selected=new Set(cols);if(e.target.checked)selected.add(c.name);else selected.delete(c.name);
            setCols([scope.primaryKey,...scope.columns.map(s=>s.name).filter(n=>n!==scope.primaryKey && selected.has(n))]);}}/>
          <code>{text(c.name)}</code> · {text(c.nativeType)}{c.name===scope.primaryKey && " · primary key, included"}</label>)}
        <label>Start after {text(scope.primaryKey)}<input type="text" ref={input} value={after} maxLength={20} aria-describedby={hint}
          onChange={e=>{setAfter(e.target.value);setError("");}} placeholder="From first key" spellCheck={false}/></label>
        <p id={hint}>Exclusive bigint boundary. Keys are sorted in ascending order.</p>
        <label>Row limit<select value={limit} onChange={e=>{setLimit(Number(e.target.value));setError("");}}>
          {[1,3,5].map(n=><option key={n} value={n}>{n} {n===1?"row":"rows"}</option>)}</select></label>
        <p>The complete result must fit in 4 KiB.</p></fieldset>
      {error && <p className="mcp-notice" role="alert">{error}</p>}
      <div className="mcp-actions"><button className="mcp-primary" disabled={busy || reading}>{reading ? "Reading row window…" : "Preview rows locally"}</button></div>
    </form></>;
}

const receipts:Record<string,[string,string]>={
  active:["Active row grant","The paired client can discover this grant and request the reviewed page once."],
  delivered:["Page delivered","The bridge wrote the reviewed page to the client’s STDIO stream. This grant has been consumed."],
  uncertain:["Delivery unconfirmed","The page may have reached the client. This grant cannot be replayed."],
  expired:["Row grant expired","The grant deadline passed. A fresh review is required."],
  revoked:["Row grant revoked","This session can no longer read this page. Previously delivered values may remain with the client."],
  changed:["Row access changed","The reviewed rows, source or role permissions changed. Review a fresh window."],
  disconnected:["Bridge disconnected","The paired transport closed. Review a new grant after pairing again."],
};
function Receipt({grant,client,busy,run,restart}:{grant:McpRowGrant;client:McpClient;busy:boolean;run:Run;restart:()=>void}) {
  const [confirm,setConfirm]=useState(false);
  const [title,description]=receipts[grant.status];
  return <><Heading title={title} description={description}/><Source scope={grant.review.scope}/>
    <section className="mcp-card mr-setup"><header><h2>Reviewed scope</h2><p>{text(client.label)} · Current STDIO session</p></header>
      <div className="mcp-section"><p><b>Columns</b> · {grant.review.columns.map(text).join(", ")}</p>
        <p><b>Reviewed rows</b> · {grant.review.rowCount}</p>{grant.status==="active" ? <WindowFacts review={grant.review}/> :
          <p><b>Order and limit</b> · <code>{text(grant.review.scope.primaryKey)} ASC</code> · up to {grant.review.limit} {grant.review.limit===1?"row":"rows"}</p>}
        <p><b>Expires</b> · {new Date(grant.expiresAt).toLocaleString()}</p></div><div className="mcp-actions">
        {grant.status==="active" ? <button disabled={busy} onClick={()=>setConfirm(true)}>Revoke row grant…</button> :
          <button disabled={busy || !client.connected} onClick={restart}>Review another page</button>}</div></section>
      {confirm && grant.status==="active" && <RevokeDialog scope="row" label={client.label} close={yes=>{setConfirm(false);if(yes)void run(()=>mcpNative.revokeRow(client.id,grant.id));}}/>}</>;
}
function LoadScope({client,target,preferred,busy,run}:CatalogProps & {client:McpClient;busy:boolean;run:Run}) {
  const [scope,setScope]=useState<McpRowScope|null>(null),[error,setError]=useState(""),[retry,setRetry]=useState(0);
  useEffect(()=>{
    let current=true;
    if(!target || target.environmentLaunched || !preferred)return;
    setScope(null);setError("");
    rowApi.scope(client.id,target,preferred.schema,preferred.name).then(s=>{if(current)setScope(s);},e=>{
      if(current)setError(typeof e==="string" ? text(e) : "The restricted database role could not read the selected table.");});
    return ()=>{current=false;};
  },[client.id,target?.sessionId,target?.connectionRevision,target?.environmentLaunched,preferred?.schema,preferred?.name,retry]);
  if(scope)return <ChooseWindow key={scope.id} scope={scope} client={client} busy={busy} run={run} reload={()=>setRetry(r=>r+1)}/>;
  return <><Heading title="Choose a row window" description={!target || target.environmentLaunched || !preferred ?
    "Select a base table in a saved PostgreSQL connection in Explorer, then open External clients." : error || "Checking columns available to the restricted role…"}/>
    {error && <button onClick={()=>setRetry(r=>r+1)}>Check selected table</button>}</>;
}

export function McpRowWorkspace({client,busy,run,back,notice,...catalog}:CatalogProps & {client:McpClient;busy:boolean;run:Run;back:()=>void;notice:string}) {
  const [previous,setPrevious]=useState<string|null>(null);
  const grant=client.rowRead;
  return <div className="mcp-scroll"><main className="mcp-layout mcg-layout mr-layout">
    <div className="mcp-crumb">Workspace / <button disabled={busy} onClick={back}>External clients</button> / {text(client.label)}</div>
    {notice && <p className="mcp-notice" role="status">{notice}</p>}
    {grant && grant.id!==previous ? <Receipt key={grant.id} grant={grant} client={client} busy={busy} run={run} restart={()=>setPrevious(grant.id)}/> :
      <LoadScope {...catalog} key={JSON.stringify([catalog.target?.sessionId,catalog.target?.connectionRevision,catalog.preferred?.schema,catalog.preferred?.name])} client={client} busy={busy} run={run}/>}
  </main></div>;
}
