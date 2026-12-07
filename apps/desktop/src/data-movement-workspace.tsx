import { useEffect, useRef, useState } from "react";
import type {
  DiagramObjectRef, MovementColumnMapping, MovementEndpoint, MovementHistory, MovementMode, MovementObjects,
  MovementReceipt, MovementReview,
} from "../../../packages/contracts/src/index";
import { movement, movementError } from "./data-movement-native";
import { Icon } from "./icons";
import "./transfer.css";
import "./data-movement.css";

type InitialSource = { workspaceId?: string; sessionId?: string; schema?: string; object?: string };
type Props = { mode: MovementMode; initialSource?: InitialSource; close?: () => void };

const engine = {
  postgres: "PostgreSQL", mysql: "MySQL", mariadb: "MariaDB", sqlite: "SQLite", duckdb: "DuckDB",
  parquet: "Parquet", sqlserver: "SQL Server", mongodb: "MongoDB", redis: "Redis", valkey: "Valkey",
} satisfies Record<MovementEndpoint["engine"], string>;

const phase = {
  running: "Running", verified: "Verified", failed: "Failed", partial: "Partial", stopped: "Stopped",
  outcome_unknown: "Outcome unknown",
} satisfies Record<MovementReceipt["phase"], string>;

const emptyPage: MovementObjects = { objects: [], nextAfter: null };
const endpointKey = (value: MovementEndpoint) => JSON.stringify([value.id.workspaceId, value.id.sessionId]);
const objectKey = (value: DiagramObjectRef) => JSON.stringify([value.schema, value.name]);
const objectName = (value: DiagramObjectRef) => value.schema ? `${value.schema}.${value.name}` : value.name;
const endpointName = (value: MovementEndpoint) => `${value.name} · ${value.database} · ${engine[value.engine]}`;

function defaultNamespace(endpoint: MovementEndpoint) {
  switch (endpoint.engine) {
    case "postgres": return "public";
    case "sqlserver": return "dbo";
    case "sqlite": case "duckdb": return "main";
    default: return endpoint.database;
  }
}

function initialMatch(endpoint: MovementEndpoint, initial?: InitialSource) {
  if (!initial?.workspaceId && !initial?.sessionId) return false;
  return (!initial.workspaceId || endpoint.id.workspaceId === initial.workspaceId)
    && (!initial.sessionId || endpoint.id.sessionId === initial.sessionId);
}

function mergeObjects(existing: DiagramObjectRef[], incoming: DiagramObjectRef[]) {
  return [...new Map([...existing, ...incoming].map(object => [objectKey(object), object])).values()];
}

function EndpointSelect({ label, endpoints, value, set, destination, disabled }: {
  label: string; endpoints: MovementEndpoint[]; value: string; set: (key: string) => void; destination?: boolean; disabled: boolean;
}) {
  return <label>{label}
    <select value={value} onChange={event => set(event.currentTarget.value)} disabled={disabled}>
      <option value="">Choose a connection</option>
      {endpoints.map(endpoint => <option key={endpointKey(endpoint)} value={endpointKey(endpoint)} disabled={destination && !!endpoint.writeBlocker}>
        {endpointName(endpoint)}{destination && endpoint.writeBlocker ? ` — ${endpoint.writeBlocker}` : ""}
      </option>)}
    </select>
  </label>;
}

function ObjectSelect({ label, page, value, choose, more, disabled }: {
  label: string; page: MovementObjects; value: string; choose: (value: string) => void; more: () => void; disabled: boolean;
}) {
  return <div className="movement-object">
    <label>{label}
      <select value={value} onChange={event => choose(event.currentTarget.value)} disabled={disabled}>
        <option value="">Choose an object</option>
        {page.objects.map(object => <option key={objectKey(object)} value={objectKey(object)}>{objectName(object)}</option>)}
      </select>
    </label>
    {page.nextAfter && <button className="xf-btn" type="button" onClick={more} disabled={disabled}>More objects</button>}
  </div>;
}

function Confirm({ review, cancel, apply }: { review: MovementReview; cancel: () => void; apply: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => { dialog.current?.showModal(); }, []);
  const migration = review.request.mode === "migrate";
  return <dialog className="xf-dialog" ref={dialog} aria-labelledby="movement-approval-title" onCancel={event => { event.preventDefault(); cancel(); }}>
    <h2 id="movement-approval-title">{migration ? "Apply schema and copy data?" : "Copy data to this destination?"}</h2>
    <dl>
      <dt>Source</dt><dd>{endpointName(review.source)}<small>{review.request.sourceObjects.map(objectName).join(", ")}</small></dd>
      <dt>Destination</dt><dd>{endpointName(review.destination)}<small>{review.destination.environment}{review.request.destinationObject ? ` · ${objectName(review.request.destinationObject)}` : ""}</small></dd>
    </dl>
    <p>{migration ? "This creates the reviewed objects and copies their data." : "This appends rows to the selected object. Existing identifiers cause a conflict."} The desktop checks each acknowledged write with a fresh destination read.</p>
    <footer><button type="button" className="xf-btn" autoFocus onClick={cancel}>Back to review</button>
      <button type="button" className="xf-btn primary" onClick={apply}>{migration ? "Migrate schema and data" : "Start copy"}</button></footer>
  </dialog>;
}

function Receipt({ receipt, stop, busy }: { receipt: MovementReceipt; stop: () => void; busy: boolean }) {
  const running = receipt.phase === "running";
  return <section className={`xf-notice ${receipt.phase === "verified" ? "good" : running ? "" : "warn"}`} aria-live="polite">
    <div className="xf-section-heading movement-heading"><h2>{phase[receipt.phase]}</h2>
      {running && <button type="button" className="xf-btn" onClick={stop} disabled={busy}>Stop after this write</button>}
    </div>
    <p>{receipt.message}</p>
    <dl className="xf-stats movement-stats">
      <div><dt>Rows committed</dt><dd>{BigInt(receipt.rowsCommitted).toLocaleString()}</dd></div>
      <div><dt>Rows verified</dt><dd>{BigInt(receipt.rowsVerified).toLocaleString()}</dd></div>
      {receipt.stepsCommitted > 0 && <div><dt>Schema steps verified</dt><dd>{receipt.stepsVerified} / {receipt.stepsCommitted}</dd></div>}
    </dl>
  </section>;
}

function Recent({ history, choose, disabled }: { history: MovementHistory[]; choose: (id: string) => void; disabled: boolean }) {
  return <section className="xf-panel xf-receipts" aria-label="Recent operation receipts">
    <header><h3>Recent receipts</h3></header>
    {history.map(item => <button key={item.receipt.id} type="button" disabled={disabled} onClick={() => choose(item.receipt.id)}>
      <span>{item.source} → {item.destination}</span><span>{phase[item.receipt.phase]}</span>
    </button>)}
  </section>;
}

function ReviewDetails({ review, mappings, map }: {
  review: MovementReview; mappings: MovementColumnMapping[] | null; map: (destination: string, source: string) => void;
}) {
  const active = mappings ?? review.mappings.map(row => row.mapping);
  const omitted = review.sourceColumns.filter(column => !active.some(mapping => mapping.source === column.name));
  return <>
    {review.destinationColumns.length > 0 && <section className="xf-panel movement-mapping" aria-label="Column mappings">
      <header><h3>Column mappings</h3></header>
      <div className="xf-map-head"><span>Destination</span><span>Source</span><span>Review</span></div>
      {review.destinationColumns.map(column => {
        const selected = active.find(mapping => mapping.destination === column.name)?.source ?? "";
        const match = review.mappings.find(row => row.mapping.destination === column.name && row.mapping.source === selected);
        return <div className="xf-map-row" key={column.name}>
          <span><b>{column.name}</b><small>{column.nativeType}{column.required ? " · Required" : ""}</small></span>
          <select aria-label={`Source for ${column.name}`} value={selected} disabled={!column.writable} onChange={event => map(column.name, event.currentTarget.value)}>
            <option value="">{column.writable ? "Skip this column" : "Generated or read-only"}</option>
            {review.sourceColumns.map(source => <option key={source.name} value={source.name}>{source.name} · {source.nativeType}</option>)}
          </select>
          <span className={match?.issue ? "xf-warning-text" : undefined}>{match?.issue ?? (match ? "Exact type mapping" : selected ? "Review this mapping" : "")}</span>
        </div>;
      })}
      {omitted.length > 0 && <p className="movement-omitted">Source columns outside this copy · {omitted.map(column => column.name).join(", ")}</p>}
    </section>}
    {review.steps.length > 0 && <section className="xf-panel movement-steps" aria-label="Reviewed steps">
      <header><h3>Reviewed steps</h3></header>
      <ol>{review.steps.map((step, index) => <li key={`${index}-${step.description}`}>
        {step.statement ? <details><summary>{step.description}</summary><pre><code>{step.statement}</code></pre></details> : step.description}
      </li>)}</ol>
    </section>}
    {!!review.issues.length && <section className="xf-notice warn" aria-live="polite"><h2>Review needs attention</h2>
      <ul>{review.issues.map((issue, index) => <li key={`${index}-${issue}`}>{issue}</li>)}</ul>
    </section>}
  </>;
}

export default function DataMovementWorkspace({ mode, initialSource, close }: Props) {
  const migration = mode === "migrate";
  const title = migration ? "Migrate schema and data" : "Transfer data";
  const [endpoints, setEndpoints] = useState<MovementEndpoint[]>([]);
  const [sourceKey, setSourceKey] = useState("");
  const [destinationKey, setDestinationKey] = useState("");
  const [sourcePage, setSourcePage] = useState(emptyPage);
  const [destinationPage, setDestinationPage] = useState(emptyPage);
  const [sources, setSources] = useState<DiagramObjectRef[]>([]);
  const [destinationObject, setDestinationObject] = useState<DiagramObjectRef | null>(null);
  const [namespace, setNamespace] = useState("");
  const [review, setReview] = useState<MovementReview | null>(null);
  const [mappings, setMappings] = useState<MovementColumnMapping[] | null>(null);
  const [dirty, setDirty] = useState(false);
  const [receipt, setReceipt] = useState<MovementReceipt | null>(null);
  const [history, setHistory] = useState<MovementHistory[]>([]);
  const [awaiting, setAwaiting] = useState<string | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const live = useRef(false);
  const locked = useRef(false);
  const source = endpoints.find(endpoint => endpointKey(endpoint) === sourceKey);
  const destination = endpoints.find(endpoint => endpointKey(endpoint) === destinationKey);
  const executing = receipt?.phase === "running" || awaiting !== null;
  const disabled = !!busy || executing;
  const uncertain = history.find(item => item.receipt.phase === "outcome_unknown");

  useEffect(() => {
    live.current = true;
    void refreshEndpoints();
    return () => { live.current = false; };
  // The shell opens a new workspace instance for a new source handoff.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    let pending = true;
    if (receipt?.phase !== "running") {
      void movement.history(mode).then(items => { if (pending) setHistory(items); }).catch(() => {});
    }
    return () => { pending = false; };
  }, [mode, receipt?.phase]);

  useEffect(() => {
    if (!receipt || receipt.phase !== "running" || busy || error) return;
    const timer = window.setTimeout(() => { void readReceipt(receipt.id); }, 450);
    return () => window.clearTimeout(timer);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [receipt, busy, error]);

  async function task<T>(message: string, run: () => Promise<T>, accept: (value: T) => void) {
    if (locked.current || !live.current) return;
    locked.current = true;
    setBusy(message);
    setError("");
    try {
      const value = await run();
      if (live.current) accept(value);
    } catch (reason) {
      if (live.current) setError(movementError(reason));
    } finally {
      locked.current = false;
      if (live.current) setBusy("");
    }
  }

  async function refreshEndpoints() {
    await task("Reading open connections", async () => {
      const list = await movement.endpoints();
      const selected = !sourceKey ? list.find(endpoint => initialMatch(endpoint, initialSource)) : undefined;
      if (!selected) return { list, selected, page: emptyPage, suggested: [] as DiagramObjectRef[] };
      const page = await movement.objects(selected.id, null);
      const suggested = initialSource?.object
        ? [page.objects.find(object => object.name === initialSource.object && (!initialSource.schema || object.schema === initialSource.schema))
          ?? { schema: initialSource.schema ?? "", name: initialSource.object }]
        : [];
      return { list, selected, page, suggested };
    }, ({ list, selected, page, suggested }) => {
      setEndpoints(list);
      if (selected) {
        setSourceKey(endpointKey(selected));
        setSourcePage({ ...page, objects: mergeObjects(suggested, page.objects) });
        setSources(suggested);
      }
    });
  }

  function resetReview() {
    setReview(null);
    setMappings(null);
    setDirty(false);
    setReceipt(null);
    setError("");
  }

  function selectEndpoint(key: string, side: "source" | "destination") {
    resetReview();
    const selected = endpoints.find(endpoint => endpointKey(endpoint) === key);
    if (side === "source") {
      setSourceKey(key);
      setSourcePage(emptyPage);
      setSources([]);
    } else {
      setDestinationKey(key);
      setDestinationPage(emptyPage);
      setDestinationObject(null);
      setNamespace(selected ? defaultNamespace(selected) : "");
    }
    if (selected && (side === "source" || !migration)) void loadObjects(selected, null, side);
  }

  function loadObjects(selected: MovementEndpoint, after: DiagramObjectRef | null, side: "source" | "destination") {
    const publish = side === "source" ? setSourcePage : setDestinationPage;
    return task("Reading available objects", () => movement.objects(selected.id, after), page => {
      publish(previous => ({ ...page, objects: after ? mergeObjects(previous.objects, page.objects) : page.objects }));
    });
  }

  function chooseSource(key: string) {
    resetReview();
    const selected = sourcePage.objects.find(object => objectKey(object) === key);
    if (migration) {
      if (selected) setSources(previous => mergeObjects(previous, [selected]));
    } else setSources(selected ? [selected] : []);
  }

  function chooseDestination(key: string) {
    resetReview();
    setDestinationObject(destinationPage.objects.find(object => objectKey(object) === key) ?? null);
  }

  function map(destination: string, source: string) {
    setMappings(previous => {
      const next = (previous ?? review?.mappings.map(row => row.mapping) ?? []).filter(mapping => mapping.destination !== destination);
      return source ? [...next, { source, destination }] : next;
    });
    setDirty(true);
  }

  function prepare() {
    if (!source || !destination || !sources.length || (!migration && !destinationObject)) return;
    setReceipt(null);
    void task("Preparing native review", () => movement.review({
      mode, source: source.id, sourceObjects: sources, destination: destination.id,
      destinationObject: migration ? null : destinationObject,
      destinationNamespace: migration ? namespace || null : null,
      mappings: migration ? null : mappings,
    }), approved => {
      setReview(approved);
      setDirty(false);
    });
  }

  function acceptReceipt(latest: MovementReceipt) {
    setReceipt(latest);
    setAwaiting(null);
  }

  function start() {
    if (!review || review.issues.length || dirty || executing || locked.current) return;
    setConfirm(false);
    setAwaiting(review.id);
    void task("Sending approved write", () => movement.start(review.id), acceptReceipt);
  }

  function readReceipt(id: string) {
    return task("Reading write receipt", () => movement.status(id), latest => {
      if (latest) acceptReceipt(latest);
      else {
        setAwaiting(null);
        setError("The desktop has no write receipt for this review.");
      }
    });
  }

  return <section className="xf-workspace movement-workspace" aria-label={title}>
    <div className="xf-scroll"><div className="xf-content">
      <div className="xf-title"><h1>{title}</h1>{close && <button type="button" className="xf-btn" onClick={close}><Icon name="close"/> Close</button>}</div>
      {uncertain && !receipt && <section className="xf-notice warn">
        <h2>A previous write needs verification</h2>
        <p>{uncertain.source} → {uncertain.destination}</p>
        <button type="button" className="xf-btn" disabled={disabled} onClick={() => void readReceipt(uncertain.receipt.id)}>Read previous receipt</button>
      </section>}
      <div className="xf-route movement-route">
        <section className="xf-origin"><h2>Source</h2>
          <EndpointSelect label="Source connection" endpoints={endpoints} value={sourceKey} set={key => selectEndpoint(key, "source")} disabled={disabled}/>
          {source && <ObjectSelect label={migration ? "Add a source object" : "Source object"} page={sourcePage} value={!migration && sources[0] ? objectKey(sources[0]) : ""}
            choose={chooseSource} more={() => void loadObjects(source, sourcePage.nextAfter, "source")} disabled={disabled}/>}
          {migration && sources.length > 0 && <ul className="movement-selected">{sources.map(object => <li key={objectKey(object)}>
            <code>{objectName(object)}</code><button className="xf-btn" disabled={disabled} type="button" aria-label={`Remove ${objectName(object)}`} onClick={() => {
              resetReview(); setSources(previous => previous.filter(value => objectKey(value) !== objectKey(object)));
            }}><Icon name="close"/></button></li>)}</ul>}
        </section>
        <span aria-hidden="true">→</span>
        <section className="xf-origin to"><h2>Destination</h2>
          <EndpointSelect label="Destination connection" endpoints={endpoints} value={destinationKey} destination set={key => selectEndpoint(key, "destination")} disabled={disabled}/>
          {destination && (migration ? <label>Destination namespace<input value={namespace} maxLength={255} disabled={disabled} onChange={event => {
            resetReview(); setNamespace(event.currentTarget.value);
          }}/></label> : <ObjectSelect label="Destination object" page={destinationPage} value={destinationObject ? objectKey(destinationObject) : ""}
            choose={chooseDestination} more={() => void loadObjects(destination, destinationPage.nextAfter, "destination")} disabled={disabled}/>)}
        </section>
      </div>
      {!endpoints.length && !busy && <p role="status">Open the source and destination connections in this window.</p>}
      <div className="xf-buttons">
        <button className="xf-btn" type="button" disabled={disabled} onClick={() => void refreshEndpoints()}>Refresh connections</button>
        <button className={`xf-btn ${review ? "" : "primary"}`} type="button" disabled={disabled || !source || !destination || !sources.length || (!migration && !destinationObject)} onClick={prepare}>
          {review ? "Update review" : migration ? "Review migration" : "Review transfer"}
        </button>
        {review && !receipt && <button className="xf-btn primary" type="button" disabled={disabled || dirty || review.issues.length > 0} onClick={() => setConfirm(true)}>
          {migration ? "Approve migration…" : "Approve transfer…"}
        </button>}
      </div>
      {busy && <p className="xf-working" role="status">{busy}…</p>}
      {error && <section className="xf-notice warn" role="alert"><p>{error}</p>
        {(awaiting || receipt?.phase === "running") && <button className="xf-btn" type="button" disabled={!!busy} onClick={() => void readReceipt(awaiting ?? receipt!.id)}>Read write receipt</button>}
      </section>}
      {receipt && <Receipt receipt={receipt} busy={!!busy} stop={() => void task("Requesting stop", () => movement.stop(receipt.id), acceptReceipt)}/>}
      {review && !receipt && <ReviewDetails review={review} mappings={mappings} map={map}/>}
      {history.length > 0 && <Recent history={history} choose={id => void readReceipt(id)} disabled={disabled}/>}
    </div></div>
    {confirm && review && <Confirm review={review} cancel={() => setConfirm(false)} apply={start}/>}
  </section>;
}
