import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import type {
  ExportDestination,
  ExportFormat,
  ExportJob,
  ExportPhase,
} from "../../../packages/contracts/src/index";
import type { ExportSource } from "./export-formats";
import { exportNative, releaseDestination, type ExportStart } from "./export-native";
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
  const native = enabled && isTauri();
  const [jobs, setJobs] = useState<ExportJob[]>([]);
  const [pending, setPending] = useState<PendingExport[]>([]);
  const [ready, setReady] = useState(!native),
    [listError, setListError] = useState("");
  const [selectedId, select] = useState<string | null>(null),
    [expanded, setExpanded] = useState(false);
  const [detailsId, setDetails] = useState<string | null>(null);
  const [busy, setBusy] = useState<string[]>([]),
    [actionErrors, setActionErrors] = useState<Record<string, string>>({});
  const alive = useRef(true),
    version = useRef(0),
    read = useRef(0),
    inList = useRef(false);
  const clock = useRef(0),
    lastObservation = useRef(new Map<string, number>());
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
  const observe = useCallback(
    (job: ExportJob, sequence: number) => {
      if (!alive.current) return;
      if ((lastObservation.current.get(job.id) ?? 0) > sequence) return;
      lastObservation.current.set(job.id, sequence);
      version.current++;
      setReady(true);
      setJobs(old => [job, ...old.filter(r => r.id !== job.id)].sort((a, b) => b.startedAtMs - a.startedAtMs));
      updateRequests(old => old.filter(p => !sameJob(p, job)));
    },
    [updateRequests]
  );
  const refresh = useCallback(async () => {
    if (!native || !alive.current || inList.current) return;
    const sequence = ++read.current,
      startVersion = version.current,
      observation = ++clock.current;
    inList.current = true;
    try {
      const result = await exportNative.list();
      if (!alive.current || sequence !== read.current || startVersion !== version.current) return;
      if (!Array.isArray(result)) throw new Error();
      const listed = new Set(result.map(job => job.id));
      for (const id of lastObservation.current.keys()) {
        if (!listed.has(id) && !operating.current.has(id)) lastObservation.current.delete(id);
      }
      for (const job of result) lastObservation.current.set(job.id, observation);
      setJobs(result);
      setReady(true);
      setListError("");
      updateRequests(old => old.filter(p => !result.some(job => sameJob(p, job))));
    } catch {
      if (alive.current && sequence === read.current) {
        setReady(true);
        setListError("Local job history is unavailable. Displayed progress may be out of date.");
      }
    } finally {
      if (read.current === sequence) inList.current = false;
    }
  }, [native, updateRequests]);
  const running = jobs.some(job => activePhase(job.phase));
  useEffect(() => {
    alive.current = true;
    void refresh();
    function visible() {
      if (document.visibilityState === "visible") void refresh();
    }
    window.addEventListener("focus", visible);
    document.addEventListener("visibilitychange", visible);
    return () => {
      alive.current = false;
      read.current++;
      inList.current = false;
      window.removeEventListener("focus", visible);
      document.removeEventListener("visibilitychange", visible);
    };
  }, [refresh]);
  useEffect(() => {
    if (!native || (!running && !pending.length)) return;
    const timer = window.setInterval(() => void refresh(), 1000);
    return () => window.clearInterval(timer);
  }, [native, running, pending.length, refresh]);

  async function lookup(item: PendingExport, diagnostic = "") {
    const id = item.args.jobId;
    const observation = ++clock.current;
    updateRequests(all => all.map(p => (p.args.jobId === id ? { ...p, state: "checking" } : p)));
    try {
      const result = await exportNative.job(id);
      if (result) {
        if (!sameJob(item, result)) throw new Error();
        observe(result, observation);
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
    const observation = ++clock.current;
    updateRequests(all => all.map(p => (p.args.jobId === id ? { ...p, state: "starting", message: "" } : p)));
    try {
      const result = await exportNative.start(item.args);
      if (!sameJob(item, result)) throw new Error();
      observe(result, observation);
    } catch (error) {
      await lookup(
        item,
        nativeMessage(
          error,
          "The start response was unavailable. The local journal has no record of this request."
        )
      );
    } finally {
      operating.current.delete(id);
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
      operating.current.delete(id);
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
    version.current++;
    const observation = ++clock.current;
    try {
      const result = await exportNative[name](id);
      if (result.id !== id) throw new Error();
      observe(result, observation);
    } catch (error) {
      try {
        const checked = ++clock.current;
        const latest = await exportNative.job(id);
        if (latest?.id !== id) throw new Error();
        observe(latest, checked);
        notice(id, nativeMessage(error, "The action response was unavailable. Showing the recorded job state."));
      } catch {
        notice(id, "The action outcome is unconfirmed. Refresh this job’s status.");
      }
    } finally {
      operating.current.delete(id);
      if (alive.current) setBusy(old => old.filter(key => key !== id));
    }
  }
  async function checkJob(id: string) {
    if (operating.current.has(id)) return;
    operating.current.add(id);
    setBusy(old => [...old, id]);
    const observation = ++clock.current;
    try {
      const row = await exportNative.job(id);
      if (row?.id !== id) throw new Error();
      observe(row, observation);
      notice(id, "");
    } catch {
      notice(id, "The local journal could not confirm this job’s current status.");
    } finally {
      operating.current.delete(id);
      if (alive.current) setBusy(old => old.filter(key => key !== id));
    }
  }
  return {
    jobs,
    pending,
    ready,
    listError,
    selectedId,
    select,
    expanded,
    setExpanded,
    detailsId,
    setDetails,
    refresh,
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
