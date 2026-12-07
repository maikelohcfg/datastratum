import { useRef, useState } from "react";
import type { KeyGridItem, KeyGridQuery, KeyGridReceipt, KeyGridReview } from "../../../packages/contracts/src/index";
import { base64, escapedKey, hex, replacementBytes } from "./key-bytes";
import { GridDialog, PageCheckbox, useNativeGridReview } from "./nosql-grid-controls";
import { keyFault } from "./key-read";
import { GridQueryChip } from "./grid-query-form";

type Format = "UTF-8" | "Hex" | "Base64";
export const emptyKeyQuery: KeyGridQuery = { pattern: null, exact: null };
export const keyIdentity = (key: number[]) => base64(key);

export function useKeyGrid(sessionId: string) {
  return useNativeGridReview<KeyGridReview, KeyGridReceipt>("key", sessionId, reason =>
    reason instanceof Error ? reason.message : keyFault(reason).message);
}

function parsed(text: string, format: Format) {
  if (!text) return { bytes: [] };
  if (format !== "UTF-8") return replacementBytes(text, format, false);
  const bytes = [...new TextEncoder().encode(text)];
  return bytes.length <= 4096 ? { bytes } : { problem: "Use up to 4,096 UTF-8 bytes." };
}

export function KeyQueryDialog({ mode, current, field, submit, close }: {
  mode: "pattern" | "exact"; current?: KeyGridQuery; field?: boolean;
  submit: (query: KeyGridQuery) => void; close: () => void;
}) {
  const [format, setFormat] = useState<Format>(current?.[mode] != null ? "Hex" : "UTF-8");
  const [text, setText] = useState(hex(current?.[mode] ?? []));
  const input = parsed(text, format);
  const target = field ? "field" : "key";
  const title = mode === "exact" ? "Find exact " + target : "Filter " + target + " names";
  return <GridDialog title={title} close={close} footer={<>
    <button className="kb-button" onClick={close}>Cancel</button>
    <button className="kb-button kb-primary" disabled={input.bytes === undefined}
      onClick={() => { if (input.bytes) { submit({ ...emptyKeyQuery, [mode]: input.bytes }); close(); } }}>
      {mode === "exact" ? "Find " + target : "Apply filter"}</button>
  </>}>
    <label>Encoding <select value={format} onChange={event => setFormat(event.target.value as Format)}>
      <option>UTF-8</option><option>Hex</option><option>Base64</option></select></label>
    <label>{mode === "exact" ? "Exact " + target + " bytes" : "Native glob pattern"}
      <textarea value={text} maxLength={12288} onChange={event => setText(event.target.value)} autoFocus spellCheck={false}/></label>
    {mode === "pattern" && <p>Use the server’s MATCH syntax, such as orders:*.</p>}
    {input.problem && <p role="alert">{input.problem}</p>}
  </GridDialog>;
}

export function KeyGridEntry({ field, existing, busy, error, close, submit }: {
  field?: boolean; existing?: { name: number[]; value: number[] };
  busy: boolean; error: string; close: () => void; submit: (name: number[], value: number[]) => Promise<boolean>;
}) {
  const [name, setName] = useState(existing ? hex(existing.name) : "");
  const [nameFormat, setNameFormat] = useState<Format>(existing ? "Hex" : "UTF-8");
  const [value, setValue] = useState(existing ? hex(existing.value) : "");
  const [format, setFormat] = useState<Format>(existing ? "Hex" : "UTF-8");
  const nameInput = parsed(name, nameFormat), valueInput = parsed(value, format);
  const title = existing ? "Change field value" : field ? "Insert hash field" : "Insert string key";
  async function stage() {
    if (nameInput.bytes && valueInput.bytes && await submit(nameInput.bytes, valueInput.bytes)) close();
  }
  return <GridDialog title={title} busy={busy} close={close} footer={<>
    <button className="kb-button" disabled={busy} onClick={close}>Cancel</button>
    <button className="kb-button kb-primary" disabled={busy || !nameInput.bytes || !valueInput.bytes} onClick={() => void stage()}>
      {existing ? "Review change" : "Review insert"}</button>
  </>}>
    <label>{field ? "Field name encoding" : "Key encoding"}
      <select value={nameFormat} disabled={busy || !!existing} onChange={event => setNameFormat(event.target.value as Format)}>
        <option>UTF-8</option><option>Hex</option><option>Base64</option></select></label>
    <label>{field ? "Field name" : "Key name"}<textarea value={name} readOnly={!!existing} disabled={busy}
      maxLength={12288} onChange={event => setName(event.target.value)} autoFocus={!existing} spellCheck={false}/></label>
    <label>Value encoding <select value={format} disabled={busy} onChange={event => setFormat(event.target.value as Format)}>
      <option>UTF-8</option><option>Hex</option><option>Base64</option></select></label>
    <label>Value bytes <textarea value={value} disabled={busy} maxLength={12288} onChange={event => setValue(event.target.value)}
      autoFocus={!!existing} spellCheck={false}/></label>
    <p>An empty input represents zero bytes.</p>
    {(error || nameInput.problem || valueInput.problem) && <p role="alert">{error || nameInput.problem || valueInput.problem}</p>}
  </GridDialog>;
}

export function KeyGridToolbar({
  scope, keys, selected, disabled, sorted, toggle, sort, remove, filter, exact, clear, insert, query,
}: {
  scope: "keys" | "fields"; keys: string[]; selected: ReadonlySet<string>; disabled: boolean; sorted: boolean; query?: KeyGridQuery;
  toggle: () => void; sort: () => void; remove: () => void; filter: () => void;
  exact: () => void; clear?: () => void; insert: () => void;
}) {
  const count = keys.filter(key => selected.has(key)).length;
  const sortButton = useRef<HTMLButtonElement>(null);
  const mode = query?.exact != null ? "exact" : query?.pattern != null ? "pattern" : null;
  const bytes = mode && query ? query[mode] : null;
  const term = mode === "exact" ? (scope === "keys" ? "Exact key" : "Exact field") : "MATCH";
  return <><div className="nosql-grid-tools">
    <PageCheckbox label={"Select all " + scope + " in this batch"} checked={keys.length > 0 && count === keys.length}
      mixed={count > 0 && count < keys.length} disabled={disabled || !keys.length} change={toggle}/>
    <button className="kb-button" disabled={disabled} onClick={filter}>Filter…</button>
    <button className="kb-button" disabled={disabled} onClick={exact}>Find exact…</button>
    <button ref={sortButton} className="kb-button" disabled={disabled || !sorted && keys.length < 2} onClick={sort}>
      {sorted ? "Server order" : "Sort this batch"}</button>
    <button className="kb-button" disabled={disabled} onClick={insert}>{scope === "keys" ? "Insert string…" : "Insert field…"}</button>
    <button className="kb-button" disabled={disabled || !count || count > 24} onClick={remove}>Delete selected</button>
    {count > 0 && <small>{count > 24 ? "Select up to 24 per review." : count + " selected"}</small>}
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

export function KeyMutationReview({ grid, refresh, reopen }: {
  grid: ReturnType<typeof useKeyGrid>; refresh: () => void; reopen?: () => void;
}) {
  const { review, receipt, busy, error, observations } = grid;
  if (!review) return null;
  const deleting = review.items.every(item => item.proposed === null);
  const fields = review.items.every(item => item.field !== null);
  const close = () => { void grid.dismiss(receipt?.status === "unknown" && !observations.length); if (receipt?.status === "applied") refresh(); };
  const title = receipt ? "Key server write receipt" : deleting ? "Review " + (fields ? "hash field" : "key") + " deletion" : "Review key server change";
  return <GridDialog title={title} target={review.target.engine + " · " + review.target.connectionName + " / DB " + review.target.database}
    busy={busy} close={close} footer={<>
      <button className="kb-button" disabled={busy} onClick={close}>{receipt ? "Close" : "Cancel review"}</button>
      {receipt?.status === "unknown" && !observations.length && <>
        {reopen && <button className="kb-button" disabled={busy} onClick={reopen}>Reopen session</button>}
        <button className="kb-button" disabled={busy} onClick={() => void grid.verify()}>Verify current state</button></>}
      {!receipt && <button className="kb-button kb-primary" disabled={busy} onClick={() => void grid.apply()}>
        {deleting ? "Delete " + (fields ? "fields" : "keys") : "Apply change"}</button>}
    </>}>
    {!receipt && deleting && fields && <p>Deleting the last field also removes its hash key and expiry.</p>}
    <ol>{review.items.map((item, index) => <li key={index}>
      <div><code>{escapedKey(item.key)}</code>{item.field !== null && <> / <code>{item.field.length ? escapedKey(item.field) : "Empty field name"}</code></>}</div>
      <small>{item.nativeType} · {expiry(item)}</small>
      {item.original !== null && <div>Original <code>{item.original.length ? hex(item.original) : "0 bytes"}</code></div>}
      {item.proposed !== null && <div>Proposed <code>{item.proposed.length ? hex(item.proposed) : "0 bytes"}</code></div>}
    </li>)}</ol>
    {receipt && <p role="status">{receipt.status === "unknown" ? "Outcome unknown" : receipt.status}
      {receipt.affected != null && " · " + receipt.affected + " affected"}{receipt.code && " · " + receipt.code}</p>}
    {observations.map((text, i) => <p key={i}>{text}</p>)}
    {error && <p role="status">{error}</p>}
  </GridDialog>;
}

export function compareKeyBytes(left: number[], right: number[]) {
  for (let i = 0; i < Math.min(left.length, right.length); i++) {
    if (left[i] !== right[i]) return left[i] - right[i];
  }
  return left.length - right.length;
}
