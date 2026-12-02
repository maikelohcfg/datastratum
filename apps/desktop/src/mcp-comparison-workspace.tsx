import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { McpClient, McpComparisonReview, SnapshotReceipt } from "../../../packages/contracts/src/index";
import { ExactDisclosureBody } from "./exact-disclosure-body";
import { comparisonGrantApi, reviewedResult } from "./mcp-comparison-native";
import { classLabels, kindLabels, objectId } from "./schema-comparison-native";
import { text, type Run } from "./mcp-grant-review";
import { mcpNative } from "./mcp-clients-native";
import { RevokeDialog } from "./mcp-client-panels";
import "./mcp-comparison.css";

function CapturePair({reference,target}: {reference: SnapshotReceipt; target: SnapshotReceipt}) {
  const cards = [["Reference",reference],["Target",target]] as const;
  return <><div className="mcg-pair">{cards.map(([label,r]) => <article className="mcp-card mcg-capture" key={label}>
    <div><strong>{label}</strong><small>Capture {r.sequence}</small></div><h3>{text(r.connectionName)}</h3>
    <p><code>{text(r.database)}.{text(r.schema)}</code></p><p>{text(r.role)} · Profile revision {r.connectionRevision} · {r.coverage === "limited" ? "Limited visibility" : "Captured scope"}</p>
  </article>)}</div><details className="mcg-identities"><summary>Capture identities and fingerprints</summary><div className="mcg-pair">
    {cards.map(([label,r])=><dl key={label}><dt>{label} capture ID</dt><dd><code>{r.id}</code></dd><dt>Saved connection ID</dt><dd><code>{r.connectionId}</code></dd>
      <dt>SHA-256</dt><dd><code>{r.fingerprint}</code></dd></dl>)}</div></details></>;
}
function ComparisonResult({review}: {review: McpComparisonReview}) {
  const [expanded,setExpanded]=useState(false);
  const {value,bytes}=reviewedResult(review), limited=[review.reference,review.target].some(r=>r.coverage==="limited");
  return <section className="mcp-card"><header><h2>What the client can read</h2>
    <p>{value.observations.length} {limited ? "confirmed" : "structural differences"}{limited && " · "+value.uncertainCount+" uncertain"} · <code>{text(value.schema)}</code></p></header>
    {limited && <p className="mcp-section" role="note">Capture visibility is limited. The client receives the uncertainty count. Names from uncertain observations stay local.</p>}
    {!!value.observations.length && <table className="mcp-table mcg-table" aria-label="Reviewed structural differences"><thead><tr><th>Object</th><th>Classification</th></tr></thead>
      <tbody>{(expanded ? value.observations : value.observations.slice(0,3)).map(row=><tr key={objectId(row)}><td>
        <code>{text(row.name)}</code><small>{kindLabels[row.kind]} · {text(row.table)}</small></td><td>{classLabels[row.classification]}</td></tr>)}</tbody></table>}
    {!value.observations.length && !limited && <p className="mcp-section">Both captures contain the same observed definitions.</p>}
    {value.observations.length>3 && <div className="mcp-section"><button aria-expanded={expanded} onClick={()=>setExpanded(v=>!v)}>{expanded ? "Show first 3" : "Show all "+value.observations.length+" differences"}</button></div>}
    <div className="mcp-section"><details><summary>Exact comparison result · {bytes} bytes</summary><ExactDisclosureBody body={review.resultJson}/></details>
      <p>The result contains identifiers and classifications. Column values, native definitions and SQL stay local.</p></div></section>;
}
function Consent({review,client,busy,run}: {review: McpComparisonReview; client: McpClient; busy:boolean; run:Run}) {
  const [minutes,setMinutes]=useState(15), [allow,setAllow]=useState(false), [consent,setConsent]=useState(false);
  return <form className="mcp-card" onSubmit={e=>{e.preventDefault(); if (busy || !consent) return; setConsent(false);
    void run(()=>mcpNative.grantComparison(client.id,review.id,minutes,allow));}}>
    <header><h2>Grant to {text(client.label)}</h2><p>Paired STDIO session · Local account</p></header>
    <fieldset className="mcp-section" disabled={busy}><label>Duration<select value={minutes} onChange={e=>{setMinutes(Number(e.target.value)); setConsent(false);}}>
      <option value={15}>15 minutes</option><option value={60}>1 hour</option></select></label>
      <label className="mcp-check"><input type="checkbox" disabled={!review.canPropose} checked={allow} onChange={e=>{setAllow(e.target.checked);setConsent(false);}}/>
        Allow the client to open a migration proposal in DataStratum</label><p>{review.canPropose ? "Opens the plan for this pair in a desktop tab. Execution needs a separate desktop decision." :
          "Opening a proposal requires complete captures and a current plan with actionable changes."}</p></fieldset>
    <div className="mcp-section"><label className="mcp-check"><input type="checkbox" checked={consent} disabled={busy} onChange={e=>setConsent(e.target.checked)}/>
      Allow this session to receive the exact comparison result.</label><p>The client may retain or forward it.</p>
      <button className="mcp-primary" disabled={!consent || busy}>Grant comparison access</button></div>
  </form>;
}
const optionLabel=(r:SnapshotReceipt)=>[text(r.connectionName),text(r.database)+"."+text(r.schema),"Capture "+r.sequence,text(r.role)].join(" · ");
function SelectCaptures({client,busy,run}: {client:McpClient; busy:boolean; run:Run}) {
  const [captures,setCaptures]=useState<SnapshotReceipt[]>([]), [referenceId,setReference]=useState(""), [targetId,setTarget]=useState("");
  const [review,setReview]=useState<McpComparisonReview|null>(null), [choosing,setChoosing]=useState(true);
  const [message,setMessage]=useState("Checking saved captures…"), [attempt,setAttempt]=useState(0);
  const generation=useRef(0);
  const [nextOffset,setNextOffset]=useState<number|null>(null),[loading,setLoading]=useState(false);
  useEffect(()=>{
    let current=true;
    setReview(null);setLoading(false);setNextOffset(null);setMessage("Checking saved captures…");setCaptures([]);setReference("");setTarget("");setChoosing(true);
    comparisonGrantApi.captures(client.id,0).then(page=>{if(!current)return; const list=page.items;setNextOffset(page.nextOffset);
      const first=list.find(r=>list.some(t=>t.id!==r.id && t.schema===r.schema));
      setCaptures(list);setReference(first?.id??"");setTarget(list.find(t=>first && t.id!==first.id && t.schema===first.schema)?.id??"");
      setMessage(first ? "" : page.nextOffset !== null ? "Load more captures to find a compatible pair." : "No compatible pair is available. Save two current PostgreSQL captures of the same schema.");},
      ()=>{if(current)setMessage("The saved captures are unavailable. Check the paired session and saved connections.");});
    return ()=>{current=false; ++generation.current;};
  },[client.id,attempt]);
  const reference=captures.find(r=>r.id===referenceId), targets=captures.filter(r=>r.id!==referenceId&&r.schema===reference?.schema);
  const target=targets.find(r=>r.id===targetId);
  async function more() {
    if(nextOffset===null || loading || busy)return;
    const seq=generation.current; setLoading(true);
    try {
      const page=await comparisonGrantApi.captures(client.id,nextOffset);
      if(seq!==generation.current)return;
      const merged=Array.from(new Map([...captures,...page.items].map(r=>[r.id,r])).values());
      setNextOffset(page.nextOffset);setCaptures(merged);
      const first=merged.find(r=>merged.some(t=>t.id!==r.id && r.schema===t.schema));
      if(!reference && first){setReference(first.id);setTarget(merged.find(t=>t.id!==first.id && t.schema===first.schema)!.id);}
      setMessage(first ? "" : page.nextOffset!==null ? "Load more captures to find a compatible pair." : "No compatible pair is available.");
    } catch {if(seq===generation.current)setMessage("More captures could not be read. Check the saved connections and try again.");}
    finally {if(seq===generation.current)setLoading(false);}
  }
  function change(){++generation.current;setReview(null);setChoosing(true);setMessage("");}
  async function load(){
    if(!reference || !target || busy)return;
    const seq=++generation.current;setReview(null);setChoosing(false);setMessage("Checking the captures against PostgreSQL…");
    try {const next=await comparisonGrantApi.review(client.id,reference.id,target.id);
      if(seq===generation.current){setReview(next);setMessage("");}}
    catch(error){if(seq===generation.current){setChoosing(true);setMessage(typeof error==="string" ? text(error) : "The desktop could not verify the selected captures.");}}
  }
  return <><p>Choose the captures and review the structural metadata this paired client can receive.</p>
    <div className="mcg-heading"><h2>Capture pair</h2>{!choosing && <button disabled={busy} onClick={change}>Change captures</button>}</div>
    {choosing && reference && <div className="mcg-select"><div className="mcg-pair"><label>Reference capture<select value={referenceId} disabled={busy || loading} onChange={e=>{
      const ref=captures.find(r=>r.id===e.target.value)!; change();setReference(ref.id);setTarget(captures.find(r=>r.id!==ref.id && r.schema===ref.schema)?.id??"");
    }}>{captures.filter(r=>captures.some(t=>t.id!==r.id && t.schema===r.schema)).map(r=><option key={r.id} value={r.id}>{optionLabel(r)}</option>)}</select></label>
    <label>Target capture<select value={targetId} disabled={busy || loading} onChange={e=>{change();setTarget(e.target.value);}}>
      {targets.map(r=><option key={r.id} value={r.id}>{optionLabel(r)}</option>)}</select></label></div>
      <button className="mcp-primary" disabled={!target || busy || loading} onClick={()=>void load()}>Review selected captures</button></div>}
    {choosing && nextOffset!==null && <button disabled={busy || loading} onClick={()=>void more()}>{loading ? "Reading captures…" : "Load more captures"}</button>}
    {message && <p role="status" className="mcp-section">{message}</p>}
    {!captures.length && nextOffset===null && !message.startsWith("Checking") && <button onClick={()=>setAttempt(a=>a+1)}>Refresh captures</button>}
    {review && <><CapturePair reference={review.reference} target={review.target}/><div className="mcg-columns">
      <ComparisonResult key={review.id} review={review}/><Consent key={review.id} review={review} client={client} busy={busy} run={run}/></div></>}
  </>;
}
export function McpComparisonWorkspace({client,busy,run,back,notice}: {client:McpClient; busy:boolean;run:Run;back:()=>void;notice:string}) {
  const grant=client.comparison;
  const [revoke,setRevoke]=useState<string|null>(null), [hadGrant,setHadGrant]=useState(!!grant), title=useRef<HTMLHeadingElement>(null);
  useEffect(()=>{if(grant)setHadGrant(true);},[grant]);
  useLayoutEffect(()=>{title.current?.focus();},[grant?.id,hadGrant]);
  return <div className="mcp-scroll"><main className="mcp-layout mcg-layout">
    <div className="mcp-crumb">Workspace / <button disabled={busy} onClick={back}>External clients</button> / {text(client.label)}</div>
    <h1 tabIndex={-1} ref={title}>{grant ? "Schema comparison grant" : hadGrant ? "Comparison grant ended" : "Review schema comparison grant"}</h1>
    {notice && <p role="status" className="mcp-notice">{notice}</p>}
    {grant ? <><p><strong className="mcp-peer">Active</strong> · {text(client.label)} · Current STDIO session · Expires {new Date(grant.expiresAt).toLocaleString()}</p>
      <h2>Capture pair</h2><CapturePair {...grant.review}/><div className="mcg-columns"><ComparisonResult review={grant.review}/>
      <section className="mcp-card"><header><h2>Granted operations</h2></header><div className="mcp-section">
        <p><code>compare_schemas</code> · {grant.delivered ? "Comparison delivered" : "Exact reviewed result"}</p>
        {grant.allowProposal && <p><code>propose_migration</code> · {grant.opened ? "Proposal opened in DataStratum" : "Open the corresponding plan in DataStratum"}</p>}</div>
        <div className="mcp-actions"><button disabled={busy} onClick={()=>setRevoke(grant.id)}>Revoke comparison grant…</button></div></section></div>
        {revoke===grant.id && <RevokeDialog scope="comparison" label={client.label} close={yes=>{setRevoke(null); if(yes)void run(()=>mcpNative.revokeComparison(client.id,grant.id));}}/>}</> :
      hadGrant ? <p>Return to the paired session to review current access and local activity.</p> : <SelectCaptures client={client} busy={busy} run={run}/>}
  </main></div>;
}
