import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { KeyboardEvent } from "react";
import type { Column, EditorBatch, EditorPage, EditorSnapshot, EditorState, EditorStatement, Value } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { navigateTabs, Splitter } from "./layout";
import { editorApi, nativeMessage, rangeLabel, scopeNames, stateNames, transactionNames, type EditorKey } from "./sql-native";
import { SqlPlan, planStatus, type SqlPlanProps } from "./sql-plan";

export type OutputLayout = { visible: boolean; height: number; min: number; max: number; resize: (value: number) => void };

function content(value: Value, complete: boolean): string {
  switch (value.kind) {
    case "null": return "NULL";
    case "bytes": case "native_binary": {
      if (!value.value.length) return "0 bytes";
      const bytes = complete ? value.value : value.value.slice(0, 18);
      return bytes.map(n => n.toString(16).padStart(2, "0").toUpperCase()).join(" ") + (bytes.length < value.value.length ? " …" : "");
    }
    case "bool": return String(value.value);
    default: return value.value === "" ? "Empty text" : complete || value.value.length <= 180 ? value.value : value.value.slice(0, 180) + "…";
  }
}
const numeric = (value: Value) => ["int64", "uint64", "decimal", "float"].includes(value.kind);
function CellInspector({ value, column, row, close }: { value: Value; column: Column; row: string; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const previous = document.activeElement;
    const modal = dialog.current!;
    modal.showModal();
    return () => { modal.close(); if (previous instanceof HTMLElement && previous.isConnected) previous.focus(); };
  }, []);
  return <dialog ref={dialog} className="sql-dialog" aria-label="Inspect value" onCancel={event => { event.preventDefault(); close(); }}>
    <header><strong>Inspect value</strong><button className="icon-button" aria-label="Close inspector" onClick={close}><Icon name="close" /></button></header>
    <div className="inspect-detail">{column.name} · {column.nativeType} · row {row}</div>
    <pre tabIndex={0} aria-label="Exact value">{value.kind === "text" || value.kind === "native_text" ? value.value : content(value, true)}</pre>
    {(value.kind === "text" || value.kind === "native_text") && <small>{value.value === "" ? "Empty text" : "Text"} · {new TextEncoder().encode(value.value).length} UTF-8 bytes</small>}
    {value.kind === "null" && <small>SQL NULL</small>}
    {(value.kind === "bytes" || value.kind === "native_binary") && <small>{value.value.length} bytes · hexadecimal</small>}
  </dialog>;
}
function summary(batch: EditorBatch): EditorState {
  if (batch.cancelRequested && batch.active) return "cancelling";
  if (batch.active) return batch.statements.find(s => s.state === "streaming" || s.state === "running")?.state ?? "queued";
  return batch.statements.find(s => ["outcome_unknown", "failed", "cancelled"].includes(s.state))?.state
    ?? (batch.statements.some(s => s.state === "not_run") ? "not_run" : "completed");
}

function ResultGrid({ page, first, select, selected, inspect, turn }: {
  page: EditorPage; first: bigint; selected: [number, number]; select: (cell: [number, number]) => void;
  inspect: () => void; turn: (direction: number) => void;
}) {
  const table = useRef<HTMLTableElement>(null);
  function key(event: KeyboardEvent<HTMLTableCellElement>, row: number, col: number) {
    if (event.key === "Enter") { event.preventDefault(); inspect(); return; }
    if (event.key === "PageDown" || event.key === "PageUp") { event.preventDefault(); turn(event.key === "PageDown" ? 1 : -1); return; }
    const moves: Record<string, [number, number]> = {
      ArrowRight: [row, col + 1], ArrowLeft: [row, col - 1], ArrowUp: [row - 1, col], ArrowDown: [row + 1, col],
      Home: [row, 0], End: [row, page.columns.length - 1],
    };
    if (!moves[event.key]) return;
    event.preventDefault();
    const [r, c] = moves[event.key];
    const dest: [number, number] = [Math.max(0, Math.min(page.page.rows.length - 1, r)), Math.max(0, Math.min(page.columns.length - 1, c))];
    select(dest);
    table.current?.rows[dest[0] + 1]?.cells[dest[1] + 1]?.focus();
  }
  return <div className="sql-grid-scroll"><table className="sql-grid" ref={table} role="grid" aria-label="Read-only result" aria-readonly="true">
    <thead><tr><th scope="col" className="row-number">#</th>{page.columns.map((column, col) =>
      <th scope="col" key={col} title={column.nativeType}>{column.name}<small>{column.nativeType}</small></th>)}</tr></thead>
    <tbody>{page.page.rows.map((cells, row) => <tr key={row}><th scope="row" className="row-number">{String(first + BigInt(row))}</th>
      {cells.map((value, col) => {
        const active = row === selected[0] && col === selected[1];
        return <td role="gridcell" key={col} tabIndex={active ? 0 : -1} aria-selected={active}
          className={numeric(value) ? "sql-numeric" : ""} onFocus={() => select([row, col])} onClick={() => select([row, col])}
          onDoubleClick={inspect} onKeyDown={event => key(event, row, col)}>
          <span className={value.kind === "null" ? "sql-null" : (("value" in value && value.value === "") || ((value.kind === "bytes" || value.kind === "native_binary") && !value.value.length)) ? "sql-empty" : undefined}>
            {content(value, false)}</span></td>;
      })}</tr>)}</tbody>
  </table></div>;
}

function StoredResult({ owner, batchId, index, statement, visible }: {
  owner: EditorKey; batchId: string; index: number; statement: EditorStatement; visible: boolean;
}) {
  const [requested, setRequested] = useState(0);
  const [attempt, setAttempt] = useState(0);
  const [loaded, setLoaded] = useState<{ page: EditorPage; index: number } | null>(null);
  const [error, setError] = useState("");
  const [selected, setSelected] = useState<[number, number]>([0, 0]);
  const [inspecting, setInspecting] = useState(false);
  const { editorId, sessionId } = owner;
  const fetchable = statement.pages > requested || (requested === 0 && statement.state === "completed");
  const lastRequest = useRef(0);
  useEffect(() => {
    if (!fetchable || !visible || loaded?.index === requested) return;
    const seq = ++lastRequest.current;
    setError("");
    void editorApi.page({ editorId, sessionId }, batchId, index, requested).then(page => {
      if (lastRequest.current !== seq) return;
      if (!/^\d+$/.test(page.firstRow) || page.page.rows.some(row => row.length !== page.columns.length)) {
        setError("Stored page could not be read."); return;
      }
      setLoaded({ page, index: requested });
      setSelected([0, 0]); setInspecting(false);
    }, reason => {
      if (lastRequest.current === seq) setError(nativeMessage(reason, "Stored page could not be read."));
    });
    return () => { lastRequest.current++; };
  }, [fetchable, visible, editorId, sessionId, batchId, index, requested, attempt, loaded?.index]);

  const pages = Math.max(1, statement.pages);
  const pos = loaded?.index ?? 0;
  const first = BigInt(loaded?.page.firstRow ?? "1");
  const count = loaded?.page.page.rows.length ?? 0;
  const value = loaded?.page.page.rows[selected[0]]?.[selected[1]];
  const turn = (dir: number) => { const n = pos + dir; if (n >= 0 && n < pages) setRequested(n); };
  let empty = stateNames[statement.state] + ".";
  if (statement.state === "completed") empty = loaded ? (loaded.page.columns.length ? "No rows." : statement.commandTag || "Statement completed.") : "Loading stored result…";
  if (statement.message) empty = statement.message;
  return <>
    {error && <div className="sql-warning" role="status">Page {requested + 1} unavailable. {error} {loaded && `Showing page ${pos + 1}.`}
      <button className="text-action" onClick={() => setAttempt(n => n + 1)}>Retry page fetch</button></div>}
    {loaded?.page.columns.length ? <><ResultGrid page={loaded.page} first={first} select={setSelected} selected={selected}
      inspect={() => setInspecting(true)} turn={turn} />{!count && <p className="sql-empty-result">No rows.</p>}</>
      : <div className="sql-empty-output">{empty}{statement.sqlstate && <small>SQLSTATE {statement.sqlstate}</small>}
        {statement.affectedRows !== null && <small>{statement.affectedRows} rows affected</small>}</div>}
    <footer className="sql-grid-footer"><span className="readonly"><Icon name="lock" />Read-only result</span>
      <span>{count ? `Rows ${first}–${first + BigInt(count - 1)} of ${statement.rows}` : `${statement.rows} rows`}{statement.state === "streaming" ? " received" : ""}</span>
      <span className="sql-page-actions"><button disabled={!value} onClick={() => setInspecting(true)}><Icon name="search" />Inspect value</button>
        <button aria-label="Previous result page" disabled={pos === 0} onClick={() => turn(-1)}>‹</button><span>Page {pos + 1} of {pages}</span>
        <button aria-label="Next result page" disabled={pos + 1 >= pages} onClick={() => turn(1)}>›</button></span></footer>
    {inspecting && value && loaded && <CellInspector value={value} column={loaded.page.columns[selected[1]]}
      row={String(first + BigInt(selected[0]))} close={() => setInspecting(false)} />}
  </>;
}

export function SqlResults({ snapshot, sessionId, source, layout, parameterized, plan, planRequest, active, reveal }: {
  snapshot: EditorSnapshot; sessionId: string; source?: string; layout: OutputLayout;
  parameterized: boolean; plan: SqlPlanProps; planRequest: number; active: boolean; reveal: () => void;
}) {
  const id = snapshot.editorId, batch = snapshot.batch;
  const [choice, setChoice] = useState<{ id: string; index: number } | null>(null);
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
  const owner = { editorId: id, sessionId };
  return <section id={`sql-results-${id}`} className="results-panel sql-results" aria-label="SQL output" hidden={!layout.visible} style={{ height: layout.height }}>
    <Splitter side={false} value={layout.height} min={layout.min} max={layout.max} onResize={layout.resize} controls={`sql-results-${id}`} />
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
      {!selected || !batch ? view !== "Plan" && <div className="sql-empty-output">{view === "Results" ? "No query results." : "No execution messages."}</div> : <>
        <div className="sql-stored-result" hidden={view !== "Results"}><StoredResult key={`${batch.id}-${index}`} owner={owner} batchId={batch.id}
          index={index} statement={selected} visible={layout.visible && view === "Results"} /></div>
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
