import { useLayoutEffect, useMemo, useRef, useState } from "react";
import type { MongoDocumentSummary, MongoEqualityFilter, MongoGridComparison } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { asTyped, blank, canonical, checkEntry, fieldsOnPage, options, type Entry, type Op } from "./mongo-filter-value";

const hints: Record<string, string> = {
  String: "Enter text without quotes. Use Shift + Enter for a new line.",
  ObjectId: "24 hexadecimal characters. Paste the ID without quotes.",
  Date: "UTC date (2026-10-31), ISO UTC time ending in Z or epoch milliseconds.",
  Null: "Only a present BSON null matches. Missing fields are excluded.",
  Int64: "Signed 64-bit integer. Every digit is preserved.",
};

export function MongoFilter({ database, collection, docs, applied, comparison, identity = false, preferredField, preferredValue, dismiss, submit }: {
  database: string; collection: string; docs: MongoDocumentSummary[]; applied: MongoEqualityFilter | null; identity?: boolean; dismiss: () => void;
  comparison: MongoGridComparison | null; preferredField?: string; preferredValue?: string;
  submit: (value: MongoEqualityFilter, comparison: MongoGridComparison | null) => Promise<string | false | undefined>;
}) {
  const dialog = useRef<HTMLDialogElement>(null), input = useRef<HTMLInputElement>(null);
  const fields = useMemo(() => fieldsOnPage(docs), [docs]);
  const [field, setField] = useState(identity ? "_id" : preferredField ?? applied?.field ?? "");
  const fixed = identity || preferredField !== undefined;
  const [op, setOp] = useState<Op>(!fixed && (comparison?.kind === "contains" || comparison?.kind === "between") ? comparison.kind : "equals");
  function suggested(name: string) {
    const known = fields.get(name) ?? (name === "_id" ? "ObjectId" : "String");
    return options(op).includes(known) ? known : "String";
  }
  const [entry, setEntry] = useState<Entry>(() => {
    const text = preferredField !== undefined ? preferredValue ?? "" : identity && applied?.field !== "_id" ? "" : applied?.valueEjson ?? "";
    const upper = op === "between" && comparison?.kind === "between" ? comparison.upperEjson : "";
    if (!text) return blank(suggested(field));
    return asTyped(text, upper, op) ?? { raw: true, kind: "String", text, upper };
  });
  const [serverError, setServerError] = useState("");
  const [busy, setBusy] = useState(false);
  const pending = useRef(false), mounted = useRef(false), edited = useRef(!!applied || preferredValue !== undefined);
  const focusValue = () => dialog.current?.querySelector<HTMLElement>("#filter-value")?.focus();
  useLayoutEffect(() => {
    mounted.current = true;
    const sheet = dialog.current!, previous = document.activeElement;
    sheet.showModal();
    if (fixed) focusValue();
    else input.current?.focus();
    return () => {
      mounted.current = false;
      sheet.close();
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, []);
  function change(next: Partial<Entry>) {
    edited.current = true;
    setEntry({ ...entry, ...next }); setServerError("");
  }
  function changeField(name: string) {
    setField(name);
    if (!edited.current && !entry.raw) setEntry(blank(suggested(name)));
    setServerError("");
  }
  function changeOp(next: Op) {
    if (!entry.raw && !options(next).includes(entry.kind)) {
      setEntry({ ...entry, kind: "String", text: entry.kind === "Null" ? "" : entry.text });
    }
    setOp(next); setServerError("");
  }
  const raw = canonical(entry.text, entry), upper = canonical(entry.upper, entry);
  function mode(json: boolean) {
    if (json === entry.raw) return;
    const next = json ? { ...entry, raw: true, text: raw, upper: op === "between" ? upper : "" }
      : !entry.text && !entry.upper ? blank(suggested(field)) : asTyped(entry.text, entry.upper, op);
    if (!next) { setServerError("Keep Extended JSON for this value, or clear it to switch to a simple value."); return; }
    change(next);
    requestAnimationFrame(focusValue);
  }
  let type = "", issue = "";
  try {
    if (!field) throw new Error("Enter a top-level field name.");
    if (field.includes("\0") || new TextEncoder().encode(field).length > 255) throw new Error("Use a field name of up to 255 UTF-8 bytes without NUL.");
    type = checkEntry(entry, op, identity);
  } catch (e) { issue = e instanceof Error ? e.message : "Check the value."; }
  const feedback = serverError || (edited.current && (field || entry.text) ? issue : "");
  const hint = entry.raw ? identity ? "Use a canonical BSON scalar or an exact bson: token from a row." : 'Use null for BSON null and "" for an empty string.'
    : hints[entry.kind];
  const valueLabel = entry.raw ? "Canonical Extended JSON value" : op === "between" ? "Lower value, inclusive" : "Value";
  const label = identity ? "Find document" : "Apply filter";
  return <dialog className="mg-filter-dialog" ref={dialog} aria-labelledby="mg-filter-title"
    onCancel={event => { event.preventDefault(); if (!pending.current) dismiss(); }}>
    <form onKeyDown={event => {
      if (event.key !== "Enter" || event.nativeEvent.isComposing || event.shiftKey) return;
      if (event.repeat) { event.preventDefault(); return; }
      if (event.target === input.current) {
        event.preventDefault();
        focusValue();
      } else if (event.target instanceof HTMLTextAreaElement && (!entry.raw || event.metaKey || event.ctrlKey)) {
        event.preventDefault();
        if (op === "between" && event.target.id === "filter-value") dialog.current?.querySelector<HTMLElement>("#filter-high")?.focus();
        else event.currentTarget.requestSubmit();
      }
    }} onSubmit={async event => {
      event.preventDefault();
      if (issue || pending.current) return;
      pending.current = true;
      setBusy(true);
      const nextComparison = identity ? { kind: "identity" as const } : op === "contains" ? { kind: "contains" as const }
        : op === "between" ? { kind: "between" as const, upperEjson: upper } : null;
      const failure = await submit({ field, valueEjson: raw }, nextComparison);
      pending.current = false;
      if (mounted.current) {
        setBusy(false);
        if (failure) setServerError(failure);
        else if (failure !== false) dismiss();
      }
    }}>
      <header><h2 id="mg-filter-title">{identity ? "Select document by _id" : preferredField ? "Filter " + preferredField : "Filter documents"}</h2><p>{database} / {collection}</p></header>
      <div className="mg-filter-main">
        {!identity && <>
          <div className="mg-filter-pair"><label htmlFor="filter-field">Top-level field</label>
            {!fixed && !!fields.size && <select aria-label="Choose a field on this page" value="" disabled={busy}
              onChange={e => { if (e.target.value) { changeField(e.target.value); requestAnimationFrame(focusValue); } }}>
              <option value="" disabled>Fields on this page</option>
              {[...fields].map(([name, kind]) => <option key={name} value={name}>{name} · {kind}</option>)}
            </select>}</div>
          <div className="mg-filter-pair">
            <input id="filter-field" ref={input} value={field} aria-describedby="mg-field-hint" spellCheck={false}
              autoCapitalize="off" autoComplete="off" readOnly={fixed} disabled={busy} onChange={e => changeField(e.target.value)}/>
            <select aria-label="Comparison" value={op} disabled={busy} onChange={event => changeOp(event.target.value as Op)}>
              <option value="equals">Equals</option><option value="contains">Contains</option><option value="between">Between</option>
            </select>
          </div>
          <small id="mg-field-hint">Dots and $ are part of the literal field name.</small>
        </>}
        <div className="mg-filter-pair mg-filter-mode">
          <div role="group" aria-label="Input format">
            <button type="button" aria-pressed={!entry.raw} disabled={busy} onClick={() => mode(false)}>Simple</button>
            <button type="button" aria-pressed={entry.raw} disabled={busy} onClick={() => mode(true)}>Extended JSON</button>
          </div>
          {!entry.raw && <select id="filter-type" aria-label="BSON type" value={entry.kind} disabled={busy || op === "contains"}
            onChange={e => {
              const kind = e.target.value;
              change({ kind, text: kind === "Boolean" ? entry.text === "true" ? "true" : "false" : entry.text });
            }}>
            {options(op).map(kind => <option key={kind}>{kind}</option>)}
          </select>}
        </div>
        <label htmlFor="filter-value">{valueLabel}</label>
        {!entry.raw && entry.kind === "Null" ? <input id="filter-value" value="null" readOnly/> :
          !entry.raw && entry.kind === "Boolean" ? <select id="filter-value" value={entry.text} disabled={busy} onChange={e => change({ text: e.target.value })}>
            <option>false</option><option>true</option></select> :
          <textarea id="filter-value" rows={entry.raw ? 3 : 1} value={entry.text} aria-describedby={hint ? "mg-value-hint" : undefined} spellCheck={false}
            autoCapitalize="off" autoComplete="off" disabled={busy} onChange={e => change({ text: e.target.value })}/>}
        {op === "between" && <><label htmlFor="filter-high">Upper value, inclusive</label>
          <textarea id="filter-high" rows={entry.raw ? 2 : 1} value={entry.upper} onChange={e => change({ upper: e.target.value })} disabled={busy} spellCheck={false}/></>}
        {hint && <small id="mg-value-hint">{hint}</small>}
        <p role="status" className="mg-filter-feedback" data-error={!!feedback}>{feedback ||
          (type === "String" && raw === '""' ? "Matches an empty string" : type && entry.raw ? "BSON type · " + type : "")}</p>
      </div>
      <footer><button type="button" className="mg-button" disabled={busy} onClick={dismiss}>Cancel</button>
        <button type="submit" className="mg-button mg-primary" disabled={!!issue || busy}><Icon name="check"/>{label}</button></footer>
    </form>
  </dialog>;
}
