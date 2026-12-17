import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { DiagramObject, DiagramObjectKind, DiagramObjectRef, DiagramPage, DiagramRelationship, LiveDiagram, LiveDiagramTarget } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { edgeId, enforcementLabels, kindLabels, LiveDiagramGraph, objectId, qualified, safe } from "./live-diagram-graph";
import { relationshipEditing, useDiagramSchema } from "./live-diagram-schema";
import { DiagramFind, diagramFailure, firstPage, nextCursor } from "./live-diagram-find";
import { useDiagramLayout, type DiagramLayoutSource } from "./live-diagram-layout";
import "./live-diagram.css";

const engineLabels = { postgres: "PostgreSQL", mysql: "MySQL", mariadb: "MariaDB", sqlite: "SQLite", duckdb: "DuckDB",
  sqlserver: "SQL Server", mongodb: "MongoDB", redis: "Redis", valkey: "Valkey" } as const;
const canvasLimit = 512;
const nouns = { table: "tables", collection: "collections", key_group: "key groups", file: "files" } as const;
const titles = { table: "Database diagram", collection: "Collection diagram", key_group: "Keyspace diagram", file: "Parquet schema" } as const;

function merge(previous: LiveDiagram, page: LiveDiagram): LiveDiagram {
  const objects = new Map(previous.objects.map(object => [objectId(object), object]));
  const keys = new Map(previous.relationships.map(edge => [edgeId(edge), edge]));
  for (const object of page.objects) objects.set(objectId(object), object);
  for (const edge of page.relationships) keys.set(edgeId(edge), edge);
  return { ...page, objects: [...objects.values()], relationships: [...keys.values()] };
}

function incident(edge: DiagramRelationship, id: string) {
  return objectId(edge.source) === id || (edge.target && objectId(edge.target) === id);
}

function RelationshipDetails({ edge, openTable, edit, drop, reason }: {
  edge: DiagramRelationship; openTable: (table: DiagramObjectRef) => void; edit?: () => void; drop?: () => void; reason?: string;
}) {
  return <>
    <p className="live-diagram-label">{edge.pairs.length > 1 ? "Composite foreign key" : "Foreign key"}</p>
    <h2>{safe(edge.name)}</h2>
    {(edit || drop) && <div className="live-diagram-edit-actions">
      {edit && <button className="live-diagram-button" onClick={edit}>Edit foreign key</button>}
      {drop && <button className="live-diagram-button" onClick={drop}>Drop foreign key</button>}
    </div>}
    {reason && <p>{reason}</p>}
    <dl className="live-diagram-facts">
      <dt>Referencing table</dt><dd><button className="text-action" onClick={() => openTable(edge.source)}>{qualified(edge.source)}</button></dd>
      <dt>Referenced table</dt><dd>{edge.target ? <button className="text-action" onClick={() => openTable(edge.target!)}>{qualified(edge.target)}</button> : "Unavailable to this session"}</dd>
      <dt>Enforcement</dt><dd>{enforcementLabels[edge.enforcement]}</dd>
      {edge.onUpdate && <><dt>On update</dt><dd>{edge.onUpdate}</dd></>}
      {edge.onDelete && <><dt>On delete</dt><dd>{edge.onDelete}</dd></>}
    </dl>
    <table className="live-diagram-details"><caption>Ordered column pairs</caption>
      <thead><tr><th scope="col">Position</th><th scope="col">Source</th><th scope="col">Target</th></tr></thead>
      <tbody>{edge.pairs.map((pair, index) => <tr key={index}><td>{index + 1}</td><td><code>{pair.source === null ? "Unavailable" : safe(pair.source)}</code></td><td><code>{pair.target === null ? "Unavailable" : safe(pair.target)}</code></td></tr>)}</tbody>
    </table>
  </>;
}

function ObjectDetails({ object, relationships, focus, selectEdge, editColumn, partial, reveal, openData, structure }: {
  object: DiagramObject; relationships: DiagramRelationship[]; focus?: () => void; selectEdge: (edge: DiagramRelationship) => void;
  editColumn?: (column: string) => void;
  partial: boolean; reveal?: () => void; openData?: () => void; structure?: ReactNode;
}) {
  const [editingStructure, setEditingStructure] = useState(false);
  const id = objectId(object);
  const edges = relationships.filter(edge => incident(edge, id));
  return <>
    <p className="live-diagram-label">{kindLabels[object.kind]}</p>
    <h2>{qualified(object)}</h2>
    {(object.kind === "table" || reveal || openData) && <div className="live-diagram-object-actions">
      {openData && <button type="button" className="live-diagram-button primary" onClick={openData}>{object.kind === "collection" ? "Open documents" : "Open rows"}</button>}
      {object.kind === "table" && <button className="live-diagram-button" disabled={!focus} onClick={focus}><Icon name="schema"/>Show related tables</button>}
      {reveal && <button className="live-diagram-button" onClick={reveal}>Reveal in Explorer</button>}
    </div>}
    {structure && <details className="live-diagram-structure disclosure" onToggle={event => setEditingStructure(event.currentTarget.open)}>
      <summary>Edit structure</summary>
      <div className="live-diagram-edit-actions">{structure}</div>
    </details>}
    {object.details.length > 0 && <dl className="live-diagram-facts">{object.details.map((item, index) => <div key={index}><dt>{item.label}</dt><dd>{safe(item.value)}</dd></div>)}</dl>}
    {object.columns.length > 0 && <table className="live-diagram-details"><caption>{object.kind === "table" ? "Columns" : object.kind === "collection" ? "Observed and declared fields" : "Fields"}</caption>
      <thead><tr><th scope="col">Name</th><th scope="col">Native type</th>{object.kind === "table" && <th scope="col">Key / null</th>}</tr></thead>
      <tbody>{object.columns.map(column => <tr key={column.name}><td>{editingStructure && editColumn ? <button className="text-action" aria-label={`Rename column ${safe(column.name)}`} onClick={() => editColumn(column.name)}><code>{safe(column.name)}</code></button> : <code>{safe(column.name)}</code>}</td><td><code>{column.nativeType || "—"}</code></td>
        {object.kind === "table" && <td>{column.primaryKeyPosition === null ? "" : `PK ${column.primaryKeyPosition}`}{column.primaryKeyPosition !== null && column.nullable !== null && " · "}{column.nullable === null ? "" : column.nullable ? "NULL" : "NOT NULL"}</td>}</tr>)}</tbody>
    </table>}
    {object.kind === "table" && <><h3>Foreign keys</h3>{edges.length ? <ul className="live-diagram-related">{edges.map(edge => <li key={edgeId(edge)}>
      <button className="text-action" onClick={() => selectEdge(edge)}>{safe(edge.name)}</button>
      <small>{qualified(edge.source)} → {edge.target ? qualified(edge.target) : "Unavailable"}</small>
    </li>)}</ul> : <p>{partial ? "No foreign keys in the current view." : "No visible declared foreign keys for this table."}</p>}</>}
  </>;
}

type Related = { anchor: DiagramObjectRef; returnTo: DiagramObjectRef; data: LiveDiagram; limited: boolean };
type Center = { id: string; request: number };

function pinnedDiagram(browse: LiveDiagram | null, pin: LiveDiagram | null) {
  if (!browse || !pin) return browse ?? pin;
  const ids = new Set(pin.objects.map(objectId));
  const relationships = browse.relationships.filter(edge => !ids.has(objectId(edge.source)));
  return { ...merge({ ...browse, relationships }, pin), nextAfter: browse.nextAfter };
}

export default function LiveDiagramWorkspace({ load, visible, serverSearch = false, available = true, renderInspector, schemaSource, layoutSource, catalogKind, focusObject, revealObject, openData }: {
  load: (page: DiagramPage) => Promise<LiveDiagram>; visible: boolean; serverSearch?: boolean; available?: boolean;
  renderInspector?: (object: DiagramObject, refresh: () => void) => ReactNode;
  schemaSource?: LiveDiagramTarget; layoutSource?: DiagramLayoutSource; catalogKind?: DiagramObjectKind;
  focusObject?: { object: DiagramObjectRef; request: number };
  revealObject?: (object: DiagramObjectRef) => void; openData?: (object: DiagramObjectRef) => void;
}) {
  const [browse, setBrowse] = useState<LiveDiagram | null>(null);
  const [pin, setPin] = useState<LiveDiagram | null>(null);
  const [related, setRelated] = useState<Related | null>(null);
  const [query, setQuery] = useState("");
  const [systemTables, setSystemTables] = useState(false);
  const [loading, setLoading] = useState(false);
  const [problem, setProblem] = useState("");
  const [inspecting, setInspecting] = useState<string | null>(null);
  const [edge, setEdge] = useState<DiagramRelationship | null>(null);
  const [fit, setFit] = useState(0);
  const [center, setCenter] = useState<Center | null>(null);
  const [view, setView] = useState<"diagram" | "catalog" | "relationships">("diagram");
  const [priorBatch, setPriorBatch] = useState(false);
  const title = useRef<HTMLHeadingElement>(null);
  const sequence = useRef(0);
  const centers = useRef(0);
  const focused = useRef<number | null>(null);
  const firstRead = useRef(false);
  const currentLoad = useRef(load);
  currentLoad.current = load;

  const catalog = useMemo(() => pinnedDiagram(browse, pin), [browse, pin]);
  const live = related?.data ?? catalog;
  const layout = useDiagramLayout(layoutSource, live);

  async function read<T>(operation: (current: () => boolean) => Promise<T>, adopt: (value: T) => void) {
    if (!available) return;
    const ticket = ++sequence.current;
    const current = () => ticket === sequence.current;
    setLoading(true);
    setProblem("");
    try {
      const value = await operation(current);
      if (current()) adopt(value);
    } catch (reason) {
      if (current()) setProblem(diagramFailure(reason));
    } finally {
      if (current()) setLoading(false);
    }
  }

  function readBrowse(page: DiagramPage, append = false) {
    return read(() => currentLoad.current(page), data => {
      setSystemTables(page.includeSystemTables);
      if (append) {
        setBrowse(previous => previous ? merge(previous, data) : data);
      } else {
        setBrowse(data);
        setPin(null);
        setRelated(null);
        setInspecting(null);
        setEdge(null);
        setCenter(null);
        setPriorBatch(!!page.after);
        setFit(value => value + 1);
      }
    });
  }

  function selectObject(object: DiagramObjectRef) { setEdge(null); setInspecting(objectId(object)); }
  function selectEdge(key: DiagramRelationship) { setInspecting(null); setEdge(key); }
  function centerObject(object: DiagramObjectRef) {
    selectObject(object);
    setView("diagram");
    setCenter({ id: objectId(object), request: ++centers.current });
  }
  function cancelRead() {
    sequence.current++;
    setLoading(false);
    setProblem("");
  }
  function openObject({ schema, name }: DiagramObjectRef, preferRelated = false, refresh = false) {
    const ref = { schema, name };
    const id = objectId(ref);
    if (preferRelated && related?.data.objects.some(object => objectId(object) === id)) {
      cancelRead();
      centerObject(ref);
      return;
    }
    if (!refresh && catalog?.objects.some(object => objectId(object) === id)) {
      cancelRead();
      setRelated(null);
      centerObject(ref);
      return;
    }
    void read(() => currentLoad.current({ ...firstPage, includeSystemTables: systemTables, exact: ref }), data => {
      if (!data.objects.some(object => objectId(object) === id)) {
        setProblem("The selected object is outside the accessible catalog or is no longer present.");
        return;
      }
      setRelated(null);
      setPin(data);
      centerObject(ref);
    });
  }

  function showRelated({ schema, name }: DiagramObjectRef) {
    const anchor = { schema, name };
    const anchorId = objectId(anchor);
    void read(async current => {
      const page = { ...firstPage, includeSystemTables: systemTables, relatedTo: anchor };
      const visited = new Set<string>();
      let data = await currentLoad.current(page);
      let after = nextCursor(data, visited);
      while (current() && after && data.objects.length < canvasLimit) {
        const more = await currentLoad.current({ ...page, after });
        after = nextCursor(more, visited);
        data = merge(data, more);
      }
      const limited = !!after || data.objects.length > canvasLimit;
      if (current() && limited && !data.objects.some(object => objectId(object) === anchorId)) {
        const selected = await currentLoad.current({ ...firstPage, includeSystemTables: systemTables, exact: anchor });
        data = merge(selected, data);
      }
      if (!data.objects.some(object => objectId(object) === anchorId)) {
        throw Error("The selected table is outside the accessible catalog or is no longer present.");
      }
      const objects = data.objects.slice(0, canvasLimit);
      const displayed = new Set(objects.map(objectId));
      return { anchor, returnTo: related?.returnTo ?? anchor, limited,
        data: { ...data, objects, relationships: data.relationships.filter(key => incident(key, anchorId) && displayed.has(objectId(key.source))) } };
    }, result => {
      setRelated(result);
      selectObject(anchor);
      setView("diagram");
      setCenter(null);
      setFit(value => value + 1);
    });
  }

  useEffect(() => () => { sequence.current++; firstRead.current = false; }, []);
  useEffect(() => {
    if (!available) { sequence.current++; setLoading(false); }
    if (!visible) return;
    title.current?.focus({ preventScroll: true });
    if (!firstRead.current && available) {
      firstRead.current = true;
      void readBrowse(firstPage);
    }
  }, [available, visible]);
  useEffect(() => {
    if (!visible || !available || loading || (!browse && !problem) || !focusObject || focused.current === focusObject.request) return;
    focused.current = focusObject.request;
    setQuery("");
    openObject(focusObject.object);
  }, [available, browse, focusObject, loading, problem, visible]);

  const objects = live?.objects ?? [];
  const edges = live?.relationships ?? [];
  const selected = objects.find(object => objectId(object) === inspecting);
  const edgeSource = edge && objects.find(object => objectId(object) === objectId(edge.source));
  const edgeTarget = edge?.target && objects.find(object => objectId(object) === objectId(edge.target!));
  const controls = edge && relationshipEditing(schemaSource?.engine, edge);
  const schema = useDiagramSchema(schemaSource, available, objects,
    () => void readBrowse({ ...firstPage, includeSystemTables: systemTables }));
  const kind = catalogKind ?? (live?.engine === "mongodb" ? "collection" : live?.engine === "redis" || live?.engine === "valkey" ? "key_group" : live?.objects[0]?.kind ?? "table");
  const noun = nouns[kind];
  const heading = titles[kind];
  const next = browse?.nextAfter;
  const isSubset = !!next || priorBatch || !!related || !browse;
  const engine = live?.engine ?? schemaSource?.engine;
  const scope = related ? ` · Related to ${qualified(related.anchor)}` : next ? ` · More ${noun} available` : "";
  const offCanvasEdges = useMemo(() => {
    if (!related) return 0;
    const ids = new Set(related.data.objects.map(objectId));
    return related.data.relationships.filter(key => !key.target || !ids.has(objectId(key.target))).length;
  }, [related]);

  function fitVisible() {
    setCenter(null);
    setFit(value => value + 1);
  }

  function returnToCatalog() {
    if (!related) return;
    cancelRead();
    setRelated(null);
    centerObject(related.returnTo);
  }

  return <section className="live-diagram" aria-label={heading}>
    <header className="live-diagram-header"><div>
      {live && <p className="live-diagram-context">{engineLabels[live.engine]} <span>/</span> {safe(live.database)}</p>}
      <h1 ref={title} tabIndex={-1}>{heading}</h1>
    </div><button className="live-diagram-button" disabled={loading || !available} onClick={() => void readBrowse({ ...firstPage, includeSystemTables: systemTables })}><Icon name="refresh"/>Refresh</button></header>
    {!available && <p className="live-diagram-notice" role="status">The database session is unavailable.</p>}
    {problem && <p className="live-diagram-notice" role="alert">{problem}</p>}
    {layout.unavailable && <p className="live-diagram-notice" role="status">Layout moves are kept in this diagram because local storage is unavailable.</p>}
    {(live || serverSearch) && <div className="live-diagram-toolbar">
      {kind !== "file" && <DiagramFind noun={noun} query={query} setQuery={setQuery} available={available && visible}
        search={serverSearch ? load : undefined} local={catalog?.objects ?? []} includeSystemTables={systemTables} choose={openObject}/>}
      <div className="live-diagram-views" role="group" aria-label="Diagram view">
        <button className="live-diagram-button" aria-pressed={view === "diagram"} onClick={() => setView("diagram")}>Diagram</button>
        <button className="live-diagram-button" aria-pressed={view === "catalog"} onClick={() => setView("catalog")}>Catalog list</button>
        {kind === "table" && <button className="live-diagram-button" aria-pressed={view === "relationships"} onClick={() => setView("relationships")}>Relationships</button>}
      </div>
      <button className="live-diagram-button" disabled={!objects.length || view !== "diagram"} onClick={fitVisible}>{kind === "file" ? "Fit file diagram" : `Fit visible ${noun}`}</button>
      {related && <button className="live-diagram-button" onClick={returnToCatalog}><Icon name="arrowLeft"/>Back to catalog diagram</button>}
      {engine === "postgres" && <label className="live-diagram-system"><input type="checkbox" checked={systemTables} disabled={loading || !available}
        onChange={event => void readBrowse({ ...firstPage, includeSystemTables: event.target.checked })}/>Include system tables</label>}
      {!related && next && <button className="live-diagram-button" disabled={loading || !available}
        onClick={() => void readBrowse({ after: next, search: "", includeSystemTables: systemTables }, (browse?.objects.length ?? 0) < canvasLimit)}>
        {(browse?.objects.length ?? 0) < canvasLimit ? `Load more ${noun}` : `Next ${noun}`}</button>}
    </div>}
    {live && <>
      <p className="live-diagram-count" role="status">{loading ? "Reading live metadata…" : `${kind === "key_group" ? "Observed " : ""}${objects.length} ${engine === "postgres" && !systemTables ? "user " : ""}${noun}${isSubset ? " shown" : ""}${kind === "table" ? ` · ${edges.length} foreign keys` : ""}${scope}`}</p>
      {related?.limited && <p className="live-diagram-notice" role="status">Additional related tables exceed the diagram display limit.</p>}
      {!!offCanvasEdges && <p className="live-diagram-count">{offCanvasEdges} references point to tables outside the current diagram.</p>}
      <div className="live-diagram-body">
        {objects.length === 0 ? <p className="live-diagram-empty">{kind === "key_group" ? "No key groups observed in this SCAN capture." : `No visible ${noun}.`}</p> : view === "relationships" ?
          <section className="live-diagram-list" aria-label="Relationships in the diagram">{edges.length ? <table className="live-diagram-details">
            <thead><tr><th scope="col">Foreign key</th><th scope="col">Source</th><th scope="col">Target</th><th scope="col">Enforcement</th></tr></thead>
            <tbody>{edges.map(relationship => <tr key={edgeId(relationship)} aria-current={!!edge && edgeId(edge) === edgeId(relationship)}>
              <td><button className="text-action" onClick={() => selectEdge(relationship)}>{safe(relationship.name)}</button></td>
              <td>{qualified(relationship.source)}</td><td>{relationship.target ? qualified(relationship.target) : "Unavailable"}</td>
              <td>{enforcementLabels[relationship.enforcement]}</td>
            </tr>)}</tbody>
          </table> : <p>No foreign keys in the current view.</p>}</section>
          : view === "catalog" ? <section className="live-diagram-list" aria-label="Objects in the diagram"><table className="live-diagram-details">
            <thead><tr><th scope="col">Name</th><th scope="col">Kind</th><th scope="col">Metadata fields</th></tr></thead>
            <tbody>{objects.map(object => <tr key={objectId(object)} aria-current={inspecting === objectId(object)}>
              <td><button className="text-action" onClick={() => selectObject(object)}>{qualified(object)}</button></td><td>{kindLabels[object.kind]}</td><td>{object.columns.length || object.details.length}</td>
            </tr>)}</tbody></table>
          </section> : <LiveDiagramGraph objects={objects} relationships={edges} selected={inspecting} selectedEdge={edge && edgeId(edge)} fitRequest={fit}
            center={center} positions={layout.positions} move={layout.move} reset={layout.reset} inspect={selectObject} inspectEdge={selectEdge}
            editTable={schema.open && (table => schema.open?.({ kind: "rename_table", table }))}
            editColumn={schema.open && ((table, column) => schema.open?.({ kind: "rename_column", table, column }))}
            connect={schema.foreignKeys ? (table, source, target, column) => schema.open?.({ kind: "add_foreign_key", table, target, pair: { source, target: column } }) : undefined}/>}
        <aside className="live-diagram-inspector" aria-label="Diagram inspector">
          {edge && controls ? <RelationshipDetails edge={edge} openTable={table => openObject(table, true)}
            edit={schema.open && edgeSource && edgeTarget && controls.edit ? () => schema.open?.({ kind: "replace_foreign_key", table: edgeSource, existing: edge }) : undefined}
            drop={schema.open && edgeSource && controls.drop ? () => schema.open?.({ kind: "drop_foreign_key", table: edgeSource, existing: edge }) : undefined}
            reason={controls.reason ?? (controls.edit && !edgeTarget ? "Show related tables from the referencing table to load the target before editing." : undefined)}/> : selected ?
            <>
              <ObjectDetails key={objectId(selected)} object={selected} relationships={edges} selectEdge={selectEdge}
                partial={related ? related.limited || objectId(related.anchor) !== objectId(selected) : isSubset}
                focus={available && !loading ? () => showRelated(selected) : undefined}
                reveal={revealObject && (selected.kind === "table" || selected.kind === "collection") ? () => revealObject({ schema: selected.schema, name: selected.name }) : undefined}
                openData={available && openData && (selected.kind === "table" || selected.kind === "collection") ? () => openData({ schema: selected.schema, name: selected.name }) : undefined}
                editColumn={schema.open && selected.kind === "table" ? column => schema.open?.({ kind: "rename_column", table: selected, column }) : undefined}
                structure={selected.kind === "table" && schema.open && <>
                  <button className="live-diagram-button" onClick={() => schema.open?.({ kind: "rename_table", table: selected })}>Rename table</button>
                  <button className="live-diagram-button" onClick={() => schema.open?.({ kind: "add_column", table: selected })}>Add column</button>
                  {schema.foreignKeys && <button className="live-diagram-button" onClick={() => schema.open?.({ kind: "add_foreign_key", table: selected })}>Add foreign key</button>}
                </>}/>
              {renderInspector?.(selected, () => openObject(selected, false, true))}</>
            : <><h2>Inspector</h2><p>{kind === "table" ? "Select a table or foreign key to inspect its details." : `Select ${kind === "collection" ? "a collection" : kind === "key_group" ? "a key group" : "a file"} to inspect its details.`}</p></>}
        </aside>
      </div>
      {schema.list}
      {(live.notes.length > 0 || schemaSource?.engine === "duckdb" || kind === "table" && !schemaSource) &&
        <footer className="live-diagram-notes">{live.notes.map(note => <p key={note}>{note}</p>)}
          {schemaSource?.engine === "duckdb" && <p>DuckDB adds foreign keys when a table is created.</p>}
          {kind === "table" && !schemaSource && <p>Schema editing is unavailable in this session.</p>}
        </footer>}
    </>}
    {schema.dialogs}
    {loading && !live && <p className="live-diagram-empty" role="status">Reading live metadata…</p>}
  </section>;
}
