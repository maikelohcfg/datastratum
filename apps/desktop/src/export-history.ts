import { useSyncExternalStore } from "react";
import type { ExportJob } from "../../../packages/contracts/src/index";
import { exportNative } from "./export-native";

// The native journal belongs to the window, not a connection. Keep one
// snapshot for Activity and the foreground pane. Destination grants,
// pending requests and all controls stay in the initiating pane.
type History = { jobs: ExportJob[]; ready: boolean; listError: string };
const empty: History = { jobs: [], ready: false, listError: "" };
const listeners = new Set<() => void>();
let history = empty;
let reading: Promise<ExportJob[]> | undefined;
let queued = false;

function publish(next: History) {
  history = next;
  for (const notify of listeners) notify();
}

async function readHistory() {
  queued = false;
  if (!listeners.size || document.hidden || reading) return;
  const snapshot = exportNative.list();
  reading = snapshot;
  try {
    const jobs = await snapshot;
    if (reading !== snapshot) return;
    if (!Array.isArray(jobs)) throw new Error();
    if (history.ready && !history.listError && !jobs.length && !history.jobs.length) return;
    publish({ jobs, ready: true, listError: "" });
  } catch {
    if (reading === snapshot) publish({
      ...history, ready: true,
      listError: "Local job history is unavailable. Displayed progress may be out of date.",
    });
  } finally {
    if (reading === snapshot) reading = undefined;
  }
}

// Coalesce simultaneous requests. A slow poll blocks further polls, but
// must not hide a change of pane or the completion of a local operation.
export function refreshHistory() {
  if (!queued && !reading && listeners.size && !document.hidden) {
    queued = true;
    queueMicrotask(readHistory);
  }
}

export function reloadHistory() {
  reading = undefined;
  refreshHistory();
}

function subscribe(notify: () => void) {
  if (!listeners.size) {
    window.addEventListener("focus", refreshHistory);
    document.addEventListener("visibilitychange", reloadHistory);
  }
  listeners.add(notify);
  reloadHistory();
  return () => {
    listeners.delete(notify);
    if (!listeners.size) {
      window.removeEventListener("focus", refreshHistory);
      document.removeEventListener("visibilitychange", reloadHistory);
      reading = undefined;
      history = empty;
    }
  };
}

const paused = () => () => {};
const snapshot = () => history;
const offline = () => empty;
export function useExportHistory(native: boolean, visible: boolean) {
  return useSyncExternalStore(native && visible ? subscribe : paused, native ? snapshot : offline);
}

let polling = 0, timer: number;
export function pollHistory() {
  if (++polling === 1) timer = window.setInterval(refreshHistory, 1000);
  return () => {
    if (--polling === 0) window.clearInterval(timer);
  };
}

// A later poll can see a job transition before its action replies. Preserve
// that transition. A repeat of the pre-action phase cannot invalidate the
// result of a cancellation, file verification or cleanup.
export function observeJob(id: string, operation: "read" | "action" = "read") {
  const current = () => history.jobs.find(job => job.id === id);
  const before = current();
  return (job: ExportJob) => {
    if (!listeners.size) return;
    const latest = current();
    if (latest !== before && (operation === "read" || latest?.phase !== before?.phase)) return;
    const jobs = [job, ...history.jobs.filter(row => row.id !== id)].sort((a, b) => b.startedAtMs - a.startedAtMs);
    publish({ ...history, jobs, ready: true });
  };
}
