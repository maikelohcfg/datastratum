import { useLayoutEffect, useRef, useState } from "react";
import type { SnapshotReceipt } from "../../../packages/contracts/src/index";
import { displayPgIdentifier as identifier } from "./catalog-identifier";
import { numberLabel, PageNav, ReadError, useOffsets, useSnapshotPage } from "./schema-snapshot-inspector";
import { snapshotApi } from "./schema-snapshot-native";
import "./schema-comparison.css";

export type Compare = (reference: SnapshotReceipt, target: SnapshotReceipt) => void;
export function captureScope(r: SnapshotReceipt) { return identifier(r.database) + "." + identifier(r.schema); }
export function coverage(r: SnapshotReceipt) { return r.coverage === "limited" ? "Limited visibility" : "Captured scope"; }
const utc = new Intl.DateTimeFormat("en-GB", { dateStyle: "medium", timeStyle: "medium", timeZone: "UTC" });
export function captureTime(r: SnapshotReceipt) {
  return utc.format(new Date(r.capturedAt)) + " UTC";
}
function choice(r: SnapshotReceipt) {
  return [r.connectionName, captureScope(r), "Snapshot " + numberLabel(r.sequence), "r" + r.connectionRevision, r.role, captureTime(r)].join(" · ");
}

export function ComparisonChooser({ initialReference, initialTarget, dismiss, compare }: {
  initialReference: SnapshotReceipt; initialTarget: SnapshotReceipt | null; dismiss: () => void; compare: Compare;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [reference, setReference] = useState<SnapshotReceipt | null>(initialReference);
  const [target, setTarget] = useState(initialTarget);
  const cursor = useOffsets();
  const page = useSnapshotPage(String(cursor.offset), () => snapshotApi.list(null, null, cursor.offset));
  // Keep the two explicit choices even when a different receipt page is loaded.
  const choices = new Map((page.value?.items ?? []).map(r => [r.id, r]));
  if (reference) choices.set(reference.id, reference);
  if (target) choices.set(target.id, target);
  const labels = [...choices.values()].map(r => ({ r, label: choice(r) }));
  const labelCounts = new Map<string, number>();
  for (const { label } of labels) labelCounts.set(label, (labelCounts.get(label) ?? 0) + 1);
  const problem = !reference || !target ? "" : reference.id === target.id ? "Choose two distinct captures." :
    reference.formatVersion !== 1 || target.formatVersion !== 1 ? "Choose two PostgreSQL format v1 captures." :
    reference.schema !== target.schema ? "Choose captures with the same exact schema name." : "";
  useLayoutEffect(() => {
    const opener = document.activeElement;
    const element = dialog.current!;
    element.showModal();
    element.querySelector<HTMLSelectElement>(initialTarget ? "#cmp-reference" : "#cmp-target")?.focus();
    return () => { element.close(); if (opener instanceof HTMLElement && opener.isConnected) opener.focus(); };
  }, []);
  function select(side: string, selected: SnapshotReceipt | null, update: (r: SnapshotReceipt | null) => void) {
    const id = "cmp-" + side.toLowerCase();
    return <div><label htmlFor={id}>{side} capture</label>
      <select id={id} value={selected?.id ?? ""} onChange={e => update(choices.get(e.target.value) ?? null)}>
        <option value="">Select a capture…</option>
        {labels.map(({ r, label }) => <option key={r.id} value={r.id}>{label}{labelCounts.get(label)! > 1 && " · " + r.id}</option>)}
      </select>
      {selected && <p className="cmp-input-info">Format v{selected.formatVersion} · {coverage(selected)} · {selected.role} · Revision {selected.connectionRevision}</p>}
    </div>;
  }
  return <dialog ref={dialog} className="snap-dialog cmp-dialog" aria-labelledby="cmp-dialog-title" onCancel={e => { e.preventDefault(); dismiss(); }}>
    <h2 id="cmp-dialog-title">Compare saved captures</h2><p>Choose a reference and a target for the same PostgreSQL schema.</p>
    <div className="cmp-inputs">{select("Reference", reference, setReference)}{select("Target", target, setTarget)}</div>
    {!page.value && !page.error && <p role="status">Reading saved captures…</p>}
    {page.error && <ReadError text={page.error} retry={page.retry} />}
    <PageNav label="Saved capture choices" cursor={cursor} next={page.value?.nextOffset} />
    <button className="text-action" disabled={!reference || !target} onClick={() => { setReference(target); setTarget(reference); }}>Swap reference and target</button>
    {problem && <p className="cmp-pair-warning" role="status">{problem}</p>}
    <footer><button className="snap-button" onClick={dismiss}>Cancel</button>
      <button className="snap-button snap-primary" disabled={!reference || !target || !!problem} onClick={() => { if (reference && target && !problem) compare(reference, target); }}>Compare captures</button></footer>
  </dialog>;
}
