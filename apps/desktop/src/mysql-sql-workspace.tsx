import { SqlExecutionTarget } from "./sql-execution-target";
import { RunElapsed, TimeLimitControl, editorTimeLimit } from "./editor-time-limit";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import "monaco-editor/languages/definitions/mysql/register.js";
import {SqlActionDialog} from "./sql-action-dialog";
import type { Column, EditorScope, MysqlEditorOutline, MysqlEditorSnapshot, QueryExportRequest } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { clamp, usePaneSize } from "./layout";
import type { SourceStatus } from "./mysql-catalog-data";
import { mysqlEditor, mysqlSessionStatus, mysqlTransaction, type MysqlSqlInput } from "./mysql-sql-native";
import { MysqlSqlResults } from "./mysql-sql-results";
import { invoke, useOnScreen, type Target } from "./native";
import { QueryExportButton, useResultExport } from "./query-export";
import { blankDraft, createEditor, formatLocally, isSameDraft, markEditorScope, readDraft, replaceWithFormat, useSqlEditorActivation, type CatalogCompletion, type Draft } from "./sql-editor";
import { nativeMessage, rangeLabel } from "./sql-native";
import { useMysqlEditorRun } from "./use-mysql-editor-run";
import { useDocumentTabId } from "./workspace-documents";
import "./sql-workspace.css";
import "./mysql-sql.css";

export type MysqlQueryState = {snapshot:MysqlEditorSnapshot;dirty:boolean;busy:boolean};
type Preview = { version: number; mode: string; outline?: MysqlEditorOutline; message?: string };

function displayScope(outline: MysqlEditorOutline, draft: Draft) {
  const { entries, directives } = outline;
  if (draft.from !== draft.to) {
    const selected = entries.filter(entry => entry.coreTo > draft.from && entry.coreFrom < draft.to);
    return selected.every(entry => entry.coreFrom >= draft.from && entry.coreTo <= draft.to) ? selected : [];
  }
  if (directives.some(([from, to]) => from <= draft.caret && draft.caret <= to)) return [];
  const current = entries.find(entry => draft.caret < entry.through) ?? entries.at(-1);
  return current && !directives.some(([from, to]) => from >= current.through && to <= draft.caret) ? [current] : [];
}
function input(draft:Draft,scope:EditorScope):MysqlSqlInput {
  return {sql:draft.source,scope,start:scope==="statement" ? draft.caret : draft.from,end:scope==="statement" ? draft.caret : draft.to};
}
export default function MysqlSqlWorkspace({initial,initialSql = "",target,environment,family,status,visible,name,closing,update,newQuery,openProfile,checkCurrent}:{
  initial:MysqlEditorSnapshot;initialSql?:string;target:Target;environment:string;family:"mysql"|"mariadb";status:SourceStatus;
  visible:boolean;name:string;closing:boolean;update:(id:string,state:MysqlQueryState)=>void;newQuery:()=>void;openProfile:()=>void;checkCurrent:()=>void;
}) {
  const id=initial.editorId, host=useRef<HTMLDivElement>(null), dock=useRef<HTMLDivElement>(null);
  const tabId=useDocumentTabId()("mysql-tab-"+id);
  const editor=useRef<ReturnType<typeof createEditor>|null>(null);
  const exportDraft=useRef("");
  const [draft,setDraft]=useState<Draft>(blankDraft), [preview,setPreview]=useState<Preview|null>(null);
  const [menu,setMenu]=useState<"run"|"tx"|null>(null), [note,setNote]=useState("");
  const [formatting,setFormatting]=useState(false), formatJob=useRef<AbortController|null>(null);
  const undo=useRef<ReturnType<typeof replaceWithFormat>|null>(null);
  const [height,setHeight]=useState<number|null>(null), size=usePaneSize(dock);
  const max=Math.max(76,size.height-99), min=Math.min(138,max), resultHeight=clamp(height ?? size.height*.51,min,max);
  const layout=useMemo(()=>({visible:true,height:resultHeight,max,min,resize:setHeight}),[resultHeight,max,min]);
  const onScreen=useOnScreen(), shown=visible && onScreen;
  const available=status==="active", selected=draft.from!==draft.to;
  const production=environment==="Production";
  const run=useMysqlEditorRun(initial,available,()=>editorTimeLimit(initial.source.connectionId,production)), snapshot=run.snapshot;
  const resultExport=useResultExport(shown,(job,source)=>run.acceptExport(job.id,source.sql),job=>run.settleExport(job.id));
  const uncertainOutcome=snapshot.batch?.statements.some(s=>s.state==="outcome_unknown");
  const lost=!snapshot.available || snapshot.transaction==="unknown" || !!uncertainOutcome;
  const busy=run.working || run.exportStarting || resultExport.active || !!snapshot.batch?.active, mode=snapshot.sqlMode;
  const locked=!available || closing || lost || mode===null || busy || run.uncertain || formatting;
  const current=useRef(false), activation=useRef(0);
  current.current=shown && available && !closing && !lost;
  const catalog = useMemo<CatalogCompletion>(() => ({ dialect:"mysql",schema:target.database,mode:mode??"",lookup:(scope,prefix)=>
    scope.schema!==target.database ? Promise.resolve([]) : invoke<Column[]>("mysql_catalog_complete",{
      source:initial.source,table:scope.kind==="columns" ? scope.table : null,prefix,
    }),
  }),[target.database,mode,initial.source]);
  const completion = useRef<CatalogCompletion|null>(null);
  completion.current=current.current && !busy && mode!==null ? catalog : null;
  useLayoutEffect(()=>{activation.current++;return ()=>{activation.current++;};},[shown,status,closing,lost]);
  const oversized=useMemo(()=>draft.source.length>524288 || (draft.source.length*3>524288 && new TextEncoder().encode(draft.source).length>524288),[draft.source]);
  const hasText=useMemo(()=>/\S/.test(draft.source),[draft.source]);
  const exact=preview?.mode===mode && preview.version===draft.version ? preview : null;
  const context:EditorScope=selected?"selection":"statement";
  const scoped=useMemo(()=>exact?.outline ? displayScope(exact.outline,draft) : null,[exact,draft]);
  const [settled,setSettled]=useState<{mode:string; context:EditorScope; label:string}|null>(null);
  const formatOK=!locked && !oversized && hasText;
  const canUndo=!!undo.current && editor.current?.view.getModel()?.getAlternativeVersionId()===undo.current.version;
  const canRun=(scope:EditorScope)=>formatOK && !exact?.message && (scope!=="selection" || selected && (!scoped || !!scoped.length));
  useLayoutEffect(()=>{
    if(!host.current) return;
    const instance=createEditor(host.current,name,id,initialSql,()=>null,setNote,()=>{
      if(editor.current) setDraft(readDraft(editor.current.view));
    },"mysql",!!initialSql,undefined,undefined,()=>completion.current);
    editor.current=instance; setDraft(readDraft(instance.view));
    const history=instance.view.getModel()!.onDidChangeContent(event=>{
      const previous=undo.current;
      if(event.isUndoing && previous && instance.view.getModel()!.getAlternativeVersionId()===previous.beforeVersion) {
        setNote("Formatting undone.");
        queueMicrotask(()=>{if(editor.current===instance) instance.view.setSelection(previous.before);});
      }
    });
    return ()=>{formatJob.current?.abort();history.dispose();editor.current=null;instance.dispose();};
  },[id,name,initialSql]);
  useLayoutEffect(()=>{editor.current?.view.updateOptions({readOnly:closing});},[closing]);
  useSqlEditorActivation(shown, editor);
  useEffect(()=>{
    if(!shown){setMenu(null);formatJob.current?.abort();return;}
  },[shown]);
  const dirty=!!draft.source;
  useLayoutEffect(()=>{update(id,{snapshot,dirty,busy:busy||run.uncertain});},[update,id,snapshot,dirty,busy,run.uncertain]);
  useEffect(()=>{
    if(!shown || !available || lost || mode===null || !hasText || oversized || exact) return;
    let live=true;
    const timer=window.setTimeout(async()=>{
      try {
        const outline=await mysqlEditor.outline(run.owner,draft.source);
        if(live) setPreview({version:draft.version,mode,outline});
      } catch(reason) {
        if(live) setPreview({version:draft.version,mode,message:nativeMessage(reason,"The native editor could not confirm these SQL boundaries.")});
      }
    },125);
    return ()=>{live=false;clearTimeout(timer);};
  },[draft.source,draft.version,shown,available,mode,lost,oversized,hasText,exact,run.owner]);
  const entry=scoped?.[0], range=entry?.range;
  const ordinal=entry ? exact?.outline?.entries.indexOf(entry) ?? -1 : -1;
  const confirmedLabel=range ? (selected ? "Selected "+rangeLabel(range.startLine,scoped!.at(-1)!.range.endLine)
    : "Statement "+(ordinal+1)+" of "+exact!.outline!.entries.length) : null;
  useLayoutEffect(()=>{
    const instance=editor.current;
    if(!instance)return;
    const markers=instance.decorations.getRanges();
    if(!shown || !hasText || oversized || !available || lost || mode===null || (exact && !confirmedLabel)) {
      if(markers.length)instance.decorations.clear();
      setSettled(null);
    } else if(exact && confirmedLabel && scoped) {
      const ranges=scoped.map(({range})=>({range,keys:[],occurrences:[]}));
      if(ranges.length!==markers.length || ranges.some(({range},i)=>range.startLine!==markers[i].startLineNumber || range.endLine!==markers[i].endLineNumber)) {
        markEditorScope(instance,ranges);
      }
      setSettled(previous=>previous?.label===confirmedLabel && previous.mode===mode && previous.context===context ? previous : {mode,context,label:confirmedLabel});
    } else if(settled && (settled.mode!==mode || settled.context!==context || !markers.some(mark=>draft.line>=mark.startLineNumber && draft.line<=mark.endLineNumber))) {
      instance.decorations.clear();setSettled(null);
    }
  },[available,shown,mode,lost,hasText,oversized,exact,scoped,context,confirmedLabel,draft.line,settled]);

  function execute(scope:EditorScope) {
    setMenu(null);
    const exactDraft=editor.current && readDraft(editor.current.view);
    if(!current.current || locked || oversized || !exactDraft || !exactDraft.source.trim() || (scope==="selection" && exactDraft.from===exactDraft.to)) return;
    const issued=activation.current;
    requestAnimationFrame(()=>void run.start(input(exactDraft,scope),()=>activation.current===issued && current.current && !!editor.current && !document.querySelector("dialog[open]")
      && isSameDraft(exactDraft,readDraft(editor.current.view))));
  }
  function exportRequest():QueryExportRequest|null {
    const live=editor.current && readDraft(editor.current.view);
    if(!current.current || !live || !canRun(context) || scoped?.length!==1 || !isSameDraft(draft,live)) return null;
    const {sql,start,end}=input(live,context);
    exportDraft.current=sql;
    return {kind:"run",source:{engine:"mysql",sessionId:run.owner.source.sessionId,editorId:id,
      previousRunId:snapshot.batch?.id ?? null,sql,start,end,bindings:[],sequence:null}};
  }
  function transaction(sql:string) {
    setMenu(null);
    if(locked) return;
    const issued=activation.current;
    void run.start({sql,start:0,end:0,scope:"statement"},()=>current.current && issued===activation.current);
  }
  async function format() {
    const view=editor.current?.view;
    if(!view || !current.current || !formatOK || formatJob.current) return;
    const original=readDraft(view), whole=original.from===original.to;
    const piece=whole ? original.source : original.source.slice(original.from,original.to);
    const job=new AbortController();formatJob.current=job;setFormatting(true);setNote("");
    try {
      const candidate=(await formatLocally(piece,job.signal,family)).replace(/\r\n|\r|\n/g,view.getModel()!.getEOL());
      if(job.signal.aborted || !current.current || !isSameDraft(original,readDraft(view))) return;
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
    if(!shown) return;
    function key(event:KeyboardEvent) {
      if(event.defaultPrevented || event.isComposing || document.querySelector("dialog[open]")) return;
      if(event.key==="F6") {
        event.preventDefault();event.stopPropagation();
        if(editor.current?.view.hasTextFocus()) document.getElementById(tabId)?.focus(); else editor.current?.view.focus();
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
  },[shown,id,tabId]);
  const scopeNote=oversized ? "SQL exceeds the 512 KiB editor limit." : mode===null ? "SQL mode unavailable" : exact?.message ? exact.message :
    confirmedLabel ?? (!exact && settled?.mode===mode && settled.context===context ? settled.label :
      !hasText ? "Unsent draft" : busy ? "Submitted SQL" : selected ? "Selection" : "Current statement");
  return <section role="tabpanel" className="sql-document mysql-query" id={"mysql-query-"+id} aria-labelledby={tabId} hidden={!visible}>
    <section className="target-bar sql-toolbar" aria-label="Execution target">
      <SqlExecutionTarget name={target.connectionName} database={target.database} environment={environment}
        available={available && !lost} detail={target.host + ":" + target.port}/>
      <div className="sql-actions">
        <button className="sql-button sql-format" disabled={!formatOK} onClick={()=>void format()} aria-keyshortcuts="Alt+Shift+F"><Icon name="format"/>{formatting?"Formatting…":"Format SQL"}</button>
        <button className="sql-button" aria-haspopup="dialog" aria-label={"Transaction · "+mysqlTransaction[snapshot.transaction]} disabled={locked}
          onClick={()=>setMenu("tx")}><Icon name="transaction"/><span><span className="sql-transaction-prefix">Transaction · </span>{mysqlTransaction[snapshot.transaction]}</span>⌄</button>
        <TimeLimitControl connection={initial.source.connectionId} production={production}/>
        <RunElapsed active={!!snapshot.batch?.active} run={snapshot.batch?.id} limit={editorTimeLimit(initial.source.connectionId,production)}/>
        <button className="sql-button sql-cancel" aria-label="Cancel" disabled={!available || closing || run.working || !snapshot.batch?.active || snapshot.batch.cancelRequested || run.cancelPending}
          onClick={()=>void run.cancel()}><Icon name="stop"/><span>Cancel</span></button>
        <button className="sql-button sql-run-all" title="Run all statements in this editor" disabled={!canRun("all")} onClick={()=>execute("all")} aria-keyshortcuts="Control+Shift+Enter Meta+Shift+Enter"><Icon name="runAll"/>Run all</button>
        <div className="sql-run-group"><button className="sql-button sql-primary" aria-label={selected?"Run selection":"Run statement"} disabled={!canRun(context)}
          aria-keyshortcuts="Control+Enter Meta+Enter" onClick={()=>execute(context)}><Icon name="run"/>{selected?"Run selection":"Run statement"}<small aria-hidden="true">{/Mac/.test(navigator.platform)?"⌘":"Ctrl"} ↵</small></button>
          <button className="sql-more" aria-label="Run options" aria-haspopup="dialog" disabled={!formatOK} onClick={()=>setMenu("run")}>⌄</button></div>
        <QueryExportButton disabled={!canRun(context) || scoped?.length!==1} request={exportRequest}
          onAccepted={job=>run.acceptExport(job.id,exportDraft.current)} onSettled={job=>run.settleExport(job.id)}/>
      </div></section>
    <div className="mysql-query-dock" ref={dock}><div className="sql-editor-area"><div ref={host} className="sql-editor-host"/></div>
      <div className="sql-meta"><span role="status" aria-label={scopeNote} title={scopeNote}><Icon name="code"/><span className="sql-scope-label">{scopeNote}</span></span>
        {note && <span className="sql-format-note" role="status">{note}</span>}{canUndo && <button className="text-action" onClick={undoFormat}>Undo formatting</button>}
        <span className="sql-caret">Ln {draft.line}, Col {draft.column}</span></div>
      {!available ? <div className="sql-warning" role="status"><Icon name="warning"/><strong>{status==="revised"?"Saved profile changed":status==="closed"?"Connection closed":"Session unavailable"}</strong>
        <button className="text-action" onClick={status==="unconfirmed"?checkCurrent:openProfile}>{status==="unconfirmed"?"Check session":"Open saved profile"}</button></div>
        : !uncertainOutcome && (lost || mode===null || run.uncertain) ? <div className="sql-warning" role="status"><Icon name="warning"/>
          <strong>{lost?"Editor session unavailable":mode===null?"SQL mode unavailable":"Run status unconfirmed"}</strong>
          <span>{lost?"This editor retains its earlier results.":mode===null?"Run is paused until the native editor confirms its quote and escape rules.":"Check this editor’s native status before deciding on another action."}</span>
          {run.uncertain && <button className="text-action" disabled={run.working} onClick={()=>void run.refresh()}>Check status</button>}
          <button className="text-action" onClick={newQuery}>Open fresh query</button></div>:null}
      {run.notice && <div className="sql-warning" role="status">{run.notice}</div>}
      {resultExport.view}
      <MysqlSqlResults snapshot={snapshot} owner={run.owner} sourceActive={available} visible={shown} name={name} submitted={run.submitted} cancelPending={run.cancelPending}
        layout={layout} newQuery={newQuery} canRunExport={!locked} reviewExport={resultExport.review}/>
    </div>
    {shown && menu && <SqlActionDialog title={menu==="tx"?"Editor transaction":"Run SQL"} detail={name+" · "+id+" · "+mysqlSessionStatus(snapshot)} close={()=>setMenu(null)}>
      {menu==="run"?<><button disabled={!canRun("statement")} onClick={()=>execute("statement")}>Run current statement</button>
        <button disabled={!canRun("selection")} onClick={()=>execute("selection")}>Run selection</button><button disabled={!canRun("all")} onClick={()=>execute("all")}>Run all</button></>
        : <><button disabled={locked || snapshot.transaction!=="idle"} onClick={()=>transaction("START TRANSACTION")}>Start transaction</button>
          <button disabled={locked || snapshot.transaction!=="active"} onClick={()=>transaction("COMMIT")}>Commit transaction</button>
          <button disabled={locked || snapshot.transaction!=="active"} onClick={()=>transaction("ROLLBACK")}>Rollback transaction</button></>}
    </SqlActionDialog>}
  </section>;
}
