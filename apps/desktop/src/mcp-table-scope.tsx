import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { McpRowScope, McpClient } from "../../../packages/contracts/src/index";
import { objectName, text, type CatalogProps } from "./mcp-grant-review";
import type { rowApi } from "./mcp-row-native";

export function Heading({title,description}:{title:string;description:string}) {
  const h=useRef<HTMLHeadingElement>(null);
  useLayoutEffect(()=>{h.current?.focus({preventScroll:true});},[title]);
  return <><h1 tabIndex={-1} ref={h}>{title}</h1><p>{description}</p></>;
}
export function Source({scope:s}:{scope:McpRowScope}) {
  return <dl className="mr-source"><div><dt>Saved connection</dt><dd>{text(s.connectionName)} · revision {s.connectionRevision}</dd></div>
    <div><dt>PostgreSQL table</dt><dd>{text(s.database)} · <code>{objectName(s.schema,s.table)}</code></dd></div>
    <div><dt>Read-only role</dt><dd><code>{text(s.role)}</code></dd></div></dl>;
}
export function Projection({scope,cols,setCols}:{scope:McpRowScope;cols:string[];setCols:(columns:string[])=>void}) {
  return scope.columns.map(c=><label className="mcp-check" key={c.name}><input type="checkbox" checked={cols.includes(c.name)}
          disabled={c.name===scope.primaryKey || (cols.length===3 && !cols.includes(c.name))}
          onChange={e=>{const selected=new Set(cols);if(e.target.checked)selected.add(c.name);else selected.delete(c.name);
            setCols([scope.primaryKey,...scope.columns.map(s=>s.name).filter(n=>n!==scope.primaryKey && selected.has(n))]);}}/>
          <code>{text(c.name)}</code> · {text(c.nativeType)}{c.name===scope.primaryKey && " · primary key, included"}</label>);
}
export function LoadScope({client,target,preferred,title,load,children}:CatalogProps & {client:McpClient;title:string;load:typeof rowApi.scope;
  children:(scope:McpRowScope,reload:()=>void)=>ReactNode}) {
  const [scope,setScope]=useState<McpRowScope|null>(null),[error,setError]=useState(""),[retry,setRetry]=useState(0);
  useEffect(()=>{
    let current=true;
    if(!target || target.environmentLaunched || !preferred)return;
    setScope(null);setError("");
    load(client.id,target,preferred.schema,preferred.name).then(s=>{if(current)setScope(s);},e=>{
      if(current)setError(typeof e==="string" ? text(e) : "The restricted database role could not read the selected table.");});
    return ()=>{current=false;};
  },[client.id,target?.sessionId,target?.connectionRevision,target?.environmentLaunched,preferred?.schema,preferred?.name,retry,load]);
  if(scope)return children(scope,()=>setRetry(r=>r+1));
  return <><Heading title={title} description={!target || target.environmentLaunched || !preferred ?
    "Select a base table in a saved PostgreSQL connection in Explorer, then open External clients." : error || "Checking columns available to the restricted role…"}/>
    {error && <button onClick={()=>setRetry(r=>r+1)}>Check selected table</button>}</>;
}

