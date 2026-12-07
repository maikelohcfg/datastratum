import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { DiagramObject, DiagramObjectRef, DiagramPage, DiagramRelationship, LiveDiagram, LiveDiagramTarget } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { edgeId, kindLabels, LiveDiagramGraph, objectId, qualified, safe } from "./live-diagram-graph";
import { useDiagramSchema } from "./live-diagram-schema";
import "./live-diagram.css";

const engineLabels = { postgres: "PostgreSQL", mysql: "MySQL", mariadb: "MariaDB", sqlite: "SQLite", duckdb: "DuckDB",
  sqlserver: "SQL Server", mongodb: "MongoDB", redis: "Redis", valkey: "Valkey" } as const;
const canvasLimit = 512;
const startPage = { after: null, search: "", includeSystemTables: false };

function merge(previous: LiveDiagram, page: LiveDiagram): LiveDiagram {
  const objects = new Map(previous.objects.map(object => [objectId(object), object]));
  const keys = new Map(previous.relationships.map(edge => [edgeId(edge), edge]));
  for (const object of page.objects) objects.set(objectId(object), object);
  for (const edge of page.relationships) keys.set(edgeId(edge), edge);
  return { ...page, objects: [...objects.values()], relationships: [...keys.values()] };
}

function failure(reason: unknown) {
  if (typeof reason === "string" && reason.trim()) return reason.slice(0, 600);
  if (reason instanceof Error && reason.message) return reason.message.slice(0, 600);
  if (typeof reason === "object" && reason && "message" in reason && typeof reason.message === "string") return reason.message.slice(0, 600);
  return "The live catalog could not be read for this database session.";
}

function RelationshipDetails({ edge, openTable }: { edge: DiagramRelationship; openTable: (table: DiagramObjectRef) => void }) {
  return <>
    <p className="live-diagram-label">{edge.pairs.length > 1 ? "Composite foreign key" : "Foreign key"}</p>
    <h2>{safe(edge.name)}</h2>
    <dl className="live-diagram-facts">
      <dt>Referencing table</dt><dd><button className="text-action" onClick={() => openTable(edge.source)}>{qualified(edge.source)}</button></dd>
      <dt>Referenced table</dt><dd>{edge.target ? <button className="text-action" onClick={() => openTable(edge.target!)}>{qualified(edge.target)}</button> : "Unavailable to this session"}</dd>
      {edge.onUpdate && <><dt>On update</dt><dd>{edge.onUpdate}</dd></>}
      {edge.onDelete && <><dt>On delete</dt><dd>{edge.onDelete}</dd></>}
    </dl>
    <table className="live-diagram-details"><caption>Ordered column pairs</caption>
      <thead><tr><th scope="col">Position</th><th scope="col">Source</th><th scope="col">Target</th></tr></thead>
      <tbody>{edge.pairs.map((pair, index) => <tr key={index}><td>{index + 1}</td><td><code>{pair.source === null ? "Unavailable" : safe(pair.source)}</code></td><td><code>{pair.target === null ? "Unavailable" : safe(pair.target)}</code></td></tr>)}</tbody>
    </table>
  </>;
}

function ObjectDetails({ object, relationships, focus, selectEdge, editColumn, partial }: {
  object: DiagramObject; relationships: DiagramRelationship[]; focus: () => void; selectEdge: (edge: DiagramRelationship) => void;
  editColumn?: (column: string) => void;
  partial: boolean;
}) {
  const id = objectId(object);
  const edges = relationships.filter(edge => objectId(edge.source) === id || (edge.target && objectId(edge.target) === id));
  return <>
    <p className="live-diagram-label">{kindLabels[object.kind]}</p>
    <h2>{qualified(object)}</h2>
    {object.kind === "table" && <button className="live-diagram-button" onClick={focus}><Icon name="schema"/>{partial ? "Focus loaded neighbors" : "Focus related tables"}</button>}
    {object.details.length > 0 && <dl className="live-diagram-facts">{object.details.map((item, index) => <div key={index}><dt>{item.label}</dt><dd>{safe(item.value)}</dd></div>)}</dl>}
    {object.columns.length > 0 && <table className="live-diagram-details"><caption>{object.kind === "table" ? "Columns" : "Fields"}</caption>
      <thead><tr><th scope="col">Name</th><th scope="col">Native type</th>{object.kind === "table" && <th scope="col">Key / null</th>}</tr></thead>
      <tbody>{object.columns.map(column => <tr key={column.name}><td>{editColumn ? <button className="text-action" aria-label={`Rename column ${safe(column.name)}`} onClick={() => editColumn(column.name)}><code>{safe(column.name)}</code></button> : <code>{safe(column.name)}</code>}</td><td><code>{column.nativeType || "—"}</code></td>
        {object.kind === "table" && <td>{column.primaryKeyPosition === null ? "" : `PK ${column.primaryKeyPosition}`}{column.primaryKeyPosition !== null && column.nullable !== null && " · "}{column.nullable === null ? "" : column.nullable ? "NULL" : "NOT NULL"}</td>}</tr>)}</tbody>
    </table>}
    {object.kind === "table" && <><h3>Foreign keys</h3>{edges.length ? <ul className="live-diagram-related">{edges.map(edge => <li key={edgeId(edge)}>
      <button className="text-action" onClick={() => selectEdge(edge)}>{safe(edge.name)}</button>
      <small>{qualified(edge.source)} → {edge.target ? qualified(edge.target) : "Unavailable"}</small>
    </li>)}</ul> : <p>No foreign keys for this table in the displayed catalog.</p>}</>}
  </>;
}

export default function LiveDiagramWorkspace({ load, visible, serverSearch = false, available = true, renderInspector, schemaSource }: {
  load: (page: DiagramPage) => Promise<LiveDiagram>; visible: boolean; serverSearch?: boolean; available?: boolean;
  renderInspector?: (object: DiagramObject, refresh: () => void) => ReactNode;
  schemaSource?: LiveDiagramTarget;
}) {
  const [live, setLive] = useState<LiveDiagram | null>(null);
  const [query, setQuery] = useState("");
  const [search, setSearch] = useState("");
  const [systemTables, setSystemTables] = useState(false);
  const [loading, setLoading] = useState(false);
  const [problem, setProblem] = useState("");
  const [focus, setFocus] = useState<string | null>(null);
  const [inspecting, setInspecting] = useState<string | null>(null);
  const [edge, setEdge] = useState<DiagramRelationship | null>(null);
  const [fit, setFit] = useState(0);
  const [list, setList] = useState(false);
  const [priorBatch, setPriorBatch] = useState(false);
  const title = useRef<HTMLHeadingElement>(null);
  const sequence = useRef(0);
  const firstRead = useRef(false);
  const currentLoad = useRef(load);
  currentLoad.current = load;

  async function read(page: DiagramPage, append: boolean, choose?: DiagramObjectRef) {
    const ticket = ++sequence.current;
    setLoading(true);
    setProblem("");
    if (!append) { setFocus(null); setEdge(null); setInspecting(null); }
    try {
      const data = await currentLoad.current(page);
      if (ticket !== sequence.current) return;
      setLive(previous => append && previous ? merge(previous, data) : data);
      setSearch(page.search);
      setSystemTables(page.includeSystemTables);
      if (!append) setPriorBatch(!!page.after || !!page.exact);
      if (choose) {
        const id = objectId(choose);
        if (data.objects.some(object => objectId(object) === id)) setInspecting(id);
        else setProblem("The referenced table is outside the accessible catalog.");
      }
      if (!append) setFit(value => value + 1);
    } catch (reason) {
      if (ticket === sequence.current) setProblem(failure(reason));
    } finally {
      if (ticket === sequence.current) setLoading(false);
    }
  }

  useEffect(() => () => { sequence.current++; firstRead.current = false; }, []);
  useEffect(() => {
    if (!visible) return;
    title.current?.focus({ preventScroll: true });
    if (!firstRead.current && available) {
      firstRead.current = true;
      void read(startPage, false);
    }
  }, [available, visible]);

  const objects = useMemo(() => {
    if (!live) return [];
    if (focus) {
      const related = new Set([focus]);
      for (const key of live.relationships) {
        const source = objectId(key.source), target = key.target && objectId(key.target);
        if (source === focus && target) related.add(target);
        if (target === focus) related.add(source);
      }
      return live.objects.filter(object => related.has(objectId(object)));
    }
    const needle = serverSearch ? "" : query.trim().toLocaleLowerCase();
    return needle ? live.objects.filter(object => qualified(object).toLocaleLowerCase().includes(needle)) : live.objects;
  }, [live, focus, query, serverSearch]);
  const edges = useMemo(() => {
    const ids = new Set(objects.map(objectId));
    return live?.relationships.filter(key => ids.has(objectId(key.source))) ?? [];
  }, [live, objects]);
  const selected = live?.objects.find(object => objectId(object) === inspecting);
  const schema = useDiagramSchema(schemaSource, available, live?.objects ?? [],
    () => void read({ after: null, search, includeSystemTables: systemTables }, false));
  function selectObject(object: DiagramObject) { setEdge(null); setInspecting(objectId(object)); }
  function selectEdge(key: DiagramRelationship) { setInspecting(null); setEdge(key); }
  function openTable(table: DiagramObjectRef) {
    const match = live?.objects.find(object => objectId(object) === objectId(table));
    if (match) { selectObject(match); return; }
    const name = [table.schema, table.name].filter(Boolean).join(".");
    setQuery(name);
    void read({ after: null, search: "", includeSystemTables: systemTables, exact: table }, false, table);
  }
  function showAll() {
    setFocus(null);
    setFit(value => value + 1);
  }
  const noun = live?.engine === "mongodb" ? "collections" : live?.engine === "redis" || live?.engine === "valkey" ? "key groups" : live?.objects[0]?.kind === "file" ? "files" : "tables";
  const heading = noun === "tables" ? "Database diagram" : noun === "collections" ? "Collection diagram" : noun === "files" ? "Parquet schema" : "Keyspace diagram";
  const next = live?.nextAfter;
  const isSubset = !!next || priorBatch || !!search || !!focus;
  return <section className="live-diagram" aria-label={heading}>
    <header className="live-diagram-header"><div>
      {live && <p className="live-diagram-context">{engineLabels[live.engine]} <span>/</span> {safe(live.database)}</p>}
      <h1 ref={title} tabIndex={-1}>{heading}</h1>
    </div><button className="live-diagram-button" disabled={loading || !available} onClick={() => void read({ after: null, search, includeSystemTables: systemTables }, false)}><Icon name="refresh"/>Refresh</button></header>
    {!available && <p className="live-diagram-notice" role="status">The database session is unavailable.</p>}
    {problem && <p className="live-diagram-notice" role="alert">{problem}</p>}
    {live && <>
      <div className="live-diagram-toolbar">
        <form onSubmit={event => { event.preventDefault(); if (serverSearch) void read({ after: null, search: query.trim(), includeSystemTables: systemTables }, false); }}>
          <label className="live-diagram-search"><Icon name="search"/><input type="search" aria-label={`Search ${noun}`} placeholder={`Search ${noun}`} maxLength={128} value={query}
            onChange={event => { setQuery(event.target.value); if (!serverSearch) showAll(); }}/></label>
          {serverSearch && <button className="live-diagram-button" disabled={loading || !available}>Search</button>}
          {query && <button className="live-diagram-button" type="button" onClick={() => { setQuery(""); if (serverSearch) void read({ ...startPage, includeSystemTables: systemTables }, false); }}>Clear</button>}
        </form>
        <div className="live-diagram-views" role="group" aria-label="Diagram view">
          <button className="live-diagram-button" aria-pressed={!list} onClick={() => setList(false)}>Diagram</button>
          <button className="live-diagram-button" aria-pressed={list} onClick={() => setList(true)}>Catalog list</button>
        </div>
        <button className="live-diagram-button" onClick={() => { setList(false); if (search || priorBatch) { setQuery(""); void read({ ...startPage, includeSystemTables: systemTables }, false); } else showAll(); }}>Fit database</button>
        {live.engine === "postgres" && <label className="live-diagram-system"><input type="checkbox" checked={systemTables} disabled={loading || !available}
          onChange={event => void read({ after: null, search, includeSystemTables: event.target.checked }, false)}/>Include system tables</label>}
        {next && <button className="live-diagram-button" disabled={loading || !available}
          onClick={() => void read({ after: next, search, includeSystemTables: systemTables }, live.objects.length < canvasLimit)}>
          {live.objects.length < canvasLimit ? "Load more tables" : "Next tables"}</button>}
      </div>
      <p className="live-diagram-count" role="status">{loading ? "Reading live metadata…" : `${objects.length} ${live.engine === "postgres" && !systemTables ? "user " : ""}${noun}${isSubset ? " shown" : ""}${noun === "tables" ? ` · ${edges.length} foreign keys` : ""}`}
        {focus && " · Related tables"}{next && " · More tables available"}</p>
      <div className="live-diagram-body">
        {objects.length === 0 ? <p className="live-diagram-empty">{search || query ? "No matching objects." : `No visible ${noun}.`}</p> : list ?
          <section className="live-diagram-list" aria-label="Objects in the diagram"><table className="live-diagram-details">
            <thead><tr><th scope="col">Name</th><th scope="col">Kind</th><th scope="col">Metadata fields</th></tr></thead>
            <tbody>{objects.map(object => <tr key={objectId(object)} aria-current={inspecting === objectId(object)}>
              <td><button className="text-action" onClick={() => selectObject(object)}>{qualified(object)}</button></td><td>{kindLabels[object.kind]}</td><td>{object.columns.length || object.details.length}</td>
            </tr>)}</tbody></table>
          </section> : <LiveDiagramGraph objects={objects} relationships={edges} selected={inspecting} selectedEdge={edge && edgeId(edge)} fitRequest={fit} inspect={selectObject} inspectEdge={selectEdge}
            editTable={schema.open && (table => schema.open?.({ kind: "rename_table", table }))}
            editColumn={schema.open && ((table, column) => schema.open?.({ kind: "rename_column", table, column }))}
            connect={schema.foreignKeys ? (table, source, target, column) => schema.open?.({ kind: "add_foreign_key", table, target, pair: { source, target: column } }) : undefined}/>}
        <aside className="live-diagram-inspector" aria-label="Diagram inspector">
          {edge ? <RelationshipDetails edge={edge} openTable={openTable}/> : selected ?
            <>{selected.kind === "table" && schema.open && <div className="live-diagram-edit-actions">
                <button className="live-diagram-button" onClick={() => schema.open?.({ kind: "rename_table", table: selected })}>Rename table</button>
                <button className="live-diagram-button" onClick={() => schema.open?.({ kind: "add_column", table: selected })}>Add column</button>
                {schema.foreignKeys && <button className="live-diagram-button" onClick={() => schema.open?.({ kind: "add_foreign_key", table: selected })}>Add foreign key</button>}
              </div>}
              <ObjectDetails object={selected} relationships={live.relationships} selectEdge={selectEdge} partial={!!next || priorBatch || !!search}
                focus={() => { setFocus(objectId(selected)); setFit(value => value + 1); setList(false); }}
                editColumn={schema.open && selected.kind === "table" ? column => schema.open?.({ kind: "rename_column", table: selected, column }) : undefined}/>
              {renderInspector?.(selected, () => void read({ after: null, search, includeSystemTables: systemTables }, false, selected))}</>
            : <><h2>Inspector</h2><p>Select an object or a foreign key to inspect its details.</p></>}
        </aside>
      </div>
      {schema.list}
      {(live.notes.length > 0 || schemaSource?.engine === "duckdb" || noun === "tables" && !schemaSource) &&
        <footer className="live-diagram-notes">{live.notes.map(note => <p key={note}>{note}</p>)}
          {schemaSource?.engine === "duckdb" && <p>DuckDB adds foreign keys when a table is created.</p>}
          {noun === "tables" && !schemaSource && <p>Schema editing is unavailable in this session.</p>}
        </footer>}
    </>}
    {schema.dialogs}
    {loading && !live && <p className="live-diagram-empty" role="status">Reading live metadata…</p>}
  </section>;
}
