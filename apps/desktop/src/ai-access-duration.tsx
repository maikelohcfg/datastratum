import { useId, useLayoutEffect, useRef, useState } from "react";
import type { McpGrantDuration } from "../../../packages/contracts/src/index";

export function durationLabel(value: McpGrantDuration) {
  switch (value) {
    case "session": return "No time limit for this session";
    case "persistent": return "Until revoked";
    case 60: return "1 hour";
    case 480: return "8 hours";
    default: return value + " minutes";
  }
}

export function expiryLabel(expiry: string | null, duration: McpGrantDuration) {
  return expiry ? "Expires " + new Date(expiry).toLocaleString() : durationLabel(duration);
}

type PickerProps = {
  value: McpGrantDuration;
  change: (duration: McpGrantDuration) => void;
  persistent?: boolean;
  disabled?: boolean;
};
export function DurationPicker({ value, change, persistent, disabled }: PickerProps) {
  const note = useId();
  const choices: McpGrantDuration[] = [15, 60, 480, "session"];
  if (persistent) choices.push("persistent");
  const explanation = value === "persistent"
    ? "Only this assistant, reconnecting with its saved key, can resume with the same database open. In a new window, use Restore access if needed. DataStratum never reopens the connection or retrieves credentials automatically. A new pairing or key needs new approval."
    : value === "session" ? "Ends on assistant or database disconnect, or revocation." + (persistent ? "" : " Approve access again after reconnecting.")
    : "Ends at the time limit, on assistant or database disconnect, or on revocation.";
  // Until revoked is missing when it is not possible; say why in one sentence.
  const absent = persistent ? "" : " Until revoked is offered only for an assistant with its own security key, and not for SQLite files.";
  return <div className="ai-duration">
    <label>Access duration<select aria-label="Access duration" aria-describedby={note} value={value} disabled={disabled} onChange={event => {
      const choice = choices.find(item => String(item) === event.target.value);
      if (choice !== undefined) change(choice);
    }}>{choices.map(item => <option key={item} value={item}>{durationLabel(item)}</option>)}</select></label>
    <small id={note}>{explanation}{absent}</small>
  </div>;
}

type EditProps = Omit<PickerProps, "change"> & { save: (duration: McpGrantDuration) => Promise<void> };
export function DurationEdit({ value, persistent, disabled, save }: EditProps) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(value);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const pending = useRef(false);
  const root = useRef<HTMLDivElement>(null);
  const focusOnChange = useRef(false);
  useLayoutEffect(() => {
    if (focusOnChange.current) root.current?.querySelector<HTMLElement>(editing ? "select" : "button")?.focus();
    focusOnChange.current = false;
  }, [editing]);

  async function apply() {
    if (pending.current || disabled || draft === value) return;
    pending.current = true;
    setBusy(true);
    setMessage("");
    try {
      await save(draft);
      focusOnChange.current = root.current?.contains(document.activeElement) ?? false;
      setEditing(false);
      setMessage("Duration saved.");
    } catch {
      setMessage("Duration update was not confirmed. Check the current grant before trying again.");
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }
  return <div ref={root} className="ai-duration-edit">{editing ? <>
    <DurationPicker value={draft} change={setDraft} disabled={busy || disabled} persistent={persistent}/>
    <div className="ai-buttons"><button disabled={busy || disabled || draft === value} onClick={() => void apply()}>
      {busy ? "Saving…" : "Save duration"}</button>
      <button disabled={busy} onClick={() => {
        focusOnChange.current = true;
        setEditing(false);
        setMessage("");
      }}>Cancel</button></div>
  </> : <button disabled={disabled} onClick={() => {
    focusOnChange.current = true;
    setDraft(value);
    setEditing(true);
    setMessage("");
  }}>Change duration…</button>}
    {disabled && editing && <p role="status">Duration editing is unavailable while access is paused or being updated.</p>}
    {message && <p role="status">{message}</p>}
  </div>;
}
