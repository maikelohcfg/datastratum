import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import type {
  ExportDestination,
  ExportFormat,
  ExportJob,
  ExportPhase,
} from "../../../packages/contracts/src/index";
import type { ExportSource } from "./export-formats";
import { observeJob, pollHistory, refreshHistory, reloadHistory, useExportHistory } from "./export-history";
import { exportNative, releaseDestination, type ExportStart } from "./export-native";
import { useOnScreen } from "./native";
import { nativeMessage } from "./sql-native";

export const activePhase = (phase: ExportPhase) =>
  ["queued", "streaming", "cancelling", "publishing"].includes(phase);
export type ExportAction = "cancel" | "check" | "cleanup";
export type PendingExport = {
  args: ExportStart;
  table: string;
  connectionId: string;
  connectionRevision: number;
  destination: string;
  state: "starting" | "checking" | "missing" | "unconfirmed";
  message: string;
};
function sameJob(p: PendingExport, job: ExportJob) {
  return (
    job.id === p.args.jobId &&
    job.connectionId === p.connectionId &&
    job.connectionRevision === p.connectionRevision &&
    job.sourceTabId === p.args.tabId &&
    job.format === p.args.format
  );
}

export function useExportJobs(enabled = true) {
  const onScreen = useOnScreen();
  const native = enabled && isTauri();
  const { jobs, ready, listError } = useExportHistory(native, onScreen);
  const [local, setPending] = useState<PendingExport[]>([]);
  // A journal entry replaces its matching request in the same render,
  // before the effect retires the local request and its retry controls.
  const unlisted = useCallback((p: PendingExport) => !jobs.some(job => sameJob(p, job)), [jobs]);
  const pending = local.length ? local.filter(unlisted) : local;
  const [selectedId, select] = useState<string | null>(null),
    [expanded, setExpanded] = useState(false);
  const [detailsId, setDetails] = useState<string | null>(null);
  const [busy, setBusy] = useState<string[]>([]),
    [actionErrors, setActionErrors] = useState<Record<string, string>>({});
  const alive = useRef(true);
  const requests = useRef<PendingExport[]>([]),
    operating = useRef(new Set<string>());
  const updateRequests = useCallback((update: (items: PendingExport[]) => PendingExport[]) => {
    if (!alive.current) return;
    requests.current = update(requests.current);
    setPending(requests.current);
  }, []);
  const notice = (id: string, message: string) => {
    if (alive.current)
      setActionErrors(old => {
        if (message) return { ...old, [id]: message };
        if (!(id in old)) return old;
        const next = { ...old };
        delete next[id];
        return next;
      });
  };
  const running = jobs.some(job => activePhase(job.phase)) || pending.length > 0;
  useEffect(() => {
    alive.current = true;
    return () => { alive.current = false; };
  }, []);
  useEffect(() => {
    if (pending.length < local.length) updateRequests(old => old.filter(unlisted));
  }, [local.length, pending.length, unlisted, updateRequests]);
  useEffect(() => {
    if (native && onScreen && running) return pollHistory();
  }, [native, onScreen, running]);

  function settled(id: string) {
    operating.current.delete(id);
    // The initiating pane may be hidden or gone by now. Other panes may
    // still be waiting for a list captured before the operation finished.
    reloadHistory();
  }

  async function lookup(item: PendingExport, diagnostic = "") {
    const id = item.args.jobId;
    const observe = observeJob(id);
    updateRequests(all => all.map(p => (p.args.jobId === id ? { ...p, state: "checking" } : p)));
    try {
      const result = await exportNative.job(id);
      if (result) {
        if (!sameJob(item, result)) throw new Error();
        observe(result);
      } else {
        updateRequests(all =>
          all.map(p =>
            p.args.jobId === id
              ? {
                  ...p,
                  state: "missing",
                  message: diagnostic || "The local journal has no record of this request.",
                }
              : p
          )
        );
      }
    } catch {
      updateRequests(all =>
        all.map(p =>
          p.args.jobId === id
            ? {
                ...p,
                state: "unconfirmed",
                message: "The job’s start could not be confirmed. Check its original request.",
              }
            : p
        )
      );
    }
  }
  async function dispatch(item: PendingExport) {
    const id = item.args.jobId;
    if (operating.current.has(id)) return;
    operating.current.add(id);
    const observe = observeJob(id);
    updateRequests(all => all.map(p => (p.args.jobId === id ? { ...p, state: "starting", message: "" } : p)));
    try {
      const result = await exportNative.start(item.args);
      if (!sameJob(item, result)) throw new Error();
      observe(result);
    } catch (error) {
      await lookup(
        item,
        nativeMessage(
          error,
          "The start response was unavailable. The local journal has no record of this request."
        )
      );
    } finally {
      settled(id);
    }
  }
  function start(source: ExportSource, format: ExportFormat, destination: ExportDestination, filtered: boolean) {
    const args: ExportStart = {
      sessionId: source.target.sessionId,
      tabId: source.table.tabId,
      jobId: crypto.randomUUID(),
      destinationToken: destination.token,
      format,
      filtered,
      query: { ...source.query, filters: filtered ? source.query.filters : [] },
    };
    const item: PendingExport = {
      args,
      table: source.table.schema + "." + source.table.name,
      connectionId: source.target.connectionId,
      connectionRevision: source.target.connectionRevision,
      destination: destination.displayPath,
      state: "starting",
      message: "",
    };
    updateRequests(all => [item, ...all]);
    select(args.jobId);
    setExpanded(true);
    void dispatch(item);
  }
  async function checkRequest(id: string) {
    const item = requests.current.find(p => p.args.jobId === id);
    if (!item || operating.current.has(id)) return;
    operating.current.add(id);
    try {
      await lookup(item);
    } finally {
      settled(id);
    }
  }
  function retry(id: string) {
    const item = requests.current.find(p => p.args.jobId === id && p.state === "missing");
    if (item) void dispatch(item);
  }
  function dismiss(id: string) {
    const item = requests.current.find(p => p.args.jobId === id && p.state === "missing");
    if (!item || operating.current.has(id)) return;
    updateRequests(all => all.filter(p => p !== item));
    releaseDestination(item.args.destinationToken);
  }
  async function action(id: string, name: ExportAction) {
    if (operating.current.has(id)) return;
    operating.current.add(id);
    setBusy(old => [...old, id]);
    notice(id, "");
    const observe = observeJob(id, "action");
    try {
      const result = await exportNative[name](id);
      if (result.id !== id) throw new Error();
      observe(result);
    } catch (error) {
      try {
        const checked = observeJob(id);
        const latest = await exportNative.job(id);
        if (latest?.id !== id) throw new Error();
        checked(latest);
        notice(id, nativeMessage(error, "The action response was unavailable. Showing the recorded job state."));
      } catch {
        notice(id, "The action outcome is unconfirmed. Refresh this job’s status.");
      }
    } finally {
      settled(id);
      if (alive.current) setBusy(old => old.filter(key => key !== id));
    }
  }
  async function checkJob(id: string) {
    if (operating.current.has(id)) return;
    operating.current.add(id);
    setBusy(old => [...old, id]);
    const observe = observeJob(id);
    try {
      const row = await exportNative.job(id);
      if (row?.id !== id) throw new Error();
      observe(row);
      notice(id, "");
    } catch {
      notice(id, "The local journal could not confirm this job’s current status.");
    } finally {
      settled(id);
      if (alive.current) setBusy(old => old.filter(key => key !== id));
    }
  }
  return {
    jobs,
    pending,
    ready: !native || ready,
    listError,
    selectedId,
    select,
    expanded,
    setExpanded,
    detailsId,
    setDetails,
    refresh: refreshHistory,
    start,
    checkRequest,
    retry,
    dismiss,
    action,
    checkJob,
    busy,
    actionErrors,
  };
}

export type ExportJobs = ReturnType<typeof useExportJobs>;
