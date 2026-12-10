import { useId, useState } from "react";
import type {
  DiagramObjectRef, MovementColumnMapping, MovementStep, MovementTableRequest, MovementTableReview, MovementWriteMode,
} from "../../../packages/contracts/src/index";
import { objectKey, objectName } from "./use-movement-catalog";

export const writeModes = {
  append: ["Append", "Insert every row. A duplicate key stops the table."],
  insert_missing: ["Insert missing", "Insert rows with new keys and keep matching destination rows."],
  upsert: ["Upsert", "Insert rows with new keys and update matching destination rows."],
  update_only: ["Update only", "Update matching destination rows and skip rows with new keys."],
} satisfies Record<MovementWriteMode, [string, string]>;

export type ObjectKind = "table" | "collection" | "keyspace";
const names = {
  table: ["table", "tables", "Table"],
  collection: ["collection", "collections", "Collection"],
  keyspace: ["keyspace", "keyspaces", "Keyspace"],
} satisfies Record<ObjectKind, [string, string, string]>;

export function writeModeDescription(mode: MovementWriteMode, kind: ObjectKind) {
  if (kind === "table") return writeModes[mode][1];
  if (kind === "collection") return {
    append: "Insert every document. A matching _id causes a conflict.",
    insert_missing: "Insert documents with new _id values and keep matching documents.",
    upsert: "Insert new documents. For a matching _id, set source top-level fields and retain destination-only top-level fields.",
    update_only: "For a matching _id, set source top-level fields and retain destination-only top-level fields. Skip missing documents.",
  }[mode];
  return {
    append: "Insert every key with its source value and absolute expiry. An occupied key causes a conflict.",
    insert_missing: "Insert missing keys with their source values and absolute expiry. Keep existing keys.",
    upsert: "Insert missing keys. Replace the entire value and absolute expiry for existing keys.",
    update_only: "Replace the entire value and absolute expiry for existing keys. Skip missing keys.",
  }[mode];
}

export type TableChoice = {
  action?: MovementTableRequest["action"];
  destination?: DiagramObjectRef | null;
  createName?: string;
  writeMode?: MovementWriteMode;
  mappings?: MovementColumnMapping[] | null;
  matchColumns?: string[] | null;
};

export function plannedTable(source: DiagramObjectRef, options: TableChoice, destinationTables: Map<string, DiagramObjectRef>,
  namespace: string, defaultMode: MovementWriteMode): MovementTableRequest | null {
  const sameName = destinationTables.get(objectKey({ schema: namespace, name: source.name }));
  const action = options.action ?? (sameName ? "copy" : undefined);
  if (action === "skip") {
    return { source, action, destination: null, writeMode: options.writeMode ?? defaultMode, mappings: null, matchColumns: null };
  }
  const destination = action === "create"
    ? { schema: options.destination?.schema ?? namespace, name: options.createName ?? source.name }
    : options.destination === undefined ? sameName : options.destination;
  if (!action || !destination?.name.trim()) return null;
  const writeMode = action === "create" ? "append" : options.writeMode ?? defaultMode;
  return { source, action, destination, writeMode,
    mappings: action === "copy" ? options.mappings ?? null : null,
    matchColumns: action === "copy" && writeMode !== "append" ? options.matchColumns ?? null : null };
}

type Catalog = { objects: DiagramObjectRef[]; loading: boolean; error: string };

export function SourceTables({ catalog, selected, toggle, add, clear, retry, disabled, limit, kind }: {
  catalog: Catalog; selected: DiagramObjectRef[]; toggle: (object: DiagramObjectRef) => void;
  add: (objects: DiagramObjectRef[]) => void; clear: () => void; retry: () => void; disabled: boolean; limit: number; kind: ObjectKind;
}) {
  const pageSize = 80;
  const [query, setQuery] = useState("");
  const [schema, setSchema] = useState("");
  const [shown, setShown] = useState(pageSize);
  const objects = [...new Map([...selected, ...catalog.objects].map(object => [objectKey(object), object])).values()];
  const schemas = [...new Set(objects.map(item => item.schema).filter(Boolean))].sort();
  const picked = new Set(selected.map(objectKey));
  const search = query.trim().toLowerCase();
  const matches = objects.filter(item => (!schema || item.schema === schema) && objectName(item).toLowerCase().includes(search));
  const unselected = matches.filter(object => !picked.has(objectKey(object)));
  const overLimit = selected.length + unselected.length > limit;
  const plural = names[kind][1];
  return <section className="xf-panel movement-picker" aria-label={`Source ${plural}`}>
    <header><h3>Source {plural}</h3><span className="movement-summary-count" role="status">{selected.length} selected</span></header>
    <div className="xf-pad movement-picker-toolbar">
      <label>Search source {plural}<input type="search" value={query} disabled={disabled} onChange={event => {
        setQuery(event.currentTarget.value); setShown(pageSize);
      }}/></label>
      {schemas.length > 1 && <label>Source schema<select value={schema} disabled={disabled} onChange={event => {
        setSchema(event.currentTarget.value); setShown(pageSize);
      }}><option value="">All schemas</option>{schemas.map(value => <option key={value}>{value}</option>)}</select></label>}
      <div className="movement-picker-actions">
        <button type="button" className="xf-btn" disabled={disabled || catalog.loading || !!catalog.error || !unselected.length || overLimit}
          onClick={() => add(unselected)}>Select matching</button>
        <button type="button" className="xf-btn" disabled={disabled || !selected.length} onClick={clear}>Clear selection</button>
      </div>
    </div>
    {matches.length > 0 && <ul className="movement-catalog-list" aria-label={`Matching source ${plural}`}>
      {matches.slice(0, shown).map(object => {
        const checked = picked.has(objectKey(object));
        return <li key={objectKey(object)}><label><input type="checkbox" checked={checked}
          disabled={disabled || (!checked && selected.length >= limit)} onChange={() => toggle(object)}/><code>{objectName(object)}</code>
        </label></li>;
      })}
    </ul>}
    <div className="xf-pad movement-picker-status">
      {catalog.loading && <p role="status">Reading source {plural}…</p>}
      {catalog.error && <p role="alert">{catalog.error} <button type="button" className="xf-btn" disabled={disabled} onClick={retry}>Retry source catalog</button></p>}
      {!catalog.loading && !catalog.error && !matches.length && <p role="status">{catalog.objects.length ? `No ${plural} match your search.` : `No accessible ${plural} were found.`}</p>}
      {overLimit && !catalog.loading && <p>Choose up to {limit} {plural} per transfer. Narrow the search to select matching {plural} together.</p>}
      {matches.length > shown && <button type="button" className="xf-btn" onClick={() => setShown(shown + pageSize)}>Show more results</button>}
      {!!matches.length && <small>{Math.min(matches.length, shown)} of {matches.length} matching {plural} shown</small>}
    </div>
  </section>;
}

function WriteModeSelect({ name, value, choose, disabled, defaultMode, kind }: {
  name: string; value: MovementWriteMode | ""; choose: (mode: MovementWriteMode | undefined) => void;
  disabled: boolean; defaultMode?: MovementWriteMode; kind: ObjectKind;
}) {
  return <label>{name}<select value={value} disabled={disabled} onChange={event => {
    const mode = event.currentTarget.value as MovementWriteMode | "";
    choose(mode || undefined);
  }}>
    {defaultMode && <option value="">Use default ({writeModes[defaultMode][0]})</option>}
    {(Object.keys(writeModes) as MovementWriteMode[]).map(mode => <option key={mode} value={mode}>{writeModes[mode][0]}</option>)}
  </select><small>{writeModeDescription(value || defaultMode || "append", kind)}</small></label>;
}

function ColumnEditor({ review, options, update, disabled }: {
  review: MovementTableReview; options: TableChoice; update: (patch: Partial<TableChoice>) => void; disabled: boolean;
}) {
  const mappings = options.mappings ?? review.mappings.map(row => row.mapping);
  const omitted = review.sourceColumns.filter(column => !mappings.some(mapping => mapping.source === column.name));
  return <>
    {review.destinationColumns.length > 0 && <div className="movement-mapping" aria-label="Column mappings">
      <div className="xf-map-head"><span>Destination column</span><span>Source column</span><span>Review</span></div>
      {review.destinationColumns.map(column => {
        const selected = mappings.find(mapping => mapping.destination === column.name)?.source ?? "";
        const match = review.mappings.find(row => row.mapping.destination === column.name && row.mapping.source === selected);
        return <div className="xf-map-row" key={column.name}>
          <span><b>{column.name}</b><small>{column.nativeType}{column.required ? " · Required" : ""}</small></span>
          <select aria-label={`Source for ${column.name}`} value={selected} disabled={disabled || !column.writable} onChange={event => {
            const source = event.currentTarget.value;
            const next = mappings.filter(mapping => mapping.destination !== column.name);
            update({ mappings: source ? [...next, { source, destination: column.name }] : next });
          }}>
            <option value="">{column.writable ? "Skip this column" : "Generated or read-only"}</option>
            {selected && !review.sourceColumns.some(source => source.name === selected) &&
              <option value={selected} disabled>{selected} (no longer available)</option>}
            {review.sourceColumns.map(source => <option key={source.name} value={source.name}>{source.name} · {source.nativeType}</option>)}
          </select>
          <span className={match?.issue ? "xf-warning-text" : undefined}>{match?.issue ?? (match ? "Exact type mapping" : selected ? "Review this mapping" : "")}</span>
        </div>;
      })}
      {omitted.length > 0 && <p className="movement-omitted">Source columns outside this copy · {omitted.map(column => column.name).join(", ")}</p>}
    </div>}
  </>;
}

function MatchKey({ review, options, writeMode, update, disabled }: {
  review: MovementTableReview; options: TableChoice; writeMode: MovementWriteMode;
  update: (patch: Partial<TableChoice>) => void; disabled: boolean;
}) {
  const candidates = review.matchCandidates ?? [];
  const selected = options.matchColumns ? JSON.stringify(options.matchColumns) : "";
  const automatic = candidates[0]?.join(", ");
  const label = selected && !candidates.some(key => JSON.stringify(key) === selected)
    ? options.matchColumns?.join(", ") : undefined;
  if (writeMode !== "append" && (candidates.length > 1 || !!label)) return <label className="movement-match-key">
    Destination match key
    <select value={selected} disabled={disabled} onChange={event => {
      const key = candidates.find(key => JSON.stringify(key) === event.currentTarget.value);
      update({ matchColumns: key ?? null });
    }}>
      <option value="">Automatic{automatic && ` (${automatic})`}</option>
      {label && <option value={selected} disabled>{label} (no longer available)</option>}
      {candidates.map(key => <option key={JSON.stringify(key)} value={JSON.stringify(key)}>{key.join(", ")}</option>)}
    </select>
  </label>;
  if (!review.matchColumns.length || (writeMode === "append" && review.table.writeMode !== "append")) return null;
  return <p>Destination match key · {review.matchColumns.join(", ")}</p>;
}

export function ReviewedSteps({ steps }: { steps: MovementStep[] }) {
  if (!steps.length) return null;
  return <section className="xf-panel movement-steps" aria-label="Reviewed steps">
    <header><h3>Reviewed steps</h3></header>
    <ol>{steps.map((step, index) => <li key={`${index}-${step.description}`}>
      {step.statement ? <details><summary>{step.description}</summary><pre><code>{step.statement}</code></pre></details> : step.description}
    </li>)}</ol>
  </section>;
}

type TablePair = { source: DiagramObjectRef; selected: MovementTableRequest | null; options: TableChoice; review?: MovementTableReview };

export function TablePairs({ pairs, destinationTables, namespace, defaultMode, setDefaultMode, edit, remove, disabled, dirty, kind, setupChanges, repair }: {
  pairs: TablePair[]; destinationTables: DiagramObjectRef[]; namespace: string;
  defaultMode: MovementWriteMode; setDefaultMode?: (mode: MovementWriteMode) => void;
  edit: (source: DiagramObjectRef, patch: Partial<TableChoice>) => void; remove?: (source: DiagramObjectRef) => void;
  disabled: boolean; dirty: boolean; kind: ObjectKind;
  setupChanges?: Map<string, string[]>;
  repair?: boolean;
}) {
  const [expanded, setExpanded] = useState("");
  const [showAll, setShowAll] = useState(false);
  const changed = setupChanges ? pairs.filter(pair => setupChanges.has(objectKey(pair.source))) : [];
  const shown = changed.length && !showAll ? changed : pairs;
  const descriptions = useId();
  return <section className="xf-panel movement-pairs" aria-label={`${names[kind][2]} mappings`}>
    <header><h3>{names[kind][2]} mappings</h3></header>
    {setDefaultMode && <div className="xf-pad movement-default-mode"><WriteModeSelect name="Default write mode" value={defaultMode}
      choose={mode => mode && setDefaultMode(mode)} disabled={disabled} kind={kind}/></div>}
    {changed.length > 0 && <div className="xf-pad movement-picker-status">
      <strong>{changed.length} of {pairs.length} {names[kind][1]} changed since saving</strong>
      {changed.length < pairs.length && <button type="button" className="xf-btn" onClick={() => setShowAll(!showAll)}>
        {showAll ? `Show changed ${names[kind][1]}` : `Show all ${names[kind][1]}`}
      </button>}
    </div>}
    <ol className="movement-pair-list">
      {shown.map(({ source, selected, options, review }, index) => {
        const key = objectKey(source);
        const display = objectName(source);
        const action = options.action ?? selected?.action ?? "";
        const destination = selected?.destination;
        const effectiveMode = selected?.writeMode ?? options.writeMode ?? defaultMode;
        const isExpanded = repair || expanded === key;
        const update = (patch: Partial<TableChoice>) => edit(source, patch);
        const issue = !!review?.issues.length;
        const destinationLabel = destination ? objectName(destination) : action === "skip" ? "Skipped" : "Choose destination";
        const result = review?.table.destination && destination && objectKey(review.table.destination) === objectKey(destination) ? review : undefined;
        const matchKey = selected?.matchColumns ?? (result?.table.writeMode === effectiveMode ? result?.matchColumns : undefined);
        const rowStatus = dirty && review ? "Review again" : issue ? "Review needs attention" : review ? "Reviewed" : selected ? "Ready to review" : "Mapping needed";
        const descriptionId = `${descriptions}-${index}`;
        return <li key={key}>
          <div className="movement-pair-row">
            {repair ? <div className="movement-pair-toggle"><b>{display}</b><span aria-hidden="true">→</span><span>{destinationLabel}</span>
              <span>{action === "skip" ? "Skipped" : writeModes[effectiveMode][0]}{!!matchKey?.length && <small>Key · {matchKey.join(", ")}</small>}</span></div>
            : <button type="button" className="movement-pair-toggle" aria-expanded={isExpanded} aria-label={`Mapping for ${display}`}
              aria-describedby={descriptionId} onClick={() => setExpanded(isExpanded ? "" : key)}>
              <span id={descriptionId} hidden>
                Destination {destinationLabel}. {action !== "skip" && `Write mode ${writeModes[effectiveMode][0]}. `}
                {!!matchKey?.length && `Match key ${matchKey.join(", ")}. `}{rowStatus}. {setupChanges?.get(key)?.join(" ")}
              </span>
              <span><b>{display}</b><small>{isExpanded ? "Hide mapping" : "Edit mapping"}</small></span>
              <span aria-hidden="true">→</span>
              <span>{destinationLabel}{action === "create" && <small>Create {kind}</small>}</span>
              <span>{action === "skip" ? "Skipped" : writeModes[effectiveMode][0]}
                <small className={issue && !dirty ? "xf-warning-text" : undefined}>{rowStatus}</small>
                {setupChanges?.get(key)?.map(reason => <small key={reason} className="xf-warning-text">{reason}</small>)}
                {!!matchKey?.length && <small>Key · {matchKey.join(", ")}</small>}</span>
            </button>}
            {remove && <button type="button" className="xf-btn" aria-label={`Remove ${display}`} disabled={disabled} onClick={() => remove(source)}>Remove</button>}
          </div>
          {isExpanded && <div className="xf-pad movement-pair-editor">
            <div className="movement-pair-controls">
              <label>Destination action<select value={action} disabled={disabled} onChange={event => {
                const action = event.currentTarget.value as MovementTableRequest["action"] | "";
                update({ action: action || undefined, destination: undefined, mappings: null, matchColumns: null });
              }}>
                <option value="" disabled>Choose an action</option>
                <option value="copy">Map to existing {kind}</option>
                {kind !== "keyspace" && (!repair || action === "create") && <option value="create">Create missing {kind}</option>}
                <option value="skip">Skip this {kind}</option>
              </select></label>
              {action === "copy" && <label>Existing destination {kind}<select value={destination ? objectKey(destination) : ""} disabled={disabled}
                onChange={event => update({ destination: destinationTables.find(table => objectKey(table) === event.currentTarget.value) ?? null,
                  mappings: null, matchColumns: null })}>
                <option value="">Choose a {kind}</option>
                {destination && !destinationTables.some(table => objectKey(table) === objectKey(destination)) &&
                  <option value={objectKey(destination)} disabled>{objectName(destination)} (no longer available)</option>}
                {destinationTables.map(table => <option key={objectKey(table)} value={objectKey(table)}>{objectName(table)}</option>)}
              </select></label>}
              {action === "create" && <label>New {kind} name<input value={options.createName ?? source.name} disabled={disabled || !namespace}
                onChange={event => update({ createName: event.currentTarget.value })}/></label>}
              {action === "copy" && <WriteModeSelect name={`Write mode for this ${kind}`} value={options.writeMode ?? ""}
                kind={kind} defaultMode={repair ? undefined : defaultMode} disabled={disabled} choose={mode => update({ writeMode: mode })}/>}
              {action === "create" && <p>Write mode · Append to the newly created {kind}.</p>}
            </div>
            {result && action === "copy" && kind === "table"
              && <ColumnEditor review={result} options={options} update={update} disabled={disabled}/>}
            {result && action === "copy" && <MatchKey review={result} options={options} writeMode={effectiveMode} update={update} disabled={disabled}/>}
            {result && !dirty && <ReviewedSteps steps={result.steps}/>}
            {issue && review && !dirty && <ul className="movement-table-issues">{review.issues.map((item, index) => <li key={index}>{item}</li>)}</ul>}
          </div>}
        </li>;
      })}
    </ol>
  </section>;
}
