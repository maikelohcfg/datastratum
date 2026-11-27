import { useEffect, useRef, useState } from "react";
import type { SnapshotErrorInfo, SnapshotReceipt } from "../../../packages/contracts/src/index";
import { captureError, snapshotApi } from "./schema-snapshot-native";
import type { Target } from "./native";

type Attempt = { id: string; phase: "starting" | "checking" | "reading" | "cancelling" | "unconfirmed" };
function storageKey(target: Target) {
  return "datastratum-snapshot-pending/" + JSON.stringify([target.sessionId, target.schema]);
}
function remembered(target: Target | null): Attempt | null {
  try {
    if (!target) return null;
    const s = JSON.parse(sessionStorage.getItem(storageKey(target)) || "null");
    if (target && s?.sessionId === target.sessionId && s.schema === target.schema && typeof s.id === "string") return { id: s.id, phase: "reading" };
  } catch { /* Session storage is optional. */ }
  return null;
}
function remember(target: Target, id: string, finished: boolean) {
  try {
    if (!finished) sessionStorage.setItem(storageKey(target), JSON.stringify({ sessionId: target.sessionId, schema: target.schema, id }));
    else if (remembered(target)?.id === id) sessionStorage.removeItem(storageKey(target));
  } catch { /* The command registry still owns the operation. */ }
}

export function useSnapshotJob(target: Target | null, completed: (r: SnapshotReceipt) => void) {
  const [attempt, setAttempt] = useState<Attempt | null>(() => remembered(target));
  const [issue, setIssue] = useState<SnapshotErrorInfo | "cancelled" | null>(null);
  const active = useRef(attempt);
  const generation = useRef(0);
  const current = useRef(target);
  current.current = target;
  const onComplete = useRef(completed);
  onComplete.current = completed;
  const mounted = useRef(true);
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; generation.current++; }; }, []);
  function update(next: Attempt | null) {
    active.current = next;
    setAttempt(next);
  }
  async function send(command: "start" | "cancel" | "status", id: string) {
    const owner = current.current;
    if (!owner) return;
    const ticket = ++generation.current;
    const valid = () => mounted.current && ticket === generation.current && current.current?.sessionId === owner.sessionId && current.current?.schema === owner.schema && active.current?.id === id;
    try {
      const job = await snapshotApi.job(command, owner, id);
      if (!valid()) return;
      if (job.phase === "capturing") {
        update({ id, phase: "reading" });
        return;
      }
      remember(owner, id, true);
      update(null);
      if (job.phase === "completed" && job.receipt) { setIssue(null); onComplete.current(job.receipt); }
      else setIssue(job.phase === "cancelled" ? "cancelled" : job.error || { kind: "interrupted", message: "The capture did not complete.", sqlstate: null });
    } catch (error) {
      if (!valid()) return;
      const detail = captureError(error);
      if (detail && (command === "start" || detail.kind === "invalid" || detail.kind === "stale")) {
        remember(owner, id, true);
        setIssue(detail);
        update(null);
      } else update({ id, phase: "unconfirmed" });
    }
  }
  useEffect(() => {
    if (!target && active.current && active.current.phase !== "unconfirmed") {
      generation.current++;
      update({ id: active.current.id, phase: "unconfirmed" });
    }
  }, [target]);
  useEffect(() => {
    if (!attempt || attempt.phase !== "reading" || !target) return;
    const timer = setTimeout(() => void send("status", attempt.id), 350);
    return () => clearTimeout(timer);
  }, [target, attempt]);
  return {
    attempt, issue,
    start() {
      if (!target || active.current) return;
      const id = crypto.randomUUID();
      setIssue(null); update({ id, phase: "starting" }); remember(target, id, false);
      void send("start", id);
    },
    cancel() {
      const a = active.current;
      if (!target || !a || a.phase === "cancelling") return;
      update({ id: a.id, phase: "cancelling" }); void send("cancel", a.id);
    },
    check() {
      const a = active.current;
      if (!target || !a || a.phase !== "unconfirmed") return;
      update({ id: a.id, phase: "checking" }); void send("status", a.id);
    },
  };
}
