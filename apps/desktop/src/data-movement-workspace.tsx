import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { useWindowWork } from "./window-work";
import { CloseReview } from "./workbench";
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
import { plannedTable, ReviewedSteps, SourceTables, TablePairs, writeModes, type TableChoice } from "./data-movement-tables";
import { Icon } from "./icons";
import { EndpointSelect, ObjectSelect, objectKind, useEndpointName } from "./movement-endpoints";
import { DestinationVerification, RecentReceipts, TransferReceipt, useReceiptPolling } from "./movement-receipts";
import { ConfirmTransfer, ReviewSummary, reviewBlocked } from "./movement-review";
import { endpointKey, objectKey, objectName, useMovementCatalog } from "./use-movement-catalog";
import { MovementEndpointPicker, useMovementRoutes, type MovementConnections } from "./movement-endpoint-picker";
export type { MovementConnections } from "./movement-endpoint-picker";
import "./transfer.css";
import "./data-movement.css";

type InitialSource = { workspaceId?: string; sessionId?: string; schema?: string; object?: string };
export type MovementWorkspaceStatus = {
  configured: boolean;
  executing: boolean;
  unfinished: boolean;
  source: MovementEndpointId | null;
  objects: DiagramObjectRef[];
};
type Props = { mode: MovementMode; initialSource?: InitialSource; close?: () => void;
  report?: (status: MovementWorkspaceStatus) => void; connections?: MovementConnections };

const emptyPage: MovementObjects = { objects: [], nextAfter: null };
const schemaEngines = new Set<MovementEndpoint["engine"]>(["postgres", "sqlserver", "duckdb"]);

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

type Repair = { original: MovementTableRequest; choice: TableChoice; metadata?: MovementTableReview; edited: boolean };
type ResumePlan = { id: string; request: MovementRequest; sourceKey: string; destinationKey: string; repair?: Repair };
type RoutedChoice = TableChoice & { scope?: string };
type Replacement = { title: string; action: string; apply: () => void; keep?: () => void };

function choiceForRoute(choice: RoutedChoice | undefined, scope: string): TableChoice {
  if (!choice) return {};
  if (!choice.scope || choice.scope === scope) return choice;
  const remap = choice.action !== "create" && (choice.destination !== undefined || !!choice.mappings || !!choice.matchColumns);
  return { ...choice, action: remap && choice.action !== "skip" ? "copy" : choice.action,
    destination: remap ? null : undefined, mappings: null, matchColumns: null, remap };
}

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
  // The destination's mapping identity. A reconnect to the same target keeps it.
  const [destinationRoute, setDestinationRoute] = useState("");
  const [sourcePage, setSourcePage] = useState(emptyPage);
  const [sources, setSources] = useState<DiagramObjectRef[]>([]);
  const [namespace, setNamespace] = useState("");
  const [defaultMode, setDefaultMode] = useState<MovementWriteMode>("append");
  const [choices, setChoices] = useState<Map<string, RoutedChoice>>(new Map());
  const [sourceCatalogVersion, setSourceCatalogVersion] = useState(0);
  const [destinationCatalogVersion, setDestinationCatalogVersion] = useState(0);
  const [review, setReview] = useState<MovementReview | null>(null);
  const [dirty, setDirty] = useState(false);
  const [setups, setSetups] = useState<MovementSetupSummary[]>([]);
  const [setupDraft, setSetupDraft] = useState<MovementSetupDraft | null>(null);
  const [loadedSetup, setLoadedSetup] = useState<MovementSetupSummary | null>(null);
  const [setupNotice, setSetupNotice] = useState("");
  const [setupError, setSetupError] = useState("");
  const [planNotice, setPlanNotice] = useState("");
  const [receipt, setReceipt] = useState<MovementReceipt | null>(null);
  const [stopRequested, setStopRequested] = useState<string | null>(null);
  const [receiptRequest, setReceiptRequest] = useState<MovementRequest | null>(null);
  const [resume, setResume] = useState<ResumePlan | null>(null);
  const [history, setHistory] = useState<MovementHistory[]>([]);
  const [awaiting, setAwaiting] = useState<string | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [replacement, setReplacement] = useState<Replacement | null>(null);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const schemasId = useId();
  const reviewTrigger = useRef<HTMLButtonElement | null>(null);
  const reviewSummary = useRef<HTMLElement>(null);
  const reviewAction = useRef<HTMLButtonElement>(null);
  const writeModeRef = useRef<HTMLSelectElement>(null);
  const failureNotice = useRef<HTMLElement>(null);
  const resumeHeading = useRef<HTMLHeadingElement>(null);
  const resumeReturn = useRef<HTMLButtonElement | null>(null);
  const live = useRef(false);
  const locked = useRef(false);
  const openSource = endpoints.find(endpoint => endpointKey(endpoint) === sourceKey);
  const openDestination = endpoints.find(endpoint => endpointKey(endpoint) === destinationKey);
  if (openSource) lastEndpoint.current.source = openSource;
  if (openDestination) lastEndpoint.current.destination = openDestination;
  const source = !pendingRoute.source && !disconnecting ? openSource : undefined;
  const destination = !pendingRoute.destination && !disconnecting ? openDestination : undefined;
  const routes = useMovementRoutes(endpoints, connections);
  const kind = objectKind(source?.engine);
  const destinationMatches = !!destination && objectKind(destination.engine) === kind;
  const sourceCatalog = useMovementCatalog(!migration ? source : undefined, sourceCatalogVersion);
  const resumeSource = endpoints.find(endpoint => endpointKey(endpoint) === resume?.sourceKey);
  const resumeDestination = endpoints.find(endpoint => endpointKey(endpoint) === resume?.destinationKey);
  const sourceMissing = sessionsFresh && !!sourceKey && !openSource;
  const destinationMissing = sessionsFresh && !!destinationKey && !openDestination;
  const reviewedSource = resume ? resumeSource : source;
  const reviewedDestination = resume ? resumeDestination : destination;
  const endpointsCurrent = !!review && sessionsFresh && !!reviewedSource && !!reviewedDestination && !reviewedDestination.writeBlocker
    && endpointKey(review.source) === endpointKey(reviewedSource) && endpointKey(review.destination) === endpointKey(reviewedDestination);
  const endpointStatus = endpointsCurrent ? "" : disconnecting ? "Waiting for the connection to close…" : !sessionsFresh
    ? connectionError || "Checking open connections…" : "A reviewed connection is unavailable. Return to the review to choose an open session.";
  const destinationCatalog = useMovementCatalog(!migration && destinationMatches ? destination : undefined, destinationCatalogVersion);
  const repairCatalog = useMovementCatalog(resume?.repair ? resumeDestination : undefined, destinationCatalogVersion);
  const mappingScope = JSON.stringify([destinationRoute, namespace]);
  const destinationByKey = new Map(destinationCatalog.objects.map(object => [objectKey(object), object]));
  const sourceKeys = new Set(sourceCatalog.objects.map(objectKey));
  const pairs = !migration ? sources.map(object => {
    const key = objectKey(object);
    const options = choiceForRoute(choices.get(key), mappingScope);
    const selected = plannedTable(object, options, destinationByKey, namespace, defaultMode);
    let problem;
    if (options.action !== "skip" && !sourceCatalog.loading && !sourceCatalog.error && !sourceKeys.has(key)) {
      problem = `This source ${kind} is no longer available. Remove it or skip it.`;
    } else if (!destinationCatalog.loading && !destinationCatalog.error) {
      if (options.action === "copy" && options.destination && !destinationByKey.has(objectKey(options.destination))) {
        problem = `The selected destination ${kind} is no longer available. Choose another or skip this ${kind}.`;
      } else if (options.action === "create" && !selected && destinationByKey.has(objectKey({
        schema: options.destination?.schema ?? namespace, name: options.createName ?? object.name,
      }))) {
        problem = `That ${kind} already exists. Map to it or choose an unused name.`;
      }
    }
    return { source: object, options, selected, problem, review: review?.tables?.find(table => objectKey(table.table.source) === key) };
  }) : [];
  const readyTables = pairs.flatMap(pair => pair.selected && !pair.problem ? [pair.selected] : []);
  const canReviewTables = destinationMatches && !destination?.writeBlocker && !!namespace.trim() && !destinationCatalog.loading && !destinationCatalog.error
    && !sourceCatalog.loading && !sourceCatalog.error
    && readyTables.length === sources.length && readyTables.some(table => table.action !== "skip");
  const executing = receipt?.phase === "running" || awaiting !== null;
  const unfinished = (!receipt || !!resume) && (dirty || !!review || (migration && sources.length > 0));
  useWindowWork(executing || unfinished);
  const configured = !!(review || receipt || resume || awaiting || setupDraft || loadedSetup || dirty || destinationKey || choices.size
    || pendingRoute.source || pendingRoute.destination || (source && !initialMatch(source, initialSource)) || (migration && sources.length));
  const configuredSource = receiptRequest?.source ?? source?.id ?? null;
  const configuredObjects = receiptRequest?.sourceObjects ?? sources;
  const disabled = !!busy || executing;
  const uncertain = history.find(item => item.receipt.phase === "outcome_unknown");
  const resumable = !!receipt?.resumable && !!receiptRequest?.tables?.length;
  const receiptSource = endpoints.find(endpoint => endpoint.id.workspaceId === receiptRequest?.source.workspaceId && endpoint.id.sessionId === receiptRequest?.source.sessionId);
  const receiptDestination = endpoints.find(endpoint => endpoint.id.workspaceId === receiptRequest?.destination.workspaceId && endpoint.id.sessionId === receiptRequest?.destination.sessionId);
  const endpointName = useEndpointName();
  const recorded = history.find(item => item.receipt.id === receipt?.id);
  const receiptKind = resumable ? "table" : receiptSource ? objectKind(receiptSource.engine) : kind;
  const repair = resume?.repair;
  const repairPair = repair && {
    source: repair.original.source, options: repair.choice, review: repair.metadata,
    selected: plannedTable(repair.original.source, repair.choice, new Map(repairCatalog.objects.map(object => [objectKey(object), object])),
      repair.original.destination?.schema ?? "", repair.original.writeMode),
  };
  const destinationSchemas = [...new Set(destinationCatalog.objects.map(object => object.schema).filter(Boolean))].sort();
  const setupChanges = new Map(setupDraft?.changedTables.map(object => {
    const key = objectKey(object);
    const reasons = setupDraft.review.tables?.find(row => objectKey(row.table.source) === key)?.issues;
    return [key, reasons?.length ? reasons : ["The table schema changed. Check the saved mappings and match key."]];
  }));
  const reviewCurrent = endpointsCurrent && !!review && !dirty && !(setupDraft && !resume) && (resume
    ? !!resumeSource && !!resumeDestination && !resumeDestination.writeBlocker
    : !!source && !!destination && !destination.writeBlocker && (migration || canReviewTables));
  let nextAction = "";
  if (!resume && !receipt && routes.length) {
    if (!source) nextAction = "Choose the source connection and database to read from.";
    else if (!destination) nextAction = "Choose the destination connection and database to write to.";
    else if (destination.writeBlocker) nextAction = "Choose a destination that allows writes.";
    else if (!migration && !destinationMatches) nextAction = "Choose a destination that supports the source data model.";
    else if (!sources.length) nextAction = migration ? "Add a source object to migrate." : `Select the source ${kind}s to include.`;
    else if (!migration && (sourceCatalog.loading || destinationCatalog.loading)) nextAction = "Wait for both catalogs to finish loading.";
    else if (!migration && (sourceCatalog.error || destinationCatalog.error)) nextAction = "Retry the catalog that could not be loaded.";
    else if (!migration && !namespace.trim()) nextAction = "Enter the destination schema.";
    else if (!migration && readyTables.length !== sources.length) nextAction = `Open each ${kind} marked Mapping needed to choose its destination, create it, or skip it.`;
    else if (!migration && !readyTables.some(table => table.action !== "skip")) nextAction = `Include at least one ${kind} to review the transfer.`;
    else if (review && !dirty && reviewBlocked(review)) nextAction = "Resolve the issues in the review, then review again.";
    else if (reviewCurrent) nextAction = "Check the destination and planned changes before you approve.";
    else nextAction = "Review the plan first. Reviewing won’t change any data.";
  }

  useLayoutEffect(() => {
    report?.({ configured, executing, unfinished, source: configuredSource, objects: configuredObjects });
  }, [report, configured, executing, unfinished, configuredSource, configuredObjects]);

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
    resumeHeading.current?.focus();
  }, [resume?.id, repair?.original]);

  useLayoutEffect(() => {
    const trigger = reviewTrigger.current;
    if (!trigger || busy) return;
    reviewTrigger.current = null;
    // A long list can put the plan several screens away. Follow an explicit
    // review request without moving focus back from another tab or control.
    const result = error ? failureNotice.current : reviewSummary.current;
    if (!result || !result.getClientRects().length || result.closest("[inert], [hidden]")
      || (document.activeElement !== trigger && document.activeElement !== document.body)) return;
    result.focus({ preventScroll: true });
    result.scrollIntoView({ block: "start" });
  }, [busy, error, review]);

  const interruptPoll = useReceiptPolling(receipt, !!busy || !!error, setReceipt, setError);

  async function task<T>(message: string, run: () => Promise<T>, accept: (value: T) => void, reportError = setError) {
    if (locked.current || !live.current) return;
    interruptPoll();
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

  // An explicit refresh also re-reads both catalogs. Focus refreshes only check sessions.
  function refreshConnections() {
    refreshEndpoints();
    setSourceCatalogVersion(version => version + 1);
    setDestinationCatalogVersion(version => version + 1);
    if (review && (!receipt || resume)) {
      setDirty(true);
      setConfirm(false);
      setPlanNotice("Connections refreshed. Review the plan again before approving.");
    }
  }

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
    setPlanNotice("");
  }

  function replacePlan(next: Replacement) {
    if (disabled) return;
    if (unfinished && (sources.length > 0 || choices.size > 0 || review || resume)) setReplacement(next);
    else next.apply();
  }

  function loadSetup(id: string, sourceId: MovementEndpointId, destinationId: MovementEndpointId) {
    if (locked.current || !live.current) return;
    initialSelection.current = true;
    setPickerRevision(version => version + 1);
    routeIntent.current = { source: false, destination: false };
    setPendingRoute(routeIntent.current);
    setConfirm(false);
    // Keep the existing choices available if the saved endpoints cannot be
    // validated. Require a new review before any previous plan can be approved.
    if (review) setDirty(true);
    setSetupNotice("");
    setSetupError("");
    void task("Checking saved table mappings", () => movementSetups.load(id, sourceId, destinationId), draft => {
      const { request } = draft.review;
      const tables = request.tables ?? [];
      const selectedNamespace = tables.find(table => table.destination)?.destination?.schema;
      const setupNamespace = selectedNamespace ?? defaultNamespace(draft.review.destination);
      const setupScope = JSON.stringify([endpointKey(draft.review.destination), setupNamespace]);
      const modes = tables.filter(table => table.action === "copy").map(table => table.writeMode);
      const mostUsedMode = [...new Set(modes)].sort((left, right) =>
        modes.filter(mode => mode === right).length - modes.filter(mode => mode === left).length)[0];
      resetReview();
      setResume(null);
      lastEndpoint.current = { source: draft.review.source, destination: draft.review.destination };
      setSourceKey(endpointKey(draft.review.source));
      setDestinationKey(endpointKey(draft.review.destination));
      setDestinationRoute(endpointKey(draft.review.destination));
      setNamespace(setupNamespace);
      setSources(tables.map(table => table.source));
      setChoices(new Map(tables.map(table => [objectKey(table.source), {
        action: table.action, destination: table.destination, createName: table.destination?.name,
        writeMode: table.writeMode, mappings: table.mappings, matchColumns: table.matchColumns, scope: setupScope,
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
    if (!review || !reviewCurrent || !review.setupAvailable || reviewBlocked(review)) return false;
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
    setConfirm(false);
    setSetupNotice("");
    setError("");
    if (review) invalidateTables();
  }

  function keepEndpoint(side: "source" | "destination") {
    routeIntent.current = { ...routeIntent.current, [side]: false };
    setPendingRoute(routeIntent.current);
    setPickerRevision(version => version + 1);
  }

  // A reconnect to the same saved target keeps the plan. Any other target is a new route.
  function sameTarget(previous: MovementEndpoint | undefined, selected: MovementEndpoint) {
    return !!previous && (endpointKey(previous) === endpointKey(selected) || !!previous.setupBinding
      && previous.setupBinding === selected.setupBinding && previous.engine === selected.engine && previous.database === selected.database);
  }

  function acceptEndpoint(selected: MovementEndpoint, side: "source" | "destination") {
    const previous = lastEndpoint.current.source;
    if (side === "source" && previous && !sameTarget(previous, selected)) replacePlan({
      title: "Change source connection?", action: "Change source",
      apply: () => selectEndpoint(selected, side), keep: () => keepEndpoint(side),
    });
    else selectEndpoint(selected, side);
  }

  function selectEndpoint(selected: MovementEndpoint, side: "source" | "destination") {
    const key = endpointKey(selected);
    const previous = lastEndpoint.current[side];
    const same = sameTarget(previous, selected);
    const restored = same && endpointKey(previous!) !== key;
    lastEndpoint.current[side] = selected;
    setEndpoints(list => [...list.filter(endpoint => endpointKey(endpoint) !== key), selected]);
    routeIntent.current = { ...routeIntent.current, [side]: false };
    setPendingRoute(routeIntent.current);
    if (side === "source") {
      setSourceKey(key);
      setSourceCatalogVersion(version => version + 1);
      if (!same) {
        resetReview();
        setSourcePage(emptyPage);
        setSources([]);
        setChoices(new Map());
        if (previous) setDefaultMode("append");
        if (!migration && destination && objectKind(selected.engine) !== objectKind(destination.engine)) {
          setPlanNotice("Source changed. Choose a destination for this data model and select the source objects.");
        } else if (previous) {
          setPlanNotice("Source changed. Choose the objects to read from the new connection.");
        }
        if (migration) void loadObjects(selected, null);
      } else if (restored || review) {
        invalidateTables();
        setPlanNotice("Source restored. Review the plan again before approving.");
      }
    } else {
      setDestinationKey(key);
      setDestinationCatalogVersion(version => version + 1);
      if (!same) {
        setDestinationRoute(key);
        setNamespace(defaultNamespace(selected));
        if (previous) changeMappingScope("Destination changed.", true);
        else invalidateTables();
      } else if (restored || review) {
        invalidateTables();
        setPlanNotice("Destination restored. Review the plan again before approving.");
      }
    }
    refreshEndpoints();
  }

  function changeMappingScope(message: string, detachSetup = false) {
    invalidateTables();
    setReview(null);
    setSetupDraft(null);
    if (detachSetup) {
      setLoadedSetup(null);
      setSetupNotice("");
    } else if (setupDraft) setSetupNotice("");
    setPlanNotice(migration ? `${message} Review the migration against the new destination.`
      : `${message} Exclusions and write modes were kept. Check the mappings, then review the transfer.`);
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
      const choice = previous.get(key);
      const editsMapping = "destination" in patch || "mappings" in patch || "matchColumns" in patch || "createName" in patch;
      const next = editsMapping ? { ...choiceForRoute(choice, mappingScope), scope: mappingScope } : choice;
      return new Map(previous).set(key, { ...next, ...patch });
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

  function prepare(trigger: HTMLButtonElement) {
    if (!sessionsFresh || !source || !destination || destination.writeBlocker || !sources.length || (!migration && !canReviewTables)) return;
    reviewTrigger.current = trigger;
    setDirty(true);
    setConfirm(false);
    setReceipt(null);
    setReceiptRequest(null);
    void task("Checking the plan", () => movement.review({
      mode, source: source.id, sourceObjects: sources, destination: destination.id,
      destinationObject: null,
      destinationNamespace: migration ? namespace || null : null,
      mappings: null,
      ...(!migration ? { tables: readyTables } : {}),
    }), approved => {
      setReview(approved);
      setDirty(false);
      setPlanNotice("");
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

  function prepareResume(trigger: HTMLButtonElement, inspect = false) {
    if (!sessionsFresh || !resume || (repair && !repairPair?.selected)) return;
    if (!resumeSource || !resumeDestination || resumeDestination.writeBlocker
      || (repair && (repairCatalog.loading || repairCatalog.error))) return;
    const revised = repairPair?.selected;
    if (!inspect) reviewTrigger.current = trigger;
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
        setPlanNotice("");
      }
    });
  }

  function acceptReceipt(latest: MovementReceipt) {
    setReceipt(latest);
    setAwaiting(null);
    setResume(null);
  }

  function stop() {
    if (receipt?.phase !== "running" || stopRequested === receipt.id) return;
    void task("Requesting stop", () => movement.stop(receipt.id), latest => {
      setStopRequested(receipt.id);
      acceptReceipt(latest);
    });
  }

  function start() {
    if (!review || !reviewCurrent || reviewBlocked(review) || executing || locked.current || (receipt && !resume)) return;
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
          setDirty(false);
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

  function openHistory(item: MovementHistory) {
    replacePlan({ title: "Open an earlier receipt?", action: "Open receipt",
      apply: () => void readReceipt(item.receipt.id, item.request ?? null) });
  }

  function changeResumeEndpoint(side: "sourceKey" | "destinationKey", value: string) {
    setResume(previous => previous && { ...previous, [side]: value, repair: previous.repair && { ...previous.repair, metadata: undefined } });
    if (side === "destinationKey") setDestinationCatalogVersion(version => version + 1);
    setReview(null);
    setDirty(true);
    setConfirm(false);
    setError("");
  }

  function beginRepair(table: MovementTableReceipt, trigger: HTMLButtonElement) {
    const original = receiptRequest?.tables?.find(entry => objectKey(entry.source) === objectKey(table.source));
    if (!receipt || !receiptRequest || !original) return;
    const metadata = review?.id === receipt.id ? review.tables?.find(row => objectKey(row.table.source) === objectKey(original.source)) : undefined;
    resumeReturn.current = trigger;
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
    setDirty(false);
    setReview(null);
    setError("");
    const trigger = resumeReturn.current;
    resumeReturn.current = null;
    requestAnimationFrame(() => {
      if (document.activeElement === document.body) trigger?.focus();
    });
  }

  function newTransfer() {
    resetReview();
    setSources([]);
    setChoices(new Map());
    setDefaultMode("append");
  }

  return <section className="xf-workspace movement-workspace" aria-label={title}>
    <div className="xf-scroll"><div className="xf-content">
      <div className="xf-title"><h1>{title}</h1>
        <div className="movement-title-actions">
          {receipt && !resume && <button className="xf-btn" type="button" disabled={disabled} onClick={newTransfer}>New transfer</button>}
          <button className="xf-btn" type="button" disabled={disabled || disconnecting} onClick={refreshConnections}>Refresh connections</button>
          {close && <button type="button" className="xf-btn" onClick={close}><Icon name="close"/> Close</button>}
        </div>
      </div>
      {uncertain && !receipt && <section className="xf-notice warn">
        <h2>A previous write needs verification</h2>
        <p>{uncertain.source} → {uncertain.destination}</p>
        <button type="button" className="xf-btn" disabled={disabled} onClick={() => openHistory(uncertain)}>Read previous receipt</button>
      </section>}
      {!migration && !resume && !receipt && <>
        <SavedMovementSetups setups={setups} endpoints={endpoints} disabled={disabled} remove={removeSetup}
          load={(id, from, to) => replacePlan({ title: "Load saved setup?", action: "Load setup", apply: () => loadSetup(id, from, to) })}/>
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
          <p>Read data from this connection.</p>
          <MovementEndpointPicker key={pickerRevision} side="Source" routes={routes} connections={connections} bound={lastEndpoint.current.source}
            begin={() => startEndpointChoice("source")} accept={endpoint => acceptEndpoint(endpoint, "source")} disabled={disabled || disconnecting}/>
          {source && migration && <ObjectSelect label="Add a source object" page={sourcePage} value=""
            choose={chooseSource} more={() => void loadObjects(source, sourcePage.nextAfter)} disabled={disabled}/>}
          {migration && sources.length > 0 && <ul className="movement-selected">{sources.map(object => <li key={objectKey(object)}>
            <code>{objectName(object)}</code><button className="xf-btn" disabled={disabled} type="button" aria-label={`Remove ${objectName(object)}`} onClick={() => {
              resetReview(); setSources(previous => previous.filter(value => objectKey(value) !== objectKey(object)));
            }}><Icon name="close"/></button></li>)}</ul>}
        </section>
        <span aria-hidden="true">→</span>
        <section className="xf-origin to"><h2>Destination</h2>
          <p>Write data to this connection.</p>
          <MovementEndpointPicker key={pickerRevision} side="Destination" routes={routes} connections={connections} bound={lastEndpoint.current.destination}
            begin={() => startEndpointChoice("destination")} accept={endpoint => acceptEndpoint(endpoint, "destination")}
            sourceKind={!migration && source ? kind : undefined} disabled={disabled || disconnecting}/>
          {destination && migration && <label>Destination namespace<input value={namespace} maxLength={255} disabled={disabled} onChange={event => {
            setNamespace(event.currentTarget.value); changeMappingScope("Destination namespace changed.");
          }}/></label>}
          {destinationMatches && destination && !migration && schemaEngines.has(destination.engine) && <label>Destination schema
            <input value={namespace} list={schemasId} maxLength={255} disabled={disabled} onChange={event => {
              const next = event.currentTarget.value;
              setNamespace(next);
              if (next !== namespace) changeMappingScope("Destination schema changed.");
            }}/>
            <datalist id={schemasId}>{destinationSchemas.map(schema => <option key={schema} value={schema}/>)}</datalist>
          </label>}
        </section>
      </div></>}
      {!migration && source && !resume && !receipt && <div className="movement-plan">
        <SourceTables key={sourceKey} catalog={sourceCatalog} selected={sources} limit={MOVEMENT_MAX_TABLES} kind={kind}
          writeModeRef={destinationMatches && pairs.length > 0 && !destinationCatalog.loading ? writeModeRef : undefined}
          toggle={toggleSource} add={matches => changeSources(mergeObjects(sources, matches))} clear={() => changeSources([])}
          retry={() => { invalidateTables(); setSourceCatalogVersion(version => version + 1); }} disabled={disabled}/>
        {destinationCatalog.loading && <p className="xf-working" role="status">Reading the destination catalog…</p>}
        {destination && destinationCatalog.error && <section className="xf-notice warn" role="alert"><p>{destinationCatalog.error}</p>
          <button type="button" className="xf-btn" disabled={disabled} onClick={() => {
            invalidateTables(); setDestinationCatalogVersion(version => version + 1);
          }}>Retry destination catalog</button>
        </section>}
        {destinationMatches && pairs.length > 0 && <TablePairs key={setupDraft?.review.id ?? "editor"} setupChanges={setupChanges} pairs={pairs} destinationTables={destinationCatalog.objects} namespace={namespace} kind={kind}
          writeModeRef={writeModeRef} reviewJump={!canReviewTables ? undefined : reviewCurrent
            ? { label: "Go to review summary", target: reviewSummary, block: "start" }
            : { label: "Go to review", target: reviewAction }}
          defaultMode={defaultMode} setDefaultMode={mode => { invalidateTables(); setDefaultMode(mode); }}
          edit={editTable} remove={toggleSource} disabled={disabled || destinationCatalog.loading} dirty={dirty}/>}
      </div>}
      {resume && <section className="xf-panel movement-resume" aria-label={repair ? "Repair table mapping" : "Resume remaining tables"}>
        <header><h3 ref={resumeHeading} tabIndex={-1}>
          {repair ? <>Repair mapping for <code>{objectName(repair.original.source)}</code></> : "Resume remaining tables"}
        </h3></header>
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
                onClick={event => prepareResume(event.currentTarget, true)}>Check current mapping</button>}
          </div>}
          <div className="xf-buttons">
            <button type="button" className="xf-btn" disabled={disabled} onClick={cancelResume}>{repair ? "Cancel repair" : "Cancel resume"}</button>
            <button type="button" className="xf-btn primary" disabled={disabled || !sessionsFresh || !resumeSource || !resumeDestination || !!resumeDestination.writeBlocker
              || (!!repair && (!repair.edited || !repairPair?.selected || repairCatalog.loading || !!repairCatalog.error))} onClick={event => prepareResume(event.currentTarget)}>
              {repair ? "Review repaired transfer" : "Review remaining tables"}</button>
          </div>
        </div>
      </section>}
      {connectionError && <p role="alert" className="xf-notice warn">{connectionError}</p>}
      {sessionsFresh && !routes.length && !busy && <section className="xf-notice" aria-label="No open connections"><h2>No open connections</h2>
        <p>Open the source and destination in Connections or open a local file. Then refresh the connection list here.</p>
      </section>}
      {planNotice && <p className="movement-guidance" role="status">{planNotice}</p>}
      {review && (!receipt || resume) && !dirty && <ReviewSummary review={review} current={reviewCurrent} summary={reviewSummary}/>}
      <div className="xf-buttons">
        {review && (!receipt || resume) && !setupDraft && <button className={`xf-btn${reviewCurrent && !reviewBlocked(review) ? " primary" : ""}`} type="button" disabled={disabled || !reviewCurrent || reviewBlocked(review)} onClick={() => setConfirm(true)}>
          {repair ? "Approve repaired transfer…" : resume ? "Approve resume…" : migration ? "Approve migration…" : "Approve transfer…"}
        </button>}
        {review?.setupAvailable && reviewCurrent && !migration && !resume && !receipt && !reviewBlocked(review)
          && <SaveMovementSetup disabled={disabled} save={saveSetup} replacing={loadedSetup ?? undefined}/>}
      </div>
      {busy && (resume || receipt) && <p className="xf-working" role="status">{busy}…</p>}
      {error && <section ref={failureNotice} tabIndex={-1} className="xf-notice warn movement-failure" role="alert"><p>{error}</p>
        {(awaiting || receipt?.phase === "running") && <button className="xf-btn" type="button" disabled={!!busy} onClick={() => void readReceipt(awaiting ?? receipt!.id)}>Read write receipt</button>}
      </section>}
      {review && (!receipt || resume) && !dirty && <ReviewedSteps steps={review.steps}/>}
      {resume && !dirty && review?.tables && <section className="xf-panel movement-resume-review" aria-label="Reviewed table outcomes">
        <header><h3>Reviewed table outcomes</h3></header>
        <ol className="movement-confirm-tables">{review.tables.map(({ table, matchColumns, steps }) => <li key={objectKey(table.source)}>
          <strong>{objectName(table.source)}{table.destination && ` → ${objectName(table.destination)}`}</strong>
          <small>{table.action === "skip" ? "Skipped" : writeModes[table.writeMode][0]}{matchColumns.length > 0 && ` · Key ${matchColumns.join(", ")}`}</small>
          <ReviewedSteps steps={steps}/>
        </li>)}</ol>
      </section>}
      {receipt && <TransferReceipt receipt={receipt} busy={!!busy || !!resume} kind={receiptKind} stop={stop} stopRequested={stopRequested === receipt.id}
        from={receiptSource ? endpointName(receiptSource) : recorded?.source}
        to={receiptDestination ? endpointName(receiptDestination) : recorded?.destination}
        repair={resumable && (receipt.phase === "partial" || receipt.phase === "failed") ? beginRepair : undefined}
        resume={resumable ? trigger => {
          resumeReturn.current = trigger;
          setReview(null); setResume({ id: receipt.id, request: receiptRequest!, sourceKey: "", destinationKey: "" });
        } : undefined}/>}
      {receipt?.phase === "outcome_unknown" && <DestinationVerification key={receipt.id}
        receipt={receipt} endpoints={endpoints} preferred={receiptDestination ? endpointKey(receiptDestination) : ""}
        busy={!!busy} refresh={refreshEndpoints}
        verify={endpoint => void task("Reading destination values", () => movement.verify(receipt.id, endpoint), acceptReceipt)}/>}
      {history.length > 0 && <RecentReceipts history={history} choose={openHistory} disabled={disabled}/>}
    </div></div>
    {!resume && !receipt && <div className="movement-review-bar">
      <p role="status">{busy ? `${busy}…` : nextAction}</p>
      <button ref={reviewAction} className={`xf-btn ${reviewCurrent && review && !reviewBlocked(review) ? "" : "primary"}`} type="button" disabled={disabled || !sessionsFresh || !source || !destination || !!destination.writeBlocker || !sources.length
        || (!migration && !canReviewTables)} onClick={event => prepare(event.currentTarget)}>
        {review && !setupDraft ? "Update review" : migration ? "Review migration" : "Review transfer"}
      </button>
    </div>}
    {confirm && review && <ConfirmTransfer review={review} repair={repair?.original.source} prior={receipt} endpointStatus={endpointStatus} cancel={() => setConfirm(false)} apply={start}/>}
    {replacement && <CloseReview title={replacement.title} action={replacement.action} keep="Keep current work"
      body="This replaces the current selections, mappings and review. Any unsaved changes to this plan will be lost."
      dismiss={() => { setReplacement(null); replacement.keep?.(); }} apply={() => { setReplacement(null); replacement.apply(); }}/>}
  </section>;
}
