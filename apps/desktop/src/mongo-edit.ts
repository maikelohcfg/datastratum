import { invoke } from "./native";
import { useWindowWork } from "./window-work";
import { useEffect, useRef, useState } from "react";
import type { MongoEditField, MongoEditObservation, MongoEditReceipt, MongoEditReview } from "../../../packages/contracts/src/index";
import type { Target } from "./native";

export function int64Error(value: string, original: string) {
  if (value.length > 20 || !/^(?:0|-?[1-9][0-9]*)$/.test(value)) return "Enter a signed Int64 as decimal digits.";
  const integer = BigInt(value);
  if (integer < -9223372036854775808n || integer > 9223372036854775807n) return "The value is outside the signed 64-bit range.";
  return value === original ? "Enter a value different from the original." : "";
}

export type Sibling = { name: string; type: string; value: string };
export type Capture = { field: MongoEditField; target: Target; collection: string; siblings: Sibling[] };
type Mode = "browse" | "edit" | "staging" | "review" | "applying" | "receipt" | "rebasing" | "verifying" | "stale" | "not_sent";
type Edit = {
  mode: Mode; capture?: Capture; review?: MongoEditReview; text: string;
  receipt?: MongoEditReceipt; observation?: MongoEditObservation; message?: string; obsolete?: boolean;
};
type Confirmation = { title: string; body: string; action: string; proceed: () => void };
const empty: Edit = { mode: "browse", text: "" };

// Keep unresolved attempts discoverable across fresh reads and WebView component remounts.
// The native receipt keeps its original owner. No BSON values go into browser storage.
const attempts = new Map<string, Edit>();
let stagedSession: Edit | undefined;
function discard(review?: MongoEditReview) {
  if (review) void invoke("mongo_edit_discard", { sessionId: review.target.sessionId, reviewId: review.reviewId }).catch(() => {});
}
function sameTarget(a: Target, b: Target) {
  return a.sessionId === b.sessionId && a.connectionId === b.connectionId && a.connectionRevision === b.connectionRevision && a.database === b.database;
}
function mayVerify(active: Target, original: Target) {
  return sameTarget(active, original) || (!active.environmentLaunched && !original.environmentLaunched && active.connectionId === original.connectionId
    && active.connectionRevision === original.connectionRevision && active.database === original.database);
}
function matches(review: MongoEditReview, capture: Capture, value: string) {
  return !!review?.reviewId && sameTarget(review.target, capture.target) && review.collection === capture.collection
    && review.collectionSessionId === capture.field.collectionSessionId && review.field === capture.field.field && review.documentId === capture.field.documentId && review.databaseUser === capture.field.databaseUser
    && review.original === capture.field.original && review.proposed === value;
}
function validReceipt(receipt: MongoEditReceipt | null, review: MongoEditReview): receipt is MongoEditReceipt {
  return !!receipt && receipt.reviewId === review.reviewId && ["applied", "conflict", "denied", "rejected", "unknown"].includes(receipt.status);
}
function safeFault(reason: unknown, fallback: string) {
  if (typeof reason === "object" && reason && "message" in reason && typeof reason.message === "string") return reason.message;
  return fallback;
}
function staleFault(reason: unknown) {
  return !!reason && typeof reason === "object" && "kind" in reason && reason.kind === "stale";
}

export function useMongoEdit(target: Target) {
  const [state, setState] = useState<Edit>(() => {
    const previous = stagedSession?.review;
    if (previous && stagedSession && previous.target.connectionId === target.connectionId && previous.target.database === target.database
      && previous.target.connectionRevision === target.connectionRevision && previous.target.sessionId !== target.sessionId) {
      return { ...stagedSession, mode: "stale", obsolete: true };
    }
    return empty;
  });
  useWindowWork((state.mode === "edit" && state.text !== state.capture?.field.original) ||
    state.mode === "staging" || (!!state.review && state.receipt?.status !== "applied"));
  const [confirmation, setConfirmation] = useState<Confirmation | null>(null);
  const [denied, setDenied] = useState<Set<string>>(() => new Set());
  const current = useRef(state), alive = useRef(true);
  const publish = (next: Edit) => {
    const previous = current.current;
    if (next.review && !next.receipt && !next.obsolete && ["edit", "browse", "review"].includes(next.mode)) stagedSession = next;
    else if (stagedSession?.review === previous.review) stagedSession = undefined;
    current.current = next;
    if (alive.current) setState(next);
  };
  const active = (s: Edit) => alive.current && current.current === s;
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
      const s = current.current;
      if (!s.receipt && s.mode !== "applying") discard(s.review);
    };
  }, []);

  function confirm(title: string, body: string, action: string, proceed: () => void) {
    const owner = current.current;
    setConfirmation({ title, body, action, proceed: () => { setConfirmation(null); if (active(owner)) proceed(); } });
  }
  function drop() {
    const s = current.current;
    if (!s.receipt) discard(s.review);
    publish(empty);
  }
  function beforeLeave(move: () => void) {
    const s = current.current;
    if (["applying", "rebasing", "staging", "verifying"].includes(s.mode)) return;
    if (s.mode === "not_sent") { drop(); move(); return; }
    if (s.receipt?.status === "unknown") { publish({ ...s, mode: "receipt" }); return; }
    if (s.review && s.receipt?.status !== "applied") {
      confirm("Leave this staged edit?", "Changing the document or read clears this local edit and its review.", "Discard and continue", () => { drop(); move(); });
    } else if (s.mode === "edit" && s.text !== s.capture?.field.original) {
      confirm("Discard input?", "The input has not been staged.", "Discard input", () => { drop(); move(); });
    } else { drop(); move(); }
  }
  function start(capture: Capture) {
    if (current.current !== empty || !capture.field.captureId || capture.field.original === null || !sameTarget(capture.target, target)) return;
    publish({ mode: "edit", capture, text: capture.field.original });
  }
  function editStaged() {
    const s = current.current;
    if (s.mode === "review" && s.review && !s.receipt) publish({ ...s, mode: "edit", text: s.review.proposed, message: undefined });
  }
  function back(ask: boolean) {
    const s = current.current;
    if (s.mode === "not_sent") { drop(); return; }
    const restore = () => publish(s.review ? { ...s, mode: "browse", text: s.review.proposed, message: undefined, obsolete: s.obsolete || s.mode === "stale" } : empty);
    if (ask && s.mode === "edit" && s.text !== (s.review?.proposed ?? s.capture?.field.original)) {
      confirm("Discard input?", "The input has not been staged.", "Discard input", restore);
    } else restore();
  }

  async function stage() {
    const s = current.current, c = s.capture;
    if (s.mode !== "edit" || !c?.field.captureId || c.field.original === null || int64Error(s.text, c.field.original)) return;
    const pending: Edit = { ...s, mode: "staging" };
    publish(pending);
    try {
      const review = await invoke<MongoEditReview>("mongo_edit_stage", { sessionId: c.target.sessionId, captureId: c.field.captureId, value: s.text });
      if (!active(pending)) { if (matches(review, c, s.text)) discard(review); return; }
      if (!matches(review, c, s.text)) { publish({ ...s, mode: "stale", message: "The native review does not match the selected field and target." }); return; }
      if (s.review?.reviewId !== review.reviewId) discard(s.review);
      publish({ ...s, review, mode: "browse", message: undefined });
    } catch (reason) {
      if (active(pending)) publish({ ...s, mode: staleFault(reason) ? "stale" : "edit", message: safeFault(reason, "The field change could not be staged. Review the current collection read.") });
    }
  }
  function refused(reason: unknown, s: Edit, pending: Edit) {
    if (!s.review || !reason || typeof reason !== "object" || !("kind" in reason) || reason.kind !== "not_dispatched") return false;
    attempts.delete(s.review.reviewId);
    discard(s.review);
    if (active(pending)) publish({ ...s, mode: "not_sent", obsolete: true, receipt: undefined, observation: undefined,
      message: safeFault(reason, "The native service stopped before sending the update.") });
    return true;
  }
  async function apply() {
    const s = current.current, review = s.review;
    if (s.mode !== "review" || !review || s.receipt || s.obsolete || !sameTarget(review.target, target)) return;
    const pending: Edit = { ...s, mode: "applying" }, args = { sessionId: target.sessionId, reviewId: review.reviewId };
    const uncertain: MongoEditReceipt = { reviewId: review.reviewId, status: "unknown", code: null, observation: null };
    const lost: Edit = { ...s, mode: "receipt", receipt: uncertain, message: "The native write receipt could not be confirmed. The reviewed attempt is locked." };
    attempts.set(review.reviewId, lost);
    publish(pending);
    let receipt: MongoEditReceipt | null = null;
    let stale = false;
    try { receipt = await invoke<MongoEditReceipt>("mongo_edit_apply", args); }
    catch (reason) {
      if (refused(reason, s, pending)) return;
      stale = staleFault(reason);
    }
    if (!validReceipt(receipt, review)) {
      try { receipt = await invoke<MongoEditReceipt | null>("mongo_edit_receipt", args); }
      catch (reason) { if (refused(reason, s, pending)) return; stale = false; }
    }
    if (!validReceipt(receipt, review) && stale && receipt === null) {
      attempts.delete(review.reviewId);
      if (active(pending)) publish({ ...s, mode: "stale" });
      return;
    }
    const next: Edit = validReceipt(receipt, review) ? { ...s, mode: "receipt", receipt, message: undefined } : lost;
    if (next.receipt?.status === "unknown") attempts.set(review.reviewId, next);
    else attempts.delete(review.reviewId);
    if (!active(pending)) return;
    if (receipt?.status === "denied" && receipt.code === 13) setDenied(old => new Set([...old, review.collection]));
    publish(next);
  }
  async function rebase() {
    const s = current.current, review = s.review, c = s.capture;
    if (s.mode !== "receipt" || !c || !review || s.receipt?.status !== "conflict" || !sameTarget(review.target, target)) return;
    const pending: Edit = { ...s, mode: "rebasing" };
    publish(pending);
    try {
      const field = await invoke<MongoEditField>("mongo_edit_rebase", { sessionId: target.sessionId, reviewId: review.reviewId });
      if (!active(pending)) return;
      if (!field?.captureId || field.original === null || field.documentId !== review.documentId || field.field !== review.field || field.collectionSessionId !== review.collectionSessionId
        || field.databaseUser !== review.databaseUser) {
        publish({ ...s, mode: "receipt", message: field?.reason || "This field is unavailable for a guarded Int64 edit." }); return;
      }
      publish({ mode: "edit", capture: { ...c, field, siblings: [] }, text: review.proposed, message: "Reloaded current field. Stage and review this value again." });
    } catch (reason) {
      if (active(pending)) publish({ ...s, mode: staleFault(reason) ? "stale" : "receipt", message: safeFault(reason, "The current field could not be read. The original review remains closed.") });
    }
  }
  async function verify() {
    const s = current.current, review = s.review;
    if (s.mode !== "receipt" || s.receipt?.status !== "unknown" || !review || !mayVerify(target, review.target)) return;
    const pending: Edit = { ...s, mode: "verifying" };
    publish(pending);
    const args = { sessionId: target.sessionId, reviewId: review.reviewId };
    let nativeReceipt: MongoEditReceipt | null = null;
    try {
      nativeReceipt = await invoke<MongoEditReceipt | null>("mongo_edit_receipt", args);
    } catch (reason) { if (refused(reason, s, pending)) return; }
    if (validReceipt(nativeReceipt, review) && nativeReceipt.status !== "unknown") {
      attempts.delete(review.reviewId);
      if (active(pending)) {
        if (nativeReceipt.status === "denied" && nativeReceipt.code === 13 && sameTarget(target, review.target)) setDenied(old => new Set([...old, review.collection]));
        publish({ ...s, mode: "receipt", receipt: nativeReceipt, observation: undefined, message: undefined });
      }
      return;
    }
    let response: MongoEditObservation | undefined;
    try {
      response = await invoke<MongoEditObservation>("mongo_edit_verify", args);
      if (!response?.sessionId || response.sessionId === target.sessionId || response.sessionId === review.target.sessionId || response.sessionId === review.collectionSessionId
        || !["value", "missing_document", "missing_field", "unavailable"].includes(response.kind)
        || (response.kind === "value" && ((response.value !== null && typeof response.value !== "string") || typeof response.nativeType !== "string"))) response = undefined;
    } catch { /* A failed read leaves the original write unresolved. */ }
    const next: Edit = { ...s, mode: "receipt", observation: response, message: response && response.kind !== "unavailable"
      ? undefined : "The fresh read-only session could not verify this target. The write outcome remains unknown." };
    attempts.set(review.reviewId, next);
    if (active(pending)) publish(next);
  }
  const text = (value: string) => { const s = current.current; if (s.mode === "edit") publish({ ...s, text: value, message: undefined }); };
  const show = () => {
    const s = current.current;
    if (s.mode === "browse" && s.review) publish({ ...s, mode: s.receipt ? "receipt" : !s.obsolete && sameTarget(s.review.target, target) ? "review" : "stale" });
  };
  const forget = () => {
    const s = current.current;
    if (s.receipt?.status !== "unknown") confirm("Discard staged change?", "Discard the local edit to " + (s.review?.field ?? s.capture?.field.field ?? "this field") + ".", "Discard change", drop);
  };
  function fresh(move: () => void) {
    const s = current.current;
    if (s.mode === "not_sent") { drop(); move(); return; }
    if (s.mode === "receipt" && (s.receipt?.status === "applied" || (s.receipt?.status === "unknown" && s.observation && s.observation.kind !== "unavailable"))) {
      publish(empty); move(); return;
    }
    confirm("Reopen collection?", "A fresh read clears this local review.", "Reopen collection", () => { drop(); move(); });
  }
  function archives(collection: string) {
    return [...attempts.values()].filter(s => s.review && s.review.reviewId !== state.review?.reviewId && mayVerify(target, s.review.target) && s.review.collection === collection);
  }
  function invalidate() {
    const s = current.current;
    setConfirmation(null);
    if (s.receipt || s.mode === "applying" || s.mode === "verifying") return;
    if (s.capture || s.review) { discard(s.review); publish({ ...s, mode: "stale" }); }
  }
  const applied = state.receipt?.status === "applied" && state.review && sameTarget(state.review.target, target)
    ? state.review : undefined;
  return { state, applied, start, text, stage, show, editStaged, apply, rebase, verify, back, fresh, forget, beforeLeave, invalidate,
    confirmation, keep: () => setConfirmation(null), denied, archives, viewAttempt: (s: Edit) => beforeLeave(() => publish(s)),
    openProfile: (open: () => void) => {
      if (current.current.mode !== "verifying" && current.current.receipt?.status === "unknown") open();
      else beforeLeave(open);
    },
    busy: ["applying", "rebasing", "staging", "verifying"].includes(state.mode) };
}

export type MongoEditing = ReturnType<typeof useMongoEdit>;
