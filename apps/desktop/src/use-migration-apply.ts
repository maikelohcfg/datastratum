import { useCallback, useEffect, useRef, useState } from "react";
import type { MigrationApplyStatus } from "../../../packages/contracts/src/index";
import { applyAction, getApplyStatus, type ApplyAction, type ApplyChoice, type ApplyPair } from "./migration-apply-native";
import { captureError } from "./schema-snapshot-native";
import { useOnScreen } from "./native";

function problem(error: unknown) {
  const native = captureError(error);
  if (native) return native.message + (native.sqlstate ? " · SQLSTATE " + native.sqlstate : "");
  return "Couldn’t confirm the migration receipt. Check its status before continuing.";
}
export function useMigrationApply(pair: ApplyPair) {
  const { reference, target, fingerprint } = pair;
  const [status, setStatus] = useState<MigrationApplyStatus | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const alive = useRef(false), issuing = useRef(false), submitted = useRef(false), epoch = useRef(0);
  const current = useRef(status);
  const accept = useCallback((reply: MigrationApplyStatus) => {
    current.current = reply;
    setStatus(reply);
    setError("");
  }, []);
  // A read receipt may arrive after a new action on the same run. Only the latest
  // generation can replace its status, including if the profile or tab closes.
  const read = useCallback(async (prepare: boolean) => {
    if (!alive.current || issuing.current) return;
    const token = ++epoch.current;
    try {
      const result = await getApplyStatus(reference, target, fingerprint);
      if (!alive.current || token !== epoch.current) return;
      if (result) { accept(result); return; }
      if (!prepare || current.current?.runId || submitted.current) throw Error();
      const opened = await applyAction({reference, target, fingerprint}, "prepare");
      if (alive.current && token === epoch.current) accept(opened);
    } catch (cause) { if (alive.current && token === epoch.current) setError(problem(cause)); }
  }, [reference, target, fingerprint, accept]);
  useEffect(() => {
    alive.current = true;
    void read(true);
    return () => { alive.current = false; ++epoch.current; };
  }, [read]);
  const refresh = useCallback(() => { void read(true); }, [read]);
  const onScreen = useOnScreen();
  useEffect(() => {
    // Check open approvals on focus and in-flight transactions until the host
    // has recorded an outcome. Never poll a command that sends SQL.
    if (!status || error) return;
    let checking = false;
    const poll = async () => {
      if (document.hidden || issuing.current || checking) return;
      checking = true;
      try { await read(false); } finally { checking = false; }
    };
    const active = ["running", "cancelling", "committing", "validating"].includes(status.phase);
    // A transaction in flight is followed in any pane; an approval waiting to start only
    // while its connection is on screen.
    const timer = active || (status.phase === "ready" && onScreen) ? setInterval(poll, active ? 450 : 3000) : undefined;
    window.addEventListener("focus", poll);
    document.addEventListener("visibilitychange", poll);
    return () => { clearInterval(timer); window.removeEventListener("focus", poll); document.removeEventListener("visibilitychange", poll); };
  }, [status?.phase, !!status, !!error, read, onScreen]);
  const run = async (action: ApplyAction, approved?: MigrationApplyStatus, choice?: ApplyChoice) => {
    if (!alive.current || issuing.current || error) return;
    if (action === "start" && (!approved?.approvalId || approved.approvalId !== current.current?.approvalId || approved.sqlHash !== current.current.sqlHash || current.current.phase !== "ready")) return;
    if (action === "start") submitted.current = true;
    issuing.current = true;
    const token = ++epoch.current;
    setBusy(true);
    try {
      const reply = await applyAction(pair, action, current.current ?? undefined, choice);
      if (alive.current && token === epoch.current) accept(reply);
    } catch (cause) {
      if (alive.current && epoch.current === token) setError(problem(cause));
    } finally {
      issuing.current = false;
      if (alive.current && token === epoch.current) setBusy(false);
    }
  };
  return { status, error, busy, run, refresh };
}
