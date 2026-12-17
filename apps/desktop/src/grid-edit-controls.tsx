import { useRef, useState, type KeyboardEvent, type Ref } from "react";
import { Icon } from "./icons";
import "./grid-edit-controls.css";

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
  inputRef?: Ref<Input>;
};

export function GridValueInput({label, nativeType, kind = gridValueKind(nativeType), options = [], value, onChange, disabled, autoFocus,
  maxLength, singleLine, unselected, placeholder, invalid, pickerIcons, inputRef}: ValueProps) {
  const attributes = {
    "aria-label": label, "aria-invalid": invalid || undefined, "data-dialog-autofocus": autoFocus || undefined,
    value, disabled, autoFocus,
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
    const parsedDate = /^\d{4}-\d{2}-\d{2}/.exec(value)?.[0] ?? "";
    const clockStart = kind === "datetime" ? 11 : 0;
    const parsedClock = /^\d{2}:\d{2}/.exec(value.slice(clockStart))?.[0] ?? "";
    return <span className="grid-value-temporal">
      <input {...text} ref={inputRef as Ref<HTMLInputElement>} autoComplete="off"
        placeholder={kind === "time" ? "HH:mm:ss" : kind === "date" ? "YYYY-MM-DD" : "YYYY-MM-DD HH:mm:ss"}/>
      {kind !== "time" && <TemporalPicker type="date" label={label} value={parsedDate} disabled={disabled} icon={pickerIcons}
        pick={picked => {
          if (!picked) return;
          if (kind === "datetime") onChange(picked + (parsedDate && value.length > 10 ? value.slice(10) : " 00:00:00"));
          else onChange(picked);
        }}/>}
      {kind !== "date" && <TemporalPicker type="time" label={label} value={parsedClock}
        disabled={disabled || kind === "datetime" && !parsedDate} icon={pickerIcons}
        pick={picked => {
          if (!picked) return;
          onChange(value.slice(0, clockStart) + picked + (parsedClock ? value.slice(clockStart + 5) : ":00"));
        }}/>}
    </span>;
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

export function gridEditKey(event: KeyboardEvent, {cancel, accept}: {
  cancel: () => void;
  accept: (direction: GridEditDirection) => void;
}) {
  if (event.nativeEvent.isComposing) return;
  if (event.key === "Escape") {
    event.preventDefault();
    event.stopPropagation();
    cancel();
  } else if (event.key === "Tab" || event.key === "Enter" && !event.shiftKey) {
    event.preventDefault();
    event.stopPropagation();
    accept(event.key === "Enter" ? "down" : event.shiftKey ? "backward" : "forward");
  }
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
    onClick={event => {
      event.stopPropagation();
      toggle(event.shiftKey);
    }}
    onChange={() => {}}/>;
}
