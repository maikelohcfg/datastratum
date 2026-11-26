import { invoke } from "@tauri-apps/api/core";
import { useLayoutEffect, useRef, useState } from "react";
import type { MongoAggregateSpec } from "../../../packages/contracts/src/index";
import { scalarType } from "./mongo-filter";
import { readError } from "./mongo-read";

export const stages = ["match", "group", "sort", "limit"] as const;
export type Stage = typeof stages[number];
const validName = (name: string) => !!name && !name.includes("\0") && new TextEncoder().encode(name).length <= 255;
const nameHint = "Enter a literal top-level name of 1–255 UTF-8 bytes.";

export function AggregateStage({ stage, spec, close, apply }: {
  stage: Stage; spec: MongoAggregateSpec; close: () => void; apply: (spec: MongoAggregateSpec, pipeline: string) => void;
}) {
  const [field, setField] = useState(stage === "match" ? spec.filter?.field ?? "" : spec.groupField ?? "");
  const [raw, setRaw] = useState(spec.filter?.valueEjson ?? ""), [byField, setByField] = useState(spec.groupField !== null);
  const [descending, setDescending] = useState(spec.descending), [limit, setLimit] = useState(String(spec.limit));
  const [invalid, setInvalid] = useState(""), [message, setMessage] = useState(""), [pending, setPending] = useState(false);
  const dialog = useRef<HTMLDialogElement>(null), alive = useRef(false), saving = useRef(false);
  useLayoutEffect(() => {
    const sheet = dialog.current!, opener = document.activeElement;
    alive.current = true; sheet.showModal(); sheet.querySelector<HTMLElement>("input,select,textarea")?.focus();
    return () => { alive.current = false; sheet.close(); if (opener instanceof HTMLElement && opener.isConnected) opener.focus(); };
  }, []);
  let type = "", issue: [string, string] | null = null;
  if ((stage === "match" || stage === "group" && byField) && !validName(field)) issue = ["field", nameHint];
  else if (stage === "match") {
    try { type = scalarType(raw); }
    catch (error) { issue = ["value", error instanceof Error ? error.message : "Enter one canonical scalar."]; }
  } else if (stage === "limit" && (!/^[1-9]\d{0,2}$/.test(limit) || Number(limit) > 100)) {
    issue = ["limit", "Enter a whole number from 1 to 100."];
  }
  function change() { setInvalid(""); setMessage(""); }
  async function save(remove = false) {
    if (saving.current) return;
    if (!remove && issue) {
      setInvalid(issue[0]); setMessage(issue[1]); dialog.current?.querySelector<HTMLElement>("#agg-stage-" + issue[0])?.focus(); return;
    }
    const next: MongoAggregateSpec = { ...spec };
    switch (stage) {
      case "match": next.filter = remove ? null : { field, valueEjson: raw }; break;
      case "group": next.groupField = byField ? field : null; break;
      case "sort": next.descending = descending; break;
      case "limit": next.limit = Number(limit); break;
    }
    saving.current = true; setPending(true); setMessage("");
    try {
      const text = await invoke<string>("mongo_aggregate_preview", { spec: next });
      if (typeof text !== "string" || !text) throw Error();
      if (alive.current) apply(next, text);
    } catch (error) {
      if (alive.current) { setMessage(readError(error).kind === "read" ? "The native pipeline preview is unavailable." : readError(error).message); setPending(false); }
    } finally { saving.current = false; }
  }
  return <dialog className="mg-filter-dialog agg-stage-dialog" ref={dialog} aria-labelledby="aggregation-stage-title"
    onCancel={event => { event.preventDefault(); close(); }}>
    <form onSubmit={event => { event.preventDefault(); void save(); }} onChange={change}>
      <header><h2 id="aggregation-stage-title">{stage === "match" && !spec.filter ? "Add" : "Edit"} {"$" + stage} stage</h2></header>
      <div className="mg-filter-main">
        {stage === "group" && <><label htmlFor="agg-stage-group">Group key</label><select id="agg-stage-group" disabled={pending}
          value={byField ? "field" : "all"} onChange={e => setByField(e.target.value === "field")}>
          <option value="field">Top-level field</option><option value="all">All matching documents</option></select></>}
        {(stage === "match" || stage === "group" && byField) && <><label htmlFor="agg-stage-field">Literal top-level field</label>
          <input id="agg-stage-field" value={field} disabled={pending} spellCheck={false} autoComplete="off" autoCapitalize="off"
            placeholder={stage === "match" ? "numeric" : undefined} aria-invalid={invalid === "field" || undefined}
            onChange={e => setField(e.target.value)} /></>}
        {stage === "group" && <>{byField && <small>Dots and a leading $ are part of the field name.</small>}
          <small>The count output sums BSON Int64(1) for each input document.</small></>}
        {stage === "match" && <><label htmlFor="agg-stage-value">Canonical Extended JSON value</label><textarea id="agg-stage-value"
          placeholder={'{"$numberLong":"7"}'} value={raw} disabled={pending} spellCheck={false} autoComplete="off" autoCapitalize="off"
          aria-invalid={invalid === "value" || undefined} onChange={e => setRaw(e.target.value)} />
          <small>Matches the scalar’s BSON type and value using simple collation.</small></>}
        {stage === "sort" && <><label htmlFor="agg-stage-sort">Count order</label>
          <select id="agg-stage-sort" disabled={pending} value={descending ? "desc" : "asc"} onChange={e => setDescending(e.target.value === "desc")}>
            <option value="desc">Descending</option><option value="asc">Ascending</option></select>
          <small>Equal counts are sorted by the group key (_id) in ascending order.</small></>}
        {stage === "limit" && <><label htmlFor="agg-stage-limit">Output group limit</label><input id="agg-stage-limit" inputMode="numeric"
          autoComplete="off" value={limit} disabled={pending} aria-invalid={invalid === "limit" || undefined} onChange={e => setLimit(e.target.value)} />
          <small>Return 1–100 groups. The limit applies after grouping and sorting.</small></>}
        <p className="mg-filter-feedback" role="status" data-error={!!message}>{message || (type ? "BSON type · " + type : "")}</p>
      </div>
      <footer>{stage === "match" && spec.filter && <button type="button" className="text-action agg-remove" disabled={pending} onClick={() => void save(true)}>Remove match</button>}
        <button type="button" className="mg-button" onClick={close}>Cancel</button>
        <button type="submit" className="mg-button mg-primary" disabled={pending}>Apply stage</button></footer>
    </form>
  </dialog>;
}
