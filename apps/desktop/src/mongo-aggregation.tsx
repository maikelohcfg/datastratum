import { useDocumentTabId } from "./workspace-documents";
import { invoke } from "./native";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { MongoAggregateResult, MongoAggregateRun, MongoAggregateSpec, MongoDesktopError } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { navigateTabs } from "./layout";
import { MongoIcon } from "./mongo-collection";
import { AggregateJson, AggregateResults, type AggregatePhase, type RunCapture } from "./mongo-aggregation-results";
import { AggregateStage, stages, type Stage } from "./mongo-aggregation-stage";
import { readError } from "./mongo-read";
import type { Target } from "./native";
import "./mongo-aggregation.css";

export type AggregateTab = { owner: Target; collection: string; spec: MongoAggregateSpec };
export const defaultPipeline: MongoAggregateSpec = { filter: null, groupField: null, descending: true, limit: 25 };
export function sameAggregateSource(a: Target, b: Target) {
  return a.connectionId === b.connectionId && a.connectionRevision === b.connectionRevision && a.database === b.database
    && a.environmentLaunched === b.environmentLaunched && a.host === b.host && a.port === b.port;
}
type Ticket = { capture: RunCapture; route: string; cancelRequested: boolean };
type Preview = { spec: MongoAggregateSpec; text?: string; error?: string };
type Pane = "stages" | "pipeline" | "results";
const emptyRun = { phase: "idle" as AggregatePhase, capture: null as RunCapture | null, result: null as MongoAggregateResult | null,
  error: null as MongoDesktopError | null, race: false, cancelMessage: "" };

function cancelTicket(ticket: Ticket) {
  ticket.cancelRequested = true;
  return invoke<void>("mongo_aggregate_cancel", { sessionId: ticket.route, runId: ticket.capture.id });
}
function validResult(result: MongoAggregateResult | null, limit: number): result is MongoAggregateResult {
  return !!result && ["complete", "byte_limit", "document_too_large", "unrepresentable"].includes(result.end)
    && Array.isArray(result.rows) && result.rows.length <= limit && result.rows.every(row =>
      typeof row?.key === "string" && typeof row.keyType === "string" && row.keyType.length > 0
      && typeof row.canonicalExtendedJson === "string" && row.canonicalExtendedJson.length > 0 && typeof row.count === "string"
      && /^(?:0|[1-9]\d{0,18})$/.test(row.count) && BigInt(row.count) <= 9223372036854775807n);
}
function formatFault(error: unknown) {
  const fault = readError(error);
  if (fault.message === "The native collection read could not be completed.") fault.message = "The native aggregation could not be completed.";
  return fault;
}

export function MongoAggregation({ tab, visible, held, ready, stale, setSpec, reopen, setLease }: {
  tab: AggregateTab; visible: boolean; held: boolean; ready: boolean; stale: () => void; setSpec: (spec: MongoAggregateSpec) => void;
  reopen: () => void; setLease: (lease: string | null) => void;
}) {
  const documentTabId = useDocumentTabId();
  const spec = tab.spec;
  const [preview, setPreview] = useState<Preview | null>(null), [refresh, setRefresh] = useState(0);
  const [stage, setStage] = useState<Stage | null>(null), [pane, setPane] = useState<Pane>(held ? "results" : "stages");
  const [source, setSource] = useState<"draft" | "last">("draft"), [selected, setSelected] = useState(0);
  const [outcome, setOutcome] = useState(emptyRun);
  const ticket = useRef<Ticket | null>(null), counter = useRef(0), previewRef = useRef(preview);
  previewRef.current = preview;
  const projection = preview?.spec === spec ? preview : null;
  const phase = held ? "stale" : outcome.phase, busy = phase === "running" || phase === "cancelling";
  const capture = held ? null : outcome.capture, result = held ? null : outcome.result;
  const draftChanged = !!(capture && projection?.text && capture.pipeline !== projection.text);
  useEffect(() => {
    if (previewRef.current?.spec === spec && previewRef.current.text) return;
    let active = true;
    void invoke<string>("mongo_aggregate_preview", { spec }).then(text => {
      if (!active) return;
      setPreview(typeof text === "string" && text ? { spec, text } : { spec, error: "The native pipeline preview is unavailable." });
    }, error => { if (active) setPreview({ spec, error: formatFault(error).message }); });
    return () => { active = false; };
  }, [spec, refresh]);
  useLayoutEffect(() => {
    if (held) { setOutcome(emptyRun); setStage(null); setSource("draft"); setPane("results"); }
    return () => {
      const previous = ticket.current; ticket.current = null;
      if (previous && !previous.cancelRequested) void cancelTicket(previous).catch(() => {});
    };
  }, [held, tab.owner.sessionId]);
  const focus = (id: string) => requestAnimationFrame(() => {
    const el = document.getElementById(id);
    if (el && !el.closest("[hidden]") && !document.querySelector("dialog[open]")) el.focus({ preventScroll: true });
  });

  async function run() {
    if (held || !ready || !projection?.text || ticket.current) return;
    const next: RunCapture = { id: crypto.randomUUID(), number: ++counter.current, spec, pipeline: projection.text };
    const current: Ticket = { capture: next, route: tab.owner.sessionId, cancelRequested: false };
    ticket.current = current;
    setLease(null); setSelected(0); setPane("results");
    setOutcome({ ...emptyRun, phase: "running", capture: next });
    if (document.activeElement?.id === "aggregation-run") focus("aggregation-cancel");
    try {
      const response = await invoke<MongoAggregateRun>("mongo_aggregate_run", {
        sessionId: current.route, collection: tab.collection, runId: next.id, spec,
      });
      if (ticket.current !== current) return;
      if (!response || response.runId !== next.id || !response.sessionId || response.sessionId === current.route
        || response.pipeline !== next.pipeline || !["completed", "cancelled"].includes(response.status)
        || (response.status === "cancelled" ? response.result !== null : !validResult(response.result, spec.limit))) {
        throw { kind: "read", code: null, message: "The native response does not match the requested aggregation." };
      }
      setLease(response.sessionId);
      setOutcome({ ...emptyRun, phase: response.status, capture: { ...next, pipeline: response.pipeline, sessionId: response.sessionId },
        result: response.result, race: current.cancelRequested && response.status === "completed" });
    } catch (error) {
      if (ticket.current !== current) return;
      const fault = formatFault(error);
      if (fault.kind === "stale") stale();
      else setOutcome({ ...emptyRun, phase: "failed", capture: next, error: fault });
    } finally {
      if (ticket.current === current) {
        ticket.current = null;
        if (document.activeElement?.id === "aggregation-cancel") focus("aggregation-results-title");
      }
    }
  }
  function cancel() {
    const current = ticket.current;
    if (!current || current.cancelRequested || held) return;
    setOutcome(old => ({ ...old, phase: "cancelling" })); focus("aggregation-results-title");
    void cancelTicket(current).catch(() => {
      if (ticket.current === current) setOutcome(old => ({ ...old, cancelMessage: "The cancellation request could not be confirmed. Waiting for the native operation." }));
    });
  }
  const descriptions: Record<Stage, string> = {
    match: spec.filter ? spec.filter.field + " = " + spec.filter.valueEjson : "All documents",
    group: spec.groupField === null ? "Count all matching documents" : "Count by " + spec.groupField,
    sort: (spec.descending ? "count descending" : "count ascending") + " · then _id ascending",
    limit: spec.limit + (spec.limit === 1 ? " output group" : " output groups"),
  };
  function viewPipeline() { setPane("pipeline"); setSource("last"); focus("agg-code-last"); }
  function renew() { setSource("draft"); setPane("stages"); setOutcome(emptyRun); reopen(); focus("aggregation-run"); }
  const code = source === "last" && capture ? capture.pipeline : projection?.text;
  return <section className="mg-panel agg-panel" hidden={!visible} id="aggregation-view" role="tabpanel" aria-labelledby={documentTabId("tab-aggregation")}>
    <header className="mg-heading agg-heading"><div className="mg-title"><span className="mg-symbol"><MongoIcon name="pipeline"/></span>
      <div><h1>Aggregation</h1><p><MongoIcon name="collection"/><code>{tab.collection}</code><span className="agg-compact-read">· Read only</span></p></div></div>
      <div className="agg-actions"><span className="mg-read-only"><Icon name="shield"/>Read only</span>
        <button className="mg-button" id="aggregation-cancel" disabled={phase !== "running"} onClick={cancel}>Cancel</button>
        <button className="mg-button mg-primary" id="aggregation-run" disabled={held || busy || !ready || !projection?.text} onClick={() => void run()}>
          <Icon name="run"/>Run pipeline</button></div></header>
    <div className="agg-mobile-tabs" role="tablist" aria-label="Aggregation view" onKeyDown={navigateTabs}>
      {(["stages", "pipeline", "results"] as const).map(p => <button key={p} role="tab" aria-controls={"agg-" + p} aria-selected={pane === p}
        tabIndex={pane === p ? 0 : -1} onClick={() => setPane(p)}>{p.charAt(0).toUpperCase() + p.slice(1)}</button>)}</div>
    <div className="agg-body" data-view={pane}><div className="agg-top">
      <section id="agg-stages" className="agg-pane agg-stages" aria-label="Pipeline stages"><header className="agg-pane-head"><h2>Stages</h2><span>{spec.filter ? 4 : 3} active</span></header>
        <div className="agg-stage-scroll"><div className="agg-stage-list">{stages.map(s => {
          const optional = s === "match" && !spec.filter;
          return <button key={s} id={"agg-edit-" + s} className="agg-stage" data-optional={optional} aria-haspopup="dialog"
            aria-label={optional ? "Add match" : "Edit " + s} disabled={busy || held} onClick={() => setStage(s)}>
            <span className="agg-stage-icon"><MongoIcon name={s === "match" ? "filter" : s}/></span>
            <span className="agg-stage-text"><span><strong>{"$" + s}</strong>{optional && <small>Optional</small>}</span><span title={descriptions[s]}>{descriptions[s]}</span></span>
            <Icon name="chevron"/></button>;
        })}</div><p className="agg-collation"><MongoIcon name="sort"/>Simple collation</p></div></section>
      <section id="agg-pipeline" className="agg-pane" aria-label="Generated pipeline"><header className="agg-pane-head"><h2>Generated pipeline</h2>
        <div className="agg-code-tabs" role="tablist" aria-label="Pipeline source" onKeyDown={navigateTabs}>
          {(["draft", "last"] as const).map(s => <button key={s} id={"agg-code-" + s} role="tab" aria-controls="agg-source"
            aria-selected={source === s} tabIndex={source === s ? 0 : -1} disabled={s === "last" && !capture} onClick={() => setSource(s)}>{s === "draft" ? "Draft" : "Last run"}</button>)}</div></header>
        <div className="agg-code" role="tabpanel" id="agg-source" aria-labelledby={"agg-code-" + source} tabIndex={0}>
          {code ? <AggregateJson text={code} id="aggregation-code" label="Canonical Extended JSON pipeline"/>
            : <div className="agg-preview-message" role="status">{projection?.error || "Generating pipeline…"}{projection?.error &&
              <button className="mg-button" onClick={() => setRefresh(n => n + 1)}>Retry preview</button>}</div>}</div></section></div>
      <AggregateResults phase={phase} capture={capture} result={result} draftChanged={draftChanged} selected={selected} select={setSelected}
        reason={outcome.error} cancelMessage={outcome.cancelMessage} cancellationRace={outcome.race} reopen={renew} viewPipeline={viewPipeline}/>
    </div>
    {stage && !held && visible && <AggregateStage stage={stage} spec={spec} close={() => setStage(null)}
      apply={(next, text) => { setPreview({ spec: next, text }); setSpec(next); setSource("draft"); setStage(null); }}/>}
  </section>;
}
