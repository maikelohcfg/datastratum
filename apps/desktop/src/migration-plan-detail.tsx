import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { MigrationOmission, MigrationStep, SnapshotReceipt } from "../../../packages/contracts/src/index";
import { catalogText, displayPgIdentifier as identifier } from "./catalog-identifier";
import { captureScope } from "./schema-comparison-chooser";
import { ComparisonSide } from "./schema-comparison-evidence";
import { comparisonApi, objectId } from "./schema-comparison-native";
import { numberLabel, ReadError, useSnapshotPage } from "./schema-snapshot-inspector";
import { captureError } from "./schema-snapshot-native";
import { keyKindNames, readPlanSql, riskLabels, stepNames } from "./migration-plan-native";

export function omissionLabel(omitted: MigrationOmission) {
  const { classification, object } = omitted.observation;
  const prefix = { changed: "Changed", reference_only: "Reference-only", target_only: "Target-only", uncertain: "Uncertain" }[classification];
  return prefix + " " + (object.kind === "key" && omitted.keyKind ? keyKindNames[omitted.keyKind] : object.kind);
}
const sqlParts = /("(?:[^"]|"")*"|\b(?:BEGIN|COMMIT|ALTER|TABLE|ONLY|ADD|DROP|RENAME|TO|COLUMN|CREATE|UNIQUE|INDEX|ON|USING|SET|DEFAULT|NOT|NULL|CONSTRAINT|CHECK|VALID|VALIDATE|ASC|DESC|NULLS|FIRST|LAST)\b|\b\d+\b)/g;
export function RiskLabels({ step }: { step: MigrationStep }) {
  return <span className="mp-risks">{riskLabels(step.risk).map(label =>
    <span key={label} className={"mp-risk" + (label === "Destructive" ? " mp-destructive" : "")}>{label}</span>)}</span>;
}
export function StepDetail({ step, count, pageSteps, target, jump }: {
  step: MigrationStep; count: number; pageSteps: MigrationStep[]; target: SnapshotReceipt; jump: (number: number) => void;
}) {
  return <article className="mp-detail" aria-label="Selected step"><p className="mp-overline">Step {step.number} of {count}</p>
    <h2>{stepNames[step.kind]}</h2><code className="mp-path">{identifier(target.schema)}.{identifier(step.object.table)} · {catalogText(step.object.name).text}</code>
    <div className="mp-sqlbox"><h3>SQL for {target.connectionName}</h3>
      <pre role="region" aria-label="Step SQL" tabIndex={0}><code>{step.sql.split(sqlParts).map((s, i) => i % 2 ?
        <span key={i} className={s.startsWith('"') ? "mp-identifier" : /^\d/.test(s) ? "mp-literal" : "mp-keyword"}>{s}</span> : s)}</code></pre></div>
    <dl className="mp-facts"><dt>Dependency</dt><dd>{step.dependsOn.length ? step.dependsOn.map(n => {
      const dependency = pageSteps.find(s => s.number === n);
      return <button className="text-action mp-dependency" key={n} onClick={() => jump(n)}>Step {n}{dependency && " · " +
        (dependency.kind === "add_column" ? "Add " : stepNames[dependency.kind] + " · ") + catalogText(dependency.object.name).text}</button>;
    }) : "Independent of the other steps"}</dd><dt>Risk</dt><dd><RiskLabels step={step}/></dd><dt>Effect</dt><dd>{step.effect}</dd>
      <dt>Transaction</dt><dd>{step.transaction === 2 ? "Second transaction · Runs only after the first transaction commits" : "First transaction"}</dd>
      <dt>Table lock</dt><dd>{step.lock}</dd></dl>
    {step.risk.destructive && <p className="snap-notice snap-warn mp-confirm-note">Applying this plan requires confirming this removal. The target loses this {step.kind === "drop_column" ? "column and its stored values" : step.kind === "drop_index" ? "index definition" : "constraint"}.</p>}
    <details className="mp-preconditions"><summary>Preconditions to recheck</summary><ul>{step.preconditions.map((s,i) => <li key={i}>{s}</li>)}</ul></details>
  </article>;
}
export function OmissionDetail({ omission, target, reference }: { omission: MigrationOmission; target: SnapshotReceipt; reference: SnapshotReceipt }) {
  const { object, classification } = omission.observation;
  const read = useSnapshotPage(JSON.stringify([reference.id, target.id, objectId(object), classification]), () => comparisonApi.detail(reference.id, target.id, object, classification));
  const detail = read.value;
  return <article className="mp-detail" aria-label="Selected omission"><p className="mp-overline">Omitted difference</p>
    <h2>{omissionLabel(omission)}</h2>
    <code className="mp-path">{identifier(target.schema)}.{identifier(object.table)}{object.kind !== "table" && " · " + catalogText(object.name).text}</code>
    {read.error ? <ReadError text={read.error} retry={read.retry}/> : !detail ? <p role="status">Reading saved definitions…</p> :
      <div className="cmp-evidence">{[reference, target].map((r,i) => <section key={r.id} aria-label={(i ? "Target" : "Reference") + " evidence"}>
        <h3>{i ? "Target" : "Reference"} · {r.connectionName}</h3>
        <ComparisonSide data={i ? detail.target : detail.reference} receipt={r} uncertain={classification === "uncertain"}
          referenceId={reference.id} targetId={target.id} showPosition /></section>)}</div>}
    <dl className="mp-facts"><dt>Reason</dt><dd>{omission.reason}</dd><dt>SQL</dt><dd>Omitted from this plan.</dd></dl></article>;
}
export function FullSql({ reference, target, fingerprint, omissions, close, refresh }: {
  reference: SnapshotReceipt; target: SnapshotReceipt; fingerprint: string; omissions: number; close: () => void; refresh: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const script = useRef<HTMLPreElement>(null);
  const [attempt, setAttempt] = useState(0);
  const [sql, setSql] = useState<string | null>(null), [error, setError] = useState("");
  useLayoutEffect(() => {
    const opener = document.activeElement, element = dialog.current!;
    element.showModal();
    element.querySelector<HTMLButtonElement>("button")?.focus();
    return () => {
      element.close();
      const focus = opener instanceof HTMLElement && opener.isConnected ? opener : document.querySelector<HTMLElement>("#mp-title");
      focus?.focus({ preventScroll: true });
    };
  }, []);
  useEffect(() => {
    let alive = true;
    setSql(null); setError("");
    readPlanSql(reference.id, target.id, fingerprint, () => alive).then(
      text => { if (alive) setSql(text); },
      reason => { if (alive) { setError(captureError(reason)?.message || "Couldn’t read the complete SQL for this plan."); refresh(); } },
    );
    return () => { alive = false; };
  }, [reference.id, target.id, fingerprint, attempt, refresh]);
  // Paint short scripts without splitting the selectable, accessible SQL text.
  useLayoutEffect(() => {
    const node = script.current?.firstChild;
    if (!sql || !node || sql.length > 65536 || typeof Highlight === "undefined" || !CSS.highlights) return;
    const groups = { keyword: new Highlight(), identifier: new Highlight(), literal: new Highlight() };
    for (const token of sql.matchAll(sqlParts)) {
      const range = new Range();
      range.setStart(node, token.index);
      range.setEnd(node, token.index + token[0].length);
      groups[token[0].startsWith('"') ? "identifier" : /^\d/.test(token[0]) ? "literal" : "keyword"].add(range);
    }
    for (const [label, highlight] of Object.entries(groups)) CSS.highlights.set("mp-" + label, highlight);
    return () => { for (const label of Object.keys(groups)) CSS.highlights.delete("mp-" + label); };
  }, [sql]);
  return <dialog className="snap-dialog mp-dialog" ref={dialog} aria-labelledby="mp-sql-title" onCancel={e => { e.preventDefault(); close(); }}>
    <header><div><p className="mp-overline">Migration plan</p><h2 id="mp-sql-title">Full SQL</h2></div>
      <button className="snap-button" onClick={close}>Close</button></header>
    <p>Target · {target.connectionName} · {captureScope(target)} · Capture #{numberLabel(target.sequence)}</p>
    {error ? <ReadError text={error} retry={() => setAttempt(a => a + 1)}/> : sql === null ? <p role="status">Reading complete SQL…</p> :
      <pre ref={script} role="region" aria-label="Complete SQL script" tabIndex={0}>{sql}</pre>}
    <p>Review only. {omissions} {omissions === 1 ? "difference is" : "differences are"} omitted. The target needs a live preflight before any future run.</p>
  </dialog>;
}
