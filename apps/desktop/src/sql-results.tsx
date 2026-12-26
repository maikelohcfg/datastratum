import PluginPageExport from "./plugin-page-export";
import { useEffect, useRef, useState } from "react";
import type { EditorBatch, EditorBinding, EditorPage, EditorSnapshot, EditorState, EditorStatement } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { navigateTabs, Splitter } from "./layout";
import { editorApi, nativeMessage, rangeLabel, scopeNames, stateNames, transactionNames, type EditorKey } from "./sql-native";
import { CellInspector, ResultGrid } from "./sql-result-grid";
import { ResultPageJump, ResultPageSize, RetainedLimitNotice, defaultResultPageSize, submittedExportRequest, type ReviewResultExport } from "./editor-result-pages";
import { SqlPlan, planStatus, type SqlPlanProps } from "./sql-plan";
import { QueryExportButton } from "./query-export";

import { EmptyOutput, sizeOutput, type OutputLayout } from "./sql-output-layout";
export type { OutputLayout } from "./sql-output-layout";

function summary(batch: EditorBatch): EditorState {
  if (batch.cancelRequested && batch.active) return "cancelling";
  if (batch.active) return batch.statements.find(s => s.state === "streaming" || s.state === "running")?.state ?? "queued";
  return batch.statements.find(s => ["outcome_unknown", "failed", "cancelled"].includes(s.state))?.state
    ?? (batch.statements.some(s => s.state === "not_run") ? "not_run" : "completed");
}

function StoredResult({ openPlugins,connectionId,revision,owner, batchId, index, statement, visible, pageSize, choosePageSize,
  source,bindings,canRunExport,reviewExport }: {
  openPlugins:()=>void;connectionId:string;revision:number;owner: EditorKey; batchId: string; index: number; statement: EditorStatement; visible: boolean;
  pageSize:number; choosePageSize:(size:number)=>void; source?:string; bindings?:EditorBinding[]; canRunExport:boolean; reviewExport:ReviewResultExport;
}) {
  const [exporting,setExporting]=useState(false);
  const [requested, setRequested] = useState(0);
  const [attempt, setAttempt] = useState(0);
  const [loaded, setLoaded] = useState<{ page: EditorPage; index: number; size: number; received: number } | null>(null);
  const [error, setError] = useState("");
  const [selected, setSelected] = useState<[number, number]>([0, 0]);
  const [inspecting, setInspecting] = useState(false);
  const { editorId, sessionId } = owner;
  const received = statement.pages;
  const capped = statement.state === "completed" ? statement.retainedRows : undefined;
  const fetchable = received > 0 || (requested === 0 && statement.state === "completed" && capped!=="0");
  const loadedHere = loaded?.index === requested && loaded.size === pageSize;
  const currentPage = loadedHere && loaded.received === received;
  const lastRequest = useRef(0);
  useEffect(() => {
    if (!fetchable || !visible || currentPage) return;
    const seq = ++lastRequest.current;
    setError("");
    void editorApi.page({ editorId, sessionId }, batchId, index, requested, pageSize).then(page => {
      if (lastRequest.current !== seq) return;
      if (!/^[1-9]\d*$/.test(page.firstRow) || !Array.isArray(page.columns) || !Array.isArray(page.page?.rows) ||
        page.page.rows.some(row => !Array.isArray(row) || row.length !== page.columns.length) ||
        (page.pageCount !== undefined && (!Number.isSafeInteger(page.pageCount) || page.pageCount <= requested))) {
        setError("Stored page could not be read."); return;
      }
      setLoaded({ page, index: requested, size: pageSize, received });
      if (!loadedHere) { setSelected([0, 0]); setInspecting(false); }
    }, reason => {
      if (lastRequest.current === seq) setError(nativeMessage(reason, "Stored page could not be read."));
    });
    return () => { lastRequest.current++; };
  }, [fetchable, visible, editorId, sessionId, batchId, index, requested, attempt, pageSize, received, loadedHere, currentPage]);

  const pages = loaded?.page.pageCount ?? Math.max(1, statement.pages);
  const pos = loaded?.index ?? 0;
  const first = BigInt(loaded?.page.firstRow ?? "1");
  const count = loaded?.page.page.rows.length ?? 0;
  const last = first + BigInt(count - 1);
  const rerun = capped && submittedExportRequest("postgres",owner,batchId,source,statement.range);
  const rows = capped ?? (statement.state === "streaming" && last > BigInt(statement.rows) ? last.toString() : statement.rows);
  const value = loaded?.page.page.rows[selected[0]]?.[selected[1]];
  const turn = (dir: number) => { const n = pos + dir; if (loadedHere && n >= 0 && n < pages) setRequested(n); };
  let empty = stateNames[statement.state] + ".";
  if (statement.state === "completed") empty = loaded ? (loaded.page.columns.length ? "No rows." : statement.commandTag || "Statement completed.") : "Loading stored result…";
  if (capped === "0") empty = "No rows retained.";
  if (statement.message) empty = statement.message;
  return <>
    {error && <div className="sql-warning" role="status">Page {requested + 1} unavailable. {error} {loaded && `Showing page ${pos + 1}.`}
      <button className="text-action" onClick={() => setAttempt(n => n + 1)}>Retry page fetch</button></div>}
    {!!loaded?.page.columns.length && statement.message && <div className="sql-warning" role="status">{statement.message}</div>}
    {loaded?.page.columns.length ? <><ResultGrid page={loaded.page} first={first} select={setSelected} selected={selected}
      inspect={() => setInspecting(true)} turn={turn} />{!count && <p className="sql-empty-result">No rows.</p>}</>
      : <div className="sql-empty-output">{empty}{statement.sqlstate && <small>SQLSTATE {statement.sqlstate}</small>}
        {statement.affectedRows !== null && <small>{statement.affectedRows} rows affected</small>}</div>}
    <footer className="sql-grid-footer"><span className="readonly"><Icon name="lock" />Read-only result</span>
      <span>{count ? `Rows ${first}–${last} of ${rows}` : `${rows} rows`}{statement.state === "streaming" ? " received" : capped!==undefined ? " retained" : ""}</span>
      {!!loaded?.page.columns.length && <ResultPageSize size={pageSize} choose={size=>{
        setRequested(0); setInspecting(false); setExporting(false); choosePageSize(size);
      }}/>}
      <div className="sql-page-actions">
        {visible && loaded && loaded.page.columns.length>0 && statement.state==="completed" &&
          <QueryExportButton disabled={!currentPage} request={{kind:"retained",source:{engine:"postgres",sessionId,editorId,runId:batchId,
            statement:index,result:0,page:{index:pos,size:loaded.size}}}}/>}
        <button disabled={!value} onClick={() => setInspecting(true)}><Icon name="search" />Inspect value</button>
        <button aria-label="Previous result page" disabled={!loadedHere || pos === 0} onClick={() => turn(-1)}>‹</button><span>Page {pos + 1} of {pages}</span>
        <button aria-label="Next result page" disabled={!loadedHere || pos + 1 >= pages} onClick={() => turn(1)}>›</button>
        <ResultPageJump page={pos} pages={pages} disabled={!currentPage} go={next=>{
          setRequested(next);setInspecting(false);
        }}/></div>
      {capped!==undefined && <RetainedLimitNotice rows={capped} disabled={!canRunExport} runAll={visible && rerun && bindings
        ? ()=>reviewExport({...rerun,source:{...rerun.source,bindings}}) : undefined}/>}
    </footer>
    {visible && loaded && currentPage && loaded.page.columns.length>0 && statement.state==="completed" && <button className="text-action plugin-export-action" onClick={()=>setExporting(true)}>Export page with plugin…</button>}
    {exporting && visible && loaded && currentPage && <PluginPageExport source={{connectionId,connectionRevision:revision,sessionId,editorId,runId:batchId,statement:index,index:pos,pageSize,
      firstRow:loaded.page.firstRow,rows:count,columns:loaded.page.columns}} close={()=>setExporting(false)} manage={openPlugins}/>}
    {inspecting && value && loaded && <CellInspector value={value} column={loaded.page.columns[selected[1]]}
      row={String(first + BigInt(selected[0]))} close={() => setInspecting(false)} />}
  </>;
}

export function SqlResults({ documentId,openPlugins,snapshot, sessionId, source, layout, parameterized, bindings, plan, planRequest, active, reveal,canRunExport,reviewExport }: {
  documentId:string;openPlugins:()=>void;snapshot: EditorSnapshot; sessionId: string; source?: string; layout: OutputLayout;
  parameterized: boolean; plan: SqlPlanProps; planRequest: number; active: boolean; reveal: () => void;
  bindings?:EditorBinding[][];canRunExport:boolean;reviewExport:ReviewResultExport;
}) {
  const id = documentId, batch = snapshot.batch;
  const [choice, setChoice] = useState<{ id: string; index: number } | null>(null);
  const [pageSize,setPageSize]=useState(defaultResultPageSize);
  const [view, setView] = useState<"Results" | "Messages" | "Plan">("Results");
  const presented = useRef({ id: "", finished: false, follow: false });
  const shownPlanRequest = useRef(0);
  useEffect(() => {
    if (!batch) return;
    const first = presented.current.id !== batch.id;
    if (!first && (batch.active || presented.current.finished)) return;
    const follow = first ? parameterized || view === "Plan" : presented.current.follow;
    presented.current = { id: batch.id, finished: !batch.active, follow };
    if (!follow) return;
    const failed = batch.statements.findIndex(s => s.state === "failed" || s.state === "outcome_unknown" || s.state === "cancelled");
    if (first || failed >= 0) {
      const tab = failed >= 0 ? "Messages" : "Results";
      setView(tab);
      setChoice({ id: batch.id, index: Math.max(0, failed) });
      if (active && first) reveal();
      if (active) requestAnimationFrame(() => {
        const output = document.getElementById(`sql-results-${id}`);
        if (!output || output.closest("[hidden]") || document.querySelector("dialog[open]")) return;
        if (document.activeElement === document.body || output.contains(document.activeElement))
          document.getElementById(`sql-output-${id}-${tab}`)?.focus({ preventScroll: true });
      });
    }
  }, [active, batch, id, parameterized, reveal, view]);
  useEffect(() => {
    if (!planRequest || shownPlanRequest.current === planRequest) return;
    shownPlanRequest.current = planRequest;
    setView("Plan");
    if (!active) return;
    reveal();
    const frame = requestAnimationFrame(() => {
      const tab = document.getElementById(`sql-output-${id}-Plan`);
      const focus = document.activeElement;
      if (!tab || tab.closest("[hidden]") || document.querySelector("dialog[open]")) return;
      if (focus === document.body || (focus instanceof HTMLButtonElement && tab.closest(".sql-document")?.contains(focus))) {
        tab.focus({ preventScroll: true });
      }
    });
    return () => cancelAnimationFrame(frame);
  }, [active, id, planRequest, reveal]);
  const index = choice?.id === batch?.id ? choice?.index ?? 0 : 0;
  const selected = batch?.statements[index];
  const owner = { editorId:snapshot.editorId, sessionId };
  const output = sizeOutput(layout, !batch && view !== "Plan");
  return <section id={`sql-results-${id}`} className="results-panel sql-results" aria-label="SQL output" hidden={!layout.visible} style={{ height: output.height }}>
    <Splitter side={false} value={output.height} min={output.min} max={layout.max} onResize={layout.resize} controls={`sql-results-${id}`} />
    <div className="output-tabs" role="tablist" aria-label="SQL output panels" onKeyDown={navigateTabs}>
      {(["Results", "Messages", "Plan"] as const).map(name => <button className="output-tab" key={name} id={`sql-output-${id}-${name}`} role="tab"
        tabIndex={view === name ? 0 : -1} aria-selected={view === name} aria-controls={`sql-output-${id}`} onClick={() => setView(name)}>
        <Icon name={name === "Results" ? "table" : name === "Plan" ? "plan" : "message"} />{name}</button>)}
      {view === "Plan" ? <span className="sql-batch-state" role="status"><Icon name={plan.snapshot?.state === "completed" && !plan.issue ? "check" : "plan"} />
        {planStatus(plan)}</span> : batch && <span className="sql-batch-state" role="status"><Icon name={summary(batch) === "completed" ? "check" : "activity"} />
        {stateNames[summary(batch)]} · {batch.statements.length} {batch.statements.length === 1 ? "statement" : "statements"}</span>}
    </div>
    {batch && view !== "Plan" && <div className="sql-steps"><strong>{scopeNames[batch.scope]}</strong><div role="tablist" aria-label="Statement results" onKeyDown={navigateTabs}>
      {batch.statements.map((s, i) => {
        const snippet = source?.slice(s.range.from, s.range.to).trim().replace(/\s+/g, " ").slice(0, 27);
        return <button key={i} role="tab" aria-selected={index === i} tabIndex={index === i ? 0 : -1}
          id={`sql-step-${id}-${i}`} aria-controls={`sql-output-${id}`} aria-label={`Statement ${i + 1}, ${stateNames[s.state]}`}
          title={`${stateNames[s.state]} · ${rangeLabel(s.range.startLine, s.range.endLine)}`}
          onClick={() => setChoice({ id: batch.id, index: i })}><Icon name={s.state === "completed" ? "check" : "activity"} />{i + 1}
          {snippet && <span> · {snippet}</span>}{s.state !== "completed" && <small>{stateNames[s.state]}</small>}</button>;
      })}</div></div>}
    <div className="sql-result-body" role="tabpanel" id={`sql-output-${id}`} aria-labelledby={`sql-output-${id}-${view}`}>
      <div className="sql-plan-host" hidden={view !== "Plan"}><SqlPlan {...plan} /></div>
      {!batch && view === "Results" ? <EmptyOutput postgres/> : !selected || !batch ? view !== "Plan" && <div className="sql-empty-output">{view === "Results" ? "No query results." : "No execution messages."}</div> : <>
        <div className="sql-stored-result" hidden={view !== "Results"}><StoredResult key={`${batch.id}-${index}`} openPlugins={openPlugins} connectionId={snapshot.connectionId} revision={snapshot.connectionRevision} owner={owner} batchId={batch.id}
          index={index} statement={selected} visible={layout.visible && view === "Results"} pageSize={pageSize} choosePageSize={setPageSize}
          source={source} bindings={bindings?.[index]} canRunExport={canRunExport} reviewExport={reviewExport}/></div>
        {view === "Messages" && <dl className="sql-messages">
          <dt>Statement {index + 1}</dt><dd>{stateNames[selected.state]} · {rangeLabel(selected.range.startLine, selected.range.endLine)}</dd>
          <dt>Editor session</dt><dd>{id}</dd><dt>Execution scope</dt><dd>{scopeNames[batch.scope]}</dd>
          <dt>Transaction</dt><dd>{transactionNames[snapshot.transaction]}</dd>
          {selected.commandTag && <><dt>Command tag</dt><dd>{selected.commandTag}</dd></>}
          {selected.affectedRows !== null && <><dt>Rows affected</dt><dd>{selected.affectedRows}</dd></>}
          {selected.sqlstate && <><dt>SQLSTATE</dt><dd>{selected.sqlstate}</dd></>}
          {selected.message && <><dt>Message</dt><dd>{selected.message}</dd></>}
        </dl>}
      </>}
    </div>
  </section>;
}
