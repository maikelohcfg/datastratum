import { useState } from "react";
import type { MongoValidatorCapture, MongoValidatorReceipt, MongoValidatorReview } from "../../../packages/contracts/src/index";
import { invoke, type Target } from "./native";
import type { ValidatorRecovery } from "./grid-recovery";
import { confirmWrite, GridDialog, UncertainWrites, useNativeGridReview } from "./nosql-grid-controls";
import { readError } from "./mongo-read";

function pretty(json: string) {
  try { return JSON.stringify(JSON.parse(json), null, 2); }
  catch { return json; }
}

export function MongoValidator({ target, collection, refresh, recovery }: { recovery: ValidatorRecovery; target: Target; collection: string; refresh: () => void }) {
  const [capture, setCapture] = useState<MongoValidatorCapture | null>(null);
  const [draft, setDraft] = useState("");
  const [loading, setLoading] = useState(false);
  const [fault, setFault] = useState("");
  const grid = useNativeGridReview<MongoValidatorReview, MongoValidatorReceipt>(
    "mongo_validator", target.sessionId, reason => reason instanceof Error ? reason.message : readError(reason).message,
    recovery, collection, review => ({ reviewId: review.reviewId, status: "unknown", code: null }));
  async function open() {
    setLoading(true);
    setFault("");
    try {
      const current = await invoke<MongoValidatorCapture>("mongo_validator_read", { sessionId: target.sessionId, collection });
      if (current?.collection !== collection || !current?.captureId) throw new Error("The native validator belongs to a different collection.");
      setCapture(current);
      setDraft(pretty(current.validator));
    } catch (error) { setFault(error instanceof Error ? error.message : readError(error).message); }
    finally { setLoading(false); }
  }
  const label = target.database + " / " + collection;
  const { review, receipt, observations } = grid;
  function closeReview() {
    if (receipt) setCapture(null);
    void grid.dismiss();
    if (receipt?.status === "applied") refresh();
  }
  return <div className="mongo-validator-control">
    <button className="mg-button" disabled={loading} onClick={() => void open()}>Open collection validator…</button>
    <UncertainWrites grid={grid} label="View uncertain validator write"/>
    {fault && <p role="alert">{fault}</p>}
    {capture && !review && <GridDialog title="Collection validator" target={label} busy={grid.busy} close={() => setCapture(null)} footer={<>
      <button className="mg-button" disabled={grid.busy} onClick={() => setCapture(null)}>Close</button>
      {capture.editable && <button className="mg-button mg-primary" disabled={grid.busy || draft.trim() === pretty(capture.validator).trim()}
        onClick={() => void grid.stage({ captureId: capture.captureId, proposed: draft })}>Review validator change</button>}
    </>}>
      <p>Validation level {capture.validationLevel} · Action {capture.validationAction}</p>
      <label>Native validator <textarea rows={10} value={draft} maxLength={16384} spellCheck={false}
        readOnly={!capture.editable} disabled={grid.busy} onChange={event => setDraft(event.target.value)}/></label>
      {capture.editable ? <p>Enter a <code>$jsonSchema</code> object or <code>{'{}'}</code> to remove the validator.</p>
        : <p>The existing validator uses a form outside the JSON Schema editor.</p>}
      {grid.error && <p role="alert">{grid.error}</p>}
    </GridDialog>}
    {review && <GridDialog title={receipt ? "Validator change receipt" : "Review validator change"} target={label} busy={grid.busy}
      close={closeReview}
      footer={<>
        <button className="mg-button" disabled={grid.busy} onClick={closeReview}>
          {receipt ? "Close" : "Back to draft"}</button>
        {!receipt && <button className="mg-button mg-primary" disabled={grid.busy} {...confirmWrite(grid.apply)}>Apply validator</button>}
        {receipt?.status === "unknown" && !observations.length &&
          <button className="mg-button" disabled={grid.busy} onClick={() => void grid.verify()}>{grid.missing ? "Check for receipt" : "Verify live validator"}</button>}
      </>}>
      <p>Validation level {review.original.validationLevel} · Action {review.original.validationAction}</p>
      <div><strong>Original</strong><pre>{pretty(review.original.validator)}</pre></div>
      <div><strong>Proposed</strong><pre>{pretty(review.proposed)}</pre></div>
      {!receipt && <><p>{review.existingInvalidDocument === null ? "The server could not complete the check for existing invalid documents."
        : review.existingInvalidDocument ? "The server found an existing document that fails the proposed rule."
          : "The server found no existing document that fails the proposed rule."}</p>
        <p>Apply checks the current validator and native collection ID before dispatch. A concurrent schema change can still occur after that check.</p></>}
      {grid.missing && <p role="status">Native receipt unavailable for review <code>{review.reviewId}</code>. Check it without resubmitting.</p>}
      {receipt && <p role="status">{receipt.status === "unknown" ? "Outcome unknown" : receipt.status}{receipt.code != null && " · MongoDB code " + receipt.code}</p>}
      {!!observations.length && <p>Recorded at verification time. The original write outcome is still unknown.</p>}
      {observations.map(text => <p key={text}>{text}</p>)}
      {grid.error && <p role="alert">{grid.error}</p>}
    </GridDialog>}
  </div>;
}
