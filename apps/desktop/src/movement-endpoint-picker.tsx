import { useLayoutEffect, useRef, useState } from "react";
import type { ConnectionDiscoveryPage, MovementEndpoint, ProfileSummary } from "../../../packages/contracts/src/index";
import type { DatabaseSource } from "./explorer";
import { discoverNames } from "./explorer-native";
import { useFileLabel } from "./file-labels";
import { movement } from "./data-movement-native";
import { engineLabels, profileEngine, savedConnectionIssue } from "./profiles";
import { nativeMessage } from "./sql-native";
import { endpointKey } from "./use-movement-catalog";

export type MovementConnections = {
  sessions: string;
  disconnecting: boolean;
  active: boolean;
  saved?: ProfileSummary[];
  live?: (DatabaseSource & { root: boolean })[];
  atLimit?: boolean;
  more?: () => void;
  loading?: boolean;
  connect?: (profile: ProfileSummary) => Promise<DatabaseSource>;
  open?: (server: DatabaseSource, database: string) => Promise<DatabaseSource>;
  current?: (source: DatabaseSource) => boolean;
  edit?: (profile: ProfileSummary, message: string) => void;
  create?: () => void;
};

export const movementEngineLabels = {
  postgres: "PostgreSQL", mysql: "MySQL", mariadb: "MariaDB", sqlite: "SQLite", duckdb: "DuckDB",
  parquet: "Parquet", sqlserver: "SQL Server", mongodb: "MongoDB", redis: "Redis", valkey: "Valkey",
} satisfies Record<MovementEndpoint["engine"], string>;

const sessionKey = ({ workspace, target }: DatabaseSource) => JSON.stringify([workspace, target.sessionId]);
const profileKey = (id: string) => `profile:${id}`;
const launcherKey = (key: string) => `live:${key}`;

export function movementObjectKind(engine?: string) {
  switch (engine?.toLowerCase()) {
    case "mongodb": return "collection";
    case "redis": case "valkey": return "keyspace";
    default: return "table";
  }
}

type Route = {
  key: string;
  label: string;
  engine: string;
  environment: string;
  profile?: ProfileSummary;
  server?: DatabaseSource;
  live: DatabaseSource[];
  endpoints: MovementEndpoint[];
};

const productionRoute = (route: Route) => route.environment.toLowerCase() === "production";
const environmentName = (value: string) => value.charAt(0).toUpperCase() + value.slice(1);

/** Name local files by their window label, so a temporary sample never shows its storage path. */
export function useMovementRoutes(endpoints: MovementEndpoint[], connections: MovementConnections | undefined) {
  const fileLabel = useFileLabel();
  return movementRoutes(endpoints, connections, endpoint => fileLabel(endpoint.id.workspaceId, endpoint.id.sessionId, endpoint.name));
}

export function movementRoutes(endpoints: MovementEndpoint[], connections: MovementConnections | undefined,
  endpointLabel: (endpoint: MovementEndpoint) => string = endpoint => endpoint.name) {
  const routes = new Map<string, Route>();
  const liveRoutes = new Map<string, Route>();
  for (const profile of connections?.saved ?? []) {
    const engine = profileEngine(profile.fields);
    const key = profileKey(profile.id);
    routes.set(key, { key, label: `${profile.fields.name} · ${engineLabels[engine]}`, engine, environment: profile.fields.environment, profile, live: [], endpoints: [] });
  }
  for (const live of connections?.live ?? []) {
    const { target } = live;
    const key = target.environmentLaunched ? launcherKey(sessionKey(live)) : profileKey(target.connectionId);
    const route = routes.get(key) ?? { key, label: `${target.connectionName} · ${target.engine}`, engine: target.engine, environment: target.environment, live: [], endpoints: [] };
    if (live.root) route.server = live;
    route.live.push(live);
    liveRoutes.set(sessionKey(live), route);
    routes.set(key, route);
  }
  for (const endpoint of endpoints) {
    if (!endpoint.database) continue;
    const route = liveRoutes.get(endpointKey(endpoint));
    if (route) { route.endpoints.push(endpoint); continue; }
    const key = launcherKey(endpointKey(endpoint));
    routes.set(key, { key, label: `${endpointLabel(endpoint)} · ${movementEngineLabels[endpoint.engine]}`, engine: endpoint.engine,
      environment: endpoint.environment, live: [], endpoints: [endpoint] });
  }
  return [...routes.values()];
}

type Choice = { connection: string; database: string; serverSession?: string };
type Discovery = { serverKey: string; page: ConnectionDiscoveryPage; loading: boolean; error: string };
const emptyPage: ConnectionDiscoveryPage = { names: [], next: null, limited: false, message: null };

function connectionFailure(reason: unknown, fallback: string) {
  const diagnostic = reason && typeof reason === "object" && "message" in reason ? reason : null;
  const message = nativeMessage(diagnostic?.message ?? reason, fallback);
  const status = diagnostic && "status" in diagnostic && typeof diagnostic.status === "string" ? diagnostic.status : undefined;
  return { message, edit: !!savedConnectionIssue(message, status) };
}

export function MovementEndpointPicker({ side, routes, connections, bound, begin, accept, disabled, sourceKind }: {
  side?: "Source" | "Destination";
  routes: Route[];
  connections?: MovementConnections;
  bound: MovementEndpoint | undefined;
  begin: () => void;
  accept: (endpoint: MovementEndpoint) => void;
  disabled: boolean;
  sourceKind?: ReturnType<typeof movementObjectKind>;
}) {
  const boundKey = bound && endpointKey(bound);
  const knownRoute = routes.find(route => route.endpoints.some(endpoint => endpointKey(endpoint) === boundKey));
  const previous = useRef<{ key: string; route: Route }>(undefined);
  if (knownRoute && boundKey) previous.current = { key: boundKey, route: knownRoute };
  const boundRoute = knownRoute ?? (previous.current?.key === boundKey ? previous.current?.route : undefined);
  const [draft, setDraft] = useState<{ binding?: string; choice: Choice }>();
  const choice = draft && draft.binding === boundKey ? draft.choice : {
    connection: boundRoute?.key ?? "", database: knownRoute ? bound?.database ?? "" : "",
  };
  const route = routes.find(value => value.key === choice.connection);
  const server = route?.server;
  const discoverable = server && !server.target.environmentLaunched ? server : undefined;
  const serverKey = discoverable && sessionKey(discoverable);
  const databaseValue = choice.serverSession && choice.serverSession !== serverKey ? "" : choice.database;
  const [discovery, setDiscovery] = useState<Discovery>();
  const page = discovery && discovery.serverKey === serverKey ? discovery.page : emptyPage;
  const [request, setRequest] = useState<{ serverKey: string; after: string | null }>();
  const [pending, setPending] = useState<"connection" | "database" | "">("");
  const [problem, setProblem] = useState<{ message: string; edit: boolean; level: "connection" | "database" }>();
  const [manual, setManual] = useState(false);
  const [manualName, setManualName] = useState("");
  const ticket = useRef(0);
  const current = useRef({ server: discoverable, connections, begin, accept });
  current.current = { server: discoverable, connections, begin, accept };
  const databases = [...new Set([
    ...(route?.live.map(entry => entry.target.database) ?? []), ...(route?.endpoints.map(endpoint => endpoint.database) ?? []), ...page.names,
    databaseValue,
  ].filter(Boolean))];
  const discoveryPending = !!serverKey && (discovery?.serverKey !== serverKey || discovery.loading);
  const discoveryError = discovery?.serverKey === serverKey ? discovery?.error : undefined;
  const error = problem?.message ?? discoveryError;

  useLayoutEffect(() => () => { ticket.current++; }, [boundKey]);

  useLayoutEffect(() => {
    const active = current.current.server;
    if (!serverKey || !active) return;
    const after = request?.serverKey === serverKey ? request.after : null;
    let observing = true;
    setDiscovery(old => ({ serverKey, page: after && old?.serverKey === serverKey ? old.page : emptyPage, loading: true, error: "" }));
    void discoverNames("databases", active.workspace, active.target, after).then(result => {
      if (!observing || !current.current.connections?.current?.(active)) return;
      setDiscovery(old => ({
        serverKey, loading: false, error: "", page: { ...result, names: after ? [...old?.page.names ?? [], ...result.names] : result.names },
      }));
    }, reason => {
      if (!observing || !current.current.connections?.current?.(active)) return;
      setDiscovery(old => ({ serverKey, page: old?.serverKey === serverKey ? old.page : emptyPage, loading: false,
        error: connectionFailure(reason, "The server could not list its databases.").message }));
    });
    return () => { observing = false; };
  }, [serverKey, request]);

  async function chooseConnection(key: string) {
    const intent = ++ticket.current;
    current.current.begin();
    setDraft({ binding: boundKey, choice: { connection: key, database: "" } });
    setManual(false);
    setManualName("");
    setRequest(undefined);
    setProblem(undefined);
    setPending("");
    const selected = routes.find(item => item.key === key);
    // Kept database sessions are usable without their server. Choosing them
    // never signs the server in again; only a route with nothing open connects.
    if (!selected || selected.server || selected.live.length || !selected.profile || !connections?.connect) return;
    setPending("connection");
    try {
      await connections.connect(selected.profile);
    } catch (reason) {
      if (ticket.current === intent) setProblem({ ...connectionFailure(reason, "Could not connect to the saved profile."), level: "connection" });
    } finally {
      if (ticket.current === intent) setPending("");
    }
  }

  async function chooseDatabase(database: string) {
    const intent = ++ticket.current;
    current.current.begin();
    setDraft({ binding: boundKey, choice: { connection: choice.connection, database, serverSession: serverKey } });
    setProblem(undefined);
    setManual(false);
    setPending("");
    if (!database || !route) return;
    const held = route.endpoints.find(endpoint => endpoint.database === database);
    const live = route.live.find(entry => entry.target.database === database);
    if (held && (!live || connections?.current?.(live))) {
      current.current.accept(held);
      setDraft(undefined);
      return;
    }
    if (!connections?.open || !connections.current || !live && !server) return;
    setPending("database");
    try {
      const target = live ?? await connections.open(server!, database);
      if (ticket.current !== intent) return;
      const exact = (await movement.endpoints()).find(endpoint => endpointKey(endpoint) === sessionKey(target) && endpoint.database === database);
      if (ticket.current !== intent) return;
      if (!exact || !connections.current(target)) throw "The selected database session is no longer available.";
      current.current.accept(exact);
      setDraft(undefined);
    } catch (reason) {
      if (ticket.current === intent) setProblem({ ...connectionFailure(reason, "The server could not open this database."), level: "database" });
    } finally {
      if (ticket.current === intent) setPending("");
    }
  }

  const blocker = (option: Route) => side === "Destination" && (
    sourceKind && movementObjectKind(option.engine) !== sourceKind ? "Different data model"
      : !option.server && option.endpoints.length === 1 ? option.endpoints[0].writeBlocker : null
  );
  const namesAvailable = !!server || !!route?.live.length || !!route?.endpoints.length;
  const selectedRoute = route ?? boundRoute;
  const options = (items: Route[]) => items.map(option => {
    const reason = blocker(option)
      || (connections?.atLimit && !option.server && !option.live.length && option.profile ? "Session limit reached" : "");
    const ambiguous = items.some(candidate => candidate !== option && candidate.label === option.label);
    return <option key={option.key} value={option.key} disabled={!!reason}>
      {option.label}{ambiguous ? ` · ${environmentName(option.environment)}` : ""}{reason ? ` — ${reason}` : ""}
    </option>;
  });
  const productionRoutes = routes.filter(productionRoute);
  return <>
    <div className="movement-endpoint-fields">
      <label>Connection
        <select aria-label={side ? `${side} connection` : undefined} value={choice.connection} disabled={disabled}
          onChange={event => void chooseConnection(event.currentTarget.value)}>
          <option value="">Choose a connection</option>
          {choice.connection && !route && <option value={choice.connection} disabled>{boundRoute?.label ?? "Connection unavailable"}</option>}
          {options(routes.filter(option => !productionRoute(option)))}
          {productionRoutes.length > 0 && <optgroup label="Production">{options(productionRoutes)}</optgroup>}
        </select>
        {selectedRoute && <small className="movement-environment" data-production={productionRoute(selectedRoute)}>
          {environmentName(selectedRoute.environment)}{side === "Destination" && productionRoute(selectedRoute) && " · Writes go to production"}</small>}
      </label>
      <label>Database
        <select aria-label={side ? `${side} database` : undefined} value={databaseValue} disabled={disabled || !namesAvailable}
          onChange={event => void chooseDatabase(event.currentTarget.value)}>
          <option value="">Choose a database</option>
          {databases.map(name => {
            const reason = side === "Destination" && route?.endpoints.find(endpoint => endpoint.database === name)?.writeBlocker;
            return <option key={name} value={name} disabled={!!reason}>{name}{reason ? ` — ${reason}` : ""}</option>;
          })}
        </select>
      </label>
    </div>
    <div className="movement-endpoint-feedback">
      {connections?.atLimit && routes.some(candidate => candidate.profile && !candidate.server) &&
        <p>Disconnect a session in this window to open another connection.</p>}
      {pending === "connection" && <p role="status">Opening connection…</p>}
      {pending === "database" && <p role="status">Opening database…</p>}
      {discoveryPending && <p role="status">Listing databases…</p>}
      {page.message && <p role="status">{page.message}</p>}
      {page.limited && !page.message && <p role="status">The server limited database discovery.</p>}
      {error && <p role="alert">{error}</p>}
      {problem?.level === "database" && databaseValue && <button className="xf-btn" type="button" disabled={disabled || !!pending || !namesAvailable}
        onClick={() => void chooseDatabase(databaseValue)}>Retry database</button>}
      {!server && route?.profile && !pending && <button className="xf-btn" type="button" disabled={disabled || connections?.atLimit}
        onClick={() => void chooseConnection(route.key)}>{problem ? "Retry connection" : "Reconnect"}</button>}
      {problem?.edit && route?.profile && <button className="xf-btn" type="button" disabled={disabled}
        onClick={() => connections?.edit?.(route.profile!, problem.message)}>Edit profile…</button>}
      {discoveryError && <button className="xf-btn" type="button" disabled={disabled || discoveryPending}
        onClick={() => serverKey && setRequest({ serverKey, after: null })}>Retry database list</button>}
      {page.next && <button className="xf-btn" type="button" disabled={disabled || discoveryPending}
        onClick={() => serverKey && setRequest({ serverKey, after: page.next })}>More databases</button>}
      {discoverable && !manual && <button className="xf-btn" type="button" disabled={disabled}
        onClick={() => setManual(true)}>Enter database name…</button>}
      {discoverable && manual && <form className="movement-manual-database" onSubmit={event => {
        event.preventDefault();
        if (manualName) void chooseDatabase(manualName);
      }}>
        <label>Database name<input aria-label={side ? `${side} database name` : undefined} value={manualName} maxLength={256} required autoFocus disabled={disabled}
          onChange={event => setManualName(event.currentTarget.value)} /></label>
        <button className="xf-btn" type="submit" disabled={disabled || !manualName}>Use database</button>
      </form>}
    </div>
  </>;
}
