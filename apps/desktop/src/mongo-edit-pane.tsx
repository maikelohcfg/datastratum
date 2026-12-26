import { useLayoutEffect, useRef } from "react";
import type { MongoEditObservation, MongoEditStatus } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { confirmWrite } from "./nosql-grid-controls";
import { int64Error, type MongoEditing } from "./mongo-edit";
import { fieldLabel } from "./mongo-scalar";
import "./mongo-edit.css";

const outcomeTitles: Record<MongoEditStatus, string> = {
  applied: "Change applied", conflict: "Field changed", denied: "Update permission denied", rejected: "Update rejected", unknown: "Write outcome unknown",
};
function observationValue(seen: MongoEditObservation) {
  if (seen.kind === "missing_document") return "Document missing";
  if (seen.kind === "missing_field") return "Field missing";
  return seen.value ?? (seen.kind === "value" ? "Value exceeds the display limit" : "Unavailable");
}
function Comparison({ original, proposed, observed, verified }: {
  original: string; proposed?: string; observed?: MongoEditObservation | null; verified: boolean;
}) {
  const cells = [{ label: "Original value", text: original, type: "Int64", tone: "original" }];
  if (observed && observed.kind !== "unavailable") cells.push({ label: verified ? "Observed · " + observed.sessionId : "Current value",
    text: observationValue(observed), type: observed.nativeType ?? "", tone: "observed" });
  if (proposed !== undefined) cells.push({ label: "Staged value", text: proposed, type: "Int64", tone: "staged" });
  let prefix = 0, suffix = 0;
  const digits = cells.length > 1 && cells.every(cell => /^-?[0-9]+$/.test(cell.text));
  if (digits) {
    const length = Math.min(...cells.map(cell => cell.text.length)), first = cells[0].text;
    while (prefix < length && cells.every(cell => cell.text[prefix] === first[prefix])) prefix++;
    while (suffix < length - prefix && cells.every(cell => cell.text.at(-suffix - 1) === first.at(-suffix - 1))) suffix++;
  }
  return <div className="me-compare" data-columns={cells.length} role="group" aria-label="Typed value comparison">{cells.map(cell => {
    const end = cell.text.length - suffix;
    return <div className="me-cell" data-kind={cell.tone} key={cell.tone}><strong>{cell.label}</strong><code>{digits && end > prefix
      ? <>{cell.text.slice(0, prefix)}<mark>{cell.text.slice(prefix, end)}</mark>{cell.text.slice(end)}</> : cell.text}</code><small>{cell.type}</small></div>;
  })}</div>;
}

export function EditBanner({ edit, collection }: { edit: MongoEditing; collection: string }) {
  const { state: s } = edit;
  const receipts = edit.archives(collection);
  const shown = s.review?.collection === collection && s.mode === "browse";
  if ((!shown || !s.review) && !receipts.length) return null;
  return <>{shown && s.review && <div className="me-stage" role="status"><Icon name={s.receipt ? "info" : "edit"}/>
    <strong>{s.receipt ? s.receipt.status === "unknown" ? "Earlier write outcome unknown" : outcomeTitles[s.receipt.status] : "Staged · " + fieldLabel(s.review.field)}</strong>
    {!s.receipt && <button className="text-action" onClick={edit.forget}>Discard</button>}
    <button className="mg-button mg-primary" id="mg-review-change" onClick={edit.show}>{s.receipt ? "View attempt" : "Review change"}</button></div>}
    {receipts.map(attempt => <div className="me-stage" role="status" key={attempt.review!.reviewId}><Icon name="info"/><strong>Earlier write outcome unknown</strong>
      <button className="mg-button" onClick={() => edit.viewAttempt(attempt)}>View attempt</button></div>)}</>;
}

export function MongoEditPane({ edit, fresh }: { edit: MongoEditing; fresh: (id?: string) => void }) {
  const { state: s } = edit, { capture: c, review, receipt, mode } = s;
  const heading = useRef<HTMLHeadingElement>(null), entry = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => {
    if (mode === "edit") { entry.current?.focus(); entry.current?.select(); }
    else heading.current?.focus({ preventScroll: true });
  }, [mode, c?.field.captureId]);
  if (!c || mode === "browse") return null;
  const editing = mode === "edit" || mode === "staging", reviewing = mode === "review", status = receipt?.status;
  const title = editing ? "Edit field" : reviewing ? "Review field change" : mode === "applying" ? "Applying change…"
    : mode === "verifying" ? "Verifying on a fresh session…" : mode === "rebasing" ? "Reading the current document…"
    : mode === "stale" ? "Collection session changed" : mode === "not_sent" ? "Update not sent" : status ? outcomeTitles[status] : "";
  const badge = edit.busy ? "In progress" : editing ? "Draft" : reviewing ? "Staged locally" : status === "unknown" ? "Unconfirmed"
    : status === "applied" ? "Acknowledged" : "Stopped";
  const intro = editing ? "Change the selected field in this document." : mode === "applying" ? "Waiting for MongoDB to acknowledge this reviewed update."
    : mode === "verifying" ? "Reading the same document on an independent session." : mode === "stale" ? "This review belongs to an earlier session. Open a fresh read to stage another change."
    : mode === "not_sent" ? "No update was sent to MongoDB. Open a fresh read to stage and review the change again."
    : status === "applied" ? "MongoDB acknowledged one updated document."
    : status === "conflict" ? "The original guard no longer matched. The guarded update changed no document."
    : status === "denied" ? "MongoDB rejected the update" + (receipt?.code === 13 ? " with server code 13 (Unauthorized)." : ".")
    : status === "rejected" ? "MongoDB rejected the reviewed update" + (receipt?.code == null ? "." : " with server code " + receipt.code + ".")
    : status === "unknown" ? receipt?.code === 64 ? "MongoDB could not confirm the write concern (code 64). The reviewed attempt is locked."
      : "The update acknowledgment could not be confirmed" + (receipt?.code == null ? "." : " (MongoDB code " + receipt.code + ").") + " The reviewed attempt is locked." : "";
  const original = review?.original ?? c.field.original!, field = review?.field ?? c.field.field, target = review?.target ?? c.target;
  const observed = status === "unknown" ? s.observation : receipt?.observation;
  let verification = "";
  if (status === "unknown" && s.observation && s.observation.kind !== "unavailable") {
    const o = s.observation;
    const result = o.kind === "missing_document" ? "The document was absent" : o.kind === "missing_field" ? "The field was absent"
      : o.value === null ? "The " + o.nativeType + " value exceeded the display limit"
      : o.nativeType === "Int64" && o.value === review?.proposed ? "The field matched the staged value"
      : o.nativeType === "Int64" && o.value === original ? "The field matched the original value" : "The field had a different value or BSON type";
    verification = result + " on read-only session " + o.sessionId + ". This observation cannot establish whether the original write occurred.";
  }
  const hint = editing ? "Only this top-level Int64 can change. Staging keeps the update local until you review and apply it."
    : reviewing ? "MongoDB checks the document ID, the field’s Int64 type and its original value. Other fields keep their current contents."
    : status === "applied" ? "Reload the document to inspect the current value and its other BSON fields."
    : status === "conflict" ? "Reload the current document to start a new review. Your proposed value can be kept in the new draft."
    : status === "unknown" && !verification ? "Use a fresh read-only session on the same target to inspect the field. Verification never resends the update." : "";
  const error = editing ? int64Error(s.text, original) : "", showError = !!error && !!s.text && s.text !== original;
  const freshRead = () => edit.fresh(() => fresh(mode === "not_sent" || status === "applied" || status === "unknown" ? c.field.documentId : undefined));
  return <section className="me-flow" aria-labelledby="mg-flow-title" aria-busy={edit.busy}
    onKeyDown={e => { if (e.key === "Escape") { e.stopPropagation(); if (!edit.busy) { e.preventDefault(); edit.back(true); } } }}>
    <div className="me-scroll">
      {!edit.busy && <button className="text-action me-back" onClick={() => edit.back(true)}><Icon name="chevron"/>Back to document</button>}
      <header className="me-heading"><h2 tabIndex={-1} id="mg-flow-title" ref={heading}><Icon name={editing ? "edit" : status && status !== "applied" ? "warning" : "file"}/>{title}</h2>
        <span className="me-status" data-tone={status === "denied" || status === "rejected" ? "error" : badge === "Stopped" || badge === "Unconfirmed" ? "warn" : "info"}>{badge}</span></header>
      {!!intro && <p className="me-intro">{intro}</p>}
      <div className="me-owner"><header><span className="target-tag">{target.environment}</span><strong>{target.connectionName}</strong></header><dl>
        <dt>Database</dt><dd>{target.database}</dd><dt>Collection</dt><dd>{c.collection}</dd>
        <dt>Database user</dt><dd>{(review?.databaseUser ?? c.field.databaseUser) || "No authentication"}</dd><dt>Collection session</dt><dd>{review?.collectionSessionId ?? c.field.collectionSessionId}</dd>
        <dt>_id</dt><dd className="me-id">{c.field.documentId}<span>ObjectId</span></dd></dl></div>
      <div className="me-field-name"><h3>{fieldLabel(field)}</h3><span className="mg-type" data-group="number">Int64</span></div>
      <Comparison original={original} proposed={editing ? undefined : review?.proposed} observed={observed} verified={status === "unknown"}/>
      {editing && <div className="me-input"><label htmlFor="mg-new-int64">New Int64 value</label>
        <input id="mg-new-int64" ref={entry} type="text" autoComplete="off" spellCheck={false} value={s.text} disabled={edit.busy}
          aria-invalid={showError} aria-describedby="mg-number-note" onChange={e => edit.text(e.target.value)} onKeyDown={e => {
            if (e.key === "Enter" && !error) { e.preventDefault(); void edit.stage(); }
          }}/>
        <p role="status" id="mg-number-note" data-error={showError}>{showError ? error : "Signed 64-bit integer. Exact decimal digits are preserved."}</p></div>}
      {hint && <p className="me-condition"><Icon name="shield"/>{hint}</p>}
      {reviewing && c.siblings.length > 0 && <details className="me-preserved" open><summary>Other fields in the captured document</summary><dl>
        {c.siblings.map(sib => <div key={sib.name}><dt>{sib.name} <span className="mg-type">{sib.type}</span></dt><dd>{sib.value}</dd></div>)}</dl></details>}
      {reviewing && <p className="me-wide-note">Update permission will be checked by the server when this change is applied.</p>}
      {(verification || s.message) && <p className="me-outcome-note" role="status">{s.message ?? verification}</p>}
    </div>
    <footer className="me-actions">{editing ? <>
      <button className="mg-button" disabled={edit.busy} onClick={() => edit.back(false)}>Cancel</button>
      <button className="mg-button mg-primary" disabled={!!error || edit.busy} onClick={() => void edit.stage()}><Icon name="check"/>Stage change</button>
    </> : reviewing ? <>
      <button className="text-action left" onClick={edit.forget}>Discard…</button><button className="mg-button" onClick={edit.editStaged}>Edit staged value</button>
      <button className="mg-button mg-primary" {...confirmWrite(edit.apply)}><Icon name="check"/>Apply change</button>
    </> : edit.busy ? null : mode === "not_sent" ? <button className="mg-button mg-primary" onClick={freshRead}><Icon name="refresh"/>Start fresh read</button>
    : mode === "stale" || status === "rejected" || status === "denied" ? <>
      <button className="text-action left" onClick={edit.forget}>Discard…</button><button className="mg-button" onClick={freshRead}>Reopen collection</button>
    </> : status === "applied" ? <button className="mg-button mg-primary" onClick={freshRead}><Icon name="refresh"/>Reload document</button>
    : status === "conflict" ? <><button className="text-action left" onClick={edit.forget}>Discard…</button>
      <button className="mg-button mg-primary" onClick={() => void edit.rebase()}><Icon name="refresh"/>Reload and edit</button></>
    : status === "unknown" ? <>{s.observation && s.observation.kind !== "unavailable" && <button className="mg-button left" onClick={freshRead}>Start fresh read</button>}
      <button className="mg-button mg-primary" onClick={() => void edit.verify()}><Icon name="refresh"/>{s.observation || s.message?.startsWith("The fresh read-only") ? "Verify again" : "Verify on fresh session"}</button></> : null}</footer>
  </section>;
}
