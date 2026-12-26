import { invoke } from "./native";
import { useLayoutEffect, useRef, useState } from "react";
import type { KeyEditObservation, KeyEditReceipt, KeyEditReview, KeyInspection } from "../../../packages/contracts/src/index";
import { boundedBytes, replacementBytes, sameBytes, type ByteFormat } from "./key-bytes";
import { sameKeySource, validKeyEvidence, type KeyRead } from "./key-read";
import type { Target } from "./native";

export type KeyCapture = { id: string; key: number[]; original: number[]; target: Target; row?: KeyInspection };
type Phase = "edit" | "staged" | "review" | "result" | "lost" | "inspected";
type Pending = "stage" | "apply" | "verify" | "refresh";
type Problem = { title: string; text: string };
type EntryInput = {format:ByteFormat; text:string; empty:boolean};
export type StringEdit = { phase: Phase; source: KeyCapture; proposal: number[]; review?: KeyEditReview; receipt?: KeyEditReceipt;
  fresh?: KeyEditObservation; observer?: Target; problem?: Problem; busy?: Pending; fromStaged?: boolean; uncertainBridge?: boolean;
  independentlyObserved?:boolean; returnTo?: StringEdit; input?:EntryInput; inline?: boolean };
type Confirmation = { title: string; text: string; keep: string; action: string; proceed: () => void };
const unresolved = new Map<string, StringEdit>();
const statuses = ["applied","conflict","missing","type_changed","watched","denied","rejected","session_lost","unknown"];
const sameSession = (a: Target, b: Target) => a.sessionId === b.sessionId && sameKeySource(a,b);
function validReview(r: KeyEditReview, c: KeyCapture, proposal: number[]) {
  return !!r?.reviewId && r.captureId === c.id && r.sessionId === c.target.sessionId && !!r.target && sameSession(c.target,r.target)
    && c.target.engine === r.target.engine && c.target.environment === r.target.environment && c.target.connectionName === r.target.connectionName
    && typeof r.verifiedTls === "boolean" && boundedBytes(r.key) && sameBytes(r.key,c.key) && boundedBytes(r.original) && sameBytes(r.original,c.original)
    && boundedBytes(r.proposed) && sameBytes(r.proposed,proposal);
}
function validReceipt(r: KeyEditReceipt | null, review: KeyEditReview): r is KeyEditReceipt {
  return !!r && r.reviewId === review.reviewId && r.sessionId === review.sessionId && statuses.includes(r.status)
    && (r.code === null || typeof r.code === "string") && (r.command === null || typeof r.command === "string");
}
function diagnostic(reason: unknown, fallback: string): Problem {
  const error = reason && typeof reason === "object" ? reason as { code?: string; message?: string; kind?: string } : {};
  const code = typeof error.code === "string" ? error.code : null;
  const title = code === "IDENTITY_CHANGED" ? "Server identity changed" : code === "NOPERM" ? "Verification denied · NOPERM" : fallback;
  return { title, text: typeof error.message === "string" ? error.message : "The native result could not be confirmed." };
}
function discard(review?: KeyEditReview) {
  if (review) void invoke("key_edit_discard",{ sessionId:review.sessionId, reviewId:review.reviewId }).catch(() => {});
}
function uncertain(s: StringEdit): StringEdit {
  const r = s.review!;
  return { ...s, phase:"result", busy:undefined, uncertainBridge:true, receipt:{reviewId:r.reviewId, sessionId:r.sessionId,status:"unknown",code:null,command:null} };
}
function unresolvedHere(target: Target) {
  return [...unresolved.values()].filter(s => sameKeySource(s.source.target,target));
}
export function useKeyEdit(target: Target, read: KeyRead, gridPending: (key: number[]) => boolean) {
  const [view,setView] = useState<StringEdit | null>(() => unresolvedHere(target).at(-1) ?? null);
  const [confirmation,setConfirmation] = useState<Confirmation | null>(null);
  const current = useRef(view), mounted = useRef(true), retired = useRef(new Set<string>());
  const activeTarget = useRef(target); activeTarget.current = target;
  const entry = useRef<{id:string;input:EntryInput} | null>(null), recoverable = useRef<StringEdit | null>(null);
  function publish(next: StringEdit | null) {
    current.current = next;
    if (mounted.current) setView(next);
  }
  const active = (s: StringEdit) => mounted.current && current.current === s;
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; const s = current.current; if (!s?.receipt && s?.busy !== "apply") discard(s?.review); };
  }, []);
  useLayoutEffect(() => {
    const s = current.current;
    if (!s || !sameKeySource(s.source.target,target) || s.phase === "result" || s.phase === "lost" || s.busy === "apply" || s.busy === "refresh") return;
    if (read.ended || !sameSession(s.source.target,target)) {
      const input = !s.review && s.phase === "edit" && entry.current?.id === s.source.id ? entry.current.input : undefined;
      const proposal = input && replacementBytes(input.text,input.format,input.empty).bytes;
      setConfirmation(null); publish({ ...s,phase:"lost",proposal:proposal ?? s.proposal,input,busy:undefined,problem:undefined });
    }
  }, [target,read.ended]);
  function remember(id:string, input:EntryInput) { entry.current={id,input}; }
  function blockReason(r: Pick<KeyInspection,"keyType"|"value"|"ttl"|"captureId"|"editDenied"|"editCaptureError">, key:number[]) {
    if (r.editDenied) return "The current ACL account is known to lack string write permission.";
    if (r.editCaptureError) return r.editCaptureError;
    if (r.keyType.kind === "error") return "A native string type could not be confirmed.";
    if (r.keyType.value !== "string") return r.keyType.value === "none" ? "The key is missing." : "Editing is available for existing string values.";
    if (r.value.kind !== "bytes") return "The complete original bytes could not be read.";
    if (r.value.more) return "The original value exceeds the 4 KiB edit limit.";
    if (gridPending(key) || unresolvedHere(target).some(s => !s.independentlyObserved && sameBytes(key,s.source.key))) {
      return "Verify the earlier uncertain change in a fresh session before editing this key again.";
    }
    if (typeof r.captureId !== "string" || !r.captureId || retired.current.has(r.captureId) || read.ended) return "Inspect again to capture this key’s current bytes.";
    return "";
  }
  function start(r: KeyInspection, key: number[]) {
    if (current.current || blockReason(r,key) || !r.captureId || r.value.kind !== "bytes" || r.sessionId !== target.sessionId) return;
    const source = { id:r.captureId,key,original:r.value.bytes,target,row:r };
    const previous = recoverable.current;
    if (previous && sameKeySource(previous.source.target,target) && sameBytes(previous.source.key,key)) {
      recoverable.current=null; publish({phase:"edit",source,proposal:previous.proposal,input:previous.input});
    } else publish({ phase:"edit",source,proposal:source.original });
  }
  // A normal selection is a read. Start protecting the draft only once the value changes.
  function typeInPlace(r: KeyInspection, key: number[], text: string) {
    let s = current.current;
    if (!s) {
      start(r, key);
      s = current.current;
      if (!s || s.input) return; // A recovered draft takes precedence over a new edit.
    } else if (!s.inline) return;
    if (s.busy || s.phase !== "edit" || s.source.id !== r.captureId || !sameSession(s.source.target, target)) return;
    const input: EntryInput = { format:"UTF-8", text, empty:false };
    remember(s.source.id, input);
    const value = replacementBytes(text, "UTF-8", false);
    if (value.bytes && sameBytes(s.source.original, value.bytes)) { publish(null); return; }
    publish({ ...s, inline:true, input, problem:undefined });
  }
  function fullEditor() {
    const s = current.current;
    if (s?.inline && !s.busy && s.phase === "edit") publish({ ...s, inline:false });
  }
  function drop() {
    const s = current.current;
    if (!s?.receipt) discard(s?.review);
    setConfirmation(null); publish(null);
  }
  function ask(title: string, text: string, keep: string, action: string, then: () => void) {
    const s = current.current;
    setConfirmation({title,text,keep,action,proceed:() => { setConfirmation(null); if (current.current === s) { drop(); then(); } }});
  }
  function beforeLeave(fn: () => void, profile = false) {
    const s = current.current;
    if (s?.busy) return;
    if (s?.receipt?.status === "unknown") { if (!profile) publish(null); fn(); return; }
    if (s && (s.phase !== "inspected" && s.receipt?.status !== "applied")) {
      ask("Leave this key?","Leaving discards the local edit and its review.","Keep editing","Discard and leave",fn);
    } else { drop(); fn(); }
  }
  function recall(reviewId: string) {
    const archived = unresolved.get(reviewId);
    if (archived && sameKeySource(archived.source.target,target)) beforeLeave(() => publish(archived));
  }
  function forget() {
    const s = current.current;
    if (s && !s.busy && s.receipt?.status !== "unknown") ask("Discard this change?","The staged replacement will be removed from this workspace.","Keep change","Discard change",() => {});
  }
  function form() {
    const s = current.current;
    if (!s || s.busy || s.receipt || (s.phase !== "staged" && s.phase !== "review")) return;
    // Direct review creates a temporary native proposal. Only an explicit stage survives Cancel.
    if (!s.fromStaged) discard(s.review);
    publish({ ...s,phase:"edit",review:s.fromStaged ? s.review : undefined,problem:undefined });
  }
  function cancel() {
    const s = current.current;
    if (s?.busy) return;
    if (s?.phase === "review" && !s.fromStaged) { form(); return; }
    if (s?.phase === "review" || s?.phase === "edit" && s.fromStaged) publish({ ...s,phase:"staged",problem:undefined });
    else if (s?.phase === "edit") { if (s.returnTo) publish(s.returnTo); else drop(); }
  }
  async function stage(proposal: number[], openReview = false) {
    const s = current.current;
    if (s?.phase !== "edit" || s.busy || read.ended || !sameSession(s.source.target,target) || !boundedBytes(proposal) || sameBytes(proposal,s.source.original)) return;
    const pending: StringEdit = { ...s,busy:"stage",problem:undefined }; publish(pending);
    try {
      const r = await invoke<KeyEditReview>("key_edit_stage",{sessionId:target.sessionId,captureId:s.source.id,proposed:proposal});
      if (!validReview(r,s.source,proposal)) throw Error();
      if (!active(pending)) { discard(r); return; }
      if (s.review?.reviewId !== r.reviewId && !s.receipt) discard(s.review);
      const input = entry.current?.id === s.source.id ? entry.current.input : undefined;
      publish({phase:openReview ? "review" : "staged",source:s.source,proposal:r.proposed,review:r,input,fromStaged:!openReview || s.fromStaged});
    } catch (reason) {
      if (active(pending)) {
        discard(s.review);
        publish({...s,review:undefined,fromStaged:false,problem:diagnostic(reason,"Change could not be staged")});
        if (reason && typeof reason === "object" && "kind" in reason && reason.kind === "session_ended") read.endSession();
      }
    }
  }
  function review() {
    const s = current.current;
    if (s?.phase === "staged" && s.review && !s.busy && !s.receipt && !read.ended && sameSession(s.source.target,target)) publish({...s,phase:"review"});
  }
  async function status(sessionId: string, r: KeyEditReview) {
    try {
      const receipt = await invoke<KeyEditReceipt | null>("key_edit_status",{sessionId,reviewId:r.reviewId});
      return validReceipt(receipt,r) ? receipt : null;
    } catch { return null; }
  }
  function settle(s: StringEdit, receipt: KeyEditReceipt | null): StringEdit {
    const result: StringEdit = receipt ? {...s,phase:"result",receipt,busy:undefined,problem:undefined,uncertainBridge:false} : uncertain(s);
    if (result.receipt?.status === "unknown") unresolved.set(s.review!.reviewId,result);
    else unresolved.delete(s.review!.reviewId);
    return result;
  }
  async function apply() {
    const s = current.current, r = s?.review;
    if (!s || s.phase !== "review" || s.busy || s.receipt || !r) return;
    if (read.ended || !sameSession(r.target,target)) { publish({...s,phase:"lost"}); return; }
    const pending: StringEdit = {...s,busy:"apply",problem:undefined};
    retired.current.add(r.captureId); unresolved.set(r.reviewId,uncertain(s)); publish(pending);
    let receipt: KeyEditReceipt | null = null;
    try { receipt = await invoke<KeyEditReceipt>("key_edit_apply",{sessionId:r.sessionId,reviewId:r.reviewId}); } catch { /* Recover the same attempt below. */ }
    if (!validReceipt(receipt,r)) receipt = await status(r.sessionId,r);
    const result = settle(s,receipt);
    if (active(pending)) {
      publish(result);
      if (receipt && (receipt.status === "session_lost" || receipt.status === "unknown") && sameSession(target,activeTarget.current)) read.endSession();
    }
  }
  async function observe() {
    const s = current.current, r = s?.review;
    if (!s || !r || s.busy || (s.phase !== "result" && s.phase !== "lost" && s.phase !== "inspected") || !sameKeySource(r.target,target)) return;
    const verify = s.receipt?.status === "unknown", lost = s.phase === "lost" || s.receipt?.status === "session_lost";
    const pending: StringEdit = {...s,busy:verify ? "verify" : "refresh",fresh:undefined,problem:undefined}; publish(pending);
    let confirmed = s;
    try {
      let route = target;
      if (!verify && read.ended) {
        const next = await read.reopen();
        if (!next) throw Error();
        if (!active(pending)) return;
        route = next;
      }
      if (verify) {
        const terminal = await status(route.sessionId,r);
        if (!active(pending)) return;
        if (terminal && terminal.status !== "unknown") { publish(settle(s,terminal)); return; }
        if (terminal && s.uncertainBridge) {
          confirmed={...s,receipt:terminal,uncertainBridge:false}; unresolved.set(r.reviewId,confirmed);
          if (!read.ended && sameSession(r.target,activeTarget.current)) read.endSession();
        }
      }
      const fresh = await invoke<KeyEditObservation>(verify ? "key_edit_verify" : "key_edit_refresh",{sessionId:route.sessionId,reviewId:r.reviewId});
      if (!active(pending) || !sameKeySource(r.target,activeTarget.current)) return;
      if (!fresh?.sessionId || fresh.reviewId !== r.reviewId || !boundedBytes(fresh.key) || !sameBytes(fresh.key,r.key) || !validKeyEvidence(fresh)
        || !["matched","configured_only"].includes(fresh.identity) || (verify ? fresh.sessionId === route.sessionId || fresh.sessionId === r.sessionId || fresh.captureId !== null : fresh.sessionId !== route.sessionId)
        || (fresh.captureId !== null && (typeof fresh.captureId !== "string" || !fresh.captureId || retired.current.has(fresh.captureId)
          || fresh.keyType.kind !== "value" || fresh.keyType.value !== "string" || fresh.value.kind !== "bytes" || fresh.value.more))) throw Error();
      // Only a successful write refreshed on its original session can rejoin
      // the scan. Independent verification and conflicts stay on the receipt.
      if (!verify && s.receipt?.status === "applied" && sameSession(r.target, activeTarget.current)
        && sameSession(r.target, route) && s.source.row && read.restoreString(s.source.row, fresh)) {
        publish(null);
        return;
      }
      const complete = fresh.keyType.kind === "value" && (fresh.keyType.value !== "string" || fresh.value.kind === "bytes" && !fresh.value.more);
      const result: StringEdit = {...confirmed,fresh,observer:route,problem:undefined,independentlyObserved:confirmed.independentlyObserved || verify && complete,
        phase:s.receipt?.status === "applied" || s.phase === "inspected" ? "inspected" : s.phase};
      if (verify) unresolved.set(r.reviewId,result);
      publish(result);
    } catch (reason) {
      if (active(pending)) {
        publish({...confirmed,fresh:undefined,problem:diagnostic(reason,verify ? "Verification unavailable" : lost ? "New session read unavailable" : "Fresh read unavailable")});
        if (!verify && reason && typeof reason === "object" && "kind" in reason && reason.kind === "session_ended") read.endSession();
      }
    }
  }
  async function recoverEntry(back:() => void) {
    const s = current.current;
    if (!s || s.phase !== "lost" || s.busy || s.review || !sameKeySource(s.source.target,target)) return;
    const pending:StringEdit = {...s,busy:"refresh",problem:undefined}; publish(pending);
    const next = read.ended ? await read.reopen() : target;
    if (!active(pending)) return;
    if (!next || !sameKeySource(s.source.target,next)) {
      publish({...s,problem:{title:"New session unavailable",text:"Open the saved connection again to inspect this key."}}); return;
    }
    recoverable.current=s; publish(null); back();
  }
  function useFresh() {
    const s = current.current, f = s?.fresh, owner = s?.observer;
    if (!s || s.busy || !f?.captureId || !owner || !sameSession(owner,target) || s.receipt?.status === "unknown" || s.receipt?.status === "denied"
      || f.value.kind !== "bytes" || f.value.more || read.ended) return;
    // A conflict replaces the write capture. Keep the original scan row only
    // for returning to the browser after a same-session edit succeeds.
    const source = {id:f.captureId,key:f.key,original:f.value.bytes,target:owner,
      row:sameSession(s.source.target, owner) ? s.source.row : undefined};
    publish({phase:"edit",source,proposal:s.phase === "inspected" ? source.original : s.proposal,returnTo:s});
  }
  return { view,confirmation,keep:() => setConfirmation(null),archives:unresolvedHere(target),recall,blockReason,remember,recoverEntry,start,typeInPlace,fullEditor,stage,review,apply,observe,useFresh,form,cancel,forget,beforeLeave };
}
export type KeyEditing = ReturnType<typeof useKeyEdit>;
