import { SqlExecutionTarget } from "./sql-execution-target";
import { RunElapsed, TimeLimitControl, editorTimeLimit } from "./editor-time-limit";

/** Local files are never Production. The setting is kept per opened source session. */
const duckdbTimeLimitKey=(initial:{sessionId:string})=>"duckdb:"+initial.sessionId;
import {useEffect,useLayoutEffect,useMemo,useRef,useState} from "react";
import type {DuckdbEditorSnapshot} from "../../../packages/contracts/src/index";
import {catalogText} from "./catalog-identifier";
import {duckdbEditor} from "./duckdb-editor-native";
import {DuckdbSqlResults} from "./duckdb-sql-results";
import {Icon} from "./icons";
import {QueryExportButton,useResultExport} from "./query-export";
import {clamp,usePaneSize} from "./layout";
import {SqlActionDialog} from "./sql-action-dialog";
import {useLocalEditorRun} from "./use-local-editor-run";
import {useLocalSqlDraft} from "./use-local-sql-draft";
import type {CatalogCompletion} from "./sql-editor";
import type {DuckdbQueryState} from "./use-duckdb-query-tabs";
import "./sql-workspace.css";
import "./mysql-sql.css";

type Props={initial:DuckdbEditorSnapshot;sourceName:string;available:boolean;retired:boolean;checking:boolean;visible:boolean;closing:boolean;
  name:string;update:(id:string,state:DuckdbQueryState)=>void;openReceipt:()=>void;check:()=>void};
export default function DuckdbSqlWorkspace({initial,sourceName,available,checking,retired,visible,closing,name,update,openReceipt,check}:Props) {
  const id=initial.editorId, dock=useRef<HTMLDivElement>(null);
  const [height,setHeight]=useState<number|null>(null), size=usePaneSize(dock);
  const max=Math.max(76,size.height-99), min=Math.min(138,max), resultHeight=clamp(height??size.height*.51,min,max);
  const run=useLocalEditorRun(initial,available,duckdbEditor,()=>editorTimeLimit(duckdbTimeLimitKey(initial),false)), {snapshot}=run;
  const resultExport=useResultExport(visible&&!checking,(job,source)=>run.startExport(job.id,source.sql),job=>void run.settleExport(job.id));
  const busy=!!snapshot.batch?.active || run.working || run.exporting || resultExport.active, lost=!snapshot.available;
  const exportSql=useRef("");
  const catalog=useMemo<CatalogCompletion>(()=>({dialect:"duckdb",schema:"main",lookup:async(scope,prefix)=>{
    if (scope.schema!=="main" || !initial.relationName) return [];
    const candidates=scope.kind==="tables" ? [{name:initial.relationName,nativeType:"Selected relation"}]
      : scope.table===initial.relationName ? initial.columns : [];
    return candidates.filter(column=>column.name.toLowerCase().startsWith(prefix.toLowerCase()));
  }}),[initial]);
  const draft=useLocalSqlDraft({id,name,engine:"duckdb",starter:initial.starterSql,visible,available:available&&!checking,closing,busy,lost,
    uncertain:run.uncertain,owner:run.owner,bridge:duckdbEditor,start:run.start,catalog});
  const dirty=draft.draft.source!==initial.starterSql, hasBatch=!!snapshot.batch;
  useLayoutEffect(()=>{update(id,{dirty,busy:busy||run.uncertain,hasBatch});},[update,id,dirty,busy,run.uncertain,hasBatch]);
  const recheck=useRef(check);recheck.current=check;
  useEffect(()=>{if(available && (lost || run.uncertain))recheck.current();},[available,lost,run.uncertain]);
  return <section className="sql-document mysql-query duck-query" role="tabpanel" id={"duckdb-query-"+id} aria-labelledby={draft.tabId} hidden={!visible}>
    <section className="target-bar sql-toolbar" aria-label="Execution target">
      <SqlExecutionTarget name={sourceName} database={initial.relation} access="Read only" available={available && !lost}/>
      <div className="sql-actions">
        <button className="sql-button sql-format" disabled={!draft.formatOK} onClick={()=>void draft.format()} aria-keyshortcuts="Alt+Shift+F"><Icon name="format"/>{draft.formatting?"Formatting…":"Format SQL"}</button>
        <TimeLimitControl connection={duckdbTimeLimitKey(initial)} production={false}/>
        <RunElapsed active={!!snapshot.batch?.active} run={snapshot.batch?.id} limit={editorTimeLimit(duckdbTimeLimitKey(initial),false)}/>
        <button className="sql-button sql-cancel" aria-label="Cancel" disabled={!available||checking||closing||run.working||!snapshot.batch?.active||snapshot.batch.cancelRequested||run.cancelPending}
          onClick={()=>void run.cancel()}><Icon name="stop"/><span>Cancel</span></button>
        <button className="sql-button sql-run-all" title="Run all statements in this editor" disabled={!draft.canRun("all")} onClick={()=>draft.execute("all")} aria-keyshortcuts="Control+Shift+Enter Meta+Shift+Enter"><Icon name="runAll"/>Run all</button>
        <QueryExportButton disabled={!draft.canExport} request={()=>{
          const input=draft.exportInput();
          if(!input)return null;
          exportSql.current=input.sql;
          return {kind:"run",source:{engine:"duckdb",...run.owner,previousRunId:snapshot.batch?.id??null,
            sql:input.sql,start:input.start,end:input.end,bindings:[],sequence:null}};
        }} onAccepted={job=>run.startExport(job.id,exportSql.current)} onSettled={job=>void run.settleExport(job.id)}/>
        <div className="sql-run-group"><button className="sql-button sql-primary" aria-label={draft.selected?"Run selection":"Run statement"} disabled={!draft.canRun(draft.context)}
          aria-keyshortcuts="Control+Enter Meta+Enter" onClick={()=>draft.execute(draft.context)}><Icon name="run"/>{draft.selected?"Run selection":"Run statement"}<small aria-hidden="true">{/Mac/.test(navigator.platform)?"⌘":"Ctrl"} ↵</small></button>
        <button className="sql-more" aria-label="Choose SQL execution scope" aria-haspopup="dialog" disabled={!(draft.canRun("statement")||draft.canRun("selection")||draft.canRun("all"))} onClick={()=>draft.setMenu("run")}>⌄</button></div>
      </div></section>
    <div className="mysql-query-dock" ref={dock}><div className="sql-editor-area"><div ref={draft.host} className="sql-editor-host"/></div>
      <div className="sql-meta"><span role="status" aria-label={draft.scopeNote} title={draft.scopeNote}><Icon name="code"/>{draft.scopeNote}</span>
        {draft.note && <span className="sql-format-note" role="status">{draft.note}</span>}{draft.canUndo && <button className="text-action" onClick={draft.undoFormat}>Undo formatting</button>}
        <span className="sql-caret">Ln {draft.draft.line}, Col {draft.draft.column}</span></div>
      {resultExport.view}
      {available && !lost ? <>
        {run.notice && <div className="sql-warning" role="status">{run.notice}{run.uncertain && <button className="text-action" disabled={run.working} onClick={()=>void run.refresh()}>Check status</button>}</div>}
        <div className="duck-output" hidden={checking}><DuckdbSqlResults snapshot={snapshot} owner={run.owner} visible={visible&&!checking} name={name} submitted={run.submitted}
          cancelPending={run.cancelPending} layout={{visible:true,height:resultHeight,max,min,resize:setHeight}} canRunExport={!draft.locked} reviewExport={resultExport.review}/></div>
      </>:<div className="sql-warning" role="status"><Icon name="warning"/><strong>{retired||lost?"Source session ended":"Source session unconfirmed"}</strong>
        <span>The draft is available locally. Retained results are unavailable.</span><button className="text-action" onClick={openReceipt}>Open connection receipt</button>
        {!retired && !lost && <button className="text-action" onClick={check}>Check source session</button>}</div>}
    </div>
    {visible && draft.menu==="run" && <SqlActionDialog title="Run SQL" detail={name+" · "+catalogText(initial.relation).text} close={()=>draft.setMenu(null)}>
      <button disabled={!draft.canRun("statement")} onClick={()=>draft.execute("statement")}>Run current statement</button>
      <button disabled={!draft.canRun("selection")} onClick={()=>draft.execute("selection")}>Run selection</button>
      <button disabled={!draft.canRun("all")} onClick={()=>draft.execute("all")}>Run all</button></SqlActionDialog>}
  </section>;
}
