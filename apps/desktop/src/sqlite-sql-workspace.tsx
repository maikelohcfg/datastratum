import { useLocalFileName } from "./workspace-documents";
import { SqlExecutionTarget } from "./sql-execution-target";
import { RunElapsed, TimeLimitControl, editorTimeLimit } from "./editor-time-limit";
import { useLayoutEffect, useMemo, useRef, useState } from "react";
import {SqlActionDialog} from "./sql-action-dialog";
import type { Column, SqliteEditorSnapshot } from "../../../packages/contracts/src/index";
import { invoke } from "./native";
import type { CatalogCompletion } from "./sql-editor";
import { Icon } from "./icons";
import { QueryExportButton, useResultExport } from "./query-export";
import { clamp, usePaneSize } from "./layout";
import { sqliteEditor, sqliteSessionStatus, sqliteTransaction } from "./sqlite-editor-native";
import { SqliteSqlResults } from "./sqlite-sql-results";
import type { FileReceipt } from "./sqlite-file-native";
import {useLocalSqlDraft} from "./use-local-sql-draft";
import { sqliteTimeLimitKey, useSqliteEditorRun } from "./use-sqlite-editor-run";
import "./sql-workspace.css";
import "./mysql-sql.css";

export type SqliteQueryState = {snapshot:SqliteEditorSnapshot;dirty:boolean;busy:boolean};
export default function SqliteSqlWorkspace({initial,initialSql = "",receipt,available,retired,visible,name,closing,update,newQuery,openReceipt,checkCurrent}:{
  initial:SqliteEditorSnapshot;initialSql?:string;receipt:FileReceipt;available:boolean;retired:boolean;
  visible:boolean;name:string;closing:boolean;update:(id:string,state:SqliteQueryState)=>void;newQuery:()=>void;openReceipt:()=>void;checkCurrent:()=>void;
}) {
  const fileName = useLocalFileName(receipt.name);
  const id=initial.editorId, dock=useRef<HTMLDivElement>(null);
  const [height,setHeight]=useState<number|null>(null), size=usePaneSize(dock);
  const max=Math.max(76,size.height-99), min=Math.min(138,max), resultHeight=clamp(height ?? size.height*.51,min,max);
  const run=useSqliteEditorRun(initial,available), snapshot=run.snapshot;
  const resultExport=useResultExport(visible,(job,source)=>run.startExport(job.id,source.sql),job=>void run.settleExport(job.id));
  const uncertainOutcome=snapshot.batch?.statements.some(s=>s.state==="outcome_unknown");
  const lost=!snapshot.available || snapshot.transaction==="unknown" || !!uncertainOutcome;
  const busy=run.working || run.exporting || resultExport.active || !!snapshot.batch?.active;
  const exportSql=useRef("");
  const catalog=useMemo<CatalogCompletion>(()=>({dialect:"sqlite",schema:"main",lookup:(scope,prefix)=>
    scope.schema!=="main" ? Promise.resolve([]) : invoke<Column[]>("sqlite_catalog_complete",{
      sessionId:receipt.sessionId,table:scope.kind==="columns" ? scope.table : null,prefix,
    }),
  }),[receipt.sessionId]);
  const {host,tabId,draft,selected,menu,setMenu,note,formatting,locked,canUndo,canRun,canExport,context,formatOK,format,undoFormat,execute,exportInput,scopeNote,current,activation}=useLocalSqlDraft({
    id,name,engine:"sqlite",starter:initialSql,preserveSource:!!initialSql,visible,available,closing,busy,lost,uncertain:run.uncertain,owner:run.owner,bridge:sqliteEditor,start:run.start,catalog,
  });
  const dirty=!!draft.source;
  useLayoutEffect(()=>{update(id,{snapshot,dirty,busy:busy||run.uncertain});},[update,id,snapshot,dirty,busy,run.uncertain]);
  function transaction(sql:string) {
    setMenu(null);
    if(locked) return;
    const issued=activation.current;
    requestAnimationFrame(()=>void run.start({sql,start:0,end:0,scope:"statement"},()=>current.current
      && issued===activation.current && !document.querySelector("dialog[open]")));
  }
  return <section role="tabpanel" className="sql-document mysql-query" id={"sqlite-query-"+id} aria-labelledby={tabId} hidden={!visible}>
    <section className="target-bar sql-toolbar" aria-label="Execution target">
      <SqlExecutionTarget name={fileName} database="main" available={available && !lost}
        access={receipt.access==="read_only" ? "Read only" : "Read and write"} detail={receipt.path}/>
      <div className="sql-actions">
        <button className="sql-button sql-format" disabled={!formatOK} onClick={()=>void format()} aria-keyshortcuts="Alt+Shift+F"><Icon name="format"/>{formatting?"Formatting…":"Format SQL"}</button>
        <button className="sql-button" aria-haspopup="dialog" aria-label={"Transaction · "+sqliteTransaction[snapshot.transaction]} disabled={locked}
          onClick={()=>setMenu("tx")}><Icon name="transaction"/><span><span className="sql-transaction-prefix">Transaction · </span>{sqliteTransaction[snapshot.transaction]}</span>⌄</button>
        <TimeLimitControl connection={sqliteTimeLimitKey(initial)} production={false}/>
        <RunElapsed active={!!snapshot.batch?.active} run={snapshot.batch?.id} limit={editorTimeLimit(sqliteTimeLimitKey(initial),false)}/>
        <button className="sql-button sql-cancel" aria-label="Cancel" disabled={!available || closing || run.working || !snapshot.batch?.active || snapshot.batch.cancelRequested || run.cancelPending}
          onClick={()=>void run.cancel()}><Icon name="stop"/><span>Cancel</span></button>
        <button className="sql-button sql-run-all" title="Run all statements in this editor" disabled={!canRun("all")} onClick={()=>execute("all")} aria-keyshortcuts="Control+Shift+Enter Meta+Shift+Enter"><Icon name="runAll"/>Run all</button>
        <QueryExportButton disabled={!canExport} request={()=>{
          const input=exportInput();
          if(!input)return null;
          exportSql.current=input.sql;
          return {kind:"run",source:{engine:"sqlite",...run.owner,previousRunId:snapshot.batch?.id??null,
            sql:input.sql,start:input.start,end:input.end,bindings:[],sequence:null}};
        }} onAccepted={job=>run.startExport(job.id,exportSql.current)} onSettled={job=>void run.settleExport(job.id)}/>
        <div className="sql-run-group"><button className="sql-button sql-primary" aria-label={selected?"Run selection":"Run statement"} disabled={!canRun(context)}
          aria-keyshortcuts="Control+Enter Meta+Enter" onClick={()=>execute(context)}><Icon name="run"/>{selected?"Run selection":"Run statement"}<small aria-hidden="true">{/Mac/.test(navigator.platform)?"⌘":"Ctrl"} ↵</small></button>
          <button className="sql-more" aria-label="Choose SQL execution scope" aria-haspopup="dialog" disabled={!(canRun("statement") || canRun("selection") || canRun("all"))} onClick={()=>setMenu("run")}>⌄</button></div>
      </div></section>
    <div className="mysql-query-dock" ref={dock}><div className="sql-editor-area"><div ref={host} className="sql-editor-host"/></div>
      <div className="sql-meta"><span role="status" aria-label={scopeNote} title={scopeNote}><Icon name="code"/>{scopeNote}</span>
        {note && <span className="sql-format-note" role="status">{note}</span>}{canUndo && <button className="text-action" onClick={undoFormat}>Undo formatting</button>}
        <span className="sql-caret">Ln {draft.line}, Col {draft.column}</span></div>
      {!available ? <div className="sql-warning" role="status"><Icon name="warning"/><strong>{retired?"File session ended":"File session unconfirmed"}</strong>
        <button className="text-action" onClick={retired?openReceipt:checkCurrent}>{retired?"Open connection receipt":"Check file session"}</button></div>
        : lost || run.uncertain ? <div className="sql-warning" role="status"><Icon name="warning"/>
          <strong>{uncertainOutcome?"Outcome unknown":lost?"Editor session unavailable":"Run status unconfirmed"}</strong>
          <span>{uncertainOutcome?"SQLite’s acknowledgement is unavailable. Verify the expected state from a fresh query.":
            lost?"This editor retains its earlier results.":"Check this editor’s status before deciding on another action."}</span>
          {run.uncertain && <button className="text-action" disabled={run.working} onClick={()=>void run.refresh()}>Check status</button>}
          <button className="text-action" onClick={newQuery}>Open fresh query</button></div>:null}
      {run.notice && <div className="sql-warning" role="status">{run.notice}</div>}
      {resultExport.view}
      <SqliteSqlResults snapshot={snapshot} owner={run.owner} sourceActive={available} visible={visible} name={name} submitted={run.submitted} cancelPending={run.cancelPending}
        layout={{visible:true,height:resultHeight,max,min,resize:setHeight}} canRunExport={!locked} reviewExport={resultExport.review}/>
    </div>
    {visible && menu && <SqlActionDialog title={menu==="tx"?"Editor transaction":"Run SQL"} detail={name+" · "+id+" · "+sqliteSessionStatus(snapshot)} close={()=>setMenu(null)}>
      {menu==="run"?<><button disabled={!canRun("statement")} onClick={()=>execute("statement")}>Run current statement</button>
        <button disabled={!canRun("selection")} onClick={()=>execute("selection")}>Run selection</button><button disabled={!canRun("all")} onClick={()=>execute("all")}>Run all</button></>
        : <><button disabled={locked || snapshot.autocommit!==true} onClick={()=>transaction("BEGIN")}>Begin transaction</button>
          <button disabled={locked || snapshot.autocommit!==false} onClick={()=>transaction("COMMIT")}>Commit transaction</button>
          <button disabled={locked || snapshot.autocommit!==false} onClick={()=>transaction("ROLLBACK")}>Rollback transaction</button></>}
    </SqlActionDialog>}
  </section>;
}
