import { useCallback, useEffect, useRef, useState } from "react";
import type { BackupEndpoint, BackupEntry, BackupStatus } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { backupAction, chooseBackup, inProgress, openBackup, openBackupReceipt, prepareRestore, verifyThrough, type BackupAction } from "./backup-native";

function errorText(error: unknown) {
  const message = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  return message.slice(0, 1600) || "The desktop could not complete this operation.";
}
export function useBackup(target: Target, opened: boolean, active: boolean) {
  const [entry, setEntry] = useState<BackupEntry | null>(null);
  const [s, setReceipt] = useState<BackupStatus | null>(null);
  const [selecting, setSelecting] = useState(false);
  const [reviewed, setReviewed] = useState(false);
  const [targetId, setTargetId] = useState("");
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [uncertain, setUncertain] = useState(false);
  const request = useRef(0);
  const lock = useRef(false);
  const invalidate = useCallback(() => {
    request.current++;
    lock.current = false;
  }, []);
  const run = useCallback(async <T,>(title: string, load: () => Promise<T>, accept: (v:T)=>void) => {
    if (lock.current) return;
    const id = ++request.current;
    lock.current = true;
    setBusy(title); setError("");
    try {
      const v = await load();
      if (id === request.current) accept(v);
    } catch (e) {
      if (id === request.current) setError(errorText(e));
    } finally {
      if (id === request.current) { lock.current = false; setBusy(""); }
    }
  }, []);
  const refresh = useCallback(() => run("Checking source and utilities", () => openBackup(target), setEntry), [run,target]);
  useEffect(() => {
    setEntry(null); setReceipt(null); setBusy(""); setError(""); setUncertain(false); setSelecting(false); setTargetId("");
    if (opened) void refresh();
    return invalidate;
  }, [opened,refresh,invalidate]);
  const publish = (next: BackupStatus) => {
    setReceipt(next); setUncertain(false); setReviewed(next.phase === "ready");
    setSelecting(next.operation === "restore" && ["ready","blocked"].includes(next.phase));
    setTargetId(next.target?.profileId ?? "");
  };
  const act = useCallback((prior: BackupStatus, action: BackupAction, trustedArchiveHash?: string) => {
    if (!active || lock.current || (uncertain && action !== "status")) return;
    if (["start","restore","stop"].includes(action)) setUncertain(true);
    void run(action === "verify" ? "Checking fresh connection" : action === "status" ? "Reading utility receipt" : "Sending decision",
      () => backupAction(prior,action,trustedArchiveHash), publish);
  }, [active,uncertain,run]);
  useEffect(() => {
    if (!active || !s || !inProgress(s) || error || busy || uncertain) return;
    const timer = window.setTimeout(() => act(s,"status"), 650);
    return () => window.clearTimeout(timer);
  }, [s,active,busy,error,uncertain,act]);

  function verifyWith(prior: BackupStatus, profile: BackupEndpoint) {
    if (!active || lock.current || uncertain) return;
    void run("Checking fresh connection", () => verifyThrough(prior,profile), publish);
  }
  function choose() {
    if (!entry || !active) return;
    void run("Choosing a backup file", () => chooseBackup(target,entry.source), next => { if (next) publish(next); });
  }
  function reopen(id: string) {
    if (!entry || !active || lock.current || uncertain) return;
    const source = s?.archiveId === id ? s.source : entry.receipts.find(receipt => receipt.id === id)?.source;
    if (!source) return;
    void run("Reading saved receipt", () => openBackupReceipt(id,source), publish);
  }
  function more() {
    if (!active || !entry?.nextReceipt || lock.current || uncertain) return;
    void run("Reading more saved receipts", () => openBackup(target,entry.nextReceipt), next => {
      const ids = new Set(entry.receipts.map(r => r.id));
      setEntry({...next, receipts:[...entry.receipts, ...next.receipts.filter(r => !ids.has(r.id))]});
    });
  }
  function changeTarget(id: string) {
    if (uncertain || !active) return;
    invalidate();
    setBusy(""); setError(""); setReviewed(false); setSelecting(true); setTargetId(id);
  }
  const destination = entry?.destinations.find(e => e.profileId === targetId);
  function prepare() {
    if (!s || !destination || !active || uncertain) return;
    void run("Checking restore target", () => prepareRestore(s,destination), publish);
  }
  function reset() {
    if (!active || uncertain || lock.current) return;
    setReceipt(null); setTargetId(""); setSelecting(false);
    void refresh();
  }
  return {entry,s,selecting,reviewed,targetId,destination,busy,error,uncertain,refresh,more,choose,reopen,act,verifyWith,changeTarget,prepare,reset};
}
