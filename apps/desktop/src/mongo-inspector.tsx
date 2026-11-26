import { invoke } from "@tauri-apps/api/core";
import { useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import type { MongoDesktopError, MongoDesktopPage, MongoInspection } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { navigateTabs } from "./layout";
import { readError } from "./mongo-read";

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
  if (raw.length > 32000) return raw;
  const tokens = raw.match(/"(?:\\.|[^"\\])*"|[{}\[\],:]|[^\s{}\[\],:"]+/g) ?? [];
  if (tokens.length > 3000) return raw;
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

export function MongoInspector({ page, index, onBack, onStale, enterDetails }: {
  page: MongoDesktopPage; index: number; onBack: () => void; onStale: () => void; enterDetails: boolean;
}) {
  const [offset, setOffset] = useState(0);
  const [representation, setRepresentation] = useState<"fields" | "json">("fields");
  const [inspection, setInspection] = useState<MongoInspection | null>(null);
  const [error, setError] = useState<MongoDesktopError | null>(null);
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
  return <section className="mg-detail" id="detail" aria-label="Document details" tabIndex={-1} ref={region}
    onKeyDown={event => { if (event.key === "Escape") { event.preventDefault(); onBack(); } }}>
    <button className="mg-back text-action" id="back" onClick={onBack}><Icon name="chevron" />Back to documents</button>
    <div className="mg-detail-scroll">
      <header className="mg-document-head"><h2><Icon name="file" />Document</h2>
        {inspection && <span>{inspection.fieldCount} top-level fields</span>}</header>
      <div className="mg-full-id"><span>_id</span><FullValue text={fullId} /></div>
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
              return <tr key={name}><th scope="row">{name === "" ? '""' : name}</th><td><span className="mg-type" data-group={group}>{nativeType}</span></td>
                <td><FullValue text={text} group={group} />{note && <div className="mg-value-note">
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
