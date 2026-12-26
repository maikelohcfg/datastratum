import { EmptyOutput } from "./sql-output-layout";
import { useCallback, useState } from "react";
import type { EditorRange, EditorState, SqliteEditorSnapshot } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { navigateTabs, Splitter } from "./layout";
import { sqliteEditor, sqliteSessionStatus, sqliteDiagnostic } from "./sqlite-editor-native";
import { EditorResultPages, RetainedLimitNotice, defaultResultPageSize, submittedExportRequest, type ReviewResultExport } from "./editor-result-pages";
import { rangeLabel, scopeNames, stateNames } from "./sql-native";
import type { EditorKey } from "./sql-native";
import type { OutputLayout } from "./sql-results";

const title = (state:EditorState) => state === "cancelling" ? "Cancellation requested" : stateNames[state];
function lines(range:EditorRange) { return rangeLabel(range.startLine,range.endLine); }

export function SqliteSqlResults({snapshot,owner,visible,sourceActive,layout,name,submitted,cancelPending,canRunExport,reviewExport}:{
  snapshot:SqliteEditorSnapshot; owner:EditorKey; visible:boolean; sourceActive:boolean; layout:OutputLayout; name:string; submitted?:string; cancelPending:boolean;
  canRunExport:boolean; reviewExport:ReviewResultExport;
}) {
  const { editorId:id,batch } = snapshot;
  const [choice,setChoice] = useState<{id:string;step:number} | null>(null);
  const [pageSize,setPageSize]=useState(defaultResultPageSize);
  const [tab,setTab] = useState<{id:string;step:number;tab:"Results"|"Messages"} | null>(null);
  const steps = batch?.statements ?? [];
  const current = steps.findIndex(s=>["running","streaming","cancelling"].includes(s.state));
  const terminal = steps.reduce((last,s,i)=>s.state !== "not_run" && s.state !== "queued" ? i : last,0);
  const step = choice && choice.id===batch?.id && steps[choice.step] ? choice.step : current>=0 ? current : terminal;
  const selected = steps[step];
  const key = batch?.id ?? "";
  const failed = !!selected && ["failed","outcome_unknown","cancelled"].includes(selected.state);
  const view = tab?.id===key && tab.step===step ? tab.tab : failed ? "Messages" : "Results";
  const summary = selected?.result;
  const capped = selected?.state==="completed" && summary?.limited && !summary.retentionWarning;
  const rerun = capped && submittedExportRequest("sqlite",owner,key,submitted,selected.range);
  const readPage = useCallback((page:number,size?:number)=>sqliteEditor.page(owner,key,step,page,size),[owner,key,step]);
  const summaryLabel = batch?.active && (batch.cancelRequested || cancelPending) ? "Cancellation requested" : !batch ? "Ready" :
    current>=0 ? title(steps[current].state) : title(steps[terminal]?.state ?? "queued");
  const code = sqliteDiagnostic(selected?.code);
  const mode = batch ? scopeNames[batch.scope] : "";
  const output = "sqlite-output-" + id;
  return <section id={output} className="results-panel sql-results mysql-sql-results" aria-label="Execution output" style={{height:layout.height}}>
    <Splitter side={false} value={layout.height} min={layout.min} max={layout.max} onResize={layout.resize} controls={output}/>
    <div className="output-tabs" role="tablist" aria-label="Execution output tabs" onKeyDown={navigateTabs}>
      {(["Results","Messages"] as const).map(label=><button className="output-tab" role="tab" key={label}
        id={output+"-"+label} aria-selected={view===label} tabIndex={view===label ? 0 : -1} aria-controls={output+"-body"}
        onClick={()=>setTab({id:key,step,tab:label})}><Icon name={label==="Results" ? "table" : "message"}/>{label}</button>)}
      <span className="sql-batch-state" role="status" aria-label={summaryLabel}><Icon name={summaryLabel==="Completed"?"check":"activity"}/>{summaryLabel}
        {summary && <small>{summary.rows} {summary.rows==="1"?"row":"rows"}{summary.limited?" retained":""}</small>}</span>
    </div>
    {batch && <div className="sql-steps"><strong>{mode}</strong><div role="tablist" aria-label="Statement results" onKeyDown={navigateTabs}>
      {steps.map((s,i)=><button key={i} role="tab" aria-selected={step===i} tabIndex={step===i ? 0 : -1} aria-controls={output+"-body"}
        aria-label={"Statement "+(i+1)+" · "+title(s.state)} title={submitted?.slice(s.range.from,s.range.to).slice(0,140) || lines(s.range)}
        onClick={()=>setChoice({id:key,step:i})}><Icon name={s.state==="completed"?"check":s.state==="failed"?"warning":"activity"}/>{i+1}<small>{title(s.state)}</small></button>)}
    </div><span className="mysql-step-position">Statement {step+1} of {steps.length}</span></div>}
    {batch && (batch.cancelRequested || cancelPending) && <div className="sql-warning" role="status"><span>{batch.active ? "Cancellation requested. Waiting for SQLite’s terminal outcome. Later statements stay unsent."
      : steps[terminal]?.state==="completed" ? "Batch stopped. The active statement completed before cancellation took effect."
      : "Batch stopped. Review each statement’s terminal outcome."}</span></div>}
    {summary?.limited && !capped && <div className="sql-warning" role="status"><Icon name="warning"/><span>
      {summary.retentionWarning ?? selected.message ?? "Result retention ended."}</span></div>}
    <div className="sql-result-body" role="tabpanel" id={output+"-body"} aria-labelledby={output+"-"+view}>
      {view==="Messages" ? selected ? <dl className="sql-messages"><dt>Statement {step+1}</dt><dd>{title(selected.state)} · {lines(selected.range)}</dd>
        <dt>Editor session</dt><dd>{id}</dd><dt>Execution scope</dt><dd>{mode}</dd>
        <dt>Session status</dt><dd>{sqliteSessionStatus(snapshot)}</dd>{code && <><dt>Native diagnostic</dt><dd>{code}</dd></>}
        {selected.message && <><dt>Message</dt><dd>{selected.message}</dd></>}{selected.affectedRows!==null && <><dt>Rows affected</dt><dd>{selected.affectedRows}</dd></>}
      </dl> : <div className="sql-empty-output">No statements have been submitted.</div>
      : <>{batch && selected && summary ? <EditorResultPages sqlite key={JSON.stringify([key,step])} readPage={readPage} statement={step}
          summary={summary} visible={visible} canRead={sourceActive} query={name} pageSize={pageSize} choosePageSize={setPageSize}
          footerNotice={capped && <RetainedLimitNotice rows={summary.rows} disabled={!canRunExport} runAll={visible && rerun ? ()=>reviewExport(rerun) : undefined}/>}
          exportSource={sourceActive&&snapshot.available&&selected.state==="completed"?{engine:"sqlite",...owner,runId:key,statement:step,result:0}:undefined}/>
          : !batch ? <EmptyOutput/> : <div className="sql-empty-output">{selected ? <><strong>{selected.state==="completed" ? "Statement acknowledged" : title(selected.state)}</strong>
            {code && <small>{code}</small>}{selected.message && <small>{selected.message}</small>}
            {selected.affectedRows!==null && <small>{selected.affectedRows} rows affected</small>}</> :
            <><Icon name="table"/><strong>Run a statement to see its result</strong><small>The SQL draft is unsent.</small></>}</div>}
      </>}
    </div>
  </section>;
}
