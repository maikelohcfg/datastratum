import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { MigrationPlanPage, MigrationSection, SnapshotReceipt } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { captureScope, captureTime, coverage, type Compare } from "./schema-comparison-chooser";
import { objectId } from "./schema-comparison-native";
import { numberLabel, ReadError, PageNav, useOffsets } from "./schema-snapshot-inspector";
import { FullSql, OmissionDetail, omissionLabel, RiskLabels, StepDetail } from "./migration-plan-detail";
import { getApplyStatus } from "./migration-apply-native";
import { stepNames } from "./migration-plan-native";
import { useMigrationPlan } from "./use-migration-plan";
import "./schema-snapshot.css";
import "./migration-plan.css";

const stepList = (n: number[]) => n.length === 1 ? "Step " + n[0] : "Steps " + n.slice(0, -1).join(", ") + " and " + n[n.length - 1];
function CapturePair({ reference, target }: { reference: SnapshotReceipt; target: SnapshotReceipt }) {
  const receipts = [reference, target];
  return <><div className="mp-pair" role="group" aria-label="Comparison direction">
    {receipts.map((r,i) => <section key={r.id} className="mp-origin" aria-label={(i ? "Target" : "Reference") + " capture"}>
      <div><span>{i ? "Target" : "Reference"}</span><strong>{r.connectionName}</strong></div>
      <code>{captureScope(r)}</code><small>Capture #{numberLabel(r.sequence)} · <time dateTime={r.capturedAt}>{captureTime(r)}</time></small>
      <small>Profile r{r.connectionRevision} · {r.role}</small></section>)}<span className="mp-arrow" aria-hidden="true">→</span></div>
    <p className="mp-direction">Direction · Changes the target, {target.connectionName}, to match the reference, {reference.connectionName}. The reference is only read.</p>
    <details className="mp-binding"><summary>Capture details and fingerprints</summary><div className="mp-receipts">
      {receipts.map((r,i) => <section key={r.id}><h3>{i ? "Target" : "Reference"} · {r.connectionName}</h3>
        <dl><dt>Connection</dt><dd><code>{r.connectionId}</code></dd><dt>Receipt</dt><dd><code>{r.id}</code></dd>
          <dt>Capture role</dt><dd>{r.role}</dd><dt>Write access</dt><dd>Unchecked</dd><dt>Format / scope</dt><dd>{r.formatVersion} · {coverage(r)}</dd>
          <dt>SHA-256</dt><dd><code>{r.fingerprint}</code></dd></dl></section>)}</div></details></>;
}
function PlanState({ page, target, newer, back }: { page: MigrationPlanPage; target: SnapshotReceipt; newer: (r: SnapshotReceipt) => void; back: () => void }) {
  if (page.state === "stale" && page.newerTarget) {
    const receipt = page.newerTarget;
    const latestIsReference = receipt.id === page.referenceId;
    return <section role="status" className="mp-state snap-notice snap-warn"><h2>A newer target capture differs</h2>
      <p>{target.connectionName} has a later capture for this connection revision, database, schema and role. {latestIsReference ? "The latest target is the selected reference capture. Return to the comparison to choose another pair." : "Review the new comparison before generating SQL."}</p>
      <div className="mp-stale">{[target, receipt].map((r,i) => <p key={r.id}>{i ? "Newer target" : "Plan target"} #{numberLabel(r.sequence)} · {captureTime(r)}<br/><code>{r.fingerprint}</code></p>)}</div>
      {latestIsReference ? <button className="snap-button" onClick={back}>Back to comparison</button> :
        <button className="snap-button" onClick={() => newer(receipt)}>Review newer comparison</button>}</section>;
  }
  if (page.state === "limited") return <section role="status" className="mp-state snap-notice snap-warn"><h2>Planning needs fuller visibility</h2>
    <p>These captures do not establish the full schema. {page.uncertainCount} {page.uncertainCount === 1 ? "observation is" : "observations are"} uncertain.</p>
    <p>Open a comparison using complete captures of the intended schema.</p><button className="snap-button" onClick={back}>Back to comparison</button></section>;
  return <section role="status" className="mp-state snap-notice"><h2>No changes to plan</h2><p>The saved captures match within the observed PostgreSQL schema.</p>
    <button className="snap-button" onClick={back}>Back to comparison</button></section>;
}
export default function MigrationPlanWorkspace({ reference, target, compare, back, prepare, handoffId, confirmHandoff }: { reference: SnapshotReceipt; target: SnapshotReceipt; compare: Compare; back: () => void; prepare: (fingerprint: string) => void; handoffId?:string; confirmHandoff?:(id:string,fingerprint:string|null)=>void }) {
  const [section, setSection] = useState<MigrationSection>("steps");
  const [stepNumber, setStepNumber] = useState<number | null>(null), [omissionId, setOmissionId] = useState<string | null>(null);
  const [sqlFingerprint, setSqlFingerprint] = useState<string | null>(null);
  const title = useRef<HTMLHeadingElement>(null), focusStep = useRef<number | null>(null);
  const frame = useRef<HTMLDivElement>(null);
  const stepCursor = useOffsets(), omissionCursor = useOffsets();
  const isSteps = section === "steps", cursor = isSteps ? stepCursor : omissionCursor;
  const { page, error, refresh } = useMigrationPlan(reference, target, section, cursor.offset);
  const [resume, setResume] = useState<string | null>(null);
  useEffect(() => {
    let active = true;
    getApplyStatus(reference, target).then(s => { if (active && s?.runId) setResume(s.planFingerprint); }, () => {});
    return () => { active = false; };
  }, [reference, target]);
  const [lastPage, setLastPage] = useState<MigrationPlanPage>();
  useEffect(() => { if (page) setLastPage(page); }, [page]);
  const bar = page ?? lastPage;
  useLayoutEffect(() => { title.current?.focus({ preventScroll: true }); }, []);
  const acknowledged=useRef<string|null>(null);
  const fingerprint = page?.state === "ready" && page.stepCount ? page.planFingerprint : null;
  useEffect(()=>{
    if(!handoffId || !confirmHandoff || (!page && !error) || acknowledged.current===handoffId)return;
    title.current?.focus({preventScroll:true});
    acknowledged.current=handoffId;
    confirmHandoff(handoffId, document.activeElement===title.current ? fingerprint : null);
  },[handoffId,confirmHandoff,page,error,fingerprint]);
  useLayoutEffect(() => {
    if (sqlFingerprint && sqlFingerprint !== fingerprint) {
      setSqlFingerprint(null);
      title.current?.focus({ preventScroll: true });
    }
  }, [sqlFingerprint, fingerprint]);
  useEffect(() => {
    if (page?.state === "ready" && !page.stepCount && page.omissionCount && isSteps) setSection("omissions");
  }, [page, isSteps]);
  const step = page?.steps.find(s => s.number === stepNumber) ?? page?.steps.find(s => s.dependsOn.length) ?? page?.steps[0];
  const omission = page?.omissions.find(o => objectId(o.observation.object) === omissionId) ?? page?.omissions[0];
  useLayoutEffect(() => {
    if (step && focusStep.current === step.number) {
      const row = frame.current?.querySelector<HTMLButtonElement>('button[aria-pressed="true"]');
      const select = frame.current?.querySelector<HTMLSelectElement>("select");
      (row?.getClientRects().length ? row : select)?.focus();
      focusStep.current = null;
    }
  }, [step]);
  const rows = isSteps ? (page?.steps ?? []).map(s => ({
    id: String(s.number), number: s.number, title: stepNames[s.kind], name: catalogText(s.object.name), table: catalogText(s.object.table), step: s,
  })) : (page?.omissions ?? []).map(o => ({
    id: objectId(o.observation.object), number: null, title: omissionLabel(o), name: catalogText(o.observation.object.name), table: catalogText(o.observation.object.table), step: null,
  }));
  const selected = isSteps ? String(step?.number) : omission && objectId(omission.observation.object);
  function select(id: string) { if (isSteps) setStepNumber(Number(id)); else setOmissionId(id); }
  function jump(n: number) {
    focusStep.current = n;
    setStepNumber(n);
    if (!page?.steps.some(s => s.number === n)) stepCursor.seekEarlier(n - 1);
  }
  const rowLabel = (row: typeof rows[number]) => {
    const collision = !isSteps && rows.some(r => r !== row && r.title === row.title && r.name.label === row.name.label);
    return (row.number ? "Step " + row.number + " · " : "") + row.title + " · " + (collision ? row.table.label + "." : "") + row.name.label +
      (row.step?.risk.destructive ? " · Destructive" : "");
  };
  return <div className="snap-workspace"><div className="snap-scroll"><section className="snap-surface mp-surface" aria-label="PostgreSQL migration plan">
    <div className="snap-crumb">Local workspace <span>/</span> Saved schema comparison</div>
    <div className="snap-title"><h1 id="mp-title" ref={title} tabIndex={-1}>Migration plan</h1>
      <div className="snap-actions">
        {fingerprint && <button className="snap-button" onClick={() => setSqlFingerprint(fingerprint)}>View full SQL</button>}
        {(resume || fingerprint) && <button className="snap-button snap-primary" onClick={() => prepare((resume ?? fingerprint)!)}>{resume ? "Return to apply" : "Prepare apply…"}</button>}
      </div></div>
    <CapturePair reference={reference} target={target}/>
    {!error && bar?.state === "ready" && bar.stepCount > 0 && <nav className="mp-bar" aria-label="Plan sections">{(["steps", "omissions"] as const).map(s =>
            <button key={s} aria-pressed={s === section} onClick={() => setSection(s)}>{s === "steps" ? "Planned steps" : "Omitted"} <span>{s === "steps" ? bar.stepCount : bar.omissionCount}</span></button>)}
            <small>{bar.transactionCount === 2 ? "Two PostgreSQL transactions · Validation after commit" : "One PostgreSQL transaction"}</small></nav>}
    {error ? <ReadError text={error} retry={refresh}/> : !page ? <p role="status">Reading migration plan…</p> :
      page.state !== "ready" ? <PlanState page={page} target={target} newer={r => compare(reference, r)} back={back}/> : <>
        {page.destructiveSteps.length > 0 && <section className="mp-state snap-notice snap-warn" aria-label="Destructive steps"><h2>
          {page.destructiveSteps.length === 1 ? "1 step removes" : page.destructiveSteps.length + " steps remove"} target objects</h2>
          <p>{stepList(page.destructiveSteps)} {page.destructiveSteps.length === 1 ? "drops" : "drop"} a column, index or constraint on {target.connectionName}. Applying this plan requires confirming {page.destructiveSteps.length === 1 ? "this removal" : "these removals"} explicitly.</p></section>}
        {!page.stepCount && <section className="mp-state snap-notice"><h2>No supported steps</h2><p>{page.omissionCount} {page.omissionCount === 1 ? "difference needs" : "differences need"} a separate decision. Review the saved evidence and reason for each omission.</p></section>}

        {(step || omission) ? <div className="mp-review" ref={frame}>
          <nav className="mp-list" aria-label={isSteps ? "Execution order" : "Omitted differences"}><h2>{isSteps ? "Execution order" : "Omitted differences"}</h2>
            {rows.map(r => <button key={r.id} aria-label={rowLabel(r)} aria-pressed={selected === r.id} onClick={() => select(r.id)}>
              {r.number && <span className="mp-number">{r.number}</span>}<span><strong>{r.title}</strong><code>{r.name.text}</code>
                {r.step && <RiskLabels step={r.step}/>}</span></button>)}</nav>
          <label className="mp-compact">{isSteps ? "Step" : "Difference"}<select aria-label={isSteps ? "Select step" : "Select omission"} value={selected} onChange={e => select(e.target.value)}>
            {rows.map(r => <option key={r.id} value={r.id}>{rowLabel(r)}</option>)}</select></label>
          {step && <StepDetail key={step.number} step={step} count={page.stepCount} pageSteps={page.steps} target={target} jump={jump}/>}
          {omission && <OmissionDetail key={objectId(omission.observation.object)} omission={omission} target={target} reference={reference}/>}</div> :
          <p role="status">{isSteps && page.omissionCount ? "Reading omitted differences…" : "No omitted differences."}</p>}
        <PageNav label={isSteps ? "Step pages" : "Omission pages"} cursor={cursor} next={page.nextOffset}/>
        {page.stepCount > 0 && <p className="mp-tx">{page.transactionCount === 2 ?
          "The first transaction holds the table locks through commit and can roll back before commit. A second transaction then validates the added CHECK constraints. If existing rows violate one, PostgreSQL reports it, the first transaction stays committed and the constraint stays NOT VALID. A committed change needs a separate recovery plan." :
          "One transaction holds the table locks through commit. These steps can roll back before commit. A committed change needs a separate recovery plan."}</p>}
      </>}
    {fingerprint && sqlFingerprint === fingerprint && page && <FullSql reference={reference} target={target} omissions={page.omissionCount} fingerprint={fingerprint}
      close={() => setSqlFingerprint(null)} refresh={refresh}/>}
  </section></div><footer className="snap-footer"><span>PostgreSQL · Saved metadata</span><span>Review only</span></footer></div>;
}
