import { useLayoutEffect, useSyncExternalStore } from "react";

// Each webview has its own module. Hidden connection panes stay mounted, so a
// clean active document must never cancel another document's close protection.
let count = 0;
const observers = new Set<() => void>();

function subscribe(observer: () => void) {
  observers.add(observer);
  return () => { observers.delete(observer); };
}

function pending() { return count > 0; }

function change(delta: 1 | -1) {
  const before = pending();
  count += delta;
  if (pending() !== before) for (const observer of observers) observer();
}

export function useWindowWork(unfinished: boolean) {
  useLayoutEffect(() => {
    if (!unfinished) return;
    change(1);
    return () => change(-1);
  }, [unfinished]);
}

export function useUnfinishedWork() {
  return useSyncExternalStore(subscribe, pending);
}
