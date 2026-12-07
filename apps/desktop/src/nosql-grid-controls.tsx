import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { invoke, type Target } from "./native";
import "./nosql-grid.css";

type Review = { reviewId: string; target: Target };
type Receipt = { reviewId: string };

export function useNativeGridReview<R extends Review, S extends Receipt>(
  family: "mongo" | "key" | "mongo_validator", sessionId: string, explain: (reason: unknown) => string,
) {
  const endpoint = family === "mongo_validator" ? family : family + "_grid";
  const [review, setReview] = useState<R | null>(null);
  const [receipt, setReceipt] = useState<S | null>(null);
  const [observations, setObservations] = useState<string[]>([]);
  const [archive, setArchive] = useState<{ review: R; receipt: S } | null>(null);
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
    return run(async () => {
      const result = await invoke<R>(endpoint + "_stage", { ...args, sessionId });
      if (!result?.reviewId || result.target?.sessionId !== sessionId) throw new Error("The review does not match this session.");
      if (mounted.current) { setReview(result); setReceipt(null); setObservations([]); }
      else void invoke(endpoint + "_discard", { sessionId, reviewId: result.reviewId }).catch(() => {});
    });
  }
  const apply = () => review && run(async () => {
    const result = await invoke<S>(endpoint + "_apply", { sessionId: review.target.sessionId, reviewId: review.reviewId });
    if (result?.reviewId !== review.reviewId) throw new Error("The receipt does not match the review.");
    if (mounted.current) setReceipt(result);
  });
  const verify = () => review && run(async () => {
    const result = await invoke<string[]>(endpoint + "_verify", { sessionId, reviewId: review.reviewId });
    if (mounted.current) setObservations(result);
  });
  const dismiss = async (preserve = false) => {
    if (!review || pending.current) return;
    if (preserve && receipt) setArchive({ review, receipt });
    if (!receipt) await run(async () => {
      await invoke(endpoint + "_discard", { sessionId: review.target.sessionId, reviewId: review.reviewId });
    });
    if (mounted.current) { setReview(null); setReceipt(null); setObservations([]); }
  };
  function recall() {
    if (!archive || review || pending.current) return;
    setReview(archive.review); setReceipt(archive.receipt); setArchive(null);
  }
  return { review, receipt, observations, busy, error, stage, apply, verify, dismiss, archive, recall };
}

export function GridDialog({ title, target, busy, close, children, footer }: {
  title: string; target?: string; busy?: boolean; close: () => void; children: ReactNode; footer: ReactNode;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const sheet = dialog.current!, previous = document.activeElement;
    sheet.showModal();
    return () => { sheet.close(); if (previous instanceof HTMLElement && previous.isConnected) previous.focus(); };
  }, []);
  return <dialog className="nosql-grid-dialog" ref={dialog} aria-label={title} onCancel={event => { event.preventDefault(); if (!busy) close(); }}>
    <header><h2>{title}</h2>{target && <p>{target}</p>}</header>
    <div className="nosql-grid-dialog-body">{children}</div>
    <footer>{footer}</footer>
  </dialog>;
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
