import { useRef, useState, type KeyboardEvent, type Ref } from "react";
import { Icon } from "./icons";
import "./grid-edit-controls.css";
import "./compact-grid.css";

export type GridValueKind = "text" | "long_text" | "boolean" | "enum" | "integer" | "decimal" | "json" | "date" | "time" | "datetime";

export function gridValueKind(nativeType: string): GridValueKind {
  const type = nativeType.toLowerCase();
  if (/^(bool(?:ean)?|bit)$/.test(type)) return "boolean";
  if (/^date$/.test(type)) return "date";
  if (/^(?:timestamp|datetime|smalldatetime)/.test(type)) return "datetime";
  if (/^(?:time\b|timetz)/.test(type)) return "time";
  if (/^(?:jsonb?|bson)\b/.test(type)) return "json";
  if (/^(?:decimal|numeric|float|double|real|money|smallmoney)/.test(type)) return "decimal";
  if (/^(?:tinyint|smallint|mediumint|bigint|integer|int\b|int[248]\b|oid\b)/.test(type)) return "integer";
  if (/^(?:text|tinytext|mediumtext|longtext|ntext|varchar|nvarchar|char|nchar|bpchar)|\(max\)$/.test(type)) return "long_text";
  return "text";
}

type Input = HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement;
type ValueProps = {
  label: string;
  nativeType: string;
  kind?: GridValueKind;
  options?: readonly string[];
  value: string;
  onChange: (value: string) => void;
  disabled?: boolean;
  autoFocus?: boolean;
  maxLength?: number;
  singleLine?: boolean;
  unselected?: boolean;
  placeholder?: string;
  invalid?: boolean;
  pickerIcons?: boolean;
  describedBy?: string;
  dateTimeSeparator?: "T" | " ";
  inputRef?: Ref<Input>;
};

// Keep the typed date and time intact, including offsets and the engine's
// date-time separator. The pickers only replace the part they edit.
function TemporalInput({ label, nativeType, kind, value, onChange, dateTimeSeparator, pickerIcons, inputRef, ...props }:
  Omit<ValueProps, "kind" | "options"> & { kind: "date" | "time" | "datetime" }) {
  const date = /^(\d{4,}-\d{2}-\d{2})(?=$|[Tt ])([Tt]| +)?/.exec(value);
  const timeText = kind === "datetime" && date ? value.slice(date[0].length) : value;
  const clock = /^((?:[01]\d|2[0-3]):[0-5]\d)(:(?:[0-5]\d|60)(?:\.\d+)?)?( ?(?:[+-]\d{2}(?::?\d{2}){0,2}|[a-z][a-z_0-9/+\-]*))?$/i.exec(timeText);
  const pickerClock = clock && !/^(?:am|pm)$/i.test(clock[3]?.trim() ?? "") ? clock : null;
  const offsetRequired = /^datetimeoffset\b/i.test(nativeType);
  const separator = date?.[2] ?? dateTimeSeparator ?? (/^(?:datetime2|datetimeoffset|smalldatetime)\b/i.test(nativeType) ? "T" : " ");
  const defaultOffset = offsetRequired ? "+00:00" : "";
  const clockAvailable = (kind !== "datetime" || !!date) && (!timeText || !!pickerClock);
  return <span className="grid-value-temporal">
    <input aria-label={label} aria-describedby={props.describedBy} aria-invalid={props.invalid || undefined}
      data-dialog-autofocus={props.autoFocus || undefined}
      value={value} disabled={props.disabled} autoFocus={props.autoFocus} maxLength={props.maxLength}
      onChange={event => onChange(event.target.value)} spellCheck={false}
      ref={inputRef as Ref<HTMLInputElement>} autoComplete="off"
      placeholder={kind === "time" ? "HH:mm:ss" : kind === "date" ? "YYYY-MM-DD" : "YYYY-MM-DD" + separator + "HH:mm:ss"}/>
    {kind !== "time" && <TemporalPicker type="date" label={label} value={date?.[1] ?? ""} disabled={props.disabled} icon={pickerIcons}
      pick={picked => {
        if (!picked) return;
        onChange(kind === "date" ? picked : picked + separator + (date && timeText ? timeText : "00:00:00" + defaultOffset));
      }}/>}
    {kind !== "date" && <TemporalPicker type="time" label={label} value={pickerClock?.[1] ?? ""}
      disabled={props.disabled || !clockAvailable} icon={pickerIcons}
      pick={picked => {
        if (!picked || !clockAvailable) return;
        onChange((kind === "datetime" ? date![1] + separator : "") + picked.slice(0, 5) +
          (pickerClock?.[2] ?? ":00") + (pickerClock?.[3] ?? defaultOffset));
      }}/>}
  </span>;
}

export function GridValueInput({label, nativeType, kind = gridValueKind(nativeType), options = [], value, onChange, disabled, autoFocus,
  maxLength, singleLine, unselected, placeholder, invalid, pickerIcons, describedBy, dateTimeSeparator, inputRef}: ValueProps) {
  const attributes = {
    "aria-label": label, "aria-describedby": describedBy, "aria-invalid": invalid || undefined,
    "data-dialog-autofocus": autoFocus || undefined, value, disabled, autoFocus,
    onChange: (event: React.ChangeEvent<Input>) => onChange(event.target.value),
  };
  if (kind === "boolean" || (kind === "enum" && options.length)) {
    const choices = kind === "boolean" ? ["true", "false"] : options;
    let noChoice = "";
    while (choices.includes(noChoice)) noChoice += "_";
    const unset = unselected || !choices.includes(value);
    return <select {...attributes} value={unset ? noChoice : value} ref={inputRef as Ref<HTMLSelectElement>}>
      {unset && <option value={noChoice} disabled>{placeholder || value || "Choose a value"}</option>}
      {choices.map(choice => <option key={choice} value={choice}>{choice || "Empty string"}</option>)}
    </select>;
  }
  const text = { ...attributes, maxLength, spellCheck: false };
  if (!singleLine && (kind === "long_text" || kind === "json")) {
    return <textarea {...text} placeholder={placeholder} ref={inputRef as Ref<HTMLTextAreaElement>} rows={2}/>;
  }
  if (kind === "date" || kind === "time" || kind === "datetime") {
    return <TemporalInput label={label} nativeType={nativeType} kind={kind} value={value} onChange={onChange}
      disabled={disabled} autoFocus={autoFocus} maxLength={maxLength} describedBy={describedBy} invalid={invalid}
      dateTimeSeparator={dateTimeSeparator} pickerIcons={pickerIcons} inputRef={inputRef}/>;
  }
  return <input {...text} ref={inputRef as Ref<HTMLInputElement>} autoComplete="off"
    placeholder={placeholder} inputMode={kind === "decimal" || kind === "integer" ? "decimal" : undefined}/>;
}

function TemporalPicker({type, label, value, disabled, icon, pick}: {
  type: "date" | "time"; label: string; value: string; disabled?: boolean; icon?: boolean; pick: (value: string) => void;
}) {
  function open(input: HTMLInputElement) {
    try { input.showPicker?.(); } catch { /* Native input remains available in WebViews without programmatic picker access. */ }
  }
  const input = <input className="grid-value-picker" type={type} aria-label={label + " " + type + " picker"}
    value={value} disabled={disabled} onChange={event => pick(event.target.value)}
    onClick={icon ? event => open(event.currentTarget) : undefined}
    onKeyDown={icon ? event => {
      if (event.key === " " || event.key === "Enter") {
        event.preventDefault();
        open(event.currentTarget);
      }
    } : undefined}/>;
  return icon ? <span className="grid-picker-button" title={"Choose " + type}>
    {input}<Icon name={type === "date" ? "calendar" : "clock"}/>
  </span> : input;
}

export type GridEditDirection = "forward" | "backward" | "down";

export function gridEditKey(event: KeyboardEvent, {cancel, accept, stageButton}: {
  cancel: () => void;
  accept: (direction: GridEditDirection) => boolean | void;
  stageButton?: HTMLButtonElement | null;
}) {
  if (event.defaultPrevented || event.nativeEvent.isComposing) return;
  if (event.key === "Escape") {
    event.preventDefault();
    event.stopPropagation();
    cancel();
    return;
  }
  if (event.altKey || event.ctrlKey || event.metaKey) return;
  const target = event.target;
  // Value fields, choice lists, pickers and the NULL checkbox stage and move on. Buttons keep their own Enter.
  if (!(target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement ||
    target instanceof HTMLInputElement && !["button", "submit", "reset", "file"].includes(target.type))) return;
  const tab = event.key === "Tab";
  if (!tab && (event.key !== "Enter" || event.shiftKey)) return;
  // Tab moves through a date and time value's own pickers before it leaves the cell.
  if (tab && !event.shiftKey && [...target.closest(".grid-value-temporal")?.querySelectorAll(".grid-value-picker:enabled") ?? []]
    .some(picker => target.compareDocumentPosition(picker) & Node.DOCUMENT_POSITION_FOLLOWING)) return;
  event.stopPropagation();
  const applied = accept(tab ? event.shiftKey ? "backward" : "forward" : "down");
  if (!tab || applied !== false) event.preventDefault();
  // WebKit can skip the editor's buttons on Tab. Keep the failed edit open
  // and move to Stage without invoking it. Shift+Tab still exits backwards.
  else if (!event.shiftKey && stageButton && !stageButton.disabled) {
    event.preventDefault();
    stageButton.focus();
  }
}

// Associate displayed rows with staged changes once per native snapshot.
// Never match inserts or keyless rows using a display index or two nulls.
export function indexGridRows<Row, Change extends {original: Row | null}>(
  rows: readonly Row[], changes: readonly Change[] | undefined, identity: (row: Row) => string | null,
) {
  const byKey = new Map<string, Change>();
  for (const change of changes ?? []) {
    if (!change.original) continue;
    const key = identity(change.original);
    if (key !== null && !byKey.has(key)) byKey.set(key, change);
  }
  const keys = rows.map(identity);
  return { keys, staged:keys.map(key => key === null ? undefined : byKey.get(key)) };
}

export function useGridSelection() {
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const anchor = useRef<string | null>(null);
  function clear() {
    anchor.current = null;
    setSelected(new Set());
  }
  function toggle(key: string, pageKeys: readonly string[], extend = false) {
    const from = anchor.current === null ? -1 : pageKeys.indexOf(anchor.current);
    const to = pageKeys.indexOf(key);
    if (!extend || from < 0 || to < 0) anchor.current = key;
    setSelected(previous => {
      const next = new Set(previous);
      if (extend && from >= 0 && to >= 0) {
        for (const row of pageKeys.slice(Math.min(from, to), Math.max(from, to) + 1)) next.add(row);
      } else if (!next.delete(key)) next.add(key);
      return next;
    });
  }
  function togglePage(pageKeys: readonly string[]) {
    if (!pageKeys.length) return;
    anchor.current = null;
    setSelected(previous => {
      const next = new Set(previous);
      const remove = pageKeys.every(key => previous.has(key));
      for (const key of pageKeys) {
        if (remove) next.delete(key);
        else next.add(key);
      }
      return next;
    });
  }
  return { selected, toggle, togglePage, clear };
}

export type GridRowSelection = {
  keys: ReadonlySet<string>;
  rowKey: (row: number) => string | null;
  toggle: (key: string, range?: boolean) => void;
  togglePage: () => void;
};

export function GridRowCheckbox({label, checked, partial = false, disabled, toggle}: {
  label: string; checked: boolean; partial?: boolean; disabled?: boolean; toggle: (extend: boolean) => void;
}) {
  return <input type="checkbox" aria-label={label} checked={checked} disabled={disabled}
    ref={element => { if (element) element.indeterminate = partial; }}
    onMouseDown={event => {
      // WebKit otherwise focuses the parent grid and selects its first visible cell.
      if (event.button !== 0) return;
      event.preventDefault();
      event.currentTarget.focus({ preventScroll: true });
    }}
    onClick={event => {
      event.stopPropagation();
      toggle(event.shiftKey);
    }}
    onChange={() => {}}/>;
}
