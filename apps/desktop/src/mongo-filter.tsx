import { useLayoutEffect, useRef, useState } from "react";
import type { MongoEqualityFilter } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";

const encoder = new TextEncoder();
const integer = (value: unknown, low: bigint, high: bigint) =>
  typeof value === "string" && /^(?:0|-?[1-9]\d*)$/.test(value) && BigInt(value) >= low && BigInt(value) <= high;
const int64 = (value: unknown) => integer(value, -9223372036854775808n, 9223372036854775807n);
const shape = (value: unknown, keys: string[]): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value) && Object.keys(value).length === keys.length
    && keys.every(key => Object.hasOwn(value, key));

export function scalarType(raw: string) {
  if (!raw.trim()) throw new Error("Enter one canonical Extended JSON scalar.");
  if (encoder.encode(raw).length > 8192) throw new Error("Use at most 8 KiB for the canonical value.");
  let value;
  try { value = JSON.parse(raw); } catch { throw new Error("Enter valid JSON. Enclose string values in double quotes."); }
  if (value === null) return "Null";
  if (typeof value === "boolean") return "Boolean";
  if (typeof value === "string") return "String";
  if (typeof value === "number") throw new Error('Use a tagged BSON number, such as {"$numberInt":"1"}.');
  if (Array.isArray(value) || Object.keys(value).length !== 1) throw new Error("Enter a single scalar value.");
  const names = new Set<string>();
  for (const token of raw.matchAll(/("(?:\\.|[^"\\])*")\s*:/g)) {
    const name = JSON.parse(token[1]);
    if (names.has(name)) throw new Error("Enter each canonical BSON property once.");
    names.add(name);
  }
  const [tag] = Object.keys(value), body = value[tag];
  switch (tag) {
    case "$oid": if (typeof body === "string" && /^[a-f\d]{24}$/.test(body)) return "ObjectId"; break;
    case "$numberInt": if (integer(body, -2147483648n, 2147483647n)) return "Int32"; break;
    case "$numberLong": if (int64(body)) return "Int64"; break;
    case "$date": if (shape(body, ["$numberLong"]) && int64(body.$numberLong)) return "Date"; break;
    case "$numberDouble":
    case "$numberDecimal":
      if (typeof body === "string" && /^(?:[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[Ee][+-]?\d+)?|[+-]?Infinity|NaN)$/.test(body)) {
        return tag === "$numberDouble" ? "Double" : "Decimal128";
      }
      break;
    case "$binary":
      if (shape(body, ["base64", "subType"]) && typeof body.subType === "string" && /^[\da-f]{2}$/.test(body.subType)
        && typeof body.base64 === "string" && /^(?:[A-Za-z\d+/]{4})*(?:[A-Za-z\d+/]{2}==|[A-Za-z\d+/]{3}=)?$/.test(body.base64)
        && btoa(atob(body.base64)) === body.base64) return "Binary";
      break;
    default: throw new Error("This tag is outside the supported BSON scalar types.");
  }
  throw new Error("Check the canonical value for " + tag + ".");
}

export function MongoFilter({ database, collection, applied, dismiss, submit }: {
  database: string; collection: string; applied: MongoEqualityFilter | null; dismiss: () => void;
  submit: (value: MongoEqualityFilter) => Promise<string | undefined>;
}) {
  const dialog = useRef<HTMLDialogElement>(null), input = useRef<HTMLInputElement>(null);
  const [field, setField] = useState(applied?.field ?? "");
  const [raw, setRaw] = useState(applied?.valueEjson ?? "");
  const [serverError, setServerError] = useState("");
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const mounted = useRef(false);
  useLayoutEffect(() => {
    mounted.current = true;
    const sheet = dialog.current!;
    sheet.showModal();
    input.current?.focus();
    return () => {
      mounted.current = false;
      sheet.close();
      document.getElementById("filter")?.focus();
    };
  }, []);
  let type = "", issue = "";
  try {
    if (!field) throw new Error("Enter a top-level field name.");
    if (field.includes("\0") || encoder.encode(field).length > 255) throw new Error("Use a field name of up to 255 UTF-8 bytes without NUL.");
    type = scalarType(raw);
  } catch (e) { issue = e instanceof Error ? e.message : "Check the canonical scalar."; }
  const feedback = serverError || (field || raw ? issue : "");
  return <dialog className="mg-filter-dialog" ref={dialog} aria-labelledby="mg-filter-title"
    onCancel={event => { event.preventDefault(); if (!pending.current) dismiss(); }}>
    <form onSubmit={async event => {
      event.preventDefault();
      if (issue || pending.current) return;
      pending.current = true;
      setBusy(true);
      const failure = await submit({ field, valueEjson: raw });
      pending.current = false;
      if (mounted.current) {
        setBusy(false);
        if (failure) setServerError(failure); else dismiss();
      }
    }}>
      <header><h2 id="mg-filter-title">Filter documents</h2><p>{database} / {collection}</p></header>
      <div className="mg-filter-main">
        <label htmlFor="filter-field">Top-level field</label>
        <input id="filter-field" ref={input} value={field} aria-describedby="mg-field-hint" spellCheck={false}
          autoCapitalize="off" autoComplete="off" disabled={busy} onChange={e => { setField(e.target.value); setServerError(""); }} />
        <small id="mg-field-hint">Dots and $ are part of the literal field name.</small>
        <label htmlFor="filter-value">Canonical Extended JSON value</label>
        <textarea id="filter-value" value={raw} aria-describedby="mg-value-hint" spellCheck={false}
          autoCapitalize="off" autoComplete="off" disabled={busy} onChange={e => { setRaw(e.target.value); setServerError(""); }} />
        <small id="mg-value-hint">Match the BSON type and value. Use null for a present BSON null and "" for an empty string.</small>
        <p role="status" className="mg-filter-feedback" data-error={!!feedback}>{feedback || (type ? "BSON type · " + type : "")}</p>
      </div>
      <footer><button type="button" className="mg-button" disabled={busy} onClick={dismiss}>Cancel</button>
        <button type="submit" className="mg-button mg-primary" disabled={!!issue || busy}><Icon name="check" />Apply filter</button></footer>
    </form>
  </dialog>;
}
