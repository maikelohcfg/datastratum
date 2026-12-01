import { Fragment, useEffect, useRef, useState } from "react";
import type { ComparisonClass, ComparisonCounts, ComparisonObservation, SnapshotReceipt } from "../../../packages/contracts/src/index";
import { accessibleIdentifier, displayPgIdentifier as identifier } from "./catalog-identifier";
import { numberLabel, PageNav, useOffsets, useSnapshotPage } from "./schema-snapshot-inspector";
import { captureTime, captureScope, ComparisonChooser, coverage, type Compare } from "./schema-comparison-chooser";
import { classLabels, comparisonApi, kindLabels, objectId } from "./schema-comparison-native";
import { DifferenceEvidence, objectLabel } from "./schema-comparison-evidence";
import "./schema-snapshot.css";

function ReceiptCard({ r, side }: { r: SnapshotReceipt; side: string }) {
  return <section className="cmp-card" aria-label={side + " capture"}><div className="cmp-identity"><span>{side}</span><strong>{r.connectionName}</strong></div>
    <div className="cmp-origin"><code>{captureScope(r)}</code><small>Snapshot {numberLabel(r.sequence)} · r{r.connectionRevision}</small></div>
    <div className="cmp-time"><time dateTime={r.capturedAt}>{captureTime(r)}</time> · {r.role}</div>
    <details><summary>Capture details</summary><dl><dt>Format</dt><dd>PostgreSQL v{r.formatVersion}</dd>
      <dt>Visibility</dt><dd>{coverage(r)}</dd><dt>SHA-256</dt><dd><code>{r.fingerprint}</code></dd></dl></details></section>;
}
const countFields: Record<ComparisonClass, keyof ComparisonCounts> = {
  changed: "changed", reference_only: "referenceOnly", target_only: "targetOnly", uncertain: "uncertain",
};
function firstObservation(items: ComparisonObservation[]) {
  return items.find(i => i.classification === "changed" && i.object.kind === "column") ??
    items.find(i => i.classification === "uncertain" && i.object.kind === "key") ?? items[0];
}
function ComparisonResults({ reference, target, reviewed }: { reference: SnapshotReceipt; target: SnapshotReceipt; reviewed: (ok: boolean) => void }) {
  const [filter, setFilter] = useState<ComparisonClass | null>(null);
  const [selection, setSelection] = useState<string | null>(null);
  const cursor = useOffsets();
  const page = useSnapshotPage(JSON.stringify([reference.id, target.id, filter, cursor.offset]),
    () => comparisonApi.page(reference.id, target.id, filter, cursor.offset));
  const p = page.value;
  useEffect(() => { reviewed(!!p); }, [p, reviewed]);
  const [lastCounts, setLastCounts] = useState<ComparisonCounts | null>(null);
  useEffect(() => { if (p) setLastCounts(p.counts); }, [p]);
  const counts = p?.counts ?? lastCounts;
  const selected = p?.items.find(row => objectId(row.object) === selection) ?? (p && firstObservation(p.items));
  const partial = reference.coverage === "limited" || target.coverage === "limited";
  if (page.error) return <div className="snap-notice snap-warn" role="status"><strong>Comparison unavailable</strong><p>{page.error}</p>
    <button className="text-action" onClick={page.retry}>Try again</button></div>;
  if (!counts) return <p role="status">Comparing saved definitions…</p>;
  const count = counts.changed + counts.referenceOnly + counts.targetOnly;
  const empty = count + counts.uncertain === 0;
  function observationLabel(r: ComparisonObservation) {
    const label = objectLabel(r.object);
    const collision = p?.items.some(other => other !== r && other.classification === r.classification && objectLabel(other.object) === label);
    const accessible = accessibleIdentifier(label) ?? label;
    return accessible + (collision ? " · " + kindLabels[r.object.kind] : "") + " · " + classLabels[r.classification];
  }
  function chooseFilter(value: string) {
    setSelection(null);
    cursor.reset();
    setFilter(value === "all" ? null : value as ComparisonClass);
  }
  return <>
    {partial && <div className="snap-notice snap-warn" role="status"><strong>Incomplete visibility</strong><p>A table missing from a limited capture has unknown status. Restricted key definitions stay unavailable.</p></div>}
    <div className="cmp-results-head"><h2>{empty ? "Comparison result" : count + (count === 1 ? " difference" : " differences") + (counts.uncertain ? " · " + counts.uncertain + " uncertain" : "")}</h2>
      {!empty && <label>Show <select aria-label="Filter differences" value={filter ?? "all"} onChange={e => chooseFilter(e.target.value)}>
        <option value="all">All observations</option>
        {(Object.keys(classLabels) as ComparisonClass[]).filter(c => counts[countFields[c]] > 0 || c === filter)
          .map(c => <option key={c} value={c}>{classLabels[c]}</option>)}
      </select></label>}</div>
    {!p ? <p role="status">Reading compared objects…</p> : empty ? <div role="status" className="cmp-empty"><h3>{partial ? "Observed definitions match" : "Captured definitions match"}</h3>
      <p>{reference.fingerprint === target.fingerprint ? "These two saved observations have the same content fingerprint." : "All comparable definitions agree within the observed scope."}</p></div> :
      selected ? <div className="cmp-inspector"><nav className="cmp-list" aria-label="Compared objects">
        {p.items.map((r, i) => <Fragment key={objectId(r.object)}>
          {(i === 0 || p.items[i - 1].object.table !== r.object.table) && <div className="cmp-group">{identifier(r.object.table)}</div>}
          <button aria-label={observationLabel(r)} aria-pressed={r === selected} onClick={() => setSelection(objectId(r.object))}>
            <i aria-hidden="true" className={"cmp-dot " + r.classification}/><span><code>{r.object.kind === "table" ? "Table" : identifier(r.object.name)}</code>
              <small>{kindLabels[r.object.kind]} · {classLabels[r.classification]}</small></span></button></Fragment>)}
        </nav>
        <label className="cmp-compact">Difference <select aria-label="Select difference" value={objectId(selected.object)} onChange={e => setSelection(e.target.value)}>
          {p.items.map(r => <option key={objectId(r.object)} value={objectId(r.object)}>{observationLabel(r)}</option>)}
        </select></label>
        <DifferenceEvidence key={objectId(selected.object)} reference={reference} target={target} item={selected} />
      </div> : <p role="status">No observations match the selected filter.</p>}
    <PageNav label="Difference pages" cursor={cursor} next={p?.nextOffset} />
  </>;
}
export default function SchemaComparisonWorkspace({ reference, target, compare, visible, reviewPlan }: {
  reference: SnapshotReceipt; target: SnapshotReceipt; compare: Compare; visible: boolean; reviewPlan: () => void;
}) {
  const [reviewed, setReviewed] = useState(false);
  const [choose, setChoose] = useState(false);
  const title = useRef<HTMLHeadingElement>(null);
  useEffect(() => { if (visible) title.current?.focus({ preventScroll: true }); }, [visible]);
  return <div className="snap-workspace"><div className="snap-scroll"><section className="snap-surface cmp-surface" aria-label="PostgreSQL schema comparison">
    <div className="snap-crumb">Local workspace <span>/</span> Saved schema snapshots</div>
    <div className="snap-title"><h1 ref={title} tabIndex={-1}>Schema comparison</h1>
      <div className="snap-actions"><button className="snap-button" onClick={() => setChoose(true)}>Change captures…</button>
        <button className="snap-button snap-primary" disabled={!reviewed} onClick={reviewPlan}>Review migration plan</button></div></div>
    <div className="cmp-sides"><ReceiptCard side="Reference" r={reference}/><ReceiptCard side="Target" r={target}/></div>
    <ComparisonResults reference={reference} target={target} reviewed={setReviewed} />
    {choose && visible && <ComparisonChooser initialReference={reference} initialTarget={target} dismiss={() => setChoose(false)}
      compare={(a, b) => { setChoose(false); compare(a, b); }} />}
  </section></div><footer className="snap-footer"><span>PostgreSQL · Saved metadata</span><span>Read-only</span></footer></div>;
}
