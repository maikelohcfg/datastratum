import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { MigrationApplyEvidence, MigrationApplyStatus, MigrationEvidenceSection, MigrationStatementBound, MigrationTransactionOutcome } from "../../../packages/contracts/src/index";
import { catalogText, displayPgIdentifier as identifier } from "./catalog-identifier";
import { captureScope } from "./schema-comparison-chooser";
import { numberLabel, PageNav, ReadError, useOffsets, useSnapshotPage } from "./schema-snapshot-inspector";
import { applyEvidence, boundLabels, statementBounds, type ApplyChoice, type ApplyPair } from "./migration-apply-native";
import { readPlanSql } from "./migration-plan-native";
import "./migration-plan.css";

export function ApplyIdentity({ target }: Pick<ApplyPair, "target">) {
  return <dl className="ma-target" aria-label="Execution target">
    <div><dt>Execution target</dt><dd><code>{captureScope(target)}</code></dd></div>
    <div><dt>Saved connection</dt><dd>{target.connectionName} · Revision {target.connectionRevision}</dd></div>
    <div><dt>PostgreSQL role</dt><dd><code>{identifier(target.role)}</code></dd></div>
  </dl>;
}

export function ReceiptDetails({ pair, status }: { pair: ApplyPair; status: MigrationApplyStatus }) {
  return <details className="ma-receipt"><summary>Capture and transaction details</summary><dl>
    {([["Reference capture", pair.reference], ["Target capture", pair.target]] as const).map(([label, r]) => {
      return <div style={{display:"contents"}} key={r.id}><dt>{label}</dt>
        <dd>{r.connectionName} · {captureScope(r)} · r{r.connectionRevision} · {identifier(r.role)} · #{numberLabel(r.sequence)}
          <br/><code>{r.id}</code></dd><dt>{label} fingerprint</dt><dd><code>{r.fingerprint}</code></dd></div>;
    })}
    <dt>Target connection ID</dt><dd><code>{pair.target.connectionId}</code></dd>
    {status.endpoint && <><dt>Endpoint</dt><dd><code>{status.endpoint}</code></dd></>}
    <dt>Plan fingerprint</dt><dd><code>{status.planFingerprint}</code></dd>
    <dt>Transaction SHA-256</dt><dd><code>{status.sqlHash}</code></dd>
    {status.runId && <><dt>Statement time limit</dt><dd>{boundLabels[status.statementBound]}</dd></>}
    {status.runId && <><dt>Run receipt</dt><dd><code>{status.runId}</code></dd><dt>Transaction outcome</dt><dd>{status.phase.replaceAll("_", " ")}</dd></>}
    {status.freshTarget && <><dt>Fresh observation</dt><dd>{identifier(status.freshTarget.connectionName)} · Revision {status.freshTarget.connectionRevision} · Capture #{numberLabel(status.freshTarget.sequence)}<br/><code>{status.freshTarget.fingerprint}</code></dd></>}
  </dl></details>;
}

export function LiveChecks({ pair }: { pair: ApplyPair }) {
  return <section className="ma-card" aria-label="Live target checks"><header><h2>Live target checks</h2><small>4 passed</small></header>
    <ul className="ma-list">{[
      ["Target identity", "The saved profile revision, database, schema and role match."],
      ["Captured definitions", "The live schema matches target capture #" + numberLabel(pair.target.sequence) + "."],
      ["Write access", "The current execution policy and PostgreSQL privileges allow the reviewed changes."],
      ["Step preconditions", "The live target satisfies the reviewed steps’ native preconditions."],
    ].map(([name, body]) => <li key={name}><span className="ma-marker ma-check" aria-hidden="true">✓</span><div><h3>{name}</h3><p>{body}</p></div></li>)}</ul>
  </section>;
}

export function ReviewedChanges({ status, section = "steps", fresh = false }: {
  status: MigrationApplyStatus; section?: MigrationEvidenceSection; fresh?: boolean;
}) {
  const cursor = useOffsets();
  const key = JSON.stringify([status.referenceId,status.targetId,status.planFingerprint,status.freshTarget?.id,section,cursor.offset]);
  const page = useSnapshotPage(key, () => applyEvidence(status,section,cursor.offset));
  const title = section === "omissions" ? "Remaining differences" : section === "unexpected" ? "Additional differences" :
    fresh ? "Fresh target observation" : "Reviewed changes";
  return <section className="ma-card" aria-label={title}><header><h2>{title}</h2><small>{section === "omissions" ? status.omissionCount + " omitted" :
    section === "unexpected" ? status.unexpectedCount + " additional" : fresh ? "New PostgreSQL session" : "Execution order"}</small></header>
    {page.error ? <ReadError text={page.error} retry={page.retry}/> : !page.value ? <p className="snap-notice" role="status">Reading migration evidence…</p> :
    <>
      {fresh ? <table><thead><tr><th scope="col">Object</th><th scope="col">Expected</th><th scope="col">Observed</th></tr></thead>
        <tbody>{page.value.items.map(row => <tr key={JSON.stringify(row.object)}><td>{row.label}<br/><code>{identifier(row.object.table)} · {identifier(row.object.name)}</code></td>
          <td><code>{catalogText(row.expected).text}</code></td><td><code>{row.observed === null ? "Unavailable" : catalogText(row.observed).text}</code>{row.matches === false && <p>Differs</p>}</td></tr>)}</tbody></table> :
        <ol className="ma-list" start={cursor.offset + 1}>{page.value.items.map((row,i) => <li key={JSON.stringify(row.object)}>
          <span className="ma-marker" aria-hidden="true">{cursor.offset + i + 1}</span>
          <div><h3>{row.label} · <code>{identifier(row.object.name)}</code>{status.destructiveSteps.includes(cursor.offset + i + 1) &&
            <span className="mp-risk mp-destructive">Destructive</span>}</h3><p>{catalogText(row.expected).text}</p></div></li>)}</ol>}
      <PageNav cursor={cursor} next={page.value.nextOffset} label={title + " pages"}/>
    </>}
    {!fresh && <footer>{status.omissionCount} {status.omissionCount === 1 ? "difference omitted" : "differences omitted"} from this transaction.</footer>}
  </section>;
}

export function LockNotice({ status }: { status: MigrationApplyStatus }) {
  return <p className="ma-lock">{status.lockSummary}</p>;
}

const outcomeNames = {
  not_started: "Not started", open: "Running · not committed", committing: "Awaiting COMMIT reply", committed: "Committed",
  not_committed: "Not committed", unknown: "Unknown · verify from a fresh connection",
} satisfies Record<MigrationTransactionOutcome, string>;
/** Each transaction's COMMIT outcome in words. A run from an earlier build lists none. */
export function TransactionOutcomes({ status }: { status: MigrationApplyStatus }) {
  const list = status.transactions;
  if (!list.length || (list.length === 1 && list[0] !== "unknown")) return null;
  const names = list.length === 2 ? ["Main transaction", "Validation transaction"] : ["Transaction"];
  return <dl className="ma-transactions" aria-label="Transaction outcomes">{list.map((outcome, i) =>
    <div key={names[i]}><dt>{names[i]}</dt><dd>{outcomeNames[outcome]}</dd></div>)}</dl>;
}

/** Executed statements are not durable until their transaction's COMMIT is acknowledged. */
export function Progress({ status, name }: { status: MigrationApplyStatus; name: string }) {
  const pending = status.executedSteps - status.completedSteps;
  return <p className="ma-progress">{status.executedSteps} of {status.stepCount} statements executed on {name} · {status.completedSteps} committed
    {pending > 0 && <>. {pending === 1 ? "1 executed statement is" : pending + " executed statements are"} not committed until PostgreSQL acknowledges COMMIT.</>}</p>;
}

function boundRisk(bound: MigrationStatementBound) {
  if (bound === "15s") return "Each statement stops after 15 seconds and the transaction rolls back. An index build or validation on a large table may not finish in time.";
  return "Each statement may run for up to " + boundLabels[bound] + ". The locks listed above stay held while an index builds or existing rows are validated, so blocked reads, writes or schema changes can wait that long. Validation cannot be cancelled from here.";
}

// Hash the exact displayed text. Both the native approval and the selected
// receipt must still identify the same bytes when the user confirms.
export function useReviewedSql(status: MigrationApplyStatus, open: boolean) {
  const [reply, setReply] = useState<{ key: string; text?: string; error?: string }>();
  const [attempt, setAttempt] = useState(0);
  const key = JSON.stringify([status.referenceId,status.targetId,status.planFingerprint,status.sqlHash,attempt]);
  useEffect(() => {
    if (!open) return;
    let active = true;
    (async () => {
      const text = await readPlanSql(status.referenceId, status.targetId, status.planFingerprint, () => active, "migration_apply_sql");
      if (!active || text === null) return;
      const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
      const hash = Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2,"0")).join("");
      if (hash !== status.sqlHash) throw Error();
      if (active) setReply({ key, text });
    })().catch(() => { if (active) setReply({ key, error: "Couldn’t verify the exact SQL against the transaction receipt." }); });
    return () => { active = false; };
  }, [key, open]);
  return { text: reply?.key === key ? reply.text : undefined, error: reply?.key === key ? reply.error : undefined, retry: () => setAttempt(n => n+1) };
}

// Name each destructive step from the reviewed plan so the operator confirms concrete removals.
function DestructiveConfirmation({ pair, status, confirmed, confirm }: {
  pair: ApplyPair; status: MigrationApplyStatus; confirmed: boolean; confirm: (value: boolean) => void;
}) {
  const numbers = status.destructiveSteps;
  const read = useSnapshotPage(JSON.stringify([status.referenceId, status.targetId, status.planFingerprint, numbers]), async () => {
    const rows = new Map<number, MigrationApplyEvidence>();
    for (const offset of new Set(numbers.map(n => Math.floor((n - 1) / 32) * 32))) {
      const page = await applyEvidence(status, "steps", offset);
      page.items.forEach((item, i) => rows.set(offset + i + 1, item));
    }
    return rows;
  });
  return <fieldset className="ma-destructive"><legend>{numbers.length === 1 ? "1 step removes a target object" : numbers.length + " steps remove target objects"}</legend>
    {read.error ? <ReadError text={read.error} retry={read.retry}/> : <ul>{numbers.map(n => {
      const row = read.value?.get(n);
      return <li key={n}>Step {n}{row && <> · {row.label} · <code>{identifier(row.object.table)} · {identifier(row.object.name)}</code></>}</li>;
    })}</ul>}
    <label><input type="checkbox" checked={confirmed} disabled={!read.value} onChange={e => confirm(e.currentTarget.checked)}/>
      {" "}Remove {numbers.length === 1 ? "this object" : "these objects"} from {pair.target.connectionName}. A dropped column’s values and a dropped definition cannot be recovered from the target.</label>
  </fieldset>;
}

export function ApprovalDialog({ pair, status, close, approve }: { pair: ApplyPair; status: MigrationApplyStatus; close: () => void; approve: (choice: ApplyChoice) => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  const sql = useReviewedSql(status, true);
  const [confirmed, setConfirmed] = useState(false);
  const [bound, setBound] = useState<MigrationStatementBound>("15s");
  const destructive = status.destructiveSteps.length > 0;
  useLayoutEffect(() => {
    const element = ref.current!, opener = document.activeElement;
    element.showModal();
    element.querySelector<HTMLButtonElement>(".ma-cancel")?.focus();
    return () => {
      element.close();
      const focus = opener instanceof HTMLElement && opener.isConnected ? opener : document.querySelector<HTMLElement>("#ma-title");
      focus?.focus({ preventScroll:true });
    };
  }, []);
  return <dialog ref={ref} className="snap-dialog ma-dialog" aria-labelledby="ma-confirm" onCancel={e => { e.preventDefault(); close(); }}>
    <header><span className="mp-overline">{pair.target.connectionName} · Migration approval</span>
      <h2 id="ma-confirm">Apply {status.stepCount} {status.stepCount === 1 ? "statement" : "statements"}?</h2></header>
    <p>Execute the reviewed SQL on <code>{captureScope(pair.target)}</code> as <code>{identifier(pair.target.role)}</code> using {pair.target.connectionName} profile revision {pair.target.connectionRevision}.</p>
    {sql.error ? <ReadError text={sql.error} retry={sql.retry}/> : sql.text ?
      <pre className="ma-batch" role="region" aria-label="SQL to approve" tabIndex={0}>{sql.text}</pre> : <p role="status">Reading exact SQL…</p>}
    <LockNotice status={status}/>
    <fieldset className="ma-bound"><legend>Statement time limit</legend>
      <div className="ma-bound-options">{statementBounds.map(value => <label key={value}>
        <input type="radio" name="ma-bound" value={value} checked={bound === value} onChange={() => setBound(value)}/> {boundLabels[value]}{value === "15s" && " (default)"}</label>)}</div>
      <p className={bound === "15s" ? undefined : "ma-bound-risk"} role="note">{boundRisk(bound)} Each wait for a lock still stops after 2 seconds.</p>
    </fieldset>
    {destructive && <DestructiveConfirmation pair={pair} status={status} confirmed={confirmed} confirm={setConfirmed}/>}
    <footer><button className="snap-button ma-cancel" onClick={close}>Cancel</button>
      <button className="snap-button snap-primary" disabled={!sql.text || (destructive && !confirmed)}
        onClick={() => approve({ confirmed: destructive && confirmed ? status.destructiveSteps : [], statementBound: bound })}>Apply to {pair.target.connectionName}</button></footer>
  </dialog>;
}
