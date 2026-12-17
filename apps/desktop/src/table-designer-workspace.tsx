import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { DesignerDraft, DesignerError, DesignerSource, DesignerTableDraft, DesignerType, DesignerView } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import type { DesignerDocument } from "./use-designer-documents";
import { addColumn as empty, designerAction, designerSource, draftSql, openDesigner, reason, reviewDesigner } from "./table-designer-native";
import { createDraft, CreateImpact, emptyTable, TableEditor, tableReady } from "./table-designer-create";
import { Button, Confirmation, Heading, Impact, Notice, qualified, safe, Sql } from "./table-designer-panels";
import { Catalog, errorText, Result } from "./table-designer-results";
import { useWindowWork } from "./window-work";
import "./schema-snapshot.css";
import "./table-designer.css";

const types:DesignerType[]=["text","bigint","integer","boolean"];
type Props={document:DesignerDocument;active:boolean;current:Target|null;retain:(v:DesignerView|null)=>void;
  rename:(table:string,columns?:DesignerTableDraft)=>void;adopt:()=>void};
const isWriting=(v:DesignerView)=>v.phase==="applying" || v.phase==="committing";
function phaseLabel(v:DesignerView|null,editing:boolean) {
  if(!v)return "Opening";
  if(v.verification!=="unchecked")return ({expected:"Verified",original:"Original shape",different:"Different shape",writer_active:"Writer active",unavailable:"Unverified"})[v.verification];
  if(!v.baseline.canAlter && v.phase==="draft")return "Read only";
  return ({draft:"Draft",reviewed:editing?"Draft":"SQL review",applying:"Applying",committing:"Committing",committed:"Awaiting verification",unknown:"Outcome unknown",failed:"Review stopped"})[v.phase];
}
function Header({d,v,stage}: {d:DesignerDocument;v:DesignerView|null;stage:string}) {
  return <><div className="snap-crumb">{safe(d.target.connectionName)}<span>/</span>{safe(d.target.database)}<span>/</span>{safe(d.schema)}</div>
    <header className="snap-title"><h1>{d.create?"New table":"Table designer"}</h1><span className={"dsnr-phase "+(stage==="Verified"?"good":["Draft","SQL review","Opening"].includes(stage)?"":"warn")}>{stage}</span></header>
    <div className="dsnr-context"><strong>{d.table?qualified(d.schema,d.table):safe(d.schema)}</strong><span>{v?"PostgreSQL "+safe(v.baseline.serverVersion):safe(d.target.engine)}</span>
      {v && <span>Role <code>{safe(v.baseline.role)}</code></span>}<span>{safe(d.target.connectionName)} · Revision {d.target.connectionRevision}</span></div></>;
}
function Live({d,source,active,retain,rename,adopt}: {d:DesignerDocument;source:DesignerSource;active:boolean}&Pick<Props,"retain"|"rename"|"adopt">) {
  const creating=!!d.create;
  const [view,setView]=useState<DesignerView|null>(null);
  const [draft,setDraft]=useState<DesignerDraft>(()=>creating?createDraft(d.columns ?? emptyTable()):empty);
  const [editing,setEditing]=useState(false);
  const [dispatchNote,setDispatchNote]=useState("");
  const [error,setError]=useState<DesignerError|null>(null);
  const [busy,setBusy]=useState("");
  const [uncertain,setUncertain]=useState(false);
  const [expired,setExpired]=useState(false);
  const [confirm,setConfirm]=useState<DesignerView|null>(null);
  const [preview,setPreview]=useState<{for:DesignerDraft;baseline:string;sql:string[];error?:DesignerError}|null>(null);
  const epoch=useRef(0), lock=useRef(false), keep=useRef(retain), visible=useRef(active), live=useRef(true);
  keep.current=retain;visible.current=active;
  const editor=!!view && (view.phase==="draft" || (view.phase==="reviewed" && editing)) && view.baseline.canAlter && !uncertain && !expired;
  const readOnly=!!view && view.phase==="draft" && !view.baseline.canAlter;
  const reviewing=view?.phase==="reviewed" && !editing && !uncertain && !expired;
  const baseline=view?.baselineId;
  const sql=preview?.for===draft && preview.baseline===baseline?preview:null;
  // Unsent edits, a reviewed or running change and an unverified outcome all
  // count as unfinished work for the window close check.
  const pristine=useMemo(()=>JSON.stringify(creating?createDraft(emptyTable()):empty),[creating]);
  const changed=editor && JSON.stringify(draft)!==pristine;
  const pendingPhase=!!view && ["reviewed","applying","committing","committed","unknown"].includes(view.phase);
  useWindowWork(changed || pendingPhase || uncertain);
  const publish=(v:DesignerView)=>{
    setView(v);setError(null);setUncertain(false);setExpired(false);setEditing(false);
    if(v.draft)setDraft(v.draft);
    keep.current(v.phase==="draft" || v.phase==="reviewed"?null:v);
  };
  async function operate(label:string,job:()=>Promise<DesignerView>,failed?:(e:DesignerError)=>void) {
    if(lock.current)return;
    const at=++epoch.current;lock.current=true;setBusy(label);setError(null);
    try {const v=await job();if(live.current && epoch.current===at)publish(v);}
    catch(e){
      if(live.current && epoch.current===at){
        const problem=reason(e);
        setError(problem);
        if(problem.kind==="expired"){
          setConfirm(null);setExpired(true);setUncertain(false);setDispatchNote("");keep.current(null);
        } else failed?.(problem);
      }
    }
    finally{if(live.current && epoch.current===at){lock.current=false;setBusy("");}}
  }
  const open=(fresh:boolean)=>{
    setDispatchNote("");
    if(!creating && fresh && view && ["expected","original","different"].includes(view.verification))setDraft(empty);
    void operate(creating?"Checking the table name":"Reading native definitions",()=>openDesigner(source,fresh,creating));
  };
  useEffect(()=>{
    // A new table starts from the current schema; a held receipt is recovered first.
    live.current=true;open(creating && !d.seed);
    return ()=>{live.current=false;epoch.current++;lock.current=false;};
  },[source]);
  useEffect(()=>{
    if(!editor || !baseline || (draft.create?!tableReady(draft.create):!draft.column || (draft.uniqueName!==null && !draft.uniqueName)))return;
    let current=true;
    const timer=window.setTimeout(()=>{
      void draftSql(source,baseline,draft).then(statements=>{if(current)setPreview({for:draft,baseline,sql:statements});},
        e=>{if(current)setPreview({for:draft,baseline,sql:[],error:reason(e)});});
    },130);
    return ()=>{current=false;clearTimeout(timer);};
  },[source,baseline,editor,draft]);
  useEffect(()=>{
    if(!active || !view || !isWriting(view) || busy || error || uncertain || expired)return;
    const timer=window.setTimeout(()=>void operate("Reading transaction receipt",()=>designerAction("status",view),()=>setUncertain(true)),650);
    return ()=>clearTimeout(timer);
  },[active,view,busy,error,uncertain,expired]);
  useLayoutEffect(()=>{if(!active)setConfirm(null);},[active]);
  useEffect(()=>{
    const hide=()=>{if(document.hidden)setConfirm(null);};document.addEventListener("visibilitychange",hide);
    return ()=>document.removeEventListener("visibilitychange",hide);
  },[]);
  const container=useRef<HTMLElement>(null);
  const stage=phaseLabel(view,editing);
  const priorStage=useRef(stage);
  useEffect(()=>{
    if(priorStage.current!==stage && active && !document.hidden && !busy)container.current?.querySelector<HTMLElement>(".dsnr-head h2")?.focus();
    priorStage.current=stage;
  },[stage,active,busy]);
  const send=(v:DesignerView)=>{
    setConfirm(null);
    if(!visible.current || document.hidden || view!==v || !reviewing || lock.current)return;
    keep.current(v);setDispatchNote("");
    void operate("Applying reviewed DDL",async()=>{
      try{return await designerAction("apply",v);}
      catch{
        const status=await designerAction("status",v);
        if(live.current && status.phase==="reviewed")setDispatchNote("The native receipt still shows a review. Confirm the target again before sending DDL.");
        return status;
      }
    },()=>setUncertain(true));
  };
  return <article ref={container}><Header d={d} v={view} stage={expired?"Expired":uncertain?"Receipt unconfirmed":stage}/>
    {busy && <p className="side-note" role="status">{busy}…</p>}
    {error && (!expired || !view) && <Notice title={uncertain?"Transaction receipt unavailable":"Designer request unavailable"}>{errorText(error)}</Notice>}
    {dispatchNote && reviewing && <Notice title="Apply not confirmed">{dispatchNote}</Notice>}
    {(editor || reviewing) && ([error?.kind,sql?.error?.kind].some(k=>k==="stale" || k==="expired")) && <Button run={()=>open(true)} disabled={!!busy}>{creating?"Check the name again":"Inspect current table"}</Button>}
    {!view && !busy && (creating ? <Button run={()=>rename("")}>Choose another name</Button> : <Button run={()=>open(false)}>Read current table</Button>)}
    {view && <section className="dsnr-board">{expired ? <><Heading title="SQL review expired" description={creating?"Check the table name again, then review and confirm the statements.":"Read the current table definition, then review and confirm a new statement."}>
      <Button run={()=>open(true)} disabled={!!busy}>{creating?"Check the name again":"Read current table"}</Button></Heading>
      {error && <div className="dsnr-card"><Notice title="Review closed">{errorText(error)}</Notice></div>}</> : uncertain ? <><Heading title="Check transaction receipt" description="A new read can recover the reviewed operation.">
      <Button run={()=>void operate("Reading transaction receipt",()=>designerAction("status",view),()=>setUncertain(true))} disabled={!!busy}>Read transaction receipt</Button></Heading></> :
      readOnly && creating ? <><Heading title="Create a table" description={"Connected as "+safe(view.baseline.role)+"."}/><div className="dsnr-card"><Notice title="Table creation unavailable">
        {view.error?errorText(view.error):"This connection cannot create a table in the selected schema."}</Notice></div></> :
      editor && draft.create ? <><Heading title="Create a table" description="Define the columns, keys and comment. Nothing is sent until you review and confirm the SQL.">
        <Button disabled={!!busy} run={()=>rename("",draft.create!)}>Rename…</Button>
        <Button primary disabled={!!busy || !sql?.sql.length} run={()=>{if(sql && active)void operate("Reviewing exact SQL",()=>reviewDesigner(source,view.baselineId,draft,sql.sql));}}>Review SQL…</Button></Heading>
        <div className="dsnr-card"><h3>Columns</h3><TableEditor table={draft.create} busy={!!busy} max={view.baseline.maxIdentifierBytes} change={t=>setDraft(createDraft(t))}/>
          <div className="dsnr-error" aria-live="polite">{sql?.error?errorText(sql.error):tableReady(draft.create)?"":"Name every column and enter each default value."}</div></div>
        <div className="dsnr-card dsnr-below"><Sql statements={sql?.sql??[]} empty="Name every column to preview SQL."/><CreateImpact table={draft.create} baseline={view.baseline}/></div>
        <footer className="dsnr-foot"><span>Local draft</span><span>0 statements sent</span></footer></> :
      readOnly ? <><Heading title="Table details" description={"Connected as "+safe(view.baseline.role)+"."}/><div className="dsnr-card"><Notice title="Table changes unavailable">
        {view.error?errorText(view.error):"This connection can inspect the table’s definition."}</Notice><Catalog b={view.baseline} expanded/></div></> :
      editor ? <><Heading title="Add a column" description="Stage one nullable column on the selected table.">
        <Button primary disabled={!!busy || !sql?.sql.length} run={()=>{if(sql && active)void operate("Reviewing exact SQL",()=>reviewDesigner(source,view.baselineId,draft,sql.sql));}}>Review SQL…</Button></Heading>
        <div className="dsnr-layout"><div className="dsnr-card"><h3>Column definition</h3>
          <fieldset disabled={!!busy} className="dsnr-inputs"><div className="dsnr-fields"><label>Column name<input value={draft.column} autoComplete="off" spellCheck={false}
            onChange={e=>setDraft({...draft,column:e.target.value})}/></label><label>Native type<select value={draft.dataType}
            onChange={e=>setDraft({...draft,dataType:e.target.value as DesignerType})}>{types.map(t=><option key={t}>{t}</option>)}</select></label></div>
          <p className="dsnr-hint">Nullable · No default</p><label className="dsnr-check"><input type="checkbox" checked={draft.uniqueName!==null}
            onChange={e=>setDraft({...draft,uniqueName:e.target.checked?"":null})}/>Add a UNIQUE constraint</label><p className="dsnr-hint">PostgreSQL permits multiple NULLs by default.</p>
          {draft.uniqueName!==null && <label className="dsnr-key">Constraint name<input value={draft.uniqueName} autoComplete="off" spellCheck={false}
            onChange={e=>setDraft({...draft,uniqueName:e.target.value})}/></label>}</fieldset>
          <div className="dsnr-error" aria-live="polite">{sql?.error?errorText(sql.error):draft.column && draft.uniqueName===""?"Enter a constraint name.":""}</div>
          <Catalog b={view.baseline}/></div><div className="dsnr-card"><Sql statements={sql?.sql??[]}/><Impact unique={draft.uniqueName!==null}/></div></div>
        <footer className="dsnr-foot"><span>Local draft</span><span>0 statements sent</span></footer></> :
      reviewing && view.draft ? <><Heading title="Review SQL" description="Review the exact statements and their target before opening the confirmation.">
        <Button disabled={!!busy} run={()=>{setDispatchNote("");setEditing(true);}}>{view.draft.create?"Edit table":"Edit column"}</Button><Button primary disabled={!!busy} run={()=>{if(active)setConfirm(view);}}>Review and apply…</Button></Heading>
        <div className="dsnr-layout"><div className="dsnr-card"><Sql statements={view.sql}/>{!view.draft.create && <Catalog b={view.baseline}/>}</div>
          {view.draft.create ? <div className="dsnr-card"><h3>Execution impact</h3><CreateImpact table={view.draft.create} baseline={view.baseline}/><p>The table is created only if its name is still free when the transaction runs.</p></div> :
          <div className="dsnr-card"><h3>Execution impact</h3><Impact unique={view.draft.uniqueName!==null}/><p>The table lock can block reads and writes.
            {view.draft.uniqueName!==null && " PostgreSQL builds a backing index and may scan the table."}</p></div>}</div>
        <footer className="dsnr-foot"><span>Reviewed target · {safe(d.target.connectionName)} · {safe(view.baseline.role)}</span><span>{view.sql.length} {view.sql.length===1?"statement":"statements"} prepared</span></footer></> :
      <Result v={view} busy={!!busy} fresh={()=>open(true)} verify={()=>void operate("Reading on a fresh session",()=>designerAction("verify",view))}
        created={creating?{adopt,rename:()=>rename("",view.draft?.create ?? undefined)}:undefined}/>}</section>}
    {confirm && confirm===view && reviewing && active && <Confirmation connection={d.target.connectionName} database={source.database} revision={source.connectionRevision}
      table={qualified(source.schema,source.table)} role={confirm.baseline.role} statements={confirm.sql} create={!!confirm.draft?.create} dismiss={()=>setConfirm(null)} apply={()=>send(confirm)}/>}
  </article>;
}
function Naming({d,choose}: {d:DesignerDocument;choose:(table:string)=>void}) {
  const [name,setName]=useState("");
  return <article><Header d={d} v={null} stage="Unnamed"/><section className="dsnr-board">
    <Heading title="Name the table" description={"The table is created in schema "+safe(d.schema)+" after you review and confirm its SQL."}/>
    <form className="dsnr-card" onSubmit={e=>{e.preventDefault();if(name)choose(name);}}><label className="dsnr-key">Table name
      <input value={name} autoFocus autoComplete="off" spellCheck={false} onChange={e=>setName(e.target.value)}/></label>
      <p className="dsnr-hint">PostgreSQL keeps the name exactly as typed, including capitals and spaces.</p>
      <button type="submit" className="snap-button snap-primary" disabled={!name}>Continue</button></form></section></article>;
}
export default function DesignerWorkspace({document:d,current,active,retain,rename,adopt}:Props) {
  const source=useMemo(()=>designerSource(d.target,d.schema,d.table),[d.target,d.schema,d.table]);
  const available=current?.sessionId===source.sessionId && current.connectionId===source.connectionId && current.connectionRevision===source.connectionRevision && current.database===source.database;
  return <section className="snap-workspace" aria-label="PostgreSQL table designer"><div className="snap-scroll"><div className="snap-surface dsnr-surface">
    {available && d.create && !d.table ? <Naming d={d} choose={rename}/> :
      available ? <Live key={d.create?"create":"alter"} d={d} source={source} active={active} retain={retain} rename={rename} adopt={adopt}/> :
      <><Header d={d} v={d.seed} stage="Disconnected"/><Notice title="Designer connection unavailable">
        {d.create?"Reconnect to the original PostgreSQL target to continue with this table.":"Reconnect to the original PostgreSQL target and open this table’s designer to recover its receipt and verify on a fresh session."}</Notice>
        {d.seed && <div className="dsnr-card"><h2>Reviewed SQL</h2><Sql statements={d.seed.sql}/><p>Last known receipt · {d.seed.phase==="reviewed"?"Apply acknowledgement unconfirmed":phaseLabel(d.seed,false)}</p></div>}</>}
  </div></div></section>;
}
