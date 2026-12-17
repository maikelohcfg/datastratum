import { useEffect, useState } from "react";
import type { SnapshotReceipt, SnapshotTableSummary } from "../../../packages/contracts/src/index";
import { displayPgIdentifier as identifier, accessibleIdentifier } from "./catalog-identifier";
import { Icon } from "./icons";
import { captureError, snapshotApi, type Section } from "./schema-snapshot-native";

// Each response belongs to the exact capture, table, category and cursor that requested it.
const keyLabels = { primary: "Primary key", foreign: "Foreign key", check: "CHECK constraint", unique: "UNIQUE constraint", exclusion: "EXCLUDE constraint", not_null: "NOT NULL constraint (NOT VALID)" } as const;
export function useSnapshotPage<T>(key: string, read: () => Promise<T>) {
  const [retry, setRetry] = useState(0);
  const [reply, setReply] = useState<{ key: string; value?: T; error?: string } | null>(null);
  const request = JSON.stringify([key, retry]);
  useEffect(() => {
    let listening = true;
    read().then(
      value => { if (listening) setReply({ key: request, value }); },
      reason => { if (listening) setReply({ key: request, error: captureError(reason)?.message || "Couldn’t read the saved metadata." }); },
    );
    return () => { listening = false; };
  }, [request]);
  return { value: reply?.key === request ? reply.value : undefined, error: reply?.key === request ? reply.error : undefined, retry: () => setRetry(n => n + 1) };
}
export function useOffsets() {
  const [offsets, setOffsets] = useState([0]);
  return {
    offset: offsets[offsets.length - 1], previous: offsets.length > 1,
    back: () => setOffsets(o => o.length === 1 ? o : o.slice(0, -1)),
    next: (offset: number) => setOffsets(o => [...o, offset]),
    seekEarlier: (offset: number) => setOffsets(o => [...o.filter(n => n < offset), offset]),
    reset: () => setOffsets([0]),
  };
}
export function PageNav({ cursor, next, label }: { cursor: ReturnType<typeof useOffsets>; next?: number | null; label: string }) {
  if (!cursor.previous && next == null) return null;
  return <nav className="snap-pages" aria-label={label}>
    <button disabled={!cursor.previous} onClick={cursor.back}>Previous</button>
    <button disabled={next == null} onClick={() => { if (next != null) cursor.next(next); }}>Next</button>
  </nav>;
}
export function ReadError({ text, retry }: { text: string; retry: () => void }) {
  return <div className="snap-notice snap-warn" role="status">{text} <button className="text-action" onClick={retry}>Try again</button></div>;
}
export function numberLabel(n: number) { return String(n).padStart(2, "0"); }
const tabs: Section[] = ["columns", "keys", "indexes"];
const labels: Record<Section, string> = { columns: "Columns", keys: "Keys", indexes: "Indexes" };

export function Definitions({ id, table, section, compact = false, comparison }: { id: string; table: string; section: Section; compact?: boolean; comparison?: { comparisonReferenceId: string; comparisonTargetId: string } }) {
  const cursor = useOffsets();
  const page = useSnapshotPage(JSON.stringify([id, table, section, cursor.offset, comparison]), () => snapshotApi.definitions(id, table, section, cursor.offset, comparison));
  if (page.error) return <ReadError text={page.error} retry={page.retry} />;
  if (!page.value) return <p role="status">Reading {section}…</p>;
  const { columns, keys, indexes } = page.value;
  return <>
    {section === "columns" && <div className="snap-grid" role="region" aria-label="Column definitions" tabIndex={0}>
      <table><thead><tr><th>Column</th><th>PostgreSQL type</th><th>Nullable</th><th>Default</th></tr></thead>
        <tbody>{columns.map(c => <tr key={c.name}><td><code>{identifier(c.name)}</code></td><td><code>{c.nativeType}</code></td>
          <td>{c.nullable ? "Yes" : "No"}</td><td>{c.defaultExpression == null ? <span className="snap-muted">None</span> : <code>{c.defaultExpression}</code>}</td></tr>)}</tbody>
      </table></div>}
    {section === "keys" && keys.map(k => <div className="snap-definition" key={k.name}><div>{keyLabels[k.kind]}
      {!compact && <small><code>{identifier(k.name)}</code></small>}</div>
      {k.definition == null ? <p>Definition unavailable for this login</p> : <code>{k.definition}</code>}</div>)}
    {section === "indexes" && indexes.map(i => <div className="snap-definition" key={i.name}><div>Index<small><code>{identifier(i.name)}</code></small></div><code>{i.definition}</code></div>)}
    {!page.value[section].length && <p className="snap-muted">None in this capture.</p>}
    <PageNav label={labels[section] + " pages"} cursor={cursor} next={page.value.nextOffset} />
  </>;
}

function TableDetail({ table: t, capture: r }: { table: SnapshotTableSummary; capture: SnapshotReceipt }) {
  const [section, setSection] = useState<Section>("columns");
  return <section className="snap-object" aria-label="Captured table definition">
    <p className="snap-muted">Ordinary table</p><h2>{identifier(r.schema)}.{identifier(t.name)}</h2>
    <p className="snap-counts">{t.columnCount} {t.columnCount === 1 ? "column" : "columns"} · {t.keyCount} {t.keyCount === 1 ? "key" : "keys"} · {t.indexCount} {t.indexCount === 1 ? "index" : "indexes"}</p>
    <div className="snap-tabs" role="group" aria-label="Definition category">{tabs.map(s => <button key={s} aria-pressed={section === s} onClick={() => setSection(s)}>{labels[s]}</button>)}</div>
    <Definitions key={section} id={r.id} table={t.name} section={section} />
    {section === "columns" && t.keyCount > 0 && <><h3>Key definitions</h3><Definitions id={r.id} table={t.name} section="keys" compact /></>}
  </section>;
}

export function SnapshotInspector({ capture: r, openDiagram }: { capture: SnapshotReceipt; openDiagram: (receipt: SnapshotReceipt, focus: string | null) => void }) {
  const [expanded, setExpanded] = useState(false);
  const [table, setTable] = useState<string | null>(null);
  const cursor = useOffsets();
  const tables = useSnapshotPage(JSON.stringify([r.id, cursor.offset]), () => snapshotApi.tables(r.id, cursor.offset));
  const current = tables.value?.items.find(t => t.name === table) ?? tables.value?.items[0];
  const same = r.fingerprint === r.previousFingerprint;
  return <>
    <div className="snap-meta"><time dateTime={r.capturedAt}>{new Intl.DateTimeFormat("en-GB", { dateStyle: "medium", timeStyle: "medium", timeZone: "UTC" }).format(new Date(r.capturedAt))} UTC</time>
      <span>Profile revision {r.connectionRevision}</span><span>Snapshot format v{r.formatVersion}</span>
      <button className="text-action" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>SHA-256 {r.fingerprint.slice(0, 12)}…</button>
      <button className="snap-button" onClick={() => openDiagram(r, current?.name ?? null)}>Open physical diagram</button></div>
    {expanded && <div className="snap-panel"><h3>Content fingerprint</h3><code>{r.fingerprint}</code><p>SHA-256 over this format’s captured definitions and visibility status.</p></div>}
    {r.coverage === "limited" && <div className="snap-notice snap-warn" role="status"><strong>Limited visibility</strong><p>Only accessible tables and definitions were saved. An unavailable definition cannot establish absence.</p></div>}
    {r.previousFingerprint && r.previousSequence != null && <div className="snap-notice" role="status"><strong>{same ? "Same captured metadata as snapshot " : "Metadata changed since snapshot "}{numberLabel(r.previousSequence)}</strong>
      <p>{same ? "Both captures have the same content fingerprint." : "The two captures have different content fingerprints. Choose either capture to inspect its saved definitions."}</p></div>}
    {tables.error ? <ReadError text={tables.error} retry={tables.retry} /> : !tables.value ? <p role="status">Reading captured tables…</p> :
      current ? <div className="snap-frame"><nav className="snap-objects" aria-label="Captured tables"><h2>Tables <small>{r.tableCount}</small></h2>
        {tables.value.items.map(t => <button key={t.name} aria-label={accessibleIdentifier(t.name)} aria-pressed={t.name === current.name} onClick={() => setTable(t.name)}><Icon name="table" /><code>{identifier(t.name)}</code></button>)}
        <PageNav cursor={cursor} next={tables.value.nextOffset} label="Captured table pages" />
      </nav><TableDetail key={current.name} table={current} capture={r} /></div> : <p role="status">No visible ordinary tables in this capture.</p>}
  </>;
}
