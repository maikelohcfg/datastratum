import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { MOVEMENT_MAX_TABLES } from "../../../packages/contracts/src/index";
import type {
  DiagramObjectRef, MovementEndpoint, MovementHistory, MovementMode, MovementObjects,
  MovementReceipt, MovementRequest, MovementReview, MovementTableReceipt, MovementTableRequest,
  MovementTableReview, MovementWriteMode,
} from "../../../packages/contracts/src/index";
import { movement, movementError } from "./data-movement-native";
import { movementSetups } from "./movement-setups-native";
import { SavedMovementSetups, SaveMovementSetup } from "./movement-setups";
import type { MovementEndpointId, MovementSetupDraft, MovementSetupSummary } from "../../../packages/contracts/src/index";
import { plannedTable, ReviewedSteps, SourceTables, TablePairs, writeModeDescription, writeModes, type ObjectKind, type TableChoice } from "./data-movement-tables";
import { Icon } from "./icons";
import { endpointKey, objectKey, objectName, useMovementCatalog } from "./use-movement-catalog";
import { MovementEndpointPicker, movementEngineLabels as engine, movementObjectKind as objectKind, movementRoutes, type MovementConnections } from "./movement-endpoint-picker";
export type { MovementConnections } from "./movement-endpoint-picker";
import "./transfer.css";
import "./data-movement.css";

type InitialSource = { workspaceId?: string; sessionId?: string; schema?: string; object?: string };
export type MovementWorkspaceStatus = {
  configured: boolean;
  executing: boolean;
  source: MovementEndpointId | null;
  objects: DiagramObjectRef[];
};
type Props = { mode: MovementMode; initialSource?: InitialSource; close?: () => void;
  report?: (status: MovementWorkspaceStatus) => void; connections?: MovementConnections };

const phase = {
  running: "Running", verified: "Verified", failed: "Failed", partial: "Partial", stopped: "Stopped",
  outcome_unknown: "Outcome unknown",
} satisfies Record<MovementReceipt["phase"], string>;

const emptyPage: MovementObjects = { objects: [], nextAfter: null };
const endpointName = (value: MovementEndpoint) => `${value.name} · ${value.database} · ${engine[value.engine]}`;
const schemaEngines = new Set<MovementEndpoint["engine"]>(["postgres", "sqlserver", "duckdb"]);
const reviewBlocked = (review: MovementReview) => !!review.issues.length || !!review.tables?.some(table => table.issues.length);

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

function EndpointSelect({ label, endpoints, value, set, destination, kind, disabled }: {
  label: string; endpoints: MovementEndpoint[]; value: string; set: (key: string) => void;
  destination?: boolean; kind?: ObjectKind; disabled: boolean;
}) {
  return <label>{label}
    <select value={value} onChange={event => set(event.currentTarget.value)} disabled={disabled}>
      <option value="">Choose a connection</option>
      {value && !endpoints.some(endpoint => endpointKey(endpoint) === value) &&
        <option value={value} disabled>Connection unavailable</option>}
      {endpoints.map(endpoint => {
        const blocker = destination && (endpoint.writeBlocker || (kind && objectKind(endpoint.engine) !== kind ? "Different data model" : ""));
        return <option key={endpointKey(endpoint)} value={endpointKey(endpoint)} disabled={!!blocker}>
          {endpointName(endpoint)}{blocker ? ` — ${blocker}` : ""}
        </option>;
      })}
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

function Confirm({ review, repair, prior, endpointStatus, cancel, apply }: { review: MovementReview; repair?: DiagramObjectRef;
  prior: MovementReceipt | null; endpointStatus: string; cancel: () => void; apply: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const back = useRef<HTMLButtonElement>(null);
  const titleId = useId();
  useLayoutEffect(() => {
    const element = dialog.current;
    const previous = document.activeElement;
    if (!element) return;
    element.showModal();
    back.current?.focus({ preventScroll: true });
    return () => {
      if (element.open) element.close();
      if (previous instanceof HTMLElement && previous.isConnected && !previous.closest("[hidden], [inert]") && !previous.matches(":disabled")) {
        previous.focus({ preventScroll: true });
      }
    };
  }, []);
  const migration = review.request.mode === "migrate";
  const resume = !!review.request.resumeFrom;
  const kind = objectKind(review.source.engine);
  const tables = review.tables?.map(row => row.table) ?? review.request.tables;
  const matchKeys = new Map(review.tables?.map(row => [objectKey(row.table.source), row.matchColumns] as const));
  const activeTables = tables?.filter(table => table.action !== "skip");
  const repaired = repair && tables?.find(table => objectKey(table.source) === objectKey(repair));
  const verified = new Set(prior?.tables?.filter(table => table.phase === "verified").map(table => objectKey(table.source)));
  const modeCounts = (Object.keys(writeModes) as MovementWriteMode[]).flatMap(mode => {
    const count = activeTables?.filter(table => table.writeMode === mode).length;
    return count ? [`${count} ${writeModes[mode][0]}`] : [];
  });
  return <dialog className={`xf-dialog${repair ? " movement-repair-dialog" : ""}`} ref={dialog} aria-labelledby={titleId} onCancel={event => { event.preventDefault(); cancel(); }}>
    <h2 id={titleId}>{repair ? "Continue this transfer?" : resume ? "Resume this transfer?" : migration ? "Apply schema and copy data?" : "Copy data to this destination?"}</h2>
    <dl>
      <dt>Source</dt><dd>{endpointName(review.source)}{!tables && <small>{review.request.sourceObjects.map(objectName).join(", ")}</small>}</dd>
      <dt>Destination</dt><dd>{endpointName(review.destination)}<small>{review.destination.environment}{review.request.destinationObject ? ` · ${objectName(review.request.destinationObject)}` : ""}</small></dd>
    </dl>
    {activeTables ? <>
      <p>{activeTables.length} {kind}{activeTables.length === 1 ? "" : "s"} in the reviewed plan{modeCounts.length ? ` · ${modeCounts.join(" · ")}` : ""}.</p>
      {repaired && <div className="movement-repair-summary">
        {repaired.action === "skip" ? <p>Skip <code>{objectName(repaired.source)}</code> in this transfer.</p>
          : <p><strong>{objectName(repaired.source)} → {repaired.destination && objectName(repaired.destination)}</strong>
            <br/>{writeModes[repaired.writeMode][0]}{matchKeys.get(objectKey(repaired.source))?.length
              ? ` · Match key ${matchKeys.get(objectKey(repaired.source))?.join(", ")}` : ""}</p>}
        {verified.size > 0 && <p>{verified.size} previously verified {kind}{verified.size === 1 ? "" : "s"} will be checked before continuing.</p>}
      </div>}
      <ol className="movement-confirm-tables" tabIndex={repair ? 0 : undefined} aria-label={repair ? "Reviewed table plan" : undefined}>{activeTables.map(table => {
        const key = objectKey(table.source);
        const matchKey = matchKeys.get(key);
        return <li key={key}>
        <strong>{objectName(table.source)} → {table.destination && objectName(table.destination)}</strong>
        <small>{table.action === "create" ? `Create ${kind} · ` : ""}{writeModes[table.writeMode][0]} · {writeModeDescription(table.writeMode, kind)}</small>
        {!!matchKey?.length && <small>Match key · {matchKey.join(", ")}</small>}
        {repair && verified.has(key) && <small>Previously verified · no writes planned</small>}
        </li>;
      })}</ol>
    </> : <p>{migration ? "This creates the reviewed objects and copies their data." : "This appends rows to the selected object. Existing identifiers cause a conflict."} The desktop checks each acknowledged write with a fresh destination read.</p>}
    {endpointStatus && <p role="status">{endpointStatus}</p>}
    <footer><button type="button" ref={back} className="xf-btn" onClick={cancel}>Back to review</button>
      <button type="button" className="xf-btn primary" disabled={!!endpointStatus} onClick={apply}>{repair ? "Continue transfer" : resume ? "Resume transfer" : migration ? "Migrate schema and data" : "Start copy"}</button></footer>
  </dialog>;
}

const tablePhase = { ...phase, pending: "Pending", skipped: "Skipped" };
const rowCount = (value: string) => BigInt(value).toLocaleString();

function untouchedFailure(table: MovementTableReceipt) {
  return table.phase === "failed" && [table.rowsInserted, table.rowsUpdated, table.rowsSkipped, table.rowsVerified].every(count => count === "0");
}

function Receipt({ receipt, stop, resume, repair, busy, kind }: { receipt: MovementReceipt; stop: () => void; resume?: () => void;
  repair?: (table: MovementTableReceipt) => void; busy: boolean; kind: ObjectKind }) {
  const running = receipt.phase === "running";
  return <section className={`xf-notice ${receipt.phase === "verified" ? "good" : running ? "" : "warn"}`} aria-live="polite">
    <div className="xf-section-heading movement-heading"><h2>{phase[receipt.phase]}</h2>
      {running && <button type="button" className="xf-btn" onClick={stop} disabled={busy}>Stop after this write</button>}
      {resume && <button type="button" className="xf-btn" onClick={resume} disabled={busy}>Resume remaining tables…</button>}
    </div>
    <p>{receipt.message}</p>
    <dl className="xf-stats movement-stats">
      <div><dt>Rows committed</dt><dd>{rowCount(receipt.rowsCommitted)}</dd></div>
      <div><dt>Rows verified</dt><dd>{rowCount(receipt.rowsVerified)}</dd></div>
      {receipt.stepsCommitted > 0 && <div><dt>Schema steps verified</dt><dd>{receipt.stepsVerified} / {receipt.stepsCommitted}</dd></div>}
    </dl>
    {!!receipt.tables?.length && <div className="xf-scroll-table movement-receipt-table">
      <table className="xf-proof"><caption>{kind === "collection" ? "Collection" : kind === "keyspace" ? "Keyspace" : "Table"} receipts</caption><thead><tr>
        <th scope="col">Source → Destination</th><th scope="col">Outcome</th><th scope="col">Inserted</th>
        <th scope="col">Updated</th><th scope="col">Skipped</th><th scope="col">Verified</th>
      </tr></thead><tbody>{receipt.tables.map(table => <tr key={objectKey(table.source)}>
        <th scope="row"><code>{objectName(table.source)}</code>{table.destination && <> → <code>{objectName(table.destination)}</code></>}</th>
        <td>{tablePhase[table.phase]}{table.message && <small>{table.message}</small>}
          {untouchedFailure(table) && (repair
            ? <button type="button" className="xf-btn movement-repair-action" disabled={busy}
                aria-label={`Repair mapping for ${objectName(table.source)}`} onClick={() => repair(table)}>Repair mapping…</button>
            : kind === "table" && !receipt.resumable && <small>A retained safe checkpoint is required to repair this mapping.</small>)}</td>
        <td>{rowCount(table.rowsInserted)}</td><td>{rowCount(table.rowsUpdated)}</td>
        <td>{rowCount(table.rowsSkipped)}</td><td>{rowCount(table.rowsVerified)}</td>
      </tr>)}</tbody></table>
    </div>}
  </section>;
}

function DestinationVerification({ receipt, endpoints, preferred, busy, verify, refresh }: {
  receipt: MovementReceipt;
  endpoints: MovementEndpoint[];
  preferred: string;
  busy: boolean;
  verify: (endpoint: MovementEndpointId) => void;
  refresh: () => void;
}) {
  const target = receipt.verificationTarget;
  const [selected, setSelected] = useState(preferred);
  if (receipt.phase !== "outcome_unknown") return null;
  if (!target) return <section className="xf-notice warn" aria-label="Destination verification unavailable">
    <h3>Destination verification unavailable</h3>
    <p>This receipt has no retained exact keys and value fingerprints for a destination check.</p>
  </section>;
  const candidates = endpoints.filter(endpoint => endpoint.engine === target.engine && endpoint.database === target.database);
  const endpoint = candidates.find(endpoint => endpointKey(endpoint) === selected);
  const observation = receipt.destinationObservation;
  return <section className="xf-panel movement-resume" aria-label="Verify destination">
    <header><h3>Verify destination</h3></header>
    <div className="xf-pad">
      <p>Read the current mapped values for the uncertain batch in <code>{target.database} · {objectName(target.object)}</code>. Verification sends no writes. The original acknowledgement stays unknown.</p>
      <EndpointSelect label="Verification destination connection" endpoints={candidates}
        value={endpoint ? selected : ""} set={setSelected} disabled={busy}/>
      {candidates.length === 0 && <p>Reconnect the original destination in this window, then refresh connections.</p>}
      <div className="xf-buttons">
        <button type="button" className="xf-btn" disabled={busy} onClick={refresh}>Refresh verification connections</button>
        <button type="button" className="xf-btn primary" disabled={busy || !endpoint}
          onClick={() => endpoint && verify(endpoint.id)}>Verify destination</button>
      </div>
      {observation && <div className="xf-notice" aria-live="polite">
        <h4>Last observed destination values</h4>
        <p><time dateTime={observation.observedAt}>{new Date(observation.observedAt).toLocaleString()}</time></p>
        <dl className="xf-stats movement-stats">
          <div><dt>Matched</dt><dd>{observation.matched.toLocaleString()}</dd></div>
          <div><dt>Different</dt><dd>{observation.different.toLocaleString()}</dd></div>
          <div><dt>Missing</dt><dd>{observation.missing.toLocaleString()}</dd></div>
        </dl>
        <p>These counts describe the uncertain batch’s destination values at the time of the check. Keyed modes use the destination’s key comparison. Existing rows, including rows skipped by Insert missing, can contribute to the counts.</p>
      </div>}
    </div>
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

function ReviewDetails({ review }: { review: MovementReview }) {
  const issues = new Set(review.issues);
  for (const table of review.tables ?? []) {
    for (const message of table.issues) issues.add(`${objectName(table.table.source)}. ${message}`);
  }
  return <>
    <ReviewedSteps steps={review.steps}/>
    {!!issues.size && <section className="xf-notice warn" aria-live="polite"><h2>Review needs attention</h2>
      <ul>{[...issues].map(issue => <li key={issue}>{issue}</li>)}</ul>
    </section>}
  </>;
}

type Repair = { original: MovementTableRequest; choice: TableChoice; metadata?: MovementTableReview; edited: boolean };
type ResumePlan = { id: string; request: MovementRequest; sourceKey: string; destinationKey: string; repair?: Repair };

export default function DataMovementWorkspace({ mode, initialSource, close, report, connections }: Props) {
  const migration = mode === "migrate";
  const title = migration ? "Migrate schema and data" : "Transfer data";
  const [loadedEndpoints, setEndpoints] = useState<MovementEndpoint[]>([]);
  const managedSessions = useRef(new Set<string>());
  const liveSessions = new Set(connections?.live?.map(({ workspace, target }) => JSON.stringify([workspace, target.sessionId])));
  const endpoints = loadedEndpoints.filter(endpoint => {
    const key = endpointKey(endpoint);
    return liveSessions.has(key) || !managedSessions.current.has(key);
  });
  // Keep the shell's session identity through a pending endpoint refresh. Only
  // endpoints with independent lifecycles, such as local files, stand alone.
  managedSessions.current = new Set([...liveSessions, ...loadedEndpoints.map(endpointKey).filter(key => managedSessions.current.has(key))]);
  const [refresh, setRefresh] = useState(0);
  const [loadedSessions, setLoadedSessions] = useState<string>();
  const [connectionError, setConnectionError] = useState("");
  const sessions = connections?.sessions ?? "";
  const disconnecting = connections?.disconnecting ?? false;
  const discoveryKey = JSON.stringify([sessions, refresh]);
  const sessionsFresh = !disconnecting && loadedSessions === discoveryKey;
  const initialSelection = useRef(false);
  const latestSelection = useRef({ sourceKey: "", destinationKey: "" });
  const [sourceKey, setSourceKey] = useState("");
  const [destinationKey, setDestinationKey] = useState("");
  latestSelection.current = { sourceKey, destinationKey };
  const [pendingRoute, setPendingRoute] = useState({ source: false, destination: false });
  const [pickerRevision, setPickerRevision] = useState(0);
  const routeIntent = useRef({ source: false, destination: false });
  const lastEndpoint = useRef<{ source?: MovementEndpoint; destination?: MovementEndpoint }>({});
  const [sourcePage, setSourcePage] = useState(emptyPage);
  const [sources, setSources] = useState<DiagramObjectRef[]>([]);
  const [namespace, setNamespace] = useState("");
  const [defaultMode, setDefaultMode] = useState<MovementWriteMode>("append");
  const [choices, setChoices] = useState<Map<string, TableChoice>>(new Map());
  const [sourceCatalogVersion, setSourceCatalogVersion] = useState(0);
  const [destinationCatalogVersion, setDestinationCatalogVersion] = useState(0);
  const [review, setReview] = useState<MovementReview | null>(null);
  const [dirty, setDirty] = useState(false);
  const [setups, setSetups] = useState<MovementSetupSummary[]>([]);
  const [setupDraft, setSetupDraft] = useState<MovementSetupDraft | null>(null);
  const [loadedSetup, setLoadedSetup] = useState<MovementSetupSummary | null>(null);
  const [setupNotice, setSetupNotice] = useState("");
  const [setupError, setSetupError] = useState("");
  const [receipt, setReceipt] = useState<MovementReceipt | null>(null);
  const [receiptRequest, setReceiptRequest] = useState<MovementRequest | null>(null);
  const [resume, setResume] = useState<ResumePlan | null>(null);
  const [history, setHistory] = useState<MovementHistory[]>([]);
  const [awaiting, setAwaiting] = useState<string | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const schemasId = useId();
  const repairHeading = useRef<HTMLHeadingElement>(null);
  const repairReturn = useRef<HTMLElement | null>(null);
  const live = useRef(false);
  const locked = useRef(false);
  const openSource = endpoints.find(endpoint => endpointKey(endpoint) === sourceKey);
  const openDestination = endpoints.find(endpoint => endpointKey(endpoint) === destinationKey);
  if (openSource) lastEndpoint.current.source = openSource;
  if (openDestination) lastEndpoint.current.destination = openDestination;
  const source = !pendingRoute.source && !disconnecting ? openSource : undefined;
  const destination = !pendingRoute.destination && !disconnecting ? openDestination : undefined;
  const routes = movementRoutes(endpoints, connections);
  const kind = objectKind(source?.engine);
  const destinationMatches = !!destination && objectKind(destination.engine) === kind;
  const sourceCatalog = useMovementCatalog(!migration ? source : undefined, sourceCatalogVersion);
  const resumeSource = endpoints.find(endpoint => endpointKey(endpoint) === resume?.sourceKey);
  const resumeDestination = endpoints.find(endpoint => endpointKey(endpoint) === resume?.destinationKey);
  const sourceMissing = sessionsFresh && !!sourceKey && !openSource;
  const destinationMissing = sessionsFresh && !!destinationKey && !openDestination;
  const reviewedSource = resume ? resumeSource : source;
  const reviewedDestination = resume ? resumeDestination : destination;
  const reviewCurrent = !!review && sessionsFresh && !!reviewedSource && !!reviewedDestination && !reviewedDestination.writeBlocker
    && endpointKey(review.source) === endpointKey(reviewedSource) && endpointKey(review.destination) === endpointKey(reviewedDestination);
  const endpointStatus = reviewCurrent ? "" : disconnecting ? "Waiting for the connection to close…" : !sessionsFresh
    ? connectionError || "Checking open connections…" : "A reviewed connection is unavailable. Return to the review to choose an open session.";
  const destinationCatalog = useMovementCatalog(!migration && destinationMatches ? destination : undefined, destinationCatalogVersion);
  const repairCatalog = useMovementCatalog(resume?.repair ? resumeDestination : undefined, destinationCatalogVersion);
  const destinationTables = destinationCatalog.objects.filter(object => object.schema === namespace);
  const destinationByKey = new Map(destinationTables.map(object => [objectKey(object), object]));
  const pairs = !migration ? sources.map(source => {
    const options = choices.get(objectKey(source)) ?? {};
    return { source, options, selected: plannedTable(source, options, destinationByKey, namespace, defaultMode),
      review: review?.tables?.find(table => objectKey(table.table.source) === objectKey(source)) };
  }) : [];
  const readyTables = pairs.map(pair => pair.selected).filter((table): table is MovementTableRequest => table !== null);
  const canReviewTables = destinationMatches && !destination?.writeBlocker && !!namespace && !destinationCatalog.loading && !destinationCatalog.error
    && readyTables.length === sources.length && readyTables.some(table => table.action !== "skip");
  const executing = receipt?.phase === "running" || awaiting !== null;
  const configured = !!(review || receipt || resume || awaiting || setupDraft || loadedSetup || dirty || destinationKey
    || pendingRoute.source || pendingRoute.destination || (source && !initialMatch(source, initialSource)) || (migration && sources.length));
  const configuredSource = receiptRequest?.source ?? source?.id ?? null;
  const configuredObjects = receiptRequest?.sourceObjects ?? sources;
  const disabled = !!busy || executing;
  const uncertain = history.find(item => item.receipt.phase === "outcome_unknown");
  const resumable = !!receipt?.resumable && !!receiptRequest?.tables?.length;
  const receiptSource = endpoints.find(endpoint => endpoint.id.workspaceId === receiptRequest?.source.workspaceId && endpoint.id.sessionId === receiptRequest?.source.sessionId);
  const receiptDestination = endpoints.find(endpoint => endpoint.id.workspaceId === receiptRequest?.destination.workspaceId && endpoint.id.sessionId === receiptRequest?.destination.sessionId);
  const receiptKind = resumable ? "table" : receiptSource ? objectKind(receiptSource.engine) : kind;
  const repair = resume?.repair;
  const repairPair = repair && {
    source: repair.original.source, options: repair.choice, review: repair.metadata,
    selected: plannedTable(repair.original.source, repair.choice, new Map(), repair.original.destination?.schema ?? "", repair.original.writeMode),
  };
  const destinationSchemas = [...new Set(destinationCatalog.objects.map(object => object.schema).filter(Boolean))].sort();
  const setupChanges = new Map(setupDraft?.changedTables.map(object => {
    const key = objectKey(object);
    const reasons = setupDraft.review.tables?.find(row => objectKey(row.table.source) === key)?.issues;
    return [key, reasons?.length ? reasons : ["The table schema changed. Check the saved mappings and match key."]];
  }));

  useLayoutEffect(() => {
    report?.({ configured, executing, source: configuredSource, objects: configuredObjects });
  }, [report, configured, executing, configuredSource, configuredObjects]);

  useEffect(() => {
    live.current = true;
    return () => { live.current = false; };
  }, []);

  useEffect(() => {
    if (migration) return;
    let current = true;
    void movementSetups.list().then(items => {
      if (current) { setSetups(items); setSetupError(""); }
    }, reason => { if (current) setSetupError(movementError(reason)); });
    return () => { current = false; };
  }, [migration, refresh]);

  useEffect(() => {
    if (connections?.active === false) return;
    function checkVisible() {
      if (document.visibilityState === "visible") setRefresh(previous => previous + 1);
    }
    window.addEventListener("focus", checkVisible);
    document.addEventListener("visibilitychange", checkVisible);
    return () => {
      window.removeEventListener("focus", checkVisible);
      document.removeEventListener("visibilitychange", checkVisible);
    };
  }, [connections?.active]);

  useLayoutEffect(() => {
    if (disconnecting) return;
    let current = true;
    setConnectionError("");
    async function readConnections() {
      try {
        const list = (await movement.endpoints()).filter(endpoint => !!endpoint.database);
        if (!current) return;
        setEndpoints(list);
        setLoadedSessions(discoveryKey);
        const { sourceKey, destinationKey } = latestSelection.current;
        const missing = (key: string) => key && !list.some(endpoint => endpointKey(endpoint) === key);
        if (missing(sourceKey) || missing(destinationKey) || missing(resume?.sourceKey ?? "") || missing(resume?.destinationKey ?? "")) {
          setConfirm(false);
          setReview(null);
        }
        const selected = !initialSelection.current && !sourceKey && list.find(endpoint => initialMatch(endpoint, initialSource));
        if (!selected) return;
        initialSelection.current = true;
        const key = endpointKey(selected);
        latestSelection.current.sourceKey = key;
        setSourceKey(key);
        const suggested = initialSource?.object ? [{ schema: initialSource.schema ?? "", name: initialSource.object }] : [];
        setSources(suggested);
        if (migration) {
          const page = await movement.objects(selected.id, null);
          if (current && latestSelection.current.sourceKey === key && !routeIntent.current.source) {
            setSourcePage({ ...page, objects: mergeObjects(suggested, page.objects) });
          }
        }
      } catch (reason) {
        if (current) setConnectionError(movementError(reason));
      }
    }
    void readConnections();
    return () => { current = false; };
  }, [discoveryKey, disconnecting, migration, initialSource]);

  useEffect(() => {
    let pending = true;
    if (receipt?.phase !== "running") {
      void movement.history(mode).then(items => { if (pending) setHistory(items); }).catch(() => {});
    }
    return () => { pending = false; };
  }, [mode, receipt?.phase]);

  useLayoutEffect(() => {
    if (repair) repairHeading.current?.focus();
  }, [repair?.original]);

  useEffect(() => {
    if (!receipt || receipt.phase !== "running" || busy || error) return;
    const timer = window.setTimeout(() => { void readReceipt(receipt.id); }, 450);
    return () => window.clearTimeout(timer);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [receipt, busy, error]);

  async function task<T>(message: string, run: () => Promise<T>, accept: (value: T) => void, reportError = setError) {
    if (locked.current || !live.current) return;
    locked.current = true;
    setBusy(message);
    setError("");
    try {
      const value = await run();
      if (live.current) accept(value);
    } catch (reason) {
      if (live.current) reportError(movementError(reason));
    } finally {
      locked.current = false;
      if (live.current) setBusy("");
    }
  }

  function refreshEndpoints() { setRefresh(previous => previous + 1); }

  function resetReview() {
    setReview(null);
    setDirty(false);
    setReceipt(null);
    setReceiptRequest(null);
    setConfirm(false);
    setError("");
    setSetupDraft(null);
    setLoadedSetup(null);
    setSetupNotice("");
    setSetupError("");
  }

  function loadSetup(id: string, sourceId: MovementEndpointId, destinationId: MovementEndpointId) {
    if (locked.current || !live.current) return;
    initialSelection.current = true;
    setPickerRevision(version => version + 1);
    routeIntent.current = { source: false, destination: false };
    setPendingRoute(routeIntent.current);
    setConfirm(false);
    setReview(null);
    setSetupDraft(null);
    setLoadedSetup(null);
    setSetupNotice("");
    setSetupError("");
    void task("Checking saved table mappings", () => movementSetups.load(id, sourceId, destinationId), draft => {
      const { request } = draft.review;
      const tables = request.tables ?? [];
      const selectedNamespace = tables.find(table => table.destination)?.destination?.schema;
      const modes = tables.filter(table => table.action === "copy").map(table => table.writeMode);
      const mostUsedMode = [...new Set(modes)].sort((left, right) =>
        modes.filter(mode => mode === right).length - modes.filter(mode => mode === left).length)[0];
      resetReview();
      setResume(null);
      lastEndpoint.current = { source: draft.review.source, destination: draft.review.destination };
      setSourceKey(endpointKey(draft.review.source));
      setDestinationKey(endpointKey(draft.review.destination));
      setNamespace(selectedNamespace ?? defaultNamespace(draft.review.destination));
      setSources(tables.map(table => table.source));
      setChoices(new Map(tables.map(table => [objectKey(table.source), {
        action: table.action, destination: table.destination, createName: table.destination?.name,
        writeMode: table.writeMode, mappings: table.mappings, matchColumns: table.matchColumns,
      }])));
      setDefaultMode(mostUsedMode ?? "append");
      setSourceCatalogVersion(version => version + 1);
      setDestinationCatalogVersion(version => version + 1);
      setReview(draft.review);
      setSetupDraft(draft);
      setLoadedSetup(draft.setup);
      const nextStep = draft.changedTables.length ? "Check the changed mappings, then review the transfer."
        : reviewBlocked(draft.review) ? "Resolve the review issues below." : "Review the transfer to continue.";
      setSetupNotice(`Loaded “${draft.setup.name}”. ${nextStep}`);
    }, setSetupError);
  }

  async function saveSetup(name: string, replacing?: MovementSetupSummary) {
    if (!review || dirty || setupDraft || !review.setupAvailable) return false;
    let didSave = false;
    await task("Saving transfer setup", () => movementSetups.save(review.id, name, replacing), saved => {
      setSetups(previous => [...previous.filter(item => item.id !== saved.id), saved]);
      setLoadedSetup(saved);
      setSetupNotice(`Saved “${saved.name}”.`);
      didSave = true;
    });
    return didSave;
  }

  function removeSetup(setup: MovementSetupSummary) {
    setSetupError("");
    void task("Removing transfer setup", () => movementSetups.remove(setup), () => {
      setSetups(previous => previous.filter(item => item.id !== setup.id));
      setLoadedSetup(previous => previous?.id === setup.id ? null : previous);
      setSetupNotice("Transfer setup removed.");
    }, setSetupError);
  }

  function startEndpointChoice(side: "source" | "destination") {
    if (side === "source") initialSelection.current = true;
    routeIntent.current = { ...routeIntent.current, [side]: true };
    setPendingRoute(routeIntent.current);
    setReview(null);
    setConfirm(false);
    setSetupDraft(null);
    setSetupNotice("");
    setError("");
  }

  function selectEndpoint(selected: MovementEndpoint, side: "source" | "destination") {
    const key = endpointKey(selected);
    const previous = lastEndpoint.current[side];
    const sameTarget = previous && (endpointKey(previous) === key ||
      !!previous.setupBinding && previous.setupBinding === selected.setupBinding && previous.engine === selected.engine && previous.database === selected.database);
    lastEndpoint.current[side] = selected;
    setEndpoints(list => [...list.filter(endpoint => endpointKey(endpoint) !== key), selected]);
    routeIntent.current = { ...routeIntent.current, [side]: false };
    setPendingRoute(routeIntent.current);
    setDirty(true);
    if (!sameTarget) {
      setLoadedSetup(null);
      if (side === "source") setChoices(new Map());
      else setChoices(previous => new Map([...previous].map(([key, choice]) => [key, {
        ...choice, destination: undefined, mappings: null, matchColumns: null,
      }])));
    }
    if (side === "source") {
      setSourceKey(key);
      if (!sameTarget) {
        setSourcePage(emptyPage);
        setSources([]);
      }
      if (migration) void loadObjects(selected, null);
    } else {
      setDestinationKey(key);
      if (!sameTarget) setNamespace(defaultNamespace(selected));
    }
    refreshEndpoints();
  }

  function loadObjects(selected: MovementEndpoint, after: DiagramObjectRef | null) {
    return task("Reading available objects", () => movement.objects(selected.id, after), page => {
      setSourcePage(previous => ({ ...page, objects: after ? mergeObjects(previous.objects, page.objects) : page.objects }));
    });
  }

  function chooseSource(key: string) {
    resetReview();
    const selected = sourcePage.objects.find(object => objectKey(object) === key);
    if (selected) setSources(previous => mergeObjects(previous, [selected]));
  }

  function invalidateTables() {
    setDirty(true);
    setConfirm(false);
    setReceipt(null);
    setReceiptRequest(null);
    setError("");
  }

  function editTable(object: DiagramObjectRef, patch: Partial<TableChoice>) {
    invalidateTables();
    setChoices(previous => {
      const key = objectKey(object);
      return new Map(previous).set(key, { ...previous.get(key), ...patch });
    });
  }

  function changeSources(next: DiagramObjectRef[]) {
    if (next.length > MOVEMENT_MAX_TABLES) return;
    invalidateTables();
    setSources(next);
  }

  function toggleSource(object: DiagramObjectRef) {
    const key = objectKey(object);
    changeSources(sources.some(source => objectKey(source) === key)
      ? sources.filter(source => objectKey(source) !== key) : [...sources, object]);
  }

  function prepare() {
    if (!sessionsFresh || !source || !destination || destination.writeBlocker || !sources.length || (!migration && !canReviewTables)) return;
    setDirty(true);
    setConfirm(false);
    setReceipt(null);
    setReceiptRequest(null);
    void task("Preparing native review", () => movement.review({
      mode, source: source.id, sourceObjects: sources, destination: destination.id,
      destinationObject: null,
      destinationNamespace: migration ? namespace || null : null,
      mappings: null,
      ...(!migration ? { tables: readyTables } : {}),
    }), approved => {
      setReview(approved);
      setDirty(false);
      if (setupDraft) {
        if (reviewBlocked(approved)) {
          setSetupDraft({ ...setupDraft, review: approved, changedTables: approved.tables?.filter(row => row.issues.length).map(row => row.table.source) ?? [] });
          setSetupNotice(`“${setupDraft.setup.name}” still needs attention. Check the review issues below.`);
        } else {
          setSetupDraft(null);
          setSetupNotice(`Reviewed “${setupDraft.setup.name}” against the open connections.`);
        }
      }
    });
  }

  function prepareResume(inspect = false) {
    if (!sessionsFresh || !resume || (repair && !repairPair?.selected)) return;
    if (!resumeSource || !resumeDestination || resumeDestination.writeBlocker) return;
    const revised = repairPair?.selected;
    setDirty(true);
    setConfirm(false);
    void task(inspect ? "Reading table mapping" : "Checking remaining tables", () => movement.review({
      ...resume.request, source: resumeSource.id, destination: resumeDestination.id, resumeFrom: resume.id,
      tables: revised ? resume.request.tables?.map(table => objectKey(table.source) === objectKey(revised.source) ? revised : table) : resume.request.tables,
    }), approved => {
      if (repair) {
        const metadata = approved.tables?.find(row => objectKey(row.table.source) === objectKey(repair.original.source));
        setResume({ ...resume, repair: { ...repair, metadata } });
        if (inspect && approved.issues.length > 0) setError(approved.issues.join("\n"));
      }
      if (!inspect) {
        setReview(approved);
        setDirty(false);
      }
    });
  }

  function acceptReceipt(latest: MovementReceipt) {
    setReceipt(latest);
    setAwaiting(null);
    setResume(null);
  }

  function start() {
    if (!review || !reviewCurrent || reviewBlocked(review) || dirty || (setupDraft && !resume) || executing || locked.current || (receipt && !resume)) return;
    setConfirm(false);
    setAwaiting(review.id);
    setReceiptRequest(review.request);
    void task("Sending approved write", () => movement.start(review.id), acceptReceipt);
  }

  function readReceipt(id: string, request?: MovementRequest | null) {
    return task("Reading write receipt", () => movement.status(id), latest => {
      if (latest) {
        if (request !== undefined) {
          setReceiptRequest(request);
          setReview(null);
          setSetupDraft(null);
          setLoadedSetup(null);
          setSetupNotice("");
        }
        acceptReceipt(latest);
      }
      else {
        setAwaiting(null);
        setReceiptRequest(resume?.request ?? null);
        setReview(null);
        setError("The desktop has no write receipt for this review. Prepare a fresh review before sending another decision.");
      }
    });
  }

  function changeResumeEndpoint(side: "sourceKey" | "destinationKey", value: string) {
    setResume(previous => previous && { ...previous, [side]: value, repair: previous.repair && { ...previous.repair, metadata: undefined } });
    setReview(null);
    setConfirm(false);
    setError("");
  }

  function beginRepair(table: MovementTableReceipt) {
    const original = receiptRequest?.tables?.find(entry => objectKey(entry.source) === objectKey(table.source));
    if (!receipt || !receiptRequest || !original) return;
    const metadata = review?.id === receipt.id ? review.tables?.find(row => objectKey(row.table.source) === objectKey(original.source)) : undefined;
    repairReturn.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setReview(null);
    setConfirm(false);
    setError("");
    setResume({ id: receipt.id, request: receiptRequest, sourceKey: receiptSource ? endpointKey(receiptSource) : "",
      destinationKey: receiptDestination ? endpointKey(receiptDestination) : "", repair: { original, metadata, edited: false,
        choice: { action: original.action, destination: original.destination, createName: original.destination?.name,
          writeMode: original.writeMode, mappings: original.mappings, matchColumns: original.matchColumns } } });
  }

  function editRepair(patch: Partial<TableChoice>) {
    setResume(previous => previous?.repair ? { ...previous, repair: { ...previous.repair, edited: true,
      choice: { ...previous.repair.choice, ...patch } } } : previous);
    setDirty(true);
    setConfirm(false);
    setError("");
  }

  function cancelResume() {
    setResume(null);
    setReview(null);
    setError("");
    requestAnimationFrame(() => repairReturn.current?.focus());
  }

  function newTransfer() {
    resetReview();
    setSources([]);
    setChoices(new Map());
  }

  return <section className="xf-workspace movement-workspace" aria-label={title}>
    <div className="xf-scroll"><div className="xf-content">
      <div className="xf-title"><h1>{title}</h1>{close && <button type="button" className="xf-btn" onClick={close}><Icon name="close"/> Close</button>}</div>
      {uncertain && !receipt && <section className="xf-notice warn">
        <h2>A previous write needs verification</h2>
        <p>{uncertain.source} → {uncertain.destination}</p>
        <button type="button" className="xf-btn" disabled={disabled} onClick={() => void readReceipt(uncertain.receipt.id, uncertain.request ?? null)}>Read previous receipt</button>
      </section>}
      {!migration && !resume && !receipt && <>
        <SavedMovementSetups setups={setups} endpoints={endpoints} disabled={disabled} load={loadSetup} remove={removeSetup}/>
        {setupNotice && <p role="status">{setupNotice}</p>}
        {setupError && <p className="xf-notice warn" role="alert">{setupError}</p>}
      </>}
      {!resume && !receipt && <>
        {connections?.create && <div className="movement-route-tools">
          {!!connections.saved?.length && <p>Choosing a saved connection opens it in this window.</p>}
          <button className="xf-btn" type="button" disabled={disabled || connections.atLimit} onClick={connections.create}>New connection…</button>
          {connections.more && <button className="xf-btn" type="button" disabled={disabled || connections.loading}
            onClick={connections.more}>Load more saved connections</button>}
        </div>}
        {(sourceMissing || destinationMissing) && <p role="status" className="xf-notice warn">
          {sourceMissing && destinationMissing ? "The selected source and destination disconnected." : sourceMissing ? "The selected source disconnected." : "The selected destination disconnected."}{" "}
          Choose a database and review the transfer again. Your configuration is still here.
        </p>}
        <div className="xf-route movement-route">
        <section className="xf-origin"><h2>Source</h2>
          <MovementEndpointPicker key={pickerRevision} side="Source" routes={routes} connections={connections} bound={lastEndpoint.current.source}
            begin={() => startEndpointChoice("source")} accept={endpoint => selectEndpoint(endpoint, "source")} disabled={disabled || disconnecting}/>
          {source && migration && <ObjectSelect label="Add a source object" page={sourcePage} value=""
            choose={chooseSource} more={() => void loadObjects(source, sourcePage.nextAfter)} disabled={disabled}/>}
          {migration && sources.length > 0 && <ul className="movement-selected">{sources.map(object => <li key={objectKey(object)}>
            <code>{objectName(object)}</code><button className="xf-btn" disabled={disabled} type="button" aria-label={`Remove ${objectName(object)}`} onClick={() => {
              resetReview(); setSources(previous => previous.filter(value => objectKey(value) !== objectKey(object)));
            }}><Icon name="close"/></button></li>)}</ul>}
        </section>
        <span aria-hidden="true">→</span>
        <section className="xf-origin to"><h2>Destination</h2>
          <MovementEndpointPicker key={pickerRevision} side="Destination" routes={routes} connections={connections} bound={lastEndpoint.current.destination}
            begin={() => startEndpointChoice("destination")} accept={endpoint => selectEndpoint(endpoint, "destination")}
            sourceKind={!migration && source ? kind : undefined} disabled={disabled || disconnecting}/>
          {!migration && source && destination && !destinationMatches && <p role="status">Choose a destination that supports the source data model.</p>}
          {destination && migration && <label>Destination namespace<input value={namespace} maxLength={255} disabled={disabled} onChange={event => {
            resetReview(); setNamespace(event.currentTarget.value);
          }}/></label>}
          {destinationMatches && destination && !migration && schemaEngines.has(destination.engine) && <label>Destination schema
            <input value={namespace} list={schemasId} maxLength={255} disabled={disabled} onChange={event => {
              const next = event.currentTarget.value;
              invalidateTables();
              setNamespace(next);
              setChoices(previous => new Map([...previous].map(([key, choice]) => [key,
                { ...choice, destination: undefined, mappings: null, matchColumns: null }])));
            }}/>
            <datalist id={schemasId}>{destinationSchemas.map(schema => <option key={schema} value={schema}/>)}</datalist>
          </label>}
        </section>
      </div></>}
      {!migration && source && !resume && !receipt && <div className="movement-plan">
        <SourceTables key={sourceKey} catalog={sourceCatalog} selected={sources} limit={MOVEMENT_MAX_TABLES} kind={kind}
          toggle={toggleSource} add={matches => changeSources(mergeObjects(sources, matches))} clear={() => changeSources([])}
          retry={() => setSourceCatalogVersion(version => version + 1)} disabled={disabled}/>
        {destinationCatalog.loading && <p className="xf-working" role="status">Reading the destination catalog…</p>}
        {destination && destinationCatalog.error && <section className="xf-notice warn" role="alert"><p>{destinationCatalog.error}</p>
          <button type="button" className="xf-btn" disabled={disabled} onClick={() => setDestinationCatalogVersion(version => version + 1)}>Retry destination catalog</button>
        </section>}
        {destinationMatches && pairs.length > 0 && <TablePairs key={setupDraft?.review.id ?? "editor"} setupChanges={setupChanges} pairs={pairs} destinationTables={destinationTables} namespace={namespace} kind={kind}
          defaultMode={defaultMode} setDefaultMode={mode => { invalidateTables(); setDefaultMode(mode); }}
          edit={editTable} remove={toggleSource} disabled={disabled} dirty={dirty}/>}
      </div>}
      {resume && <section className="xf-panel movement-resume" aria-label={repair ? "Repair table mapping" : "Resume remaining tables"}>
        <header>{repair ? <h3 ref={repairHeading} tabIndex={-1}>Repair mapping for <code>{objectName(repair.original.source)}</code></h3>
          : <h3>Resume remaining tables</h3>}</header>
        <div className="xf-pad">
          <p>{repair ? "Revise this table’s mapping or skip it. Review the revised transfer before approving a continuation. Previously verified tables stay in the receipt."
            : "Choose the open connections for this receipt. The desktop checks the original table identities and verified checkpoints before preparing a continuation."}</p>
          <div className="movement-pair-controls">
            <EndpointSelect label="Resume source connection" endpoints={endpoints} value={resume.sourceKey} set={value => changeResumeEndpoint("sourceKey", value)} disabled={disabled}/>
            <EndpointSelect label="Resume destination connection" endpoints={endpoints} value={resume.destinationKey} set={value => changeResumeEndpoint("destinationKey", value)} destination disabled={disabled}/>
          </div>
          {repair && repairPair && <div className="movement-repair-editor">
            {repairCatalog.loading && <p role="status">Reading the destination catalog…</p>}
            {repairCatalog.error && <p role="alert">{repairCatalog.error}</p>}
            <TablePairs repair pairs={[repairPair]} destinationTables={repairCatalog.objects} namespace={repair.original.destination?.schema ?? ""}
              kind="table" defaultMode={repair.original.writeMode} edit={(_table, patch) => editRepair(patch)}
              disabled={disabled || !sessionsFresh || !resumeSource || !resumeDestination} dirty={dirty}/>
            {repairPair.selected?.action === "copy" && (!repair.metadata || !repair.metadata.table.destination || !repairPair.selected.destination
              || objectKey(repair.metadata.table.destination) !== objectKey(repairPair.selected.destination))
              && <button type="button" className="xf-btn" disabled={disabled || !sessionsFresh || !resumeSource || !resumeDestination}
                onClick={() => prepareResume(true)}>Check current mapping</button>}
          </div>}
          <div className="xf-buttons">
            <button type="button" className="xf-btn" disabled={disabled} onClick={cancelResume}>{repair ? "Cancel repair" : "Cancel resume"}</button>
            <button type="button" className="xf-btn primary" disabled={disabled || !sessionsFresh || !resumeSource || !resumeDestination || !!resumeDestination.writeBlocker
              || (!!repair && (!repair.edited || !repairPair?.selected))} onClick={() => prepareResume()}>
              {repair ? "Review repaired transfer" : "Review remaining tables"}</button>
          </div>
        </div>
      </section>}
      {connectionError && <p role="alert" className="xf-notice warn">{connectionError}</p>}
      <div className="xf-buttons">
        <button className="xf-btn" type="button" disabled={disabled || disconnecting} onClick={refreshEndpoints}>Refresh connections</button>
        {receipt && !resume && <button className="xf-btn" type="button" disabled={disabled} onClick={newTransfer}>New transfer</button>}
        {!resume && !receipt && <button className={`xf-btn ${review && !setupDraft ? "" : "primary"}`} type="button" disabled={disabled || !sessionsFresh || !source || !destination || !!destination.writeBlocker || !sources.length
          || (!migration && !canReviewTables)} onClick={prepare}>
          {review && !setupDraft ? "Update review" : migration ? "Review migration" : "Review transfer"}
        </button>}
        {review && (!receipt || resume) && !setupDraft && <button className="xf-btn primary" type="button" disabled={disabled || !reviewCurrent || dirty || reviewBlocked(review)} onClick={() => setConfirm(true)}>
          {repair ? "Approve repaired transfer…" : resume ? "Approve resume…" : migration ? "Approve migration…" : "Approve transfer…"}
        </button>}
      </div>
      {review?.setupAvailable && reviewCurrent && !setupDraft && !migration && !resume && !receipt && !dirty && !reviewBlocked(review)
        && <SaveMovementSetup disabled={disabled} save={saveSetup} replacing={loadedSetup ?? undefined}/>}
      {busy && <p className="xf-working" role="status">{busy}…</p>}
      {error && <section className="xf-notice warn" role="alert"><p>{error}</p>
        {(awaiting || receipt?.phase === "running") && <button className="xf-btn" type="button" disabled={!!busy} onClick={() => void readReceipt(awaiting ?? receipt!.id)}>Read write receipt</button>}
      </section>}
      {review && (!receipt || resume) && (!dirty || resume) && <ReviewDetails review={review}/>}
      {resume && review?.tables && <section className="xf-panel movement-resume-review" aria-label="Reviewed table outcomes">
        <header><h3>Reviewed table outcomes</h3></header>
        <ol className="movement-confirm-tables">{review.tables.map(({ table, matchColumns, steps }) => <li key={objectKey(table.source)}>
          <strong>{objectName(table.source)}{table.destination && ` → ${objectName(table.destination)}`}</strong>
          <small>{table.action === "skip" ? "Skipped" : writeModes[table.writeMode][0]}{matchColumns.length > 0 && ` · Key ${matchColumns.join(", ")}`}</small>
          <ReviewedSteps steps={steps}/>
        </li>)}</ol>
      </section>}
      {receipt && <Receipt receipt={receipt} busy={!!busy || !!resume} kind={receiptKind} stop={() => void task("Requesting stop", () => movement.stop(receipt.id), acceptReceipt)}
        repair={resumable && (receipt.phase === "partial" || receipt.phase === "failed") ? beginRepair : undefined}
        resume={resumable && !resume ? () => {
          setReview(null); setResume({ id: receipt.id, request: receiptRequest!, sourceKey: "", destinationKey: "" });
        } : undefined}/>}
      {receipt?.phase === "outcome_unknown" && <DestinationVerification key={receipt.id}
        receipt={receipt} endpoints={endpoints} preferred={receiptDestination ? endpointKey(receiptDestination) : ""}
        busy={!!busy} refresh={refreshEndpoints}
        verify={endpoint => void task("Reading destination values", () => movement.verify(receipt.id, endpoint), acceptReceipt)}/>}
      {history.length > 0 && <Recent history={history} choose={id => void readReceipt(id, history.find(item => item.receipt.id === id)?.request ?? null)} disabled={disabled}/>}
    </div></div>
    {confirm && review && <Confirm review={review} repair={repair?.original.source} prior={receipt} endpointStatus={endpointStatus}
      cancel={() => setConfirm(false)} apply={start}/>}
  </section>;
}
