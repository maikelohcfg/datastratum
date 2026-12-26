import { scalarType } from "./mongo-scalar";
import { editableCell, type InspectedFields, type MongoFieldSearch } from "./mongo-grid";
import { invoke } from "./native";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import type { MongoDesktopError, MongoDesktopPage, MongoEditField, MongoInspection } from "../../../packages/contracts/src/index";
import { MongoEditPane } from "./mongo-edit-pane";
import type { MongoEditing } from "./mongo-edit";
import type { Target } from "./native";
import { Icon } from "./icons";
import { navigateTabs } from "./layout";
import { readError } from "./mongo-read";
import { canonicalTokens } from "./mongo-canonical";

const stringToken = /"(?:\\.|[^"\\])*"/y;

// Keep raw value spans as well as parsed scalars. Reserializing nested objects would
// reorder integer-like field names and lose the spelling returned by the native driver.
function fieldValues(json: string) {
  const values = new Map<string, string>();
  const space = (i: number) => { while (i < json.length && /\s/.test(json[i])) i++; return i; };
  let i = space(0);
  if (json[i++] !== "{") throw new Error("Expected a document.");
  for (i = space(i); json[i] !== "}"; i = space(i + 1)) {
    stringToken.lastIndex = i;
    const key = stringToken.exec(json);
    if (!key || json[space(stringToken.lastIndex)] !== ":") throw new Error("Invalid document key.");
    const start = space(space(stringToken.lastIndex) + 1);
    let depth = 0;
    for (i = start; i < json.length; i++) {
      const c = json[i];
      if (c === '"') {
        stringToken.lastIndex = i;
        if (!stringToken.exec(json)) throw new Error("Invalid document string.");
        i = stringToken.lastIndex - 1;
      } else if (c === "[" || c === "{") depth++;
      else if (c === "]" || c === "}") { if (!depth) break; depth--; }
      else if (c === "," && !depth) break;
    }
    if (i === json.length) throw new Error("Incomplete document.");
    values.set(JSON.parse(key[0]), json.slice(start, i).trimEnd());
    if (json[i] === "}") break;
  }
  return values;
}

function exactValue(type: string, raw: string): { text: string; note?: string } {
  if (type === "Document" || type === "Array") return { text: raw, note: type === "Document" ? "Embedded BSON document" : undefined };
  const value = JSON.parse(raw);
  switch (type) {
    case "String": return { text: raw, note: value === "" ? "Empty string" : undefined };
    case "ObjectId": return { text: value.$oid };
    case "Int32": return { text: value.$numberInt };
    case "Int64": return { text: value.$numberLong };
    case "Decimal128": return { text: value.$numberDecimal };
    case "Double": return { text: value.$numberDouble };
    case "Date": {
      const ms: string = value.$date.$numberLong;
      const n = BigInt(ms);
      const representable = n >= -8640000000000000n && n <= 8640000000000000n;
      return { text: representable ? new Date(Number(n)).toISOString() : ms, note: ms + " ms since Unix epoch" };
    }
    case "Binary": {
      const { base64, subType } = value.$binary;
      const hex = Array.from(atob(base64), char => char.charCodeAt(0).toString(16).padStart(2, "0").toUpperCase()).join(" ");
      return { text: hex || "(empty)", note: "Subtype " + subType + " · base64 " + base64 };
    }
    default: return { text: raw };
  }
}

function FullValue({ text, group }: { text: string; group?: string }) {
  const [expanded, setExpanded] = useState(false);
  if (text.length <= 512) return <span className="mg-value" data-group={group}>{text}</span>;
  return <details className="mg-large" onToggle={e => setExpanded(e.currentTarget.open)}>
    <summary>Show full value</summary>{expanded && <pre className="mg-value">{text}</pre>}
  </details>;
}

function canonicalView(raw: string): ReactNode {
  const tokens = canonicalTokens(raw);
  if (!tokens) return raw;
  const parts: ReactNode[] = [];
  let depth = 0;
  const line = () => "\n" + "  ".repeat(Math.min(depth, 60));
  for (let i = 0; i < tokens.length; i++) {
    const t = tokens[i], next = tokens[i + 1], prev = tokens[i - 1];
    if (t === "{" || t === "[") {
      depth++;
      parts.push(t, next === "}" || next === "]" ? "" : line());
    } else if (t === "}" || t === "]") {
      depth--;
      parts.push(prev === "{" || prev === "[" ? "" : line(), t);
    } else if (t === ",") parts.push(",", line());
    else if (t === ":") parts.push(": ");
    else parts.push(<span key={i} className={next === ":" ? (t.startsWith('"$') ? "mg-json-tag" : "mg-json-key") : "mg-json-value"}>{t}</span>);
  }
  return parts;
}

// A canonical name can suggest a page, never the native type, value or permission.
// Only jump to a unique match. If key order differs, keep the manual page controls.
function fieldPageHint(values: Map<string,string>, inspection: MongoInspection) {
  const {fieldOffset, fieldCount, fields} = inspection;
  if (values.size !== fieldCount) return;
  const names = [...values.keys()];
  return (query: string, exact = false): {offset?: number; absent?: boolean} | undefined => {
    if ((!query && !exact) || fields.some(f => f.name === query)) return;
    const term = query.toLowerCase();
    let index = names.indexOf(query);
    if (index < 0 && !exact) {
      for (let i = 0; i < names.length; i++) {
        if (!names[i].toLowerCase().includes(term)) continue;
        if (index >= 0) return;
        index = i;
      }
    }
    if (index < 0) return {absent:true};
    if (fieldCount <= 100 || fields.some(f => f.name === names[index])) return;
    if (fieldCount <= 200) return {offset:fieldOffset ? 0 : 100};
    if (!fields.every((f, i) => f.name === names[fieldOffset + i])) return;
    const candidate = Math.floor(index / 100) * 100;
    if (candidate !== fieldOffset) return {offset:candidate};
  };
}

export function MongoInspector({ verifyFirst, checkingAccess, page, index, onBack, navigation, onStale, enterDetails, edit, target, collection, fresh, permission, editCell, inspected, lookup }: {
  verifyFirst: boolean; checkingAccess: boolean;
  lookup?: (MongoFieldSearch & { restore?: boolean }) | null;
  navigation: (search: MongoFieldSearch | undefined, resolving: boolean) => ReactNode;
  inspected?: (value: InspectedFields | undefined) => void;
  editCell?: (field: string) => void;
  page: MongoDesktopPage; index: number; onBack: () => void; onStale: () => void; enterDetails: boolean;
  edit: MongoEditing; target: Target; collection: string; fresh: (id?: string) => void; permission: (readOnly: boolean) => void;
}) {
  const [offset, setOffset] = useState(0);
  const [request, setRequest] = useState(lookup);
  // A typed empty string clears the lookup. An empty BSON name is a valid exact lookup.
  const [typed, setSearch] = useState<string | null>(null);
  const search = typed ?? lookup?.term ?? "";
  const changing = request !== lookup;
  const [representation, setRepresentation] = useState<"fields" | "json">("fields");
  const [inspection, setInspection] = useState<MongoInspection | null>(null);
  const [error, setError] = useState<MongoDesktopError | null>(null);
  const [selection, setSelection] = useState<string | null>(null);
  const [permit, setPermit] = useState<{ name: string; pageId: string; result: MongoEditField | null; reason?: string } | null>(null);
  const region = useRef<HTMLElement>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const handledLookup = useRef<typeof lookup>(null);
  const [focusSearch, setFocusSearch] = useState(false);
  // A cached inspector can be reopened on the same row. Reset its previous
  // selection before allowing a capture, never when a delayed read completes.
  useLayoutEffect(() => {
    if (!changing) return;
    setRequest(lookup);
    setSearch(null);
    setSelection(null);
    setPermit(null);
    setFocusSearch(false);
    if (lookup) setRepresentation("fields");
  }, [changing, lookup]);
  const idNativeType = useRef<string>(undefined);
  const onStaleRef = useRef(onStale);
  onStaleRef.current = onStale;
  // A new lookup can reuse this inspector. Enter it after the grid chooser
  // restores focus on close, before any pending field read can resolve.
  useLayoutEffect(() => { if (enterDetails) region.current?.focus(); }, [enterDetails, lookup]);
  useEffect(() => {
    let current = true;
    setError(null);
    invoke<MongoInspection>("mongo_inspect", { sessionId: page.sessionId, generation: page.generation,
      pageId: page.pageId, index, fieldOffset: offset }).then(next => {
      if (!current) return;
      if (next?.pageId !== page.pageId || next.index !== index || next.fieldOffset !== offset
        || !Number.isSafeInteger(next.fieldCount) || next.fieldCount < offset || !Array.isArray(next.fields)
        || next.fields.length !== Math.min(100, next.fieldCount - offset) || typeof next.canonicalExtendedJson !== "string") {
        throw { kind: "read", message: "The inspected document does not match this selection." };
      }
      const identifier = next.fields.find(field => field.name === "_id");
      if (identifier) idNativeType.current = identifier.nativeType;
      setInspection(next);
    }).catch(reason => {
      if (!current) return;
      const fault = readError(reason);
      setError(fault);
      if (fault.kind === "stale") onStaleRef.current();
    });
    return () => { current = false; };
  }, [page.sessionId, page.generation, page.pageId, index, offset]);
  const raw = inspection?.canonicalExtendedJson;
  const values = useMemo(() => {
    if (!raw) return null;
    try { return fieldValues(raw); } catch { return null; }
  }, [raw]);
  const canonical = useMemo(() => raw && representation === "json" ? canonicalView(raw) : null, [representation, raw]);
  const idType = idNativeType.current;
  const idRaw = values?.get("_id");
  const summary = page.data.kind === "documents" && page.data.documents[index];
  const fullId = idRaw ? (idType ? exactValue(idType, idRaw).text : idRaw) : (summary ? summary.id : "");
  const valid = inspection && inspection.fieldOffset === offset && values
    && inspection.fields.every(field => values.has(field.name));
  const locate = useMemo(() => valid && values && inspection ? fieldPageHint(values, inspection) : undefined,
    [valid, values, inspection]);
  // Only use actual native field descriptors. A BSON document that looks like
  // an Extended JSON scalar is still a document. Never override a preview denial.
  const extra = useMemo<InspectedFields | undefined>(() => {
    if (!valid || !inspection || !values || !summary || !summary.cells || values.size !== inspection.fieldCount) return;
    const preview = new Set(summary.cells.map(cell => cell.field)), encoder = new TextEncoder();
    const cells = inspection.fields.flatMap(({name, nativeType}) => {
      if (!name || preview.has(name) || name === "_id" || name.startsWith("$") || name.includes(".")
        || encoder.encode(name).length > 255 || /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(name)) return [];
      const raw = values.get(name)!;
      if (raw.length > 1024 || encoder.encode(raw).length > 1024) return [];
      try {
        if (nativeType !== scalarType(raw)) return [];
        const cell = { field:name, nativeType, display:raw, editableEjson:raw };
        return editableCell(cell) ? [cell] : [];
      } catch { return []; }
    });
    return { row:index, cells, fieldCount:inspection.fieldCount, offset, show:setOffset, pageFor:term => locate?.(term)?.offset };
  }, [valid, inspection, values, summary, index, offset, locate]);
  useLayoutEffect(() => {
    const unavailable = !!error || inspection?.fieldOffset === offset;
    inspected?.(extra ?? (unavailable ? {row:index, cells:[], fieldCount:0, offset, unavailable:true} : undefined));
    return () => inspected?.(undefined);
  }, [extra, inspected, index, offset, error, inspection]);
  // A specific grid field or a restored edit must never select a similarly
  // named field when comparing documents with different shapes.
  const exact = typed === null && !!lookup && !!(lookup.exact || lookup.restore || values?.has(search));
  const term = search.toLowerCase();
  const fields = valid && !changing ? inspection.fields.filter(f => exact ? f.name === search : f.name.toLowerCase().includes(term)) : undefined;
  const hint = fields?.length ? undefined : locate?.(search, exact);
  const elsewhere = hint?.offset;
  const singleField = exact && fields?.length === 1 && values?.size === inspection?.fieldCount;
  const partial = typed === null && lookup && search && !exact ? fields?.length ?? 0 : 0;
  useEffect(() => {
    if (changing || !lookup || !enterDetails || !valid || typed !== null || representation !== "fields"
      || handledLookup.current === lookup) return;
    handledLookup.current = lookup;
    const next = locate?.(lookup.term, lookup.restore || lookup.exact)?.offset;
    if (next !== undefined) setOffset(next);
    setFocusSearch(true);
  }, [changing, lookup, enterDetails, valid, typed, representation, locate]);
  useLayoutEffect(() => {
    if (changing || !focusSearch || !valid || representation !== "fields") return;
    setFocusSearch(false);
    if (!lookup || !enterDetails) return;
    if (lookup.restore) {
      if (document.activeElement === region.current)
        (region.current?.querySelector<HTMLButtonElement>(".me-select[aria-pressed=true]") ?? searchInput.current)?.focus();
    } else if (document.activeElement === region.current) {
      // A field page can arrive after the operator has moved to another control.
      searchInput.current?.focus();
    }
  }, [changing, focusSearch, valid, representation, lookup, enterDetails]);
  const selected = fields?.find(f => f.name === selection) ?? fields?.find(f => f.nativeType === "Int64" && f.name !== "_id")
    ?? fields?.find(f => summary && summary.cells?.some(c => c.field === f.name && editableCell(c))) ?? fields?.[0];
  const field = selected?.name, type = selected?.nativeType, blocked = verifyFirst || edit.denied.has(collection), occupied = !!(edit.state.capture || edit.state.review);
  const current = permit?.name === field && permit?.pageId === page.pageId ? permit : null;
  useEffect(() => {
    // The page permission check and a field selection share a native capture
    // slot. Wait for the former before requesting a capture for this editor.
    if (checkingAccess || (inspected && !enterDetails) || field === undefined || occupied || blocked || representation !== "fields") return;
    let here = true;
    setPermit(null);
    invoke<MongoEditField>("mongo_edit_field", { sessionId: page.sessionId, generation: page.generation, pageId: page.pageId, index, field }).then(result => {
      if (!here) return;
      if (!result || result.field !== field || typeof result.readOnly !== "boolean" || typeof result.databaseUser !== "string"
        || (result.captureId !== null && (!result.collectionSessionId || idType !== "ObjectId" || type !== "Int64" || field === "_id" || result.documentId !== fullId
          || !values || !values.has(field) || result.original !== exactValue("Int64", values.get(field)!).text))) {
        throw new Error("Capture mismatch");
      }
      permission(result.readOnly);
      setPermit({ name: field, pageId: page.pageId, result });
    }).catch(reason => {
      if (!here) return;
      if (readError(reason).kind === "stale") onStaleRef.current();
      else setPermit({ name: field, pageId: page.pageId, result: null, reason: "A guarded edit is unavailable for this field." });
    });
    return () => { here = false; };
  }, [checkingAccess, field, type, occupied, blocked, representation, page.sessionId, page.pageId, page.generation, index, idType, fullId, values, permission, inspected, enterDetails]);
  const mode = edit.state.mode, lastMode = useRef(mode);
  useLayoutEffect(() => {
    if (mode === "browse" && lastMode.current !== "browse") {
      const destination = region.current?.closest("#collection-view")?.querySelector<HTMLButtonElement>("#mg-review-change") ?? region.current?.querySelector<HTMLButtonElement>("#mg-edit-field");
      if (destination instanceof HTMLButtonElement && !destination.disabled) destination.focus();
      else region.current?.querySelector<HTMLElement>("#fields-tab")?.focus();
    }
    lastMode.current = mode;
  }, [mode]);
  const staged = edit.state.review?.documentId === fullId && !edit.state.receipt ? edit.state.review : null;
  const gridCell = summary && (summary.cells?.find(cell => cell.field === field && cell.nativeType === type)
    ?? extra?.cells.find(cell => cell.field === field && cell.nativeType === type));
  const canUseGrid = !!(gridCell && editableCell(gridCell) && editCell && !occupied && !blocked &&
    current?.result?.readOnly === false && representation === "fields");
  const reason = verifyFirst ? "Verify the uncertain document write to resume editing."
    : blocked || current?.result?.readOnly ? "The current account is read only for this collection."
    : staged ? "This document has a staged field change." : canUseGrid ? ""
    : field && field !== "_id" && type !== "Int64" && summary && summary.cells
      ? current?.reason || (gridCell && editableCell(gridCell) ? "Checking edit access…" : "Only supported top-level scalar values up to 1 KiB can be edited here.")
      : current?.result?.reason || current?.reason
    || (field === "_id" ? "The document _id is immutable." : selected && type !== "Int64" ? "Read only for this BSON type. This revision supports guarded Int64 edits." : "");
  const canEdit = !occupied && !blocked && field !== "_id" && type === "Int64" && !!current?.result?.captureId && !current.result.readOnly && representation === "fields";
  function startEdit() {
    if (!canEdit && canUseGrid && field !== undefined) { editCell?.(field); return; }
    if (!canEdit || !current?.result || !fields || !values) return;
    const siblings = fields.filter(f => f.name !== field && (f.nativeType === "Decimal128" || f.nativeType === "Document")).slice(0, 2)
      .map(f => ({ name: f.name, type: f.nativeType, value: exactValue(f.nativeType, values.get(f.name)!).text }));
    edit.start({ field: current.result, target, collection, siblings });
  }
  if (mode !== "browse") return <section className="mg-detail" aria-label="Document details"><MongoEditPane edit={edit} fresh={fresh}/></section>;
  return <section className="mg-detail" id="detail" aria-label="Document details" tabIndex={-1} ref={region}
    onKeyDown={event => { if (event.key === "Escape") { event.preventDefault(); onBack(); } }}>
    {navigation(representation === "fields" && (search || exact) ? { term:search, exact:exact || !valid || values.has(search) } : undefined,
      representation === "fields" && !!lookup && !exact && !inspection && !error)}
    <div className="mg-detail-scroll">
      <header className="mg-document-head"><h2><Icon name="file" />Document</h2>
        {inspection && <span>{inspection.fieldCount} top-level fields</span>}
        <button className="mg-button" id="mg-edit-field" disabled={!canEdit && !canUseGrid} onClick={startEdit} aria-describedby="mg-field-help">Edit field…</button></header>
      <div className="mg-full-id"><span>_id</span><FullValue text={fullId} /></div>
      <p className="me-help" id="mg-field-help">{representation === "fields" ? reason : ""}</p>
      <div className="mg-view-tabs" role="tablist" aria-label="Document representation" onKeyDown={navigateTabs}>
        <button role="tab" id="fields-tab" aria-controls="fields-panel" aria-selected={representation === "fields"}
          tabIndex={representation === "fields" ? 0 : -1} onClick={() => setRepresentation("fields")}>Fields</button>
        <button role="tab" id="json-tab" aria-controls="json-panel" aria-selected={representation === "json"}
          tabIndex={representation === "json" ? 0 : -1} onClick={() => setRepresentation("json")}>Canonical Extended JSON</button>
      </div>
      {error ? <p className="mg-inspect-status" role="alert">{error.message}{error.code !== null && " · Server code " + error.code}</p>
        : !inspection ? <p className="mg-inspect-status" role="status">Reading document…</p>
        : !values ? <p className="mg-inspect-status" role="alert">The canonical document could not be displayed.</p>
        : <>
          <div id="fields-panel" role="tabpanel" aria-labelledby="fields-tab" hidden={representation !== "fields"}>
            <div className="mg-field-tools">
              <label className="mg-find-field"><Icon name="search"/>
                <input ref={searchInput} type="search" aria-label="Find a field" placeholder={exact && !search ? 'Empty field name ("")' : inspection.fieldCount > 100 ? "Filter this page of fields…" : "Find a field…"}
                  value={search} onChange={event => setSearch(event.target.value)}/>
                <small>{singleField ? "1 match" : partial ? partial + (partial === 1 ? " partial match" : " partial matches")
                  : (fields?.length ?? 0) + " of " + inspection.fields.length}</small>
              </label>
              {singleField || (exact && hint?.absent) ? <button className="mg-button" onClick={() => {
                setSearch(""); setSelection(search); searchInput.current?.focus();
              }}>Clear search</button> : inspection.fieldCount > 100 && <div className="mg-field-pages">
                <span aria-live="polite">Fields {offset + 1}–{Math.min(offset + 100, inspection.fieldCount)} of {inspection.fieldCount}</span>
                <button className="mg-button" disabled={!offset || !valid} onClick={() => setOffset(offset - 100)}>Previous fields</button>
                <button className="mg-button" disabled={offset + 100 >= inspection.fieldCount || !valid} onClick={() => setOffset(offset + 100)}>Next fields</button>
              </div>}
            </div>
            {valid && !fields?.length && <p role="status">{hint?.absent
              ? exact ? "This field is missing from this document." : "No matching fields in this document."
              : elsewhere === undefined ? "No matching fields on this page."
              : <button className="mg-button" onClick={() => setOffset(elsewhere)}>Find on field page {elsewhere / 100 + 1}</button>}</p>}
            {valid && fields ? fields.length > 0 && <table aria-label="BSON fields and exact values"><thead><tr>
              <th scope="col">Field</th><th scope="col">BSON type</th><th scope="col">Exact value</th>
            </tr></thead><tbody>{fields.map(({ name, nativeType }) => {
              const { text, note } = exactValue(nativeType, values.get(name)!);
              const group = nativeType === "ObjectId" ? "id" : ["Int32", "Int64", "Decimal128", "Double"].includes(nativeType) ? "number" : nativeType.toLowerCase();
              return <tr key={name} data-selected={field === name}><th scope="row"><button className="me-select" aria-label={"Select field " + (name || '""')}
                tabIndex={field === name ? 0 : -1} aria-pressed={field === name} onClick={() => setSelection(name)} onKeyDown={e => {
                  const position = fields.findIndex(f => f.name === name);
                  const next = e.key === "ArrowDown" ? Math.min(position + 1, fields.length - 1) : e.key === "ArrowUp" ? Math.max(position - 1, 0)
                    : e.key === "Home" ? 0 : e.key === "End" ? fields.length - 1 : -1;
                  if (next >= 0) { e.preventDefault(); setSelection(fields[next].name); region.current?.querySelectorAll<HTMLButtonElement>(".me-select")[next]?.focus(); }
                }}>{name || '""'}</button></th><td><span className="mg-type" data-group={group}>{nativeType}</span></td>
                <td><FullValue text={text} group={group} />{staged?.field === name && <small className="me-staged-value">Staged · {staged.proposed}</small>}{note && <div className="mg-value-note">
                  {note.length <= 512 ? note : <FullValue text={note} />}
                </div>}</td></tr>;
            })}</tbody></table> : <p role="status">{inspection.fieldOffset !== offset ? "Reading fields…" : "The native field descriptors do not match this document."}</p>}
          </div>
          <div id="json-panel" role="tabpanel" aria-labelledby="json-tab" hidden={representation !== "json"}>
            <pre id="canonical" aria-label="Canonical Extended JSON" tabIndex={0}>{canonical}</pre>
          </div></>}
    </div>
  </section>;
}
