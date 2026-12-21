import {useCallback,useEffect,useRef,useState} from "react";
import type {McpCatalogGrant,McpCatalogObject,McpCatalogScope,McpClient} from "../../../packages/contracts/src/index";
import {ExactDisclosureBody} from "./exact-disclosure-body";
import {catalogApi} from "./mcp-catalog-native";
import {RevokeDialog} from "./mcp-client-panels";
import {objectName,text,type CatalogProps} from "./mcp-grant-review";
import {Heading} from "./mcp-table-scope";
import {useOnScreen,type Target} from "./native";
import { RevokedUnread } from "./revoke-native";

type Preview=Awaited<ReturnType<typeof catalogApi.review>>;
function EdgeFacts({preview}:{preview:Preview}){
  const {edge,scope,disclosureJson}=preview.review;
  return <section className="mcp-card"><header><h2>{text(edge.constraint)}</h2><p>Physical PostgreSQL foreign key</p></header>
    <div className="mcp-section"><h3>Referencing → referenced</h3>
      <p><code>{objectName(edge.from.schema,edge.from.table)}</code> → <code>{objectName(edge.to.schema,edge.to.table)}</code></p></div>
    <table className="mcp-table" aria-label="Foreign key column pairs in constraint order"><thead><tr><th scope="col">Referencing column</th><th scope="col">Referenced column</th></tr></thead>
      <tbody>{edge.pairs.map((pair,i)=><tr key={i}><td><code>{text(pair.from)}</code></td><td><code>{text(pair.to)}</code></td></tr>)}</tbody></table>
    <div className="mcp-section"><h3>Local connection</h3><p>{text(scope.connectionName)} · revision {scope.connectionRevision} · {text(scope.database)} · <code>{text(scope.role)}</code></p></div>
    <div className="mcp-section"><details><summary>Exact client responses · {new TextEncoder().encode(disclosureJson).length} UTF-8 bytes</summary>
      <ExactDisclosureBody body={disclosureJson}/></details></div></section>;
}
function Endpoints({name,value,set}:{name:string;value:McpCatalogObject;set:(value:McpCatalogObject)=>void}){
  return <fieldset className="mcp-section"><legend>{name} table</legend><div className="mcp-facts">
    {(["schema","table"] as const).map(k=><label key={k}>{name} {k}<input type="text" required autoComplete="off" spellCheck={false}
      value={value[k]} onChange={e=>set({...value,[k]:e.target.value})}/></label>)}</div></fieldset>;
}
function Configure({client,target,preferred,busy,grant}:{client:McpClient;target:Target;preferred:CatalogProps["preferred"];busy:boolean;grant:(p:Preview)=>void}){
  const [from,setFrom]=useState({schema:preferred?.schema??target.schema,table:preferred?.name??""});
  const [to,setTo]=useState({schema:preferred?.schema??target.schema,table:""});
  const [scope,setScope]=useState<McpCatalogScope|null>(null),[name,choose]=useState("");
  const [preview,setPreview]=useState<Preview|null>(null),[consent,allow]=useState(false);
  const [loading,working]=useState(false),[issue,setIssue]=useState("");
  const version=useRef(0);
  useEffect(()=>()=>{++version.current;},[]);
  function clear(){
    ++version.current;working(false);setIssue("");setPreview(null);allow(false);
  }
  async function load(which:"scope"|"preview"){
    const ticket=++version.current;setIssue("");working(true);allow(false);
    try{
      if(which==="scope"){
        const value=await catalogApi.scope(client.id,target,from,to);
        if(ticket===version.current){setScope(value);choose("");}
      }else{
        const edge=scope?.edges.find(e=>e.constraint===name);
        if(!scope || !edge)return;
        const next=await catalogApi.review(client.id,scope,edge);
        if(ticket===version.current)setPreview(next);
      }
    }catch(error){
      if(ticket===version.current){setScope(null);setPreview(null);choose("");
        setIssue(typeof error==="string" ? text(error) : "The desktop could not confirm this relationship. Check the table names, permissions and current connection.");}
    }finally{if(ticket===version.current)working(false);}
  }
  if(preview)return <><Heading title="Review catalog disclosure" description="Check the relationship and the exact results available to this client."/>
    <div className="mcg-columns"><EdgeFacts preview={preview}/>
    <form className="mcp-card" onSubmit={e=>{e.preventDefault();if(consent && !busy){allow(false);grant(preview);}}}><header><h2>Grant to {text(client.label)}</h2><p>Current STDIO session · 15 minutes</p></header>
      <div className="mcp-section"><h3>Client tools</h3>
        <p><code>list_connections</code> returns the opaque scope identifier. <code>get_connection_capabilities</code> lists these four operations.</p>
        <p><code>list_objects</code> lists the relationship’s endpoint tables. <code>get_relationships</code> returns this constraint and its ordered column pairs.</p></div>
      <div className="mcp-section"><p>The client may retain or forward the table, constraint and column names it receives.</p>
        <label className="mcp-check"><input type="checkbox" checked={consent} disabled={busy} onChange={e=>allow(e.target.checked)}/>Share this catalog disclosure with {text(client.label)}.</label></div>
      <div className="mcp-actions"><button className="mcp-primary" disabled={busy || !consent}>Grant catalog access</button>
        <button type="button" disabled={busy} onClick={clear}>Change relationship</button></div></form></div></>;
  return <><Heading title="Review catalog access" description="Choose the two PostgreSQL tables joined by an existing foreign key."/>
    <form className="mcp-card mr-setup" onSubmit={e=>{e.preventDefault();if(!busy && !loading)void load("scope");}}>
      <header><h2>Relationship endpoints</h2><p>{text(target.connectionName)} · revision {target.connectionRevision} · {text(target.database)}</p></header>
      <Endpoints name="Referencing" value={from} set={v=>{clear();setScope(null);choose("");setFrom(v);}}/>
      <Endpoints name="Referenced" value={to} set={v=>{clear();setScope(null);choose("");setTo(v);}}/>
      <div className="mcp-actions"><button disabled={busy || loading || !from.schema || !from.table || !to.schema || !to.table}>Find foreign keys</button></div></form>
    {scope && <section className="mcp-card mr-setup"><header><h2>Physical foreign keys</h2><p>Metadata role · <code>{text(scope.role)}</code></p></header>
      {scope.edges.length ? <><div className="mcp-section"><label>Foreign key constraint<select value={name} onChange={e=>{clear();choose(e.target.value);}}>
        <option value="">Choose a constraint</option>{scope.edges.map(e=><option value={e.constraint} key={e.constraint}>{text(e.constraint)}</option>)}</select></label></div>
      <div className="mcp-actions"><button className="mcp-primary" disabled={!name || busy || loading} onClick={()=>void load("preview")}>Preview disclosure</button></div></> :
      <p className="mcp-section" role="status">The metadata role found no visible foreign key in this direction.</p>}</section>}
    {loading && <p role="status">Checking PostgreSQL metadata…</p>}{issue && <p role="alert" className="mcp-notice">{issue}</p>}</>;
}
const statuses:Record<string,[string,string]>={
  active:["Catalog grant active","This paired session can request the approved catalog metadata until expiry or revocation."],
  revoked:["Catalog grant revoked","Further catalog requests are denied. The client may retain previously delivered metadata."],
  changed:["Catalog access changed","The native source, relationship or privileges changed. Review the current relationship to grant access again."],
  expired:["Catalog grant expired","The 15-minute deadline passed. A fresh review is required to share this relationship again."],
};
export function McpCatalogWorkspace({client,target,preferred,back}:{client:McpClient;target:Target|null;preferred:CatalogProps["preferred"];back:()=>void}){
  const [grant,setGrant]=useState<McpCatalogGrant|null|undefined>(undefined),[ignored,ack]=useState(""),[issue,setIssue]=useState("");
  const [confirmed,retain]=useState<Preview|null>(null),[busy,working]=useState(false),[dialog,confirm]=useState(false),[generation,restart]=useState(0);
  const alive=useRef(false),lock=useRef(false),reading=useRef(false),sequence=useRef(0);
  const refresh=useCallback(async()=>{
    if(lock.current || reading.current)return;
    const serial=++sequence.current;reading.current=true;
    try{
      const next=await catalogApi.status(client.id);
      if(alive.current && serial===sequence.current){setGrant(next);if(next?.status!=="active"){retain(null);confirm(false);}}
    }catch{if(alive.current && serial===sequence.current){setGrant(undefined);retain(null);confirm(false);}}
    finally{reading.current=false;}
  },[client.id]);
  const onScreen=useOnScreen();
  useEffect(()=>{
    alive.current=true;
    if(!onScreen)return;
    void refresh();
    const timer=window.setInterval(()=>{if(document.visibilityState==="visible")void refresh();},1000);
    window.addEventListener("focus",refresh);
    return ()=>{alive.current=false;++sequence.current;clearInterval(timer);window.removeEventListener("focus",refresh);};
  },[refresh,onScreen]);
  async function mutate(action:()=>Promise<McpCatalogGrant|null>,approved?:Preview){
    if(lock.current)return;
    ++sequence.current;lock.current=true;working(true);setIssue("");
    try{
      const g=await action();
      if(alive.current){setGrant(g);retain(approved??null);ack("");}
    }catch(error){
      if(alive.current){setGrant(undefined);retain(null);restart(n=>n+1);setIssue(error instanceof RevokedUnread ? error.message : "The receipt could not be confirmed. Check the current native grant status before another review.");}
    }finally{
      lock.current=false;if(alive.current){working(false);void refresh();}
    }
  }
  const receipt=grant && (grant.status==="active" || grant.id!==ignored) ? grant : null;
  return <div className="mcp-scroll"><main className="mcp-layout mcg-layout mr-layout">
    <div className="mcp-crumb">Workspace / <button disabled={busy} onClick={back}>AI integrations</button> / {text(client.label)}</div>
    {issue && <p className="mcp-notice" role="status">{issue}</p>}
    {grant===undefined ? <><Heading title="Checking catalog grant" description="Reading the current permission from the local bridge."/><button disabled={busy} onClick={()=>void refresh()}>Refresh catalog status</button></> :
    receipt ? <><Heading title={statuses[receipt.status][0]} description={statuses[receipt.status][1]}/>
      <div className="mcg-columns"><section className="mcp-card"><header><h2>Session permission</h2><p>{text(client.label)} · Current paired session</p></header>
        <div className="mcp-section"><p><b>Scope identifier</b> · <code>{receipt.id}</code></p><p><b>Expires</b> · {new Date(receipt.expiresUtc).toLocaleString()}</p></div>
        <div className="mcp-actions">{receipt.status==="active" ? <button disabled={busy} onClick={()=>confirm(true)}>Revoke grant…</button> :
          <button disabled={busy} onClick={()=>{ack(receipt.id);setIssue("");}}>Review another relationship</button>}</div></section>
        {receipt.status==="active" && confirmed?.handle===receipt.id && <EdgeFacts preview={confirmed}/>}</div>
        {dialog && receipt.status==="active" && <RevokeDialog scope="catalog" label={client.label} close={yes=>{
          confirm(false);if(yes)void mutate(()=>catalogApi.revoke(client.id,receipt.id));}}/>}</> :
    !target || target.environmentLaunched || target.engine.toLowerCase()!=="postgresql" ? <Heading title="Review catalog access" description="Open a saved PostgreSQL connection to review an existing foreign key."/> :
    <Configure key={JSON.stringify([target.sessionId,target.connectionRevision,generation])} target={target} preferred={preferred} client={client} busy={busy}
      grant={p=>void mutate(()=>catalogApi.grant(client.id,p.review.id,p.handle),p)}/>}
  </main></div>;
}
