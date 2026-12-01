import { useEffect, useRef, useState } from "react";
import type { ErKey, ErKeyState, ErPage, ErTable, SnapshotReceipt } from "../../../packages/contracts/src/index";
import { catalogText, displayPgIdentifier as ident } from "./catalog-identifier";
import { numberLabel, PageNav, ReadError, useOffsets, useSnapshotPage } from "./schema-snapshot-inspector";
import { keyId, mapped, physicalColumns, physicalDetail, physicalPage } from "./physical-er-native";
import { PhysicalGraph } from "./physical-er-graph";
import "./schema-snapshot.css";
import "./physical-er.css";

const safe = (s: string) => catalogText(s).text;
const qual = (schema: string, name: string) => ident(schema) + "." + ident(name);
const states: Record<ErKeyState, string> = {
  captured: "Captured target", external: "External reference", hidden: "Definition unavailable", definition_only: "Definition only",
};

function KeyInspector({ receipt: r, focus, edge }: { receipt: SnapshotReceipt; focus: string; edge: ErKey }) {
  const read = useSnapshotPage(JSON.stringify([r.id,r.fingerprint,focus,edge.source,edge.name]), () => physicalDetail(r,focus,edge));
  const def = read.value;
  return <section className="er-inspect" aria-label="Relationship details">
    <div className="er-side-heading">Relationship details</div><h2 id="er-detail-title" tabIndex={-1}>{safe(edge.name)}</h2>
    <span className="er-kind">Foreign key{def && def.pairs.length > 1 && " · Composite"}</span>
    <dl><dt>Referencing table</dt><dd><code>{qual(r.schema,edge.source)}</code></dd><dt>Referenced table</dt>
      <dd>{edge.state === "definition_only" ? "See native definition" : edge.state === "hidden" ? "Unavailable in snapshot" : <code>{qual(edge.targetSchema!,edge.target!)}</code>}</dd></dl>
    {read.error ? <ReadError text={read.error} retry={read.retry}/> : !def ? <p role="status">Reading saved relationship…</p> : <>
      {mapped(edge) && <><h3>Ordered column pairs</h3><table className="er-pairs"><thead><tr><th scope="col">#</th><th scope="col">Referencing</th><th scope="col">Referenced</th></tr></thead>
        <tbody>{def.pairs.map((pair,i) => <tr key={i}><td>{i+1}</td><td><code>{safe(pair.source)}</code></td><td><code>{safe(pair.target)}</code></td></tr>)}</tbody></table></>}
      {edge.state === "external" && <p>The referenced table is outside this capture. Its columns and constraints require a separate observation.</p>}
      {edge.state === "hidden" && <p>The snapshot stores the foreign key name. Its target and column pairs are unavailable to this capture.</p>}
      {edge.state === "definition_only" && <p>This saved definition has no diagram mapping. Inspect its native text below.</p>}
      {def.definition !== null && <details open><summary>Native definition</summary><code className="er-native">{def.definition}</code></details>}
    </>}
  </section>;
}
function TableInspector({ receipt: r, node, changeFocus }: { receipt: SnapshotReceipt; node: ErTable; changeFocus?: () => void }) {
  const cursor = useOffsets();
  const columns = useSnapshotPage(JSON.stringify([r.id,r.fingerprint,node.name,cursor.offset]), () => physicalColumns(r,node.name,cursor.offset));
  return <section className="er-inspect" aria-label="Table details"><div className="er-side-heading">Captured table</div>
    <h2 id="er-detail-title" tabIndex={-1}>{safe(node.name)}</h2><p><code>{qual(r.schema,node.name)}</code></p><h3>Captured columns</h3>
    {columns.error ? <ReadError text={columns.error} retry={columns.retry}/> : !columns.value ? <p role="status">Reading captured columns…</p> : <>
      <table className="er-pairs"><thead><tr><th scope="col">Name</th><th scope="col">PostgreSQL type</th></tr></thead>
        <tbody>{columns.value.columns.map(c => <tr key={c.name}><td><code>{safe(c.name)}</code>{node.primaryKey.includes(c.name) && " · PK"}</td><td><code>{c.nativeType}</code></td></tr>)}</tbody></table>
      {!node.columnCount && <p>No captured columns.</p>}
      <PageNav label="Captured column pages" next={columns.value.nextOffset} cursor={cursor}/></>}
    {changeFocus && <button className="text-action" onClick={changeFocus}>Focus this table</button>}
  </section>;
}

function RelationshipRows({ page, selected, inspect, previous, next }: {
  page: ErPage; selected: ErKey | null; inspect: (key: ErKey) => void; previous: () => void; next: () => void;
}) {
  return <>
    <table className="er-relations"><thead><tr><th scope="col">Foreign key</th><th scope="col">Referencing table</th><th scope="col">Referenced table</th></tr></thead>
      <tbody>{page.items.map(k => <tr key={keyId(k)} aria-current={!!selected && keyId(k) === keyId(selected)}>
        <td><button onClick={() => inspect(k)}>{safe(k.name)}</button><small>{states[k.state]}</small></td><td><code>{ident(k.source)}</code></td>
        <td>{mapped(k) ? <code><span>{ident(k.targetSchema!)}.</span><wbr/>{ident(k.target!)}</code> : k.state === "hidden" ? "Unavailable" : "See definition"}</td>
      </tr>)}</tbody></table>
    {page.filtered === 0 && <p className="er-empty" role="status">{page.total ? "No matching foreign keys." : "No captured foreign keys touch this table."}</p>}
    <nav className="er-pager" aria-label="Relationship pages"><button disabled={page.offset === 0} onClick={previous}>Previous</button>
      <span>{page.items.length ? `${page.offset+1}–${page.offset+page.items.length} of ${page.filtered}` : "0 relationships"}</span>
      <button disabled={page.nextOffset === null} onClick={next}>Next</button></nav></>;
}

type Selection = { table: string } | { edge: ErKey };
export default function PhysicalErWorkspace({ receipt: r, initialFocus, visible }: { receipt: SnapshotReceipt; initialFocus: string | null; visible: boolean }) {
  const title = useRef<HTMLHeadingElement>(null);
  const filterBox = useRef<HTMLInputElement>(null);
  const tableSelect = useRef<HTMLSelectElement>(null);
  const [focus, setFocus] = useState(initialFocus);
  const [filter, setFilter] = useState("");
  const [mode, setMode] = useState<"diagram" | "list">(() => matchMedia("(max-width:620px)").matches ? "list" : "diagram");
  const [selected, setSelected] = useState<Selection | null>(null);
  const [tableNames, setTableNames] = useState<string[]>([]);
  const cursor = useOffsets();
  const activeFilter = mode === "list" ? filter : "";
  const offset = mode === "list" ? cursor.offset : 0;
  const read = useSnapshotPage(JSON.stringify([r.id,r.fingerprint,focus,activeFilter,offset]), () => physicalPage(r,focus,activeFilter,offset));
  const page = read.value;
  useEffect(() => { if (visible) title.current?.focus({ preventScroll: true }); }, [visible]);
  // Names belong to this immutable capture. Keep the selector mounted during page navigation.
  useEffect(() => { if (page) setTableNames(page.tables); }, [page]);
  const effectiveFocus = focus ?? page?.focus ?? "";
  const tables = page?.tables ?? tableNames;
  function changeFocus(name: string) {
    setFocus(name); setSelected(null); setFilter(""); cursor.reset();
    requestAnimationFrame(() => tableSelect.current?.focus());
  }
  function inspect(selection: Selection, keyboard: boolean) {
    setSelected(selection);
    if (keyboard) requestAnimationFrame(() => document.getElementById("er-detail-title")?.focus());
  }
  const edge = selected ? "edge" in selected ? selected.edge : null : page?.graph.find(k => k.source === page.focus && k.state === "captured")
    ?? page?.graph[0] ?? page?.items[0] ?? null;
  const table = page?.nodes.find(n => n.name === (selected && "table" in selected ? selected.table : page.focus));
  const showList = () => { setMode("list"); requestAnimationFrame(() => filterBox.current?.focus()); };
  const error = read.error && <ReadError text={read.error} retry={read.retry}/>;
  return <div className="snap-workspace er-workspace"><div className="snap-scroll"><section className="snap-surface" aria-label="PostgreSQL physical ER diagram">
    <div className="snap-crumb">{safe(r.connectionName)}<span>/</span>{ident(r.database)}<span>/</span>{ident(r.schema)}</div>
    <div className="snap-title er-title"><h1 tabIndex={-1} ref={title}>Physical ER diagram</h1><span className="er-kind">Saved metadata</span></div>
    <div className="er-context"><strong>Snapshot {numberLabel(r.sequence)}</strong><span>{r.serverVersion ? "PostgreSQL " + safe(r.serverVersion) : "PostgreSQL version unavailable"}</span>
      <span>Role <code>{safe(r.role)}</code></span><span>{r.tableCount} captured {r.tableCount === 1 ? "table" : "tables"}</span>
      <details><summary aria-label="Snapshot fingerprint">{r.fingerprint.slice(0,12)}…</summary><code>{r.fingerprint}</code></details></div>
    <div className="er-container">
      <div className="er-controls"><div className="er-switch" role="group" aria-label="Diagram view">
        <button aria-pressed={mode === "diagram"} onClick={() => setMode("diagram")}>Diagram</button>
        <button aria-pressed={mode === "list"} onClick={() => setMode("list")}>Relationships</button></div>
        {tables.length > 0 && <label>Focus table <select ref={tableSelect} value={effectiveFocus} onChange={e => changeFocus(e.target.value)}>
          {tables.map(t => <option key={t} value={t}>{ident(t)}</option>)}</select></label>}</div>
      {r.coverage === "limited" && <div className="er-limit"><strong>Limited visibility</strong> · Only metadata available to {safe(r.role)} at capture time is shown.</div>}
      <div className="er-body"><div className="er-main">
        {mode === "list" && <label className="er-filter">Filter <input ref={filterBox} type="search" placeholder="Table or foreign key" value={filter} maxLength={256}
          onChange={e => { setFilter(e.target.value); cursor.reset(); }}/></label>}
        {error || (!page ? <p className="er-empty" role="status">Reading saved relationships…</p> :
          !page.focus ? <p className="er-empty" role="status">No tables were visible in this capture.</p> :
          mode === "diagram" ? <PhysicalGraph key={page.focus} page={page} schema={r.schema} selected={edge} inspectKey={(k,b) => inspect({edge:k},b)} inspectTable={(t,b) => inspect({table:t},b)} showList={showList}/> :
          <section aria-label="Relationship list"><RelationshipRows page={page} selected={edge} inspect={k => inspect({edge:k},true)}
            previous={() => { cursor.back(); filterBox.current?.focus(); }} next={() => { if (page.nextOffset !== null) cursor.next(page.nextOffset); filterBox.current?.focus(); }}/></section>)}
      </div>
      {page?.focus && (edge ? <KeyInspector key={keyId(edge)} receipt={r} focus={page.focus} edge={edge}/> :
        table && <TableInspector key={table.name} receipt={r} node={table} changeFocus={table.name === page.focus ? undefined : () => changeFocus(table.name)}/>)}</div>
    </div>
  </section></div>
  <footer className="snap-footer"><span>{safe(r.connectionName)} · Revision {r.connectionRevision}</span><span>Read-only snapshot</span></footer></div>;
}
