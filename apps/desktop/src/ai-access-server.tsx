import {matchesReplacement,type Replacement} from "./ai-access-replacement";
import { useLayoutEffect, useRef, useState } from "react";
import type { McpClient, McpSetGrant, McpSetReview, McpSetScope, McpSetSelection } from "../../../packages/contracts/src/index";
import { accessSetNative } from "./ai-access-native";
import { accessError } from "./ai-access-review";
import { DatabaseSelection } from "./ai-access-selection";
import { ServerGrantReview, ServerReceipt } from "./ai-access-server-review";
import type { DatabaseSource } from "./explorer";
import { text } from "./mcp-grant-review";
import { sqlNative } from "./mcp-sql-native";
import { movementRoutes, type MovementConnections } from "./movement-endpoint-picker";

type Server = { source: DatabaseSource; scope: McpSetScope };

// The desktop rotates the scope ID on each inspection. Preserve the draft
// only while the assistant, connection, session and authority still match.
function authority({ server: s }: McpSetScope) {
  return JSON.stringify([s.clientId, s.workspaceId, s.sessionId, s.connectionId, s.connectionRevision,
    s.engine, s.database, s.environment, s.role, s.productionEnabled, [...s.capabilities].sort()]);
}

export function ServerAccess({ replacement, client, connections, disabled, setGrantPending, back, next, finished }: {
  replacement?:Extract<Replacement,{kind:"set"}>;
  client: McpClient;
  connections?: MovementConnections;
  disabled: boolean;
  setGrantPending: (pending: boolean) => void;
  back: () => void;
  next?: () => void;
  finished: (value: boolean) => void;
}) {
  const routes = movementRoutes([], connections).filter(route => route.profile || route.server && !route.server.target.environmentLaunched);
  const [choice, setChoice] = useState("");
  const [server, setServer] = useState<Server>();
  const [review, setReview] = useState<McpSetReview>();
  const [receipt, setReceipt] = useState<McpSetGrant>();
  const [refreshError, setRefreshError] = useState("");
  const [problem, setProblem] = useState("");
  const [uncertain, setUncertain] = useState(false);
  const [busy, setBusy] = useState<"inspect" | "review" | "grant" | "">("");
  const ticket = useRef(0);
  const submitting = useRef(false);
  const picker = useRef<HTMLSelectElement>(null);
  const selected = routes.find(route => route.key === choice);
  const current = !!server && !!selected && !!connections?.current?.(server.source)
    && (!selected?.profile || selected.profile.revision === server.scope.server.connectionRevision);
  const blocked = disabled || !!busy || !current || !!refreshError;
  useLayoutEffect(() => () => { ++ticket.current; }, []);
  useLayoutEffect(() => {
    if (!server || current || busy || receipt || uncertain) return;
    setReview(undefined);
    setRefreshError("The selected connection changed or disconnected. Previous choices were cleared.");
  }, [server, current, busy, receipt, uncertain]);

  async function inspect(key: string, enableProduction = false) {
    const route = routes.find(candidate => candidate.key === key);
    const request = ++ticket.current;
    const refresh = key === choice && current && !enableProduction ? server : undefined;
    setChoice(key);
    setRefreshError("");
    setProblem("");
    if (!refresh) setServer(undefined);
    setReview(undefined);
    setBusy("");
    if (!route) return;
    setBusy("inspect");
    try {
      if (enableProduction && current && server) {
        const { connectionId, connectionRevision } = server.scope.server;
        await sqlNative.production(connectionId, connectionRevision, true);
        if (request !== ticket.current) return;
      }
      const source = route.profile ? await connections?.connect?.(route.profile) : route.server;
      if (request !== ticket.current) return;
      if (!source || source.target.environmentLaunched || !connections?.current?.(source)) throw Error("This saved connection is unavailable.");
      const scope = await accessSetNative.inspect(client.id, { workspaceId: source.workspace, sessionId: source.target.sessionId },replacement?.set.id);
      if (request !== ticket.current) return;
      if (scope.server.connectionId !== source.target.connectionId || scope.server.connectionRevision !== source.target.connectionRevision
        || !connections?.current?.(source)) throw Error("The saved connection changed. Choose it again.");
      if (refresh && authority(refresh.scope) !== authority(scope)) {
        setServer(undefined);
        throw Error("The connection or its permissions changed. Your previous choices were cleared. Retry the connection to start again.");
      }
      if(replacement && !matchesReplacement(replacement.set.server,scope.server))throw Error("Choose the original server and connection revision to replace this set.");
      setServer({ source, scope });
    } catch (reason) {
      if (request === ticket.current) {
        const diagnostic = reason && typeof reason === "object" && "message" in reason ? reason.message : reason;
        const message = accessError(diagnostic, "Could not list databases for this connection.");
        if (refresh) setRefreshError(message); else setProblem(message);
      }
    } finally {
      if (request === ticket.current) setBusy("");
    }
  }

  async function prepare(selection: McpSetSelection) {
    if (!server || blocked) return;
    const request = ++ticket.current;
    setBusy("review");
    setProblem("");
    try {
      const result = await accessSetNative.review(server.scope, selection,replacement?.set.id);
      if (request === ticket.current && connections?.current?.(server.source)) setReview(result);
    } catch (reason) {
      if (request === ticket.current) setProblem(accessError(reason, "Could not prepare the database review. Check access for each selected database."));
    } finally {
      if (request === ticket.current) setBusy("");
    }
  }

  async function grant(write: boolean, future: boolean) {
    if (!review || blocked || submitting.current || uncertain) return;
    submitting.current = true;
    setGrantPending(true);
    setBusy("grant");
    setProblem("");
    const request = ++ticket.current;
    try {
      const result = await accessSetNative.grant(review, true, write, future);
      if (request === ticket.current) {
        setReceipt(result);
        finished(true);
      }
    } catch (reason) {
      if (request !== ticket.current) return;
      setUncertain(true);
      setProblem(accessError(reason, "DataStratum could not confirm this grant."));
    } finally {
      submitting.current = false;
      if (request === ticket.current) {
        setGrantPending(false);
        setBusy("");
      }
    }
  }

  if (review && receipt && server) return <ServerReceipt scope={server.scope} review={review} receipt={receipt} label={client.label} next={next} back={back}
    another={replacement ? undefined : () => {
      setReceipt(undefined);
      finished(false);
      void inspect("");
      requestAnimationFrame(() => picker.current?.focus());
    }}/>;

  return <>
    <div hidden={!!review} className="ai-server-config">
      <section className="mcp-card" aria-label="Server to share">
        <header><h2>Share databases on one connection</h2>
          <p>Choose a saved connection for <bdi>{text(client.label)}</bdi>. DataStratum opens it to list databases. You can add another connection after approval.</p></header>
        <div className="mcp-section">
          <div className="ai-server-picker">
            <label>Connection<select ref={picker} value={choice} disabled={disabled || busy === "review"}
              onChange={event => void inspect(event.currentTarget.value)}>
              <option value="">Choose a connection</option>
              {choice && !selected && <option value={choice} disabled>Connection unavailable</option>}
              {routes.map(route => <option key={route.key} value={route.key} disabled={connections?.atLimit && !route.server}>{text(route.label)}</option>)}
            </select></label>
            {choice && <button type="button" disabled={disabled || !!busy || !selected} onClick={() => void inspect(choice)}>
              {server ? "Refresh databases" : "Retry connection"}</button>}
            {connections?.more && <button type="button" disabled={disabled || connections.loading || !!busy}
              onClick={connections.more}>Load more saved connections</button>}
            {connections?.create && <button type="button" disabled={disabled || connections.atLimit || !!busy} onClick={connections.create}>New connection…</button>}
          </div>
          {connections?.atLimit && <p>Disconnect a session to open another connection.</p>}
          {!routes.length && !connections?.loading && <p>Save a server connection to share multiple databases. For SQLite files choose One database.</p>}
          {busy === "inspect" && <p role="status">Listing databases…</p>}
          {!server && problem && <p role="alert" className="mcp-notice">{problem}</p>}
          {refreshError && <p role="alert" className="mcp-notice">{refreshError} Reload the database list before reviewing access.</p>}
        </div>
      </section>
      {server && current && <DatabaseSelection persistent={!!client.clientKeyFingerprint} replacement={replacement} key={authority(server.scope)} scope={server.scope} disabled={blocked}
        enableProduction={() => void inspect(choice, true)} prepare={prepare} loading={busy === "review"}
        problem={problem} clearProblem={() => setProblem("")}/>}
    </div>
    {review && server && <ServerGrantReview review={review} scope={server.scope} label={client.label}
      disabled={blocked || uncertain} busy={busy === "grant"} uncertain={uncertain}
      problem={problem || (!current ? "The connection changed. Refresh the database list before reviewing access again." : "")}
      grant={grant} edit={() => {
        setProblem("");
        setReview(undefined);
        requestAnimationFrame(() => picker.current?.focus());
      }}/>}
  </>;
}
