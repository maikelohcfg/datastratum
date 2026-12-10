import { invoke } from "./native";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import type { MongoDesktopError, MongoDesktopPage, MongoEditField, MongoInspection } from "../../../packages/contracts/src/index";
import { EditBanner, MongoEditPane } from "./mongo-edit-pane";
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

export function MongoInspector({ page, index, onBack, onStale, enterDetails, edit, target, collection, fresh, permission }: {
  page: MongoDesktopPage; index: number; onBack: () => void; onStale: () => void; enterDetails: boolean;
  edit: MongoEditing; target: Target; collection: string; fresh: (id?: string) => void; permission: (readOnly: boolean) => void;
}) {
  const [offset, setOffset] = useState(0);
  const [representation, setRepresentation] = useState<"fields" | "json">("fields");
  const [inspection, setInspection] = useState<MongoInspection | null>(null);
  const [error, setError] = useState<MongoDesktopError | null>(null);
  const [selection, setSelection] = useState<string | null>(null);
  const [permit, setPermit] = useState<{ name: string; pageId: string; result: MongoEditField | null; reason?: string } | null>(null);
  const region = useRef<HTMLElement>(null);
  const idNativeType = useRef<string>(undefined);
  const onStaleRef = useRef(onStale);
  onStaleRef.current = onStale;
  useEffect(() => { if (enterDetails) region.current?.focus(); }, [enterDetails]);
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
  const fields = valid ? inspection.fields : undefined;
  const selected = fields?.find(f => f.name === selection) ?? fields?.find(f => f.nativeType === "Int64" && f.name !== "_id") ?? fields?.[0];
  const field = selected?.name, type = selected?.nativeType, blocked = edit.denied.has(collection), occupied = !!(edit.state.capture || edit.state.review);
  const current = permit?.name === field && permit?.pageId === page.pageId ? permit : null;
  useEffect(() => {
    if (field === undefined || occupied || blocked || representation !== "fields") return;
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
  }, [field, type, occupied, blocked, representation, page.sessionId, page.pageId, page.generation, index, idType, fullId, values, permission]);
  const mode = edit.state.mode, lastMode = useRef(mode);
  useLayoutEffect(() => {
    if (mode === "browse" && lastMode.current !== "browse") {
      const destination = region.current?.querySelector<HTMLButtonElement>("#mg-review-change") ?? region.current?.querySelector<HTMLButtonElement>("#mg-edit-field");
      if (destination instanceof HTMLButtonElement && !destination.disabled) destination.focus();
      else region.current?.querySelector<HTMLElement>("#fields-tab")?.focus();
    }
    lastMode.current = mode;
  }, [mode]);
  const staged = edit.state.review?.documentId === fullId && !edit.state.receipt ? edit.state.review : null;
  const reason = blocked || current?.result?.readOnly ? "The current account is read only for this collection."
    : staged ? "This document has a staged field change." : current?.result?.reason || current?.reason
    || (field === "_id" ? "The document _id is immutable." : selected && type !== "Int64" ? "Read only for this BSON type. This revision supports guarded Int64 edits." : "");
  const canEdit = !occupied && !blocked && field !== "_id" && type === "Int64" && !!current?.result?.captureId && !current.result.readOnly && representation === "fields";
  function startEdit() {
    if (!canEdit || !current?.result || !fields || !values) return;
    const siblings = fields.filter(f => f.name !== field && (f.nativeType === "Decimal128" || f.nativeType === "Document")).slice(0, 2)
      .map(f => ({ name: f.name, type: f.nativeType, value: exactValue(f.nativeType, values.get(f.name)!).text }));
    edit.start({ field: current.result, target, collection, siblings });
  }
  if (mode !== "browse") return <section className="mg-detail" aria-label="Document details"><MongoEditPane edit={edit} fresh={fresh}/></section>;
  return <section className="mg-detail" id="detail" aria-label="Document details" tabIndex={-1} ref={region}
    onKeyDown={event => { if (event.key === "Escape") { event.preventDefault(); onBack(); } }}>
    <button className="mg-back text-action" id="back" onClick={onBack}><Icon name="chevron" />Back to documents</button>
    <div className="mg-detail-scroll">
      <header className="mg-document-head"><h2><Icon name="file" />Document</h2>
        {inspection && <span>{inspection.fieldCount} top-level fields</span>}
        <button className="mg-button" id="mg-edit-field" disabled={!canEdit} onClick={startEdit} aria-describedby="mg-field-help">Edit field…</button></header>
      <div className="mg-full-id"><span>_id</span><FullValue text={fullId} /></div>
      <p className="me-help" id="mg-field-help">{representation === "fields" ? reason : ""}</p>
      <EditBanner edit={edit} collection={collection}/>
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
            {valid ? <table aria-label="BSON fields and exact values"><thead><tr>
              <th scope="col">Field</th><th scope="col">BSON type</th><th scope="col">Exact value</th>
            </tr></thead><tbody>{inspection.fields.map(({ name, nativeType }) => {
              const { text, note } = exactValue(nativeType, values.get(name)!);
              const group = nativeType === "ObjectId" ? "id" : ["Int32", "Int64", "Decimal128", "Double"].includes(nativeType) ? "number" : nativeType.toLowerCase();
              return <tr key={name} data-selected={field === name}><th scope="row"><button className="me-select" aria-label={"Select field " + (name || '""')}
                tabIndex={field === name ? 0 : -1} aria-pressed={field === name} onClick={() => setSelection(name)} onKeyDown={e => {
                  const position = inspection.fields.findIndex(f => f.name === name);
                  const next = e.key === "ArrowDown" ? Math.min(position + 1, inspection.fields.length - 1) : e.key === "ArrowUp" ? Math.max(position - 1, 0)
                    : e.key === "Home" ? 0 : e.key === "End" ? inspection.fields.length - 1 : -1;
                  if (next >= 0) { e.preventDefault(); setSelection(inspection.fields[next].name); region.current?.querySelectorAll<HTMLButtonElement>(".me-select")[next]?.focus(); }
                }}>{name || '""'}</button></th><td><span className="mg-type" data-group={group}>{nativeType}</span></td>
                <td><FullValue text={text} group={group} />{staged?.field === name && <small className="me-staged-value">Staged · {staged.proposed}</small>}{note && <div className="mg-value-note">
                  {note.length <= 512 ? note : <FullValue text={note} />}
                </div>}</td></tr>;
            })}</tbody></table> : <p role="status">{inspection.fieldOffset !== offset ? "Reading fields…" : "The native field descriptors do not match this document."}</p>}
            {inspection.fieldCount > 100 && <div className="mg-field-pages">
              <span aria-live="polite">Fields {offset + 1}–{Math.min(offset + 100, inspection.fieldCount)} of {inspection.fieldCount}</span>
              <button className="mg-button" disabled={!offset || !valid} onClick={() => setOffset(offset - 100)}>Previous fields</button>
              <button className="mg-button" disabled={offset + 100 >= inspection.fieldCount || !valid} onClick={() => setOffset(offset + 100)}>Next fields</button>
            </div>}
          </div>
          <div id="json-panel" role="tabpanel" aria-labelledby="json-tab" hidden={representation !== "json"}>
            <pre id="canonical" aria-label="Canonical Extended JSON" tabIndex={0}>{canonical}</pre>
          </div></>}
    </div>
  </section>;
}
