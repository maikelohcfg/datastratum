import { useRef, useState, type ReactNode } from "react";
import type { KeyGridItem, KeyGridQuery, KeyGridReceipt, KeyGridReview } from "../../../packages/contracts/src/index";
import { base64, byteCount, editableText, escapedKey, formatBytes, hex, replacementBytes, reviewKey } from "./key-bytes";
import type { KeyRecovery } from "./grid-recovery";
import { confirmWrite, GridDialog, PageCheckbox, VerificationNotice, useNativeGridReview } from "./nosql-grid-controls";
import { keyFault } from "./key-read";
import { Icon } from "./icons";
import { GridQueryChip } from "./grid-query-form";

type Format = "UTF-8" | "Hex" | "Base64";
export const emptyKeyQuery: KeyGridQuery = { pattern: null, exact: null };
export const keyIdentity = (key: number[]) => base64(key);

export function useKeyGrid(sessionId: string, recovery: KeyRecovery, hash?: string) {
  return useNativeGridReview<KeyGridReview, KeyGridReceipt>("key", sessionId, reason =>
    reason instanceof Error ? reason.message : keyFault(reason).message, recovery, hash === undefined ? null : "hash/" + hash,
    review => ({ reviewId: review.reviewId, status: "unknown", affected: null, code: null }));
}

// An encoding is a view of bytes, never a request to reinterpret the
// characters on screen. Keep an incomplete draft in its current format.
function useBytes(initial: number[] = []) {
  const [format, setFormat] = useState<Format>(() => editableText(initial) === null ? "Hex" : "UTF-8");
  const [text, setText] = useState(() => formatBytes(initial, format)!);
  const { bytes, problem } = replacementBytes(text, format, !text);
  function encoding(disabled?: boolean) {
    return <select value={format} disabled={disabled || !bytes} onChange={event => {
      if (!bytes) return;
      const next = event.target.value as Format;
      const converted = formatBytes(bytes, next);
      if (converted !== null) { setFormat(next); setText(converted); }
    }}>
      <option disabled={!!bytes && editableText(bytes) === null}>UTF-8</option><option>Hex</option><option>Base64</option>
    </select>;
  }
  return { text, setText, encoding, bytes, problem };
}

export function KeyQueryDialog({ mode, current, field, submit, close }: {
  mode: "pattern" | "exact"; current?: KeyGridQuery; field?: boolean;
  submit: (query: KeyGridQuery) => void; close: () => void;
}) {
  const input = useBytes(current?.[mode] ?? []);
  function find() {
    if (input.bytes) { submit({ ...emptyKeyQuery, [mode]: input.bytes }); close(); }
  }
  const target = field ? "field" : "key";
  const title = mode === "exact" ? "Find exact " + target : "Filter " + target + " names";
  return <GridDialog title={title} close={close} footer={<>
    <button className="kb-button" onClick={close}>Cancel</button>
    <button className="kb-button kb-primary" disabled={input.bytes === undefined}
      onClick={find}>
      {mode === "exact" ? "Find " + target : "Apply filter"}</button>
  </>}>
    <label>{mode === "exact" ? field ? "Field name" : "Key name" : "Name pattern"}
      <textarea value={input.text} onChange={event => input.setText(event.target.value)}
        onKeyDown={event => {
          if (event.key === "Enter" && !event.nativeEvent.isComposing && !event.shiftKey) { event.preventDefault(); find(); }
        }} autoFocus spellCheck={false}/></label>
    <label>Encoding {input.encoding()}</label>
    <p>{mode === "pattern" ? "Use * for any text, as in orders:*. " : ""}Enter to search · Shift + Enter for a new line.</p>
    {input.problem && <p role="alert">{input.problem}</p>}
  </GridDialog>;
}

export function KeyGridEntry({ field, existing, busy, error, close, submit }: {
  field?: boolean; existing?: { name: number[]; value: number[] };
  busy: boolean; error: string; close: () => void; submit: (name: number[], value: number[]) => Promise<boolean>;
}) {
  const nameInput = useBytes(existing?.name), valueInput = useBytes(existing?.value);
  const title = existing ? "Change field value" : field ? "Insert hash field" : "Insert string key";
  async function stage() {
    if (nameInput.bytes && valueInput.bytes && await submit(nameInput.bytes, valueInput.bytes)) close();
  }
  return <GridDialog title={title} busy={busy} close={close} footer={<>
    <button className="kb-button" disabled={busy} onClick={close}>Cancel</button>
    <button className="kb-button kb-primary" disabled={busy || !nameInput.bytes || !valueInput.bytes} onClick={() => void stage()}>
      {existing ? "Review change" : "Review insert"}</button>
  </>}>
    <label>{field ? "Field name" : "Key name"}<textarea value={nameInput.text} readOnly={!!existing} disabled={busy}
      onChange={event => nameInput.setText(event.target.value)} autoFocus={!existing} spellCheck={false}/></label>
    <label>{field ? "Field name encoding" : "Key encoding"} {nameInput.encoding(busy)}</label>
    <label>Value <textarea value={valueInput.text} disabled={busy} onChange={event => valueInput.setText(event.target.value)}
      autoFocus={!!existing} spellCheck={false} onKeyDown={event => {
        if ((event.metaKey || event.ctrlKey) && event.key === "Enter" && !event.nativeEvent.isComposing) {
          event.preventDefault();
          if (!busy && !event.repeat) void stage();
        }
      }}/></label>
    <label>Value encoding {valueInput.encoding(busy)}</label>
    <p>Empty inputs represent zero bytes. Ctrl or ⌘ + Enter opens review.</p>
    {(error || nameInput.problem || valueInput.problem) && <p role="alert">{error || nameInput.problem || valueInput.problem}</p>}
  </GridDialog>;
}

export function KeyGridToolbar({
  scope, keys, selected, disabled, sorted, toggle, sort, remove, filter, exact, clear, insert, query, search, wrap,
}: {
  scope: "keys" | "fields"; keys: string[]; selected: ReadonlySet<string>; disabled: boolean; sorted: boolean; query?: KeyGridQuery;
  toggle: () => void; sort: () => void; remove?: () => void; filter: () => void;
  exact: () => void; clear?: () => void; insert?: () => void; search?: ReactNode; wrap?: ReactNode;
}) {
  const count = keys.filter(key => selected.has(key)).length;
  const sortButton = useRef<HTMLButtonElement>(null);
  const mode = query?.exact != null ? "exact" : query?.pattern != null ? "pattern" : null;
  const bytes = mode && query ? query[mode] : null;
  const term = mode === "exact" ? (scope === "keys" ? "Exact key" : "Exact field") : "MATCH";
  return <><div className="nosql-grid-tools">
    {search}
    {scope === "fields" && <PageCheckbox label={"Select all " + scope + " in this batch"} checked={keys.length > 0 && count === keys.length}
      mixed={count > 0 && count < keys.length} disabled={disabled || !keys.length} change={toggle}/>}
    <button className="kb-button" disabled={disabled} onClick={filter}><Icon name="sliders"/>Filter…</button>
    <button className="kb-button" disabled={disabled} onClick={exact}>Find exact…</button>
    <button ref={sortButton} className="kb-button" disabled={disabled || !sorted && keys.length < 2} onClick={sort}>
      {sorted ? "Server order" : "Sort this batch"}</button>
    {wrap}
    {insert && <button className="kb-button kb-primary" disabled={disabled} onClick={insert}><Icon name="plus"/>Insert field…</button>}
    {remove && <button className="kb-button nosql-delete" disabled={disabled || !count || count > 24} onClick={remove}><Icon name="trash"/>Delete selected</button>}
    {remove && count > 0 && <small>{count > 24 ? "Select up to 24 per review." : count + " selected"}</small>}
  </div>
  {(bytes && clear || sorted) && <div className="grid-query-chips" role="group" aria-label="Active filters and sorts">
    {bytes && clear && <GridQueryChip label={term + " " + (bytes.length ? escapedKey(bytes) : "(empty bytes)")}
      description={mode === "pattern" ? "MATCH filter" : "exact lookup"} disabled={disabled} edit={mode === "pattern" ? filter : exact} remove={clear}/>}
    {sorted && <GridQueryChip label="1 · Byte order ↑" description="byte order for this batch" disabled={disabled}
      edit={() => sortButton.current?.focus()} remove={sort}/>}
  </div>}</>;
}

function expiry(item: KeyGridItem) {
  if (item.expiresAt == null) return "No expiry";
  const date = new Date(Number(item.expiresAt));
  return Number.isNaN(date.valueOf()) ? item.expiresAt + " UTC milliseconds" : date.toISOString();
}

function ReviewBytes({ bytes }: { bytes: number[] }) {
  if (!bytes.length) return <code>0 bytes</code>;
  const text = editableText(bytes);
  if (text === null) return <>Hex · <code>{hex(bytes)}</code></>;
  return <><code>{JSON.stringify(text)}</code>
    <details><summary>Hex · {byteCount(bytes.length)}</summary><code>{hex(bytes)}</code></details></>;
}

export function KeyMutationReview({ grid, refresh, reopen }: {
  grid: ReturnType<typeof useKeyGrid>; refresh: () => void; reopen?: () => void;
}) {
  const { review, receipt, busy, error, observations } = grid;
  if (!review) return null;
  const deleting = review.items.every(item => item.proposed === null);
  const fields = review.items.every(item => item.field !== null);
  const count = review.items.length;
  const selection = count + " " + (fields ? "field" : "key") + (count === 1 ? "" : "s");
  const close = () => { void grid.dismiss(); if (receipt?.status === "applied") refresh(); };
  const title = receipt ? "Key server write receipt" : deleting ? "Review " + (fields ? "hash field" : "key") + " deletion" : "Review key server change";
  return <GridDialog guide={receipt?.status === "unknown" ? "recovery" : fields ? "hash" : "keys"} title={title} target={[review.target.environment, review.target.engine, review.target.connectionName + " / DB " + review.target.database].filter(Boolean).join(" · ")}
    busy={busy} close={close} footer={<>
      <button className="kb-button" disabled={busy} onClick={close}>{receipt ? "Close" : "Cancel review"}</button>
      {receipt?.status === "unknown" && !observations.length && <>
        {reopen && <button className="kb-button" disabled={busy} onClick={reopen}>Reopen session</button>}
        <button className="kb-button kb-primary" disabled={busy} onClick={() => void grid.verify()}>{grid.missing ? "Check for receipt" : "Verify current state"}</button></>}
      {!receipt && <button className={deleting ? "kb-button nosql-confirm-delete" : "kb-button kb-primary"} disabled={busy} {...confirmWrite(grid.apply)}>
        {deleting ? "Delete " + selection : "Apply change"}</button>}
    </>}>
    {!receipt && deleting && !fields && <p>Delete {selection} and {count === 1 ? "its value" : "their values"} from this database? This cannot be undone.</p>}
    {!receipt && deleting && fields && <p>Delete {selection} from this hash? Deleting the last field also removes its hash key and expiry. This cannot be undone.</p>}
    {receipt?.status === "unknown" && <VerificationNotice observations={observations} error={error} missing={grid.missing ? review.reviewId : undefined}/>}
    <ol className="nosql-review-items">{review.items.map((item, index) => <li key={index}>
      <div><code>{item.key.length ? reviewKey(item.key) : "Empty key · 0 bytes"}</code>{item.field !== null && <> / <code>{item.field.length ? reviewKey(item.field) : "Empty field · 0 bytes"}</code></>}</div>
      <small>{item.nativeType} · {expiry(item)}</small>
      {item.original !== null && <div>Original <ReviewBytes bytes={item.original}/></div>}
      {item.proposed !== null && <div>Proposed <ReviewBytes bytes={item.proposed}/></div>}
    </li>)}</ol>
    {receipt && <p role="status">{receipt.status === "unknown" ? "Outcome unknown" : receipt.status}
      {receipt.affected != null && " · " + receipt.affected + " affected"}{receipt.code && " · " + receipt.code}</p>}
    {receipt?.status !== "unknown" && error && <p role="status">{error}</p>}
  </GridDialog>;
}

export function compareKeyBytes(left: number[], right: number[]) {
  for (let i = 0; i < Math.min(left.length, right.length); i++) {
    if (left[i] !== right[i]) return left[i] - right[i];
  }
  return left.length - right.length;
}
