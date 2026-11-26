import { useId, useLayoutEffect, useRef, useState } from "react";
import type { HistoryEntry, HistoryPolicy } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import type { Target } from "./native";
import type { HistoryChange } from "./use-query-history";

export type HistoryDialogMode = "settings" | "clear" | "disable" | "delete";
export function HistoryDialog({
  mode,
  policy,
  target,
  entry,
  hasEntries,
  onMode,
  onCancel,
  onConfirm,
}: {
  mode: HistoryDialogMode;
  policy: HistoryPolicy;
  target: Target;
  entry: HistoryEntry | null;
  hasEntries: boolean;
  onMode: (mode: HistoryDialogMode) => void;
  onCancel: () => void;
  onConfirm: (change: HistoryChange) => void;
}) {
  const ref = useRef<HTMLDialogElement>(null),
    retention = useRef<HTMLSelectElement>(null),
    cancel = useRef<HTMLButtonElement>(null);
  const [days, setDays] = useState(policy.retentionDays);
  const titleId = useId(),
    bodyId = useId();
  const settings = mode === "settings",
    enable = !policy.enabled;
  const title = settings
    ? enable
      ? "Set up query history"
      : "History settings"
    : mode === "delete"
      ? "Delete this history entry?"
      : mode === "clear"
        ? "Clear this history?"
        : "Turn off query history?";
  const submit = settings
    ? enable
      ? "Turn on recording"
      : "Save settings"
    : mode === "delete"
      ? "Delete entry"
      : mode === "clear"
        ? "Clear history"
        : "Turn off and clear history";
  useLayoutEffect(() => {
    const modal = ref.current!,
      previous = document.activeElement;
    modal.showModal();
    return () => {
      modal.close();
      if (previous instanceof HTMLElement && previous.isConnected && previous.getClientRects().length)
        previous.focus({ preventScroll: true });
      else document.getElementById("history-settings")?.focus({ preventScroll: true });
    };
  }, []);
  useLayoutEffect(() => {
    (settings ? retention.current : cancel.current)?.focus({ preventScroll: true });
  }, [mode, settings]);
  function confirm() {
    if (mode === "delete") {
      if (entry) onConfirm({ kind: "delete", id: entry.id });
    } else if (mode === "clear") onConfirm({ kind: "clear" });
    else
      onConfirm({
        kind: "policy",
        policy: {
          enabled: mode !== "disable",
          retentionDays: mode === "disable" ? policy.retentionDays : days,
        },
      });
  }
  return (
    <dialog
      className="sql-dialog history-dialog"
      ref={ref}
      aria-labelledby={titleId}
      aria-describedby={bodyId}
      onCancel={event => {
        event.preventDefault();
        onCancel();
      }}
    >
      <header>
        <h2 id={titleId}>{title}</h2>
        <button className="icon-button" type="button" aria-label="Close dialog" onClick={onCancel}>
          <Icon name="close" />
        </button>
      </header>
      <p className="history-scope">
        {target.connectionName} / {target.database} · profile revision {target.connectionRevision}
      </p>
      {settings ? (
        <>
          <p id={bodyId}>
            {enable
              ? "Record future SQL editor statement outcomes and reusable SQL templates on this device."
              : "Recording is on for this connection revision."}
          </p>
          <p>
            Templates keep object names and parameter names. Comments, literal values, binding values and result
            data are excluded.
          </p>
          {target.environmentLaunched && (
            <p>
              This launcher connection gets a new history on each launch. Use a saved profile to return to the
              same history after restarting.
            </p>
          )}
          <label>
            Keep history for
            <select ref={retention} value={days} onChange={e => setDays(Number(e.target.value))}>
              {[1, 7, 30].map(n => (
                <option value={n} key={n}>
                  {n} {n === 1 ? "day" : "days"}
                </option>
              ))}
            </select>
          </label>
          {policy.enabled && days < policy.retentionDays && (
            <p className="history-alert" role="status">
              Saving this shorter retention deletes entries older than {days} {days === 1 ? "day" : "days"}.
            </p>
          )}
          {policy.enabled && (
            <div className="history-risks">
              <button type="button" disabled={!hasEntries} onClick={() => onMode("clear")}>
                Clear history…
              </button>
              <button type="button" onClick={() => onMode("disable")}>
                Turn off recording…
              </button>
            </div>
          )}
        </>
      ) : (
        <>
          <p id={bodyId}>
            {mode === "delete" && entry
              ? `Delete the receipt from ${new Date(entry.startedAtMs).toLocaleString()}, including its saved template when available.`
              : mode === "disable"
                ? "Recording will stop. All history entries and their templates for this connection revision will be deleted."
                : "All history entries and their templates for this connection revision will be deleted. Recording will continue."}
          </p>
          <p>This deletion cannot be undone.</p>
        </>
      )}
      <footer>
        <button type="button" className="sql-button" ref={cancel} onClick={onCancel}>
          Cancel
        </button>
        <button
          type="button"
          className={settings ? "sql-button sql-primary" : "sql-button history-danger"}
          onClick={confirm}
        >
          {submit}
        </button>
      </footer>
    </dialog>
  );
}
