import { EmptyOutput } from "./sql-output-layout";
import { memo, useCallback, useState } from "react";
import type { EditorRange, EditorState, MysqlEditorSnapshot } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { navigateTabs, Splitter } from "./layout";
import { mysqlEditor, mysqlSessionStatus, type MysqlEditorOwner } from "./mysql-sql-native";
import { EditorResultPages, RetainedLimitNotice, submittedExportRequest, type ReviewResultExport } from "./editor-result-pages";
import { rangeLabel, scopeNames, stateNames } from "./sql-native";
import type { OutputLayout } from "./sql-results";

const title = (state:EditorState) => state === "cancelling" ? "Cancellation requested" : stateNames[state];
function lines(range:EditorRange) { return rangeLabel(range.startLine,range.endLine); }

export const MysqlSqlResults = memo(function MysqlSqlResults({snapshot,owner,visible,sourceActive,layout,name,submitted,cancelPending,newQuery,
  canRunExport,reviewExport}:{
  snapshot:MysqlEditorSnapshot; owner:MysqlEditorOwner; visible:boolean; sourceActive:boolean; layout:OutputLayout; name:string; submitted?:string; cancelPending:boolean; newQuery:()=>void;
  canRunExport:boolean; reviewExport:ReviewResultExport;
}) {
  const { editorId:id,batch } = snapshot;
  const [choice,setChoice] = useState<{id:string;step:number} | null>(null);
  const [tab,setTab] = useState<{id:string;step:number;tab:"Results"|"Messages"} | null>(null);
  const [resultChoice,setResult] = useState<{id:string;step:number;result:number} | null>(null);
  const [pageSize,setPageSize] = useState(50);
  const steps = batch?.statements ?? [];
  const current = steps.findIndex(s=>["running","streaming","cancelling"].includes(s.state));
  const terminal = steps.reduce((last,s,i)=>s.state !== "not_run" && s.state !== "queued" ? i : last,0);
  const step = choice && choice.id===batch?.id && steps[choice.step] ? choice.step : current>=0 ? current : terminal;
  const selected = steps[step];
  const key = batch?.id ?? "";
  const failed = !!selected && ["failed","outcome_unknown","cancelled"].includes(selected.state);
  // MariaDB and MySQL can return column metadata before failing or cancelling.
  // Only retained rows justify opening the grid ahead of the diagnostic.
  const partial = failed && selected.results.some(result => result.rows !== "0");
  const message = selected?.message;
  const view = tab?.id===key && tab.step===step ? tab.tab : failed && !partial ? "Messages" : "Results";
  const result = resultChoice?.id===key && resultChoice.step===step ? resultChoice.result : 0;
  const summary = selected?.results[result];
  const interrupted = steps.find(s=>s.state==="outcome_unknown");
  const retained = summary?.limited || summary?.incomplete;
  const capped = selected?.state==="completed" && summary?.limited && !summary.incomplete && !summary.storageUnavailable;
  const runExport = capped && result===0 && submittedExportRequest("mysql",{sessionId:owner.source.sessionId,editorId:id},key,submitted,selected.range);
  const readPage = useCallback((page:number,size?:number)=>mysqlEditor.page(owner,key,step,result,page,size),[owner,key,step,result]);
  const summaryLabel = batch?.active && (batch.cancelRequested || cancelPending) ? "Cancellation requested" : !batch ? "Ready" :
    current>=0 ? title(steps[current].state) : title(steps[terminal]?.state ?? "queued");
  const code = [selected?.code,selected?.sqlstate && "SQLSTATE " + selected.sqlstate].filter(v=>v!==null && v!==undefined && v!=="").join(" · ");
  const mode = batch ? scopeNames[batch.scope] : "";
  const output = "mysql-output-" + id;
  return <section id={output} className="results-panel sql-results mysql-sql-results" aria-label="Execution output" style={{height:layout.height}}>
    <Splitter side={false} value={layout.height} min={layout.min} max={layout.max} onResize={layout.resize} controls={output}/>
    <div className="output-tabs" role="tablist" aria-label="Execution output tabs" onKeyDown={navigateTabs}>
      {(["Results","Messages"] as const).map(label=><button className="output-tab" role="tab" key={label}
        id={output+"-"+label} aria-selected={view===label} tabIndex={view===label ? 0 : -1} aria-controls={output+"-body"}
        onClick={()=>setTab({id:key,step,tab:label})}><Icon name={label==="Results" ? "table" : "message"}/>{label}</button>)}
      <span className="sql-batch-state" role="status" aria-label={summaryLabel}><Icon name={summaryLabel==="Completed"?"check":"activity"}/>{summaryLabel}
        {summary && (!failed || partial) && <small>{summary.rows} {summary.rows==="1"?"row":"rows"}{retained?" retained":""}</small>}</span>
    </div>
    {batch && <div className="sql-steps"><strong>{mode}</strong><div role="tablist" aria-label="Statement results" onKeyDown={navigateTabs}>
      {steps.map((s,i)=><button key={i} role="tab" aria-selected={step===i} tabIndex={step===i ? 0 : -1} aria-controls={output+"-body"}
        aria-label={"Statement "+(i+1)+" · "+title(s.state)} title={submitted?.slice(s.range.from,s.range.to).slice(0,140) || lines(s.range)}
        onClick={()=>setChoice({id:key,step:i})}><Icon name={s.state==="completed"?"check":s.state==="failed"?"warning":"activity"}/>{i+1}<small>{title(s.state)}</small></button>)}
    </div><span className="mysql-step-position">Statement {step+1} of {steps.length}</span></div>}
    {batch?.cancelMessage && <div className="sql-warning" role="status"><Icon name="warning"/><span>{batch.cancelMessage}</span></div>}
    {batch && (batch.cancelRequested || cancelPending) && <div className="sql-warning" role="status"><span>{batch.active ? "Cancellation requested. Waiting for the server’s terminal outcome. Later statements stay unsent."
      : steps[terminal]?.state==="completed" ? "Batch stopped. The active statement completed before cancellation took effect."
      : "Batch stopped. Review each statement’s terminal outcome."}</span></div>}
    {interrupted ? <div className="sql-warning" role="status"><Icon name="warning"/>
      <strong>{interrupted.packetTooLarge ? "Result packet too large" : "Outcome unknown"}</strong>
      <span>{interrupted.message ?? "The server acknowledgement is unavailable. Verify the outcome on a fresh session."}</span>
      {sourceActive && <button className="text-action" onClick={newQuery}>Open fresh query</button>}
    </div> : (!failed || partial) && (summary?.storageUnavailable || summary?.incomplete || partial || (summary?.limited && !capped)) && <div className="sql-warning" role="status"><Icon name="warning"/><span>
      {summary?.storageUnavailable ? "Temporary result storage unavailable" : summary?.incomplete || partial ? "Result incomplete" : "Result retention ended"}
      {summary && ` · ${summary.rows} ${summary.rows==="1"?"row":"rows"} retained`}. {message}</span></div>}
    <div className="sql-result-body" role="tabpanel" id={output+"-body"} aria-labelledby={output+"-"+view}>
      {view==="Messages" ? selected ? <dl className="sql-messages"><dt>Statement {step+1}</dt><dd>{title(selected.state)} · {lines(selected.range)}</dd>
        {message && selected!==interrupted && <><dt>Message</dt><dd>{message}</dd></>}
        {code && <><dt>Native diagnostic</dt><dd>{code}</dd></>}
        {selected.affectedRows!==null && <><dt>Rows affected</dt><dd>{selected.affectedRows}</dd></>}
        <dt>Execution scope</dt><dd>{mode}</dd><dt>Session status</dt><dd>{mysqlSessionStatus(snapshot)}</dd>
        <dt>Editor session</dt><dd>{id}</dd>
      </dl> : <div className="sql-empty-output">No statements have been submitted.</div>
      : <>{selected && selected.results.length>1 && <label className="mysql-result-sets">Result set
        <select aria-label="Result set" value={result} onChange={event=>setResult({id:key,step,result:event.target.selectedIndex})}>
          {selected.results.map((_,index)=><option key={index} value={index}>{index+1} of {selected.results.length}</option>)}</select></label>}
        {batch && selected && summary && (!failed || summary.rows !== "0") ? <EditorResultPages key={JSON.stringify([key,step,result])} readPage={readPage} statement={step}
          summary={summary} visible={visible} canRead={sourceActive} query={name} pageSize={pageSize} choosePageSize={setPageSize}
          footerNotice={capped && <RetainedLimitNotice rows={summary.rows} disabled={!canRunExport}
            runAll={visible && runExport ? ()=>reviewExport(runExport) : undefined}/>}
          exportSource={selected.state==="completed" && !summary.incomplete ? {
            engine:"mysql",sessionId:owner.source.sessionId,editorId:id,runId:key,statement:step,result,
          } : undefined}/>
          : !batch ? <EmptyOutput/> : <div className="sql-empty-output">{selected ? <><strong>{selected.state==="completed" ? "Statement acknowledged" : title(selected.state)}</strong>
            {code && <small>{code}</small>}{message && selected!==interrupted && <small>{message}</small>}
            {selected.affectedRows!==null && <small>{selected.affectedRows} rows affected</small>}</> :
            <><Icon name="table"/><strong>Run a statement to see its result</strong><small>The SQL draft is unsent.</small></>}</div>}
      </>}
    </div>
  </section>;
});
