import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { GridValueInput, gridValueKind, type GridValueKind } from "./grid-edit-controls";
import "./table-data-controls.css";

import { tablePageSizes } from "./grid-column-order";

/** A read that passed its time budget. The pager shows elapsed time with Keep waiting and Cancel. */
export type SlowRead = {
  /** `Date.now()` when the read started. */
  startedAt: number;
  /** What is running, for example "Reading rows" or "Counting rows". */
  label?: string;
  /** Hide the prompt and give the read another time budget. Omit when only Cancel applies. */
  keepWaiting?: () => void;
  /** Stop the read on the server. */
  cancel: () => void;
};

export function TableDataPager(props: {
  /** The page number, or null when the page's position is unknown (after going to a key value). */
  page: number | null; rowCount: number; pageSize: number; onPageSize: (size: number) => void;
  previous: () => void; next: () => void; canPrevious: boolean; canNext: boolean;
  first?: () => void; seek?: (offset: number) => void; seekLimit?: number;
  rowStart?: number | null; total?: string | null; count?: () => void; cancelCount?: () => void;
  counting?: boolean; navigationProblem?: string;
  /** Read the last page from the end. Enables Last without a count. */
  last?: () => void;
  /** The page was read from the end and its position is unknown. */
  fromEnd?: boolean;
  /**
   * The page's position is unknown, but it is not the final page, for example after
   * Last then Previous or after going to a key value. The page number is empty, the
   * range shows only the row count, and Last stays available while Next is.
   */
  positionUnknown?: boolean;
  /** Approximate total from statistics, as a decimal string. Shown only, never used for page arithmetic. */
  estimate?: string | null;
  /** Jump to a key value. The database parses and compares the value. */
  goToKey?: { label: string; go: (value: string) => void };
  /** A read that passed its time budget. */
  slow?: SlowRead | null;
  disabled?: boolean; pageSizeDisabled?: boolean; children?: ReactNode; pageSizeLabel?: string;
}) {
  const unknown = props.fromEnd || props.positionUnknown;
  const current = unknown || props.page === null ? "" : String(props.page);
  const [input, setInput] = useState(current);
  const [keyInput, setKeyInput] = useState("");
  const [problem, setProblem] = useState("");
  const [keyProblem, setKeyProblem] = useState("");
  const pager = useRef<HTMLDivElement>(null);
  const pageInput = useRef<HTMLInputElement>(null);
  const returnCountFocus = useRef(false);
  const trackCountControl = useCallback((control: HTMLButtonElement | null) => {
    if (!control) return;
    // Capture ownership before React removes the focused control.
    return () => {
      if (document.activeElement === control) returnCountFocus.current = true;
    };
  }, []);
  useLayoutEffect(() => { setInput(current); setProblem(""); }, [current, props.pageSize]);
  const total = props.total != null && /^\d+$/.test(props.total) ? BigInt(props.total) : null;
  const estimate = total === null && props.estimate != null && /^\d+$/.test(props.estimate) ? BigInt(props.estimate) : null;
  const waiting = props.counting || !!props.slow;
  useLayoutEffect(() => {
    if (!returnCountFocus.current) return;
    const group = pager.current;
    if (!group || (document.activeElement !== document.body && document.activeElement !== group)) {
      returnCountFocus.current = false;
      return;
    }
    if (waiting) {
      group.focus({preventScroll: true});
      return;
    }
    returnCountFocus.current = false;
    const input = pageInput.current;
    (input && !input.disabled ? input : group).focus({preventScroll: true});
  }, [waiting, props.disabled, total]);
  const size = BigInt(props.pageSize);
  const finalPage = total === null ? null : total === 0n ? 1n : (total - 1n) / size + 1n;
  const lastStart = finalPage === null ? null : (finalPage - 1n) * size;
  const seekLimit = BigInt(props.seekLimit ?? 0);
  const start = unknown ? null : props.rowStart;
  const end = start == null ? null : start + props.rowCount;
  const rows = props.rowCount.toLocaleString() + (props.rowCount === 1 ? " row" : " rows");
  const range = props.fromEnd ? "Last " + rows
    : end != null && props.rowCount ? `${(start! + 1).toLocaleString()}–${end.toLocaleString()}` : rows;
  const split = props.canNext && props.rowCount < (start == null ? props.pageSize : props.pageSize - start % props.pageSize);
  // Reading from the end needs no count. Without it, Last seeks to the counted final page.
  const canLast = props.last ? !props.fromEnd && props.canNext
    : !!props.seek && lastStart !== null && lastStart <= seekLimit && Number(lastStart) !== start;
  const lastHint = props.last ? undefined
    : finalPage === null ? "Count matching rows to enable Last" : lastStart! > seekLimit ? "Last exceeds the direct navigation limit" : undefined;
  function go() {
    if (!/^\d{1,16}$/.test(input) || Number(input) < 1) {
      setProblem("Enter a positive page number.");
      return;
    }
    const page = BigInt(input);
    if ((finalPage !== null && page > finalPage) || (page - 1n) * size > seekLimit) {
      setProblem(finalPage !== null && page > finalPage ? "That page is past the counted rows." : "That page exceeds the direct navigation limit.");
      return;
    }
    setProblem("");
    props.seek?.(Number((page - 1n) * size));
  }
  function goToKey() {
    if (!props.goToKey) return;
    if (!keyInput) {
      setKeyProblem(`Enter a value for ${props.goToKey.label}.`);
      return;
    }
    setKeyProblem("");
    props.goToKey.go(keyInput);
  }
  const countDisabled = props.disabled || props.counting;
  return <div ref={pager} tabIndex={-1} className="table-data-pager" role="group" aria-label="Table pagination">
    <span className="table-page-limit" role="status">
      <strong>{range}{total !== null ? ` of ${total.toLocaleString()}` : ""}{end === null && !props.fromEnd ? " on this page" : ""}</strong>
      {estimate !== null && <span className="table-page-estimate">about {estimate.toLocaleString()} {estimate === 1n ? "row" : "rows"}</span>}
      {split && <span>Page data limit reached. Select Next to continue{start != null ? " this page" : ""}.</span>}
    </span>
    {props.slow ? <SlowReadControls read={props.slow} track={trackCountControl}/> : <>
      {props.count && total === null && <button ref={trackCountControl} className="mc-button" type="button" aria-disabled={countDisabled}
        title="Count the rows matching the current filters. This may take time." onClick={() => { if (!countDisabled) props.count?.(); }}>
        {props.counting ? "Counting rows…" : "Count matching rows"}
      </button>}
      {props.counting && props.cancelCount && <button ref={trackCountControl} className="mc-button" type="button" onClick={props.cancelCount}>Cancel count</button>}
    </>}
    {props.children}
    <div className="table-page-controls">
      <label>{props.pageSizeLabel ?? "Rows per page"} <select value={props.pageSize}
        aria-label={props.pageSizeLabel ?? "Rows per page"}
        disabled={props.disabled || props.pageSizeDisabled} onChange={event => props.onPageSize(Number(event.target.value))}>
        {tablePageSizes.map(size => <option key={size}>{size}</option>)}
      </select></label>
      {props.first && <PagerButton label="First" disabled={props.disabled || !props.canPrevious} action={props.first}/>}
      <PagerButton label="Previous" disabled={props.disabled || !props.canPrevious} action={props.previous}/>
      {props.seek ? <form onSubmit={event => { event.preventDefault(); go(); }}>
        <label>Page <input ref={pageInput} aria-label="Page number" inputMode="numeric" value={input} disabled={props.disabled}
          aria-invalid={!!problem} onChange={event => { setInput(event.target.value); setProblem(""); }}/></label>
        {finalPage !== null && <span>of {finalPage.toLocaleString()}</span>}
        <button className="mc-button" type="submit" aria-label="Go to page" disabled={props.disabled}>Go</button>
      </form> : !unknown && props.page !== null && <span>Page {props.page}</span>}
      <PagerButton label="Next" disabled={props.disabled || !props.canNext} action={props.next}/>
      {(props.seek || props.last) && <PagerButton label="Last" disabled={props.disabled || !canLast} hint={lastHint}
        action={() => { if (!canLast) return; if (props.last) props.last(); else props.seek?.(Number(lastStart)); }}/>}
      {props.goToKey && <form className="table-page-key" onSubmit={event => { event.preventDefault(); goToKey(); }}>
        <label>Go to <bdi>{props.goToKey.label}</bdi> <input aria-label={`Go to ${props.goToKey.label}`} value={keyInput}
          disabled={props.disabled} spellCheck={false} autoComplete="off" aria-invalid={!!keyProblem}
          onChange={event => { setKeyInput(event.target.value); setKeyProblem(""); }}/></label>
        <button className="mc-button" type="submit" aria-label="Go to key value" disabled={props.disabled}>Go</button>
      </form>}
    </div>
    {(problem || keyProblem || props.navigationProblem) && <span className="table-page-problem" role="alert">
      {problem || keyProblem || props.navigationProblem}</span>}
  </div>;
}

function elapsedText(ms: number) {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  return seconds < 60 ? `${seconds} s` : `${Math.floor(seconds / 60)} min ${String(seconds % 60).padStart(2, "0")} s`;
}

/** Keep waiting and Cancel for a read that runs before its pager exists, such as opening a tab. */
export function SlowReadNotice({read}: { read: SlowRead }) {
  return <p className="sqlite-query-notice" role="status"><SlowReadControls read={read} track={() => undefined}/></p>;
}

function SlowReadControls({read, track}: { read: SlowRead; track: (control: HTMLButtonElement | null) => void }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [read.startedAt]);
  return <span className="table-page-slow">
    <span role="timer" aria-live="off">{read.label ?? "Reading rows"}… {elapsedText(now - read.startedAt)}</span>
    {read.keepWaiting && <button ref={track} className="mc-button" type="button" onClick={read.keepWaiting}>Keep waiting</button>}
    <button ref={track} className="mc-button" type="button" onClick={read.cancel}>Cancel</button>
  </span>;
}

function PagerButton({label, action, disabled, hint}: {
  label: "First" | "Previous" | "Next" | "Last"; action: () => void; disabled?: boolean; hint?: string;
}) {
  const back = label === "First" || label === "Previous";
  return <button type="button" className="mc-button table-page-action" aria-label={`${label} row page`} disabled={disabled}
    onClick={action} title={hint}>
    <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
      <g transform={back ? "translate(16 0) scale(-1 1)" : undefined}>
        <path d="m5 4 4 4-4 4"/>
        {(label === "First" || label === "Last") && <path d="M12 3v10"/>}
      </g>
    </svg>{label}
  </button>;
}

// Reindent the original JSON tokens so decimal spellings, duplicate keys and escapes survive.
function indentJson(value: string) {
  if (value.length > 256_000) throw new Error("Formatting is available for JSON up to 256,000 characters.");
  try { JSON.parse(value); } catch { throw new Error("Enter valid JSON before formatting."); }
  const tokens = value.match(/"(?:\\[\s\S]|[^"\\])*"|[^\s{}[\],:"]+|[{}[\],:]/g) ?? [];
  let depth = 0, outputSize = 0;
  return tokens.map((token, i) => {
    const newline = () => {
      outputSize += 1 + depth * 2;
      if (depth > 128 || outputSize + value.length > 512_000) throw new Error("This JSON exceeds the formatting limit.");
      return "\n" + "  ".repeat(depth);
    };
    if (token === "{" || token === "[") {
      depth++;
      return token + (tokens[i + 1] === "}" || tokens[i + 1] === "]" ? "" : newline());
    }
    if (token === "}" || token === "]") {
      depth--;
      return (tokens[i - 1] === "{" || tokens[i - 1] === "[" ? "" : newline()) + token;
    }
    return token === "," ? "," + newline() : token === ":" ? ": " : token;
  }).join("");
}

export function TableCellEditor({field, rowLabel, value, onChange, onSave, onCancel, canSave, busy, isNull,
  onNullChange, json, multiline, error, nativeType = "", kind, options, saveLabel = "Save cell"}: {
  field: string; rowLabel: string; value: string; onChange: (value: string) => void; onSave: () => void;
  onCancel: () => void; canSave: boolean; busy?: boolean; isNull?: boolean; onNullChange?: (checked: boolean) => void;
  json?: boolean; multiline?: boolean; error?: string; nativeType?: string; kind?: GridValueKind;
  options?: readonly string[]; saveLabel?: string;
}) {
  const type = kind ?? (json ? "json" : multiline ? "long_text" : gridValueKind(nativeType));
  const long = type === "json" || type === "long_text";
  const [expanded, setExpanded] = useState(false);
  const [formatError, setFormatError] = useState("");
  const input = useRef<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement>(null);
  const nullable = useRef<HTMLInputElement>(null);
  const title = useId();
  const focusAfterNull = useRef(false);
  function toggleNull(checked: boolean) {
    focusAfterNull.current = true;
    onNullChange?.(checked);
  }
  useLayoutEffect(() => {
    if (!focusAfterNull.current) return;
    focusAfterNull.current = false;
    (isNull ? nullable.current : input.current)?.focus();
  }, [isNull]);
  useLayoutEffect(() => {
    (input.current?.disabled ? nullable.current : input.current)?.focus();
    setExpanded(false);
    setFormatError("");
  }, [field, rowLabel]);
  return <section aria-labelledby={title} className="table-cell-editor" data-expanded={expanded}
    onKeyDown={event => {
      if (busy || event.nativeEvent.isComposing) return;
      if (event.altKey && !event.shiftKey && !event.ctrlKey && !event.metaKey && event.key.toLowerCase() === "n" && onNullChange) {
        event.preventDefault(); event.stopPropagation();
        if (!event.repeat) toggleNull(!isNull);
      } else if (event.key === "Escape") {
        event.preventDefault(); event.stopPropagation(); onCancel();
      } else if ((event.key === "Enter" || event.key.toLowerCase() === "s") && event.ctrlKey !== event.metaKey && !event.shiftKey && !event.altKey) {
        event.preventDefault(); event.stopPropagation();
        if (canSave && !event.repeat) onSave();
      }
    }}>
    <div className="table-editor-title"><h2 id={title}><bdi>{field}</bdi></h2><span>{rowLabel}</span>
      {long && <button className="text-action" type="button" aria-expanded={expanded}
        onClick={() => setExpanded(!expanded)}>{expanded ? "Collapse editor" : "Expand editor"}</button>}</div>
    <GridValueInput label={"Value for " + field} nativeType={nativeType} kind={type} options={options}
      value={value} onChange={text => { setFormatError(""); onChange(text); }} disabled={busy || isNull} inputRef={input}/>
    <div className="table-editor-actions">
      <button type="button" className="mc-button primary" disabled={busy || !canSave} onClick={onSave}>{saveLabel}</button>
      <button type="button" className="mc-button" disabled={busy} onClick={onCancel}>Cancel</button>
      {onNullChange && <label><input type="checkbox" ref={nullable} checked={!!isNull} disabled={busy}
        title="Set NULL (Alt+N)" onChange={event => toggleNull(event.target.checked)}/> Set NULL</label>}
      {type === "json" && <button type="button" className="text-action" disabled={busy || isNull} onClick={() => {
        try { onChange(indentJson(value)); setFormatError(""); }
        catch (cause) { setFormatError(cause instanceof Error ? cause.message : "Unable to format JSON."); }
      }}>Format JSON</button>}
      <small>{/mac/i.test(navigator.platform) ? "⌘" : "Ctrl"} + Enter to {saveLabel.toLowerCase()} · Esc to cancel</small>
    </div>
    {(error || formatError) && <p role="alert">{error || formatError}</p>}
  </section>;
}
