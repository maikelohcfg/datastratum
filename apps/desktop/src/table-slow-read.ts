import { useEffect, useState } from "react";
import type { SlowRead } from "./table-data-controls";

/** How long a Table Data read runs before the pager offers Keep waiting and Cancel. */
export const SLOW_READ_MS = 5000;

type Running = { token: string; startedAt: number; label: string; cancel: (token: string) => Promise<unknown> };

/**
 * Track one cancellable read at a time. Past its time budget the read is
 * offered to the pager as `slow`: Keep waiting hides the prompt for another
 * budget, Cancel asks the database to stop the read.
 */
export function useSlowRead(onCancelError: (reason: unknown) => void) {
  const [running, setRunning] = useState<Running | null>(null);
  const [shown, setShown] = useState(false);
  const [round, setRound] = useState(0);
  const [cancelling, setCancelling] = useState<string | null>(null);
  useEffect(() => {
    setShown(false);
    if (!running) return;
    const timer = setTimeout(() => setShown(true), SLOW_READ_MS);
    return () => clearTimeout(timer);
  }, [running, round]);
  async function run<T>(label: string, cancel: Running["cancel"], op: (token: string) => Promise<T>): Promise<T> {
    const token = crypto.randomUUID();
    setRunning({ token, startedAt: Date.now(), label, cancel });
    try {
      return await op(token);
    } finally {
      setCancelling(current => current === token ? null : current);
      setRunning(current => current?.token === token ? null : current);
    }
  }
  const stopping = !!running && cancelling === running.token;
  const slow: SlowRead | null = running && (shown || stopping) ? {
    startedAt: running.startedAt,
    label: stopping ? "Cancelling" : running.label,
    keepWaiting: stopping ? undefined : () => setRound(value => value + 1),
    cancel: () => {
      if (stopping) return;
      setCancelling(running.token);
      void running.cancel(running.token).catch(onCancelError);
    },
  } : null;
  return { run, slow };
}
