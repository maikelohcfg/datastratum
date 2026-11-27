import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import "monaco-editor/languages/definitions/mysql/register.js";
import type { ReactNode } from "react";
import type { EditorRange, EditorScope, MysqlEditorSnapshot } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { clamp, usePaneSize } from "./layout";
import type { SourceStatus } from "./mysql-catalog-data";
import { mysqlEditor, mysqlSessionStatus, mysqlTransaction, type MysqlSqlInput } from "./mysql-sql-native";
import { MysqlSqlResults } from "./mysql-sql-results";
import type { Target } from "./native";
import { blankDraft, createEditor, formatLocally, isSameDraft, markEditorScope, readDraft, replaceWithFormat, type Draft } from "./sql-editor";
import { nativeMessage, rangeLabel } from "./sql-native";
import { useMysqlEditorRun } from "./use-mysql-editor-run";
import "./sql-workspace.css";
import "./mysql-sql.css";

export type MysqlQueryState = {snapshot:MysqlEditorSnapshot;dirty:boolean;busy:boolean};
type Scope = {ranges:EditorRange[];message:string};
type Preview = {draft:Draft;mode:string|null;all:Scope;statement:Scope;selection:Scope};
function input(draft:Draft,scope:EditorScope):MysqlSqlInput {
  return {sql:draft.source,scope,start:scope==="statement" ? draft.caret : draft.from,end:scope==="statement" ? draft.caret : draft.to};
}
function ActionDialog({title,detail,close,children}:{title:string;detail:string;close:()=>void;children:ReactNode}) {
  const element = useRef<HTMLDialogElement>(null);
  useLayoutEffect(()=>{
    const modal=element.current!, previous=document.activeElement;
    modal.showModal();modal.querySelector<HTMLButtonElement>("div button:not(:disabled)")?.focus();
    return ()=>{modal.close();if(previous instanceof HTMLElement && previous.isConnected) previous.focus();};
  },[]);
  return <dialog ref={element} className="sql-dialog mysql-action-dialog" aria-label={title} onCancel={event=>{event.preventDefault();close();}}>
    <header><strong>{title}</strong><button className="icon-button" aria-label="Close menu" onClick={close}><Icon name="close"/></button></header>
    <p>{detail}</p><div>{children}</div></dialog>;
}

export default function MysqlSqlWorkspace({initial,target,environment,family,status,visible,name,closing,update,newQuery,openProfile,checkCurrent}:{
  initial:MysqlEditorSnapshot;target:Target;environment:string;family:"mysql"|"mariadb";status:SourceStatus;
  visible:boolean;name:string;closing:boolean;update:(id:string,state:MysqlQueryState)=>void;newQuery:()=>void;openProfile:()=>void;checkCurrent:()=>void;
}) {
  const id=initial.editorId, host=useRef<HTMLDivElement>(null), dock=useRef<HTMLDivElement>(null);
  const editor=useRef<ReturnType<typeof createEditor>|null>(null);
  const [draft,setDraft]=useState<Draft>(blankDraft), [preview,setPreview]=useState<Preview|null>(null);
  const [menu,setMenu]=useState<"run"|"tx"|null>(null), [note,setNote]=useState("");
  const [formatting,setFormatting]=useState(false), formatJob=useRef<AbortController|null>(null);
  const undo=useRef<ReturnType<typeof replaceWithFormat>|null>(null);
  const [height,setHeight]=useState<number|null>(null), size=usePaneSize(dock);
  const max=Math.max(76,size.height-99), min=Math.min(138,max), resultHeight=clamp(height ?? size.height*.51,min,max);
  const available=status==="active", selected=draft.from!==draft.to;
  const run=useMysqlEditorRun(initial,available), snapshot=run.snapshot;
  const uncertainOutcome=snapshot.batch?.statements.some(s=>s.state==="outcome_unknown");
  const lost=!snapshot.available || snapshot.transaction==="unknown" || !!uncertainOutcome;
  const busy=run.working || !!snapshot.batch?.active, mode=snapshot.sqlMode;
  const locked=!available || closing || lost || mode===null || busy || run.uncertain || formatting;
  const current=useRef(false), activation=useRef(0);
  current.current=visible && available && !closing && !lost;
  useLayoutEffect(()=>{activation.current++;return ()=>{activation.current++;};},[visible,status,closing,lost]);
  const oversized=useMemo(()=>draft.source.length>524288 || new TextEncoder().encode(draft.source).length>524288,[draft.source]);
  const exact=preview && preview.mode===mode && isSameDraft(preview.draft,draft) ? preview : null;
  const context:EditorScope=selected?"selection":"statement";
  const scope=exact?.[context];
  const formatOK=!locked && !oversized && !!draft.source.trim() && !!(selected ? exact?.selection : exact?.all)?.ranges.length;
  const canUndo=!!undo.current && editor.current?.view.getModel()?.getAlternativeVersionId()===undo.current.version;
  const canRun=(scope:EditorScope)=>!locked && !oversized && !!exact?.[scope].ranges.length;
  useLayoutEffect(()=>{
    if(!host.current) return;
    const instance=createEditor(host.current,name,id,"",()=>null,setNote,()=>{
      if(editor.current) setDraft(readDraft(editor.current.view));
    },"mysql");
    editor.current=instance; setDraft(readDraft(instance.view));
    const history=instance.view.getModel()!.onDidChangeContent(event=>{
      const previous=undo.current;
      if(event.isUndoing && previous && instance.view.getModel()!.getAlternativeVersionId()===previous.beforeVersion) {
        setNote("Formatting undone.");
        queueMicrotask(()=>{if(editor.current===instance) instance.view.setSelection(previous.before);});
      }
    });
    return ()=>{formatJob.current?.abort();history.dispose();editor.current=null;instance.dispose();};
  },[id,name]);
  useLayoutEffect(()=>{editor.current?.view.updateOptions({readOnly:closing});},[closing]);
  useEffect(()=>{
    if(!visible){setMenu(null);formatJob.current?.abort();return;}
    const frame=requestAnimationFrame(()=>{if(!document.querySelector("dialog[open]")) {editor.current?.view.layout();editor.current?.view.focus();}});
    return ()=>cancelAnimationFrame(frame);
  },[visible]);
  const dirty=!!draft.source;
  useLayoutEffect(()=>{update(id,{snapshot,dirty,busy:busy||run.uncertain});},[update,id,snapshot,dirty,busy,run.uncertain]);
  useEffect(()=>{
    if(!visible || !available || lost || busy || mode===null || !draft.source.trim() || oversized) {setPreview(null);return;}
    let live=true;
    async function describe(scope:EditorScope):Promise<Scope> {
      if(scope==="selection" && !selected) return {ranges:[],message:"Select complete statements."};
      try {return {ranges:await mysqlEditor.preview(run.owner,input(draft,scope)),message:""};}
      catch(reason) {return {ranges:[],message:nativeMessage(reason,"The native editor could not confirm these SQL boundaries.")};}
    }
    const timer=window.setTimeout(async()=>{
      const [all,statement,selection]=await Promise.all([describe("all"),describe("statement"),describe("selection")]);
      if(live) setPreview({draft,mode,all,statement,selection});
    },125);
    return ()=>{live=false;clearTimeout(timer);};
  },[draft,visible,available,mode,lost,busy,oversized,selected,run.owner]);
  useEffect(()=>{
    if(editor.current) markEditorScope(editor.current,(scope?.ranges??[]).map(range=>({range,keys:[],occurrences:[]})));
  },[scope]);

  function execute(scope:EditorScope) {
    setMenu(null);
    const exactDraft=editor.current && readDraft(editor.current.view);
    if(locked || oversized || !exactDraft || !exactDraft.source.trim() || (scope==="selection" && exactDraft.from===exactDraft.to)) return;
    if(exact && isSameDraft(exactDraft,exact.draft) && !exact[scope].ranges.length) return;
    const issued=activation.current;
    requestAnimationFrame(()=>void run.start(input(exactDraft,scope),()=>activation.current===issued && current.current && !!editor.current && !document.querySelector("dialog[open]")
      && isSameDraft(exactDraft,readDraft(editor.current.view))));
  }
  function transaction(sql:string) {
    setMenu(null);
    if(locked) return;
    const issued=activation.current;
    void run.start({sql,start:0,end:0,scope:"statement"},()=>current.current && issued===activation.current);
  }
  async function format() {
    const view=editor.current?.view;
    if(!view || !formatOK || formatJob.current) return;
    const original=readDraft(view), whole=original.from===original.to;
    const piece=whole ? original.source : original.source.slice(original.from,original.to);
    const job=new AbortController();formatJob.current=job;setFormatting(true);setNote("");
    try {
      const candidate=(await formatLocally(piece,job.signal,family)).replace(/\r\n|\r|\n/g,view.getModel()!.getEOL());
      await mysqlEditor.validateFormat(run.owner,original.source,original.from,original.to,candidate);
      if(job.signal.aborted || !current.current || !editor.current || !isSameDraft(original,readDraft(view))) return;
      if(candidate===piece) {setNote("SQL is already formatted.");return;}
      undo.current=replaceWithFormat(view,candidate);setDraft(readDraft(view));setNote(whole?"Formatted document.":"Formatted selection.");view.focus();
    } catch(reason) {if(!job.signal.aborted) setNote(nativeMessage(reason,"Formatting unavailable for this range or SQL mode."));}
    finally {if(formatJob.current===job) formatJob.current=null;if(editor.current)setFormatting(false);}
  }
  function undoFormat() {
    const view=editor.current?.view, previous=undo.current;
    if(!canUndo || !previous || !view) return;
    view.trigger("format-toolbar","undo",null);view.setSelection(previous.before);view.focus();setNote("Formatting undone.");
  }
  const shortcuts=useRef({context,execute,format});
  shortcuts.current={context,execute,format};
  useEffect(()=>{
    if(!visible) return;
    function key(event:KeyboardEvent) {
      if(event.defaultPrevented || event.isComposing || document.querySelector("dialog[open]")) return;
      if(event.key==="F6") {
        event.preventDefault();event.stopPropagation();
        if(editor.current?.view.hasTextFocus()) document.getElementById("mysql-tab-"+id)?.focus(); else editor.current?.view.focus();
        return;
      }
      if(!(event.target instanceof Element) || !event.target.closest("#mysql-query-"+CSS.escape(id))) return;
      const modifier=event.metaKey||event.ctrlKey;
      const pretty=!modifier && event.altKey && event.shiftKey && (event.code==="KeyF"||event.key.toLowerCase()==="f");
      if(!pretty && !(modifier && event.key==="Enter")) return;
      event.preventDefault();event.stopPropagation();if(event.repeat) return;
      if(pretty) void shortcuts.current.format();
      else if(!(event.altKey && event.shiftKey)) shortcuts.current.execute(event.shiftKey?"all":event.altKey?"statement":shortcuts.current.context);
    }
    window.addEventListener("keydown",key,true);return ()=>window.removeEventListener("keydown",key,true);
  },[visible,id]);
  const range=scope?.ranges[0], ordinal=exact?.all.ranges.findIndex(r=>r.from===range?.from && r.to===range.to) ?? -1;
  const scopeNote=oversized ? "SQL exceeds the 512 KiB editor limit." : mode===null ? "SQL mode unavailable" : scope?.message ? scope.message :
    range ? (selected ? "Selected "+rangeLabel(range.startLine,scope!.ranges.at(-1)!.endLine) : ordinal>=0 ? "Statement "+(ordinal+1)+" of "+exact!.all.ranges.length : "Current "+rangeLabel(range.startLine,range.endLine))
      : !draft.source.trim() ? "Unsent draft" : busy ? "Submitted SQL" : "Checking statement boundaries…";
  return <section role="tabpanel" className="sql-document mysql-query" id={"mysql-query-"+id} aria-labelledby={"mysql-tab-"+id} hidden={!visible}>
    <section className="target-bar sql-toolbar" aria-label="Execution target"><div className="sql-target-line">
      <span className={available && !lost?"target-tag":"target-tag inactive"}><span className="connection-dot"/>{environment}</span><Icon name="database"/>
      <strong className="target-connection"><bdi>{target.connectionName}</bdi></strong><span className="mysql-target-slash">/</span><code><bdi>{target.database}</bdi></code></div>
      <div className="sql-actions">
        <button className="sql-button sql-format" disabled={!formatOK} onClick={()=>void format()} aria-keyshortcuts="Alt+Shift+F"><Icon name="format"/>{formatting?"Formatting…":"Format SQL"}</button>
        <button className="sql-button" aria-haspopup="dialog" aria-label={"Transaction · "+mysqlTransaction[snapshot.transaction]} disabled={locked}
          onClick={()=>setMenu("tx")}><Icon name="transaction"/><span><span className="sql-transaction-prefix">Transaction · </span>{mysqlTransaction[snapshot.transaction]}</span>⌄</button>
        <button className="sql-button sql-cancel" aria-label="Cancel" disabled={!available || closing || run.working || !snapshot.batch?.active || snapshot.batch.cancelRequested || run.cancelPending}
          onClick={()=>void run.cancel()}><Icon name="stop"/><span>Cancel</span></button>
        <button className="sql-button sql-run-all" disabled={!canRun("all")} onClick={()=>execute("all")} aria-keyshortcuts="Control+Shift+Enter Meta+Shift+Enter"><Icon name="runAll"/>Run all</button>
        <div className="sql-run-group"><button className="sql-button sql-primary" aria-label={selected?"Run selection":"Run statement"} disabled={!canRun(context)}
          aria-keyshortcuts="Control+Enter Meta+Enter" onClick={()=>execute(context)}><Icon name="run"/>{selected?"Run selection":"Run statement"}<small aria-hidden="true">{/Mac/.test(navigator.platform)?"⌘":"Ctrl"} ↵</small></button>
          <button className="sql-more" aria-label="Run options" aria-haspopup="dialog" disabled={locked || !exact?.all.ranges.length} onClick={()=>setMenu("run")}>⌄</button></div>
      </div></section>
    <div className="mysql-query-dock" ref={dock}><div className="sql-editor-area"><div ref={host} className="sql-editor-host"/></div>
      <div className="sql-meta"><span role="status" aria-label={scopeNote} title={scopeNote}><Icon name="code"/>{scopeNote}</span>
        {note && <span className="sql-format-note" role="status">{note}</span>}{canUndo && <button className="text-action" onClick={undoFormat}>Undo formatting</button>}
        <span className="sql-caret">Ln {draft.line}, Col {draft.column}</span></div>
      {!available ? <div className="sql-warning" role="status"><Icon name="warning"/><strong>{status==="revised"?"Saved profile changed":status==="closed"?"Connection closed":"Session unavailable"}</strong>
        <button className="text-action" onClick={status==="unconfirmed"?checkCurrent:openProfile}>{status==="unconfirmed"?"Check session":"Open saved profile"}</button></div>
        : lost || mode===null || run.uncertain ? <div className="sql-warning" role="status"><Icon name="warning"/>
          <strong>{uncertainOutcome?"Outcome unknown":lost?"Editor session unavailable":mode===null?"SQL mode unavailable":"Run status unconfirmed"}</strong>
          <span>{uncertainOutcome?"The server acknowledgement is unavailable. Check the expected database state on a fresh session.":
            lost?"This editor retains its earlier results.":mode===null?"Run is paused until the native editor confirms its quote and escape rules.":"Check this editor’s native status before deciding on another action."}</span>
          {run.uncertain && <button className="text-action" disabled={run.working} onClick={()=>void run.refresh()}>Check status</button>}
          <button className="text-action" onClick={newQuery}>Open fresh query</button></div>:null}
      {run.notice && <div className="sql-warning" role="status">{run.notice}</div>}
      <MysqlSqlResults snapshot={snapshot} owner={run.owner} sourceActive={available} visible={visible} name={name} submitted={run.submitted} cancelPending={run.cancelPending}
        layout={{visible:true,height:resultHeight,max,min,resize:setHeight}}/>
    </div>
    {visible && menu && <ActionDialog title={menu==="tx"?"Editor transaction":"Run SQL"} detail={name+" · "+id+" · "+mysqlSessionStatus(snapshot)} close={()=>setMenu(null)}>
      {menu==="run"?<><button disabled={!canRun("statement")} onClick={()=>execute("statement")}>Run current statement</button>
        <button disabled={!canRun("selection")} onClick={()=>execute("selection")}>Run selection</button><button disabled={!canRun("all")} onClick={()=>execute("all")}>Run all</button></>
        : <><button disabled={locked || snapshot.transaction!=="idle"} onClick={()=>transaction("START TRANSACTION")}>Start transaction</button>
          <button disabled={locked || snapshot.transaction!=="active"} onClick={()=>transaction("COMMIT")}>Commit transaction</button>
          <button disabled={locked || snapshot.transaction!=="active"} onClick={()=>transaction("ROLLBACK")}>Rollback transaction</button></>}
    </ActionDialog>}
  </section>;
}
