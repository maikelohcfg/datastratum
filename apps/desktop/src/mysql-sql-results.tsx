import { useEffect, useState } from "react";
import type { EditorPage, EditorRange, EditorState, MysqlEditorSnapshot, MysqlResultSummary } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { navigateTabs, Splitter } from "./layout";
import { mysqlEditor, mysqlSessionStatus, type MysqlEditorOwner } from "./mysql-sql-native";
import { CellInspector, ResultGrid } from "./sql-result-grid";
import { nativeMessage, rangeLabel, scopeNames, stateNames } from "./sql-native";
import type { OutputLayout } from "./sql-results";

const title = (state:EditorState) => state === "cancelling" ? "Cancellation requested" : stateNames[state];
function lines(range:EditorRange) { return rangeLabel(range.startLine,range.endLine); }

function MysqlResultPages({owner,runId,statement,result,summary,visible,canRead,query}:{
  owner:MysqlEditorOwner; runId:string; statement:number; result:number; summary:MysqlResultSummary; visible:boolean; canRead:boolean; query:string;
}) {
  const [wanted,setWanted] = useState(0), [retry,setRetry] = useState(0);
  const [loaded,setLoaded] = useState<{index:number;data:EditorPage} | null>(null), [error,setError] = useState("");
  const [selected,select] = useState<[number,number]>([0,0]), [inspecting,setInspecting] = useState(false);
  useEffect(() => {
    if (!visible || !canRead || wanted >= summary.pages || loaded?.index === wanted) return;
    let current = true; setError("");
    void mysqlEditor.page(owner,runId,statement,result,wanted).then(data => {
      if (!current) return;
      if (!/^[1-9]\d*$/.test(data.firstRow) || !Array.isArray(data.columns) || !Array.isArray(data.page?.rows)
        || data.page.rows.some(row => !Array.isArray(row) || row.length !== data.columns.length)) {
        setError("The returned result page was incomplete."); return;
      }
      setLoaded({index:wanted,data}); select([0,0]); setInspecting(false);
    },reason => { if (current) setError(nativeMessage(reason,"The stored result page is unavailable.")); });
    return () => { current = false; };
  },[owner,runId,statement,result,wanted,loaded?.index,visible,canRead,summary.pages,retry]);
  useEffect(()=>{if(!visible)setInspecting(false);},[visible]);
  const pos = loaded?.index ?? 0, first = BigInt(loaded?.data.firstRow ?? "1"), count = loaded?.data.page.rows.length ?? 0;
  const range = count ? "Rows " + String(first) + "–" + String(first + BigInt(count-1)) + " of " + summary.rows : summary.rows + " rows";
  const pageLabel = summary.pages ? "Page " + (pos + 1) + " of " + summary.pages : "No retained pages";
  const value = loaded?.data.page.rows[selected[0]]?.[selected[1]];
  function turn(direction:number) {
    const next = pos + direction;
    if (canRead && next >= 0 && next < summary.pages) {setWanted(next);setInspecting(false);}
  }
  return <>
    {error && <div className="sql-warning" role="status">{error} {loaded && "Showing " + pageLabel + "."}
      <button className="text-action" onClick={() => setRetry(n=>n+1)}>Retry page fetch</button></div>}
    {loaded && <ResultGrid mysql page={loaded.data} first={first} selected={selected} select={select} turn={turn} inspect={() => setInspecting(true)}/>}
    {!count && <div className="sql-empty-output">{loaded || !summary.pages ? (summary.limited?"No rows retained.":"No rows.") : !canRead?"The previous session’s stored page is unavailable.":error?"Page unavailable.":"Reading result page…"}</div>}
    <div className="sql-grid-footer" role="group" aria-label={range + (summary.limited ? " retained" : "") + " · " + pageLabel}>
      <span className="readonly"><Icon name="lock"/>Read-only result</span><span>{range}{summary.limited && " retained"}</span>
      <span className="sql-page-actions"><button disabled={!value} onClick={() => setInspecting(true)}><Icon name="search"/>Inspect value</button>
        <button aria-label="Previous result page" disabled={!canRead || pos===0} onClick={()=>turn(-1)}>‹</button><span>{pageLabel}</span>
        <button aria-label="Next result page" disabled={!canRead || pos+1>=summary.pages} onClick={()=>turn(1)}>›</button></span></div>
    {visible && inspecting && loaded && value && <CellInspector query={query + " · Statement " + (statement+1)}
      value={value} column={loaded.data.columns[selected[1]]} row={String(first+BigInt(selected[0]))} close={()=>setInspecting(false)}/>}
  </>;
}

export function MysqlSqlResults({snapshot,owner,visible,sourceActive,layout,name,submitted,cancelPending}:{
  snapshot:MysqlEditorSnapshot; owner:MysqlEditorOwner; visible:boolean; sourceActive:boolean; layout:OutputLayout; name:string; submitted?:string; cancelPending:boolean;
}) {
  const { editorId:id,batch } = snapshot;
  const [choice,setChoice] = useState<{id:string;step:number} | null>(null);
  const [tab,setTab] = useState<{id:string;step:number;tab:"Results"|"Messages"} | null>(null);
  const [resultChoice,setResult] = useState<{id:string;step:number;result:number} | null>(null);
  const steps = batch?.statements ?? [];
  const current = steps.findIndex(s=>["running","streaming","cancelling"].includes(s.state));
  const terminal = steps.reduce((last,s,i)=>s.state !== "not_run" && s.state !== "queued" ? i : last,0);
  const step = choice && choice.id===batch?.id && steps[choice.step] ? choice.step : current>=0 ? current : terminal;
  const selected = steps[step];
  const key = batch?.id ?? "";
  const failed = !!selected && ["failed","outcome_unknown","cancelled"].includes(selected.state);
  const view = tab?.id===key && tab.step===step ? tab.tab : failed ? "Messages" : "Results";
  const result = resultChoice?.id===key && resultChoice.step===step ? resultChoice.result : 0;
  const summary = selected?.results[result];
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
        {summary && <small>{summary.rows} {summary.rows==="1"?"row":"rows"}{summary.limited?" retained":""}</small>}</span>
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
    {summary?.limited && <div className="sql-warning" role="status"><Icon name="warning"/><span>Retention limit reached · {summary.rows} {summary.rows==="1"?"row":"rows"} retained. {selected.message}</span></div>}
    <div className="sql-result-body" role="tabpanel" id={output+"-body"} aria-labelledby={output+"-"+view}>
      {view==="Messages" ? selected ? <dl className="sql-messages"><dt>Statement {step+1}</dt><dd>{title(selected.state)} · {lines(selected.range)}</dd>
        <dt>Editor session</dt><dd>{id}</dd><dt>Execution scope</dt><dd>{mode}</dd>
        <dt>Session status</dt><dd>{mysqlSessionStatus(snapshot)}</dd>{code && <><dt>Native diagnostic</dt><dd>{code}</dd></>}
        {selected.message && <><dt>Message</dt><dd>{selected.message}</dd></>}{selected.affectedRows!==null && <><dt>Rows affected</dt><dd>{selected.affectedRows}</dd></>}
      </dl> : <div className="sql-empty-output">No statements have been submitted.</div>
      : <>{selected && selected.results.length>1 && <label className="mysql-result-sets">Result set
        <select aria-label="Result set" value={result} onChange={event=>setResult({id:key,step,result:event.target.selectedIndex})}>
          {selected.results.map((_,index)=><option key={index} value={index}>{index+1} of {selected.results.length}</option>)}</select></label>}
        {batch && selected && summary ? <MysqlResultPages key={JSON.stringify([key,step,result])} owner={owner} runId={key} statement={step} result={result}
          summary={summary} visible={visible} canRead={sourceActive} query={name}/>
          : <div className="sql-empty-output">{selected ? <><strong>{selected.state==="completed" ? "Statement acknowledged" : title(selected.state)}</strong>
            {code && <small>{code}</small>}{selected.message && <small>{selected.message}</small>}
            {selected.affectedRows!==null && <small>{selected.affectedRows} rows affected</small>}</> :
            <><Icon name="table"/><strong>Run a statement to see its result</strong><small>The SQL draft is unsent.</small></>}</div>}
      </>}
    </div>
  </section>;
}
