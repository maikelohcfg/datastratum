import { useState } from "react";
import type { TransferDifference, TransferPhase, TransferStatus } from "../../../packages/contracts/src/index";
import { displayValue, label, number } from "./transfer-review";

export const phaseNames: Record<TransferPhase,string> = {
  mapping:"Check column mapping", ready:"Mappings checked", running:"Transferring customers", stopping:"Stopping after the current chunk",
  paused:"Paused at a checkpoint", conflict:"Destination key conflict", unknown:"Chunk outcome needs verification",
  writer_active:"Original writer still active", resumable:"Checkpoint verified", retryable:"Reviewed keys are absent",
  transferred:"Transfer finished", verified:"Customers reconciled", different:"Reconciliation needs review", blocked:"Transfer blocked",
};
export function titleFor(s: TransferStatus) {
  if (s.phase === "verified" || s.phase === "different") return "Transfer verification";
  if (["unknown","writer_active","resumable","retryable"].includes(s.phase)) return "Transfer recovery";
  if (["conflict","paused"].includes(s.phase)) return "Transfer paused";
  if (["transferred","running","stopping"].includes(s.phase)) return "Transfer progress";
  return "Transfer data";
}
function Differences({rows}: {rows: TransferDifference[]}) {
  if (!rows.length) return null;
  return <div className="xf-scroll-table"><table className="xf-proof"><caption>Observed differences</caption>
    <thead><tr>{["Customer key","Column","Reviewed source","Observed destination"].map(c => <th key={c} scope="col">{c}</th>)}</tr></thead>
    <tbody>{rows.map((row,i) => <tr key={i}><td><code>{label(row.key)}</code></td><td><code>{label(row.column)}</code></td>
      <td><code>{displayValue(row.expected)}</code></td><td><code>{displayValue(row.observed)}</code></td></tr>)}</tbody>
  </table></div>;
}
export function Results({s, busy, earlierSource, verify, resume, reset}: {s:TransferStatus; busy:boolean; earlierSource:boolean; verify:()=>void; resume:()=>void; reset:()=>void}) {
  const [details,setDetails] = useState(false);
  const proof = s.proof;
  const uncertainty = s.unknownAttempts > 0 || s.observedRows > 0;
  const heading = s.phase === "verified" ? number(s.rows) + " customers reconciled" :
    s.phase === "unknown" && uncertainty ? "Commit acknowledgement lost" : phaseNames[s.phase];
  const finished = s.phase === "verified" || s.phase === "different";
  const verifyLabels: Partial<Record<TransferPhase,string>> = {unknown:"Check uncertain chunk", writer_active:"Check writer again", transferred:"Reconcile transfer", different:"Check again", conflict:"Check checkpoint", paused:"Check checkpoint"};
  const verifyLabel = verifyLabels[s.phase];
  return <>
    <section className={"xf-notice " + (["verified","resumable"].includes(s.phase) ? "good" : ["unknown","conflict","retryable","different","blocked","writer_active"].includes(s.phase) ? "warn" : "")} aria-live="polite">
      <h2>{heading}</h2>
      {s.message && <p>{s.message}</p>}
      {(s.nativeCode !== null || s.sqlstate !== null) && <p><code>{[s.nativeCode !== null ? "MySQL " + s.nativeCode : null, s.sqlstate ? "SQLSTATE " + s.sqlstate : null].filter(Boolean).join(" · ")}</code></p>}
      <div className="xf-buttons">
        {s.phase === "conflict" && s.conflict && <button className="xf-btn" aria-expanded={details} onClick={()=>setDetails(v=>!v)}>{details?"Hide conflicting row":"Inspect conflicting row"}</button>}
        {verifyLabel && <button className="xf-btn primary" disabled={busy} onClick={verify}>{verifyLabel}</button>}
        {(s.phase === "retryable" || s.phase === "resumable") && <button className="xf-btn primary" disabled={busy || earlierSource} onClick={resume}>{s.phase === "retryable" ? "Review chunk…" : "Review resume…"}</button>}
        {(s.phase === "blocked" || s.phase === "different" || s.phase === "conflict") && <button className="xf-btn" disabled={busy} onClick={reset}>Review new transfer</button>}
      </div>
    </section>
    {details && s.conflict && <Differences rows={[s.conflict]}/>}
    <dl className="xf-stats">{([["Source rows",s.rows],["Acknowledged rows",s.acknowledgedRows],["Observed without reply",s.observedRows]] as const).map(([k,v])=><div key={k}><dt>{k}</dt><dd>{number(v)}</dd></div>)}</dl>
    {uncertainty && <p className="xf-attribution">The original commit acknowledgement remains unknown.</p>}
    {s.chunks > 0 && <><progress aria-label="Transfer progress" max={s.chunks} value={s.completedChunks} className="xf-progress"/>
      <p className="xf-legend">{number(s.completedChunks)} of {number(s.chunks)} chunks completed{s.firstKey !== null && s.lastKey !== null && <> · Key range <code>{label(s.firstKey)}–{label(s.lastKey)}</code></>}</p></>}
    {s.recovery && <section className="xf-panel" aria-label="Uncertain chunk observation">
      <header><h3>Chunk {number(s.recovery.chunk)} · fresh observation</h3></header>
      <div className="xf-scroll-table"><table className="xf-proof"><thead><tr>
        <th scope="col">Reviewed key range</th><th scope="col">Matching</th><th scope="col">Missing</th><th scope="col">Different</th>
      </tr></thead><tbody><tr>
        <td><code>{label(s.recovery.firstKey)}–{label(s.recovery.lastKey)}</code></td><td>{number(s.recovery.matched)}</td>
        <td>{number(s.recovery.missing)}</td><td>{number(s.recovery.different)}</td>
      </tr></tbody></table></div>
    </section>}
    {proof && finished && <section className="xf-panel"><header><h3>Independent comparison</h3></header><div className="xf-scroll-table">
      <table className="xf-proof"><thead><tr><th scope="col">Check</th><th scope="col">PostgreSQL snapshot</th><th scope="col">MySQL readback</th></tr></thead>
        <tbody><tr><th scope="row">Matching rows</th><td>{number(s.rows)}</td><td>{number(proof.matched)}</td></tr>
          <tr><th scope="row">Missing rows</th><td>Expected keys</td><td>{number(proof.missing)}</td></tr>
          <tr><th scope="row">Rows with differing values</th><td>Mapped values</td><td>{number(proof.different)}</td></tr>
          <tr><th scope="row">NULL / empty notes</th><td>{number(proof.sourceNullNotes)} / {number(proof.sourceEmptyNotes)}</td><td>{number(proof.targetNullNotes)} / {number(proof.targetEmptyNotes)}</td></tr>
            <tr><th scope="row">NULL phone numbers</th><td>{number(proof.sourceNullPhones)}</td><td>{number(proof.targetNullPhones)}</td></tr>
            <tr><th scope="row">Destination-only rows</th><td>Outside source keys</td><td>{number(proof.destinationOnly)} · {proof.destinationOnlyUnchanged ? "Unchanged" : "Changed"}</td></tr>
        </tbody></table></div><Differences rows={proof.differences}/></section>}
    {proof && finished && <details className="xf-details"><summary>Key and value fingerprints</summary>
      {s.keyHash && <p>Approved source keys · SHA-256 <code>{s.keyHash}</code></p>}
      {s.manifest && <p>Approved source manifest · SHA-256 <code>{s.manifest}</code></p>}
      {proof.keyHash && <p>Observed keys · SHA-256 <code>{proof.keyHash}</code></p>}
      {proof.valueHash && <p>Observed values · SHA-256 <code>{proof.valueHash}</code></p>}
    </details>}
  </>;
}
