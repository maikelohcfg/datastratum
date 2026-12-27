import type { GuideTopic } from "./context-help";
import { useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";
import { useWindowWork } from "./window-work";
import { invoke, type Target } from "./native";
import type { GridRecovery } from "./grid-recovery";
import "./nosql-grid.css";

type Review = { reviewId: string; target: Target };
type Receipt = { reviewId: string; status?: string; results?: { status: string | null }[] };

export function useNativeGridReview<R extends Review, S extends Receipt>(
  family: "mongo" | "key" | "mongo_validator", sessionId: string, explain: (reason: unknown) => string,
  recovery: GridRecovery<R, S>, scope: string | null, unknownReceipt: (review: R) => S,
) {
  const endpoint = family === "mongo_validator" ? family : family + "_grid";
  const [review, setReview] = useState<R | null>(null);
  const [receipt, setReceipt] = useState<S | null>(null);
  const [observations, setObservations] = useState<string[]>([]);
  const archives = recovery.entries.filter(item => (scope === null || item.scope === scope)
    && (family === "key" || item.review.target.sessionId === sessionId));
  const missing = archives.some(item => item.review.reviewId === review?.reviewId && item.missing);
  const [busy, setBusy] = useState(false), [error, setError] = useState("");
  const mounted = useRef(true), pending = useRef(false);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  async function run(work: () => Promise<void>) {
    if (pending.current || !mounted.current) return false;
    pending.current = true;
    setBusy(true);
    setError("");
    try { await work(); return true; }
    catch (reason) { if (mounted.current) setError(explain(reason)); return false; }
    finally { pending.current = false; if (mounted.current) setBusy(false); }
  }
  async function stage(args: Record<string, unknown>) {
    if (review) return false;
    if (archives.some(item => item.missing)) {
      setError("Check the missing write receipt before preparing another change.");
      return false;
    }
    return run(async () => {
      const result = await invoke<R>(endpoint + "_stage", { ...args, sessionId });
      if (!result?.reviewId || result.target?.sessionId !== sessionId) throw new Error("The review does not match this session.");
      if (mounted.current) { setReview(result); setReceipt(null); setObservations([]); }
      else void invoke(endpoint + "_discard", { sessionId, reviewId: result.reviewId }).catch(() => {});
    });
  }
  function valid(value: S | null, id: string): value is S {
    if (!value || value.reviewId !== id) return false;
    const common = ["applied", "conflict", "denied", "rejected", "unknown"];
    if (family === "mongo") return Array.isArray(value.results) && value.results.length > 0
      && value.results.every(r => r && (r.status === null || common.includes(r.status)));
    return !!value.status && (common.includes(value.status) || family === "key"
      && ["missing", "type_changed", "watched", "session_lost"].includes(value.status));
  }
  function record(change: R, result: S, absent: boolean) {
    const uncertain = absent || result.status === "unknown" || result.results?.some(item => item.status === "unknown");
    recovery.update(change.reviewId, uncertain ? { scope: scope ?? "", review: change, receipt: result, missing: absent } : undefined);
    if (mounted.current) setReceipt(result);
  }
  const apply = () => review && !receipt && !missing && review.target.sessionId === sessionId && run(async () => {
    const args = { sessionId, reviewId: review.reviewId };
    // Keep the identity before dispatch. An IPC failure cannot tell us
    // whether the write reached the database. Only query the receipt.
    const lost = unknownReceipt(review);
    recovery.update(review.reviewId, { scope: scope ?? "", review, receipt: lost, missing: true });
    let result = await invoke<S>(endpoint + "_apply", args).catch(() => null);
    if (!valid(result, review.reviewId)) {
      result = await invoke<S | null>(endpoint + "_receipt", args).catch(() => null);
    }
    if (valid(result, review.reviewId)) record(review, result, false);
    else record(review, lost, true);
  });
  const verify = () => review && receipt && !observations.length && (family === "key" || review.target.sessionId === sessionId) && run(async () => {
    if (missing) {
      const result = await invoke<S | null>(endpoint + "_receipt", { sessionId, reviewId: review.reviewId });
      if (!valid(result, review.reviewId)) throw new Error("No receipt available. Check the target independently before attempting another write.");
      record(review, result, false);
      return;
    }
    const result = await invoke<string[]>(endpoint + "_verify", { sessionId, reviewId: review.reviewId });
    if (!Array.isArray(result) || !result.length || result.some(item => typeof item !== "string")) {
      throw new Error("Verification returned no usable observations.");
    }
    recovery.update(review.reviewId);
    if (mounted.current) setObservations(result);
  });
  const dismiss = async () => {
    if (!review || pending.current) return;
    if (!receipt) await run(async () => {
      await invoke(endpoint + "_discard", { sessionId: review.target.sessionId, reviewId: review.reviewId });
    });
    if (mounted.current) { setReview(null); setReceipt(null); setObservations([]); }
  };
  function recall(id: string) {
    const archive = archives.find(item => item.review.reviewId === id);
    if (!archive || review || pending.current) return;
    setReview(archive.review); setReceipt(archive.receipt); setObservations([]); setError("");
  }
  return { review, receipt, observations, busy, error, stage, apply, verify, dismiss, archives, recall, missing };
}

export function UncertainWrites({ grid, label, keys }: {
  grid: { archives: { review: Review }[]; recall: (id: string) => void; busy: boolean; review: Review | null };
  label: string; keys?: boolean;
}) {
  return <>{grid.archives.map(({ review }, index) => <button key={review.reviewId}
    className={keys ? "ks-badge" : "mg-button"} data-warning={keys || undefined}
    disabled={grid.busy || !!grid.review} onClick={() => grid.recall(review.reviewId)}>
    {label}{grid.archives.length > 1 ? " " + (index + 1) + " of " + grid.archives.length : ""}
  </button>)}</>;
}

// The review button and the confirmation button can occupy the same
// screen position. Require a fresh click or keypress in the new dialog.
export function confirmWrite(apply: () => unknown) {
  return {
    onClick: (event: React.MouseEvent<HTMLButtonElement>) => { if (event.detail < 2) void apply(); },
    onKeyDown: (event: React.KeyboardEvent<HTMLButtonElement>) => {
      if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault();
    },
  };
}

export function GridDialog({ title, guide, target, busy, close, children, footer }: {
  title: string; guide?: GuideTopic; target?: string; busy?: boolean; close: () => void; children: ReactNode; footer: ReactNode;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const sheet = dialog.current!, previous = document.activeElement;
    sheet.showModal();
    return () => { sheet.close(); if (previous instanceof HTMLElement && previous.isConnected) previous.focus(); };
  }, []);
  return <dialog data-guide={guide} className="nosql-grid-dialog" ref={dialog} aria-label={title} onCancel={event => { event.preventDefault(); if (!busy) close(); }}>
    <header><h2>{title}</h2>{target && <p>{target}</p>}</header>
    <div className="nosql-grid-dialog-body">{children}</div>
    <footer>{footer}</footer>
  </dialog>;
}

export type GridDraftGuard = RefObject<((proceed: () => void, onKeep?: () => void) => void) | null>;

export function useGridDraftGuard(hasDraft: boolean, discard: () => void, guard?: GridDraftGuard) {
  useWindowWork(hasDraft);
  const [leave, setLeave] = useState<{ proceed: () => void; onKeep?: () => void } | null>(null);
  function beforeLeave(proceed: () => void, onKeep?: () => void) {
    if (hasDraft) setLeave({ proceed, onKeep });
    else proceed();
  }
  useLayoutEffect(() => {
    if (!guard) return;
    guard.current = beforeLeave;
    return () => { guard.current = null; };
  });
  const keep = () => { setLeave(null); leave?.onKeep?.(); };
  const confirmation = leave && createPortal(<GridDialog title="Discard grid edits?" close={keep} footer={<>
    <button type="button" className="nosql-grid-button" onClick={keep}>Keep editing</button>
    <button type="button" className="nosql-grid-button" onClick={() => { setLeave(null); discard(); leave.proceed(); }}>Discard and continue</button>
  </>}>
    <p>Continuing clears the local drafts on this page. Changes already made on the server will remain.</p>
  </GridDialog>, document.body);
  return { beforeLeave, confirmation };
}

export function PageCheckbox({ label, checked, mixed, disabled, change }: {
  label: string; checked: boolean; mixed?: boolean; disabled?: boolean; change: (extend: boolean) => void;
}) {
  const ref = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => { if (ref.current) ref.current.indeterminate = !!mixed; }, [mixed, checked]);
  return <input type="checkbox" ref={ref} aria-label={label} checked={checked} disabled={disabled} onChange={event => {
    const native = event.nativeEvent;
    change(native instanceof MouseEvent && native.shiftKey);
  }}/>;
}

export function VerificationNotice({ observations, error, missing }: { observations: string[]; error: string; missing?: string }) {
  const notice = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    // A long review may leave the operator at its end when the receipt arrives.
    const dialog = notice.current?.closest("dialog");
    if (dialog) dialog.scrollTop = 0;
  }, [observations, error]);
  return <div ref={notice} className="nosql-verification" role="status">
    {missing && <p>Native receipt unavailable. Check review <code>{missing}</code> without resubmitting.</p>}
    <strong>{observations.length ? "Verification result" : "Check the data before trying again"}</strong>
    <p>{observations.length
      ? "This records what the server returned at verification time. The original write outcome is still unknown."
      : missing ? "The change may have been applied. Check for a receipt before making another change."
      : "The server may have made the change. Use Verify to check the current data without repeating the write."}</p>
    {observations.map((text, index) => <p key={index}>{text}</p>)}
    {error && <p>{error}</p>}
  </div>;
}
