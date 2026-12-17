import {DurationPicker} from "./ai-access-duration";
import {matchesReplacement,type Replacement} from "./ai-access-replacement";
import {PolicyControls, grantedCapabilities, previousPolicy, presetPolicy} from "./ai-permissions-editor";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type {
  McpAccessGrant, McpAccessObject, McpAccessOptions, McpAccessReview, McpAccessScope, McpClient, MovementEndpoint,
} from "../../../packages/contracts/src/index";
import { useAiAccessConnections } from "./ai-access-connections";
import { aiAccessNative } from "./ai-access-native";
import { AccessGranted, AccessTarget, AccessWarnings, ObjectAccessScope, ReviewAiAccess, accessError } from "./ai-access-review";
import { text } from "./mcp-grant-review";
import { SqlAccessOptions, starterCaps } from "./ai-access-options";
import { ServerAccess } from "./ai-access-server";
import { sqlNative, validCaps } from "./mcp-sql-native";
import { MovementEndpointPicker, movementRoutes } from "./movement-endpoint-picker";
import type { Target } from "./native";
import { endpointKey } from "./use-movement-catalog";
import "./ai-access.css";

export type SpecializedAccess = "metadata" | "catalog" | "row" | "query" | "change" | "comparison" | "sql";

const sqlEngines = new Set(["postgres", "postgresql", "mysql", "mariadb"]);

function ConfigureAiAccess({ replaceGrantId,previous, scope, client, disabled, currentTarget, canPropose, openSpecialized, reinspect, onGranted, setGrantPending, back }: {
  replaceGrantId?:string;previous?:McpAccessOptions;
  scope: McpAccessScope;
  client: McpClient;
  disabled: boolean;
  currentTarget?: Target | null;
  canPropose: boolean;
  openSpecialized: (kind: SpecializedAccess) => void;
  reinspect: () => void;
  onGranted: (grant: McpAccessGrant) => void;
  setGrantPending: (pending: boolean) => void;
  back: () => void;
}) {
  const group = useId();
  const [policy,setPolicy] = useState(()=>previous ? previousPolicy(previous,scope.capabilities.filter(c=>c!=="sql" || scope.environment.toLowerCase()!=="production" || scope.productionEnabled)) : presetPolicy("explore",scope.capabilities));
  const [selectObjects, setSelectObjects] = useState(previous ? previous.objects!==null : true);
  const [objects, setObjects] = useState<McpAccessObject[]>(previous?.objects ?? []);
  const [minutes, setMinutes] = useState(previous?.minutes ?? 15);
  const [caps, setCaps] = useState(previous?.caps ?? starterCaps);
  const [automatic, setAutomatic] = useState(previous?.automaticRelease ?? false);
  const [review, setReview] = useState<McpAccessReview>();
  const [busy, setBusy] = useState<"review" | "production" | "grant" | "">("");
  const [problem, setProblem] = useState("");
  const [uncertain, setUncertain] = useState(false);
  const current = useRef(false);
  const pending = useRef(false);
  useLayoutEffect(() => {
    current.current = true;
    return () => { current.current = false; };
  }, []);
  const choices = new Set(scope.capabilities);
  const productionOff = sqlEngines.has(scope.engine.toLowerCase()) && choices.has("sql")
    && scope.environment.toLowerCase() === "production" && !scope.productionEnabled;
  const available = scope.capabilities.filter(key=>key!=="sql" || !productionOff);
  const permissions = grantedCapabilities(policy.permissions);
  const hasSql = permissions.includes("sql");
  const canLimitObjects = permissions.includes("schema") && !hasSql && !permissions.includes("monitoring");
  const scoped = canLimitObjects && selectObjects;
  const pgContext = currentTarget?.sessionId === scope.sessionId && currentTarget.connectionId === scope.connectionId
    && currentTarget.connectionRevision === scope.connectionRevision && /^postgres(?:ql)?$/i.test(scope.engine);
  const currentChange = client.change?.scope;
  const sameChangeTarget = currentChange?.connectionId === scope.connectionId && currentChange.connectionRevision === scope.connectionRevision
    && currentChange.database === scope.database;
  const stagingContext = pgContext && scope.environment.toLowerCase() === "staging";
  const approvedExecution = canPropose || sameChangeTarget;
  const canReview = !disabled && !busy && !uncertain && !!permissions.length && (!scoped || !!objects.length) && (!hasSql || validCaps(caps));

  async function perform<T>(stage: Exclude<typeof busy, "">, action: () => Promise<T>, accept: (value: T) => void) {
    if (pending.current || !current.current) return;
    pending.current = true;
    setBusy(stage);
    setProblem("");
    if (stage === "grant") setGrantPending(true);
    try {
      const value = await action();
      if (current.current) accept(value);
    } catch (reason) {
      if (!current.current) return;
      if (stage === "grant") {
        setUncertain(true);
        setReview(undefined);
        setProblem(accessError(reason, "The desktop did not confirm the grant."));
      } else {
        setReview(undefined);
        setProblem(accessError(reason, stage === "production" ? "The desktop could not change SQL eligibility." : "The desktop could not prepare a grant review."));
      }
    } finally {
      pending.current = false;
      if (current.current) setBusy("");
      if (stage === "grant") setGrantPending(false);
    }
  }

  function prepare() {
    if (!canReview) return;
    const options: McpAccessOptions = {
      capabilities: permissions, permissions:policy.permissions, objects: scoped ? objects : null, minutes, caps, automaticRelease: hasSql && automatic,
    };
    void perform("review", () => aiAccessNative.review(scope, options,replaceGrantId), setReview);
  }

  function revise(options:McpAccessOptions) {
    if(disabled || busy || uncertain || !options.permissions)return;
    const { capabilities } = options;
    const canShareSelected = capabilities.includes("schema") && !capabilities.includes("sql") && !capabilities.includes("monitoring");
    const revised = canShareSelected && options.objects === null && selectObjects && objects.length ? { ...options, objects } : options;
    setMinutes(options.minutes);
    setAutomatic(options.automaticRelease);
    setPolicy({preset:"custom",permissions:options.permissions});
    void perform("review",()=>aiAccessNative.review(scope,revised,replaceGrantId),next=>{
      if (canShareSelected) {
        setSelectObjects(next.options.objects !== null);
        if (next.options.objects !== null) setObjects(next.options.objects);
      }
      setReview(next);
    });
  }

  if (review) return <ReviewAiAccess key={scope.id} persistent={!!client.clientKeyFingerprint && scope.engine!=="sqlite"} revise={revise} review={review} clientLabel={client.label} disabled={disabled || !!busy}
    busy={busy === "grant"} schemaOnly={()=>revise({...review.options,permissions:presetPolicy("explore",scope.capabilities).permissions,capabilities:["schema"],automaticRelease:false})} back={() => setReview(undefined)} grant={acknowledge => {
      if (!disabled) void perform("grant", () => aiAccessNative.grant(review, true, acknowledge), onGranted);
    }} />;

  return <section className="mcp-card" aria-label="Configure database access">
    <header><h2>Choose access</h2></header>
    <div className="mcp-section"><AccessTarget scope={scope}/><AccessWarnings warnings={scope.warnings}/></div>
    <PolicyControls label="Access preset" value={policy} available={available} disabled={disabled || !!busy || uncertain}
      change={next=>{setPolicy(next);setProblem("");
        if(next.preset!=="custom")setAutomatic(scope.environment.toLowerCase()!=="production" && (next.preset==="analyze" || next.preset==="develop"));
      }}/>
    {stagingContext && <div className="mcp-section"><h3>Approved execution</h3>
      <p>{approvedExecution ? "Open the separate staging cell workflow. Each change requires approval in DataStratum."
        : "Start this separate workflow by selecting a supported PostgreSQL staging cell in Table Data."}</p>
      {approvedExecution && <button type="button" disabled={disabled || !!busy || uncertain} onClick={() => openSpecialized("change")}>Review staging change</button>}
    </div>}
    {productionOff && <div className="mcp-section">
      <p>SQL access on this production connection stays disabled until you opt in. The setting lasts until DataStratum restarts or the connection changes.</p>
      <button type="button" disabled={disabled || !!busy || uncertain} onClick={() => void perform("production",
        () => sqlNative.production(scope.connectionId, scope.connectionRevision, true), reinspect)}>Enable production SQL access</button></div>}
    {permissions.includes("schema") && <fieldset className="mcp-section ai-access-options" disabled={disabled || !!busy || uncertain}><legend>Metadata scope</legend>
      {canLimitObjects ? <>
        <label className="mcp-check"><input type="radio" name={`${group}-scope`} checked={selectObjects} onChange={() => setSelectObjects(true)} />Select eligible objects</label>
        <label className="mcp-check"><input type="radio" name={`${group}-scope`} checked={!selectObjects} onChange={() => setSelectObjects(false)} />All eligible objects in this database</label>
        {selectObjects && <>
          {(permissions.includes("navigate") || permissions.includes("propose")) &&
            <p>The same selection limits navigation and object-specific proposals in this grant.</p>}
          <ObjectAccessScope scope={scope} selected={objects} select={setObjects} disabled={disabled || !!busy || uncertain}/>
        </>}</>
        : <p>All eligible objects in this database.</p>}
    </fieldset>}
    <fieldset className="mcp-section ai-access-options" disabled={disabled || !!busy || uncertain}><legend>Expiration</legend>
      <DurationPicker value={minutes} change={setMinutes} persistent={!!client.clientKeyFingerprint && scope.engine!=="sqlite"}/>
    </fieldset>
    {hasSql && <SqlAccessOptions caps={caps} setCaps={setCaps} automatic={automatic} setAutomatic={setAutomatic}
      engine={scope.engine} disabled={disabled || !!busy || uncertain}/>}
    {problem && <div className="mcp-section"><p className="mcp-notice" role="alert">{problem}</p>
      {uncertain && <p>Return to the client’s grants to check the outcome before trying again.</p>}</div>}
    <div className="mcp-actions">
      {uncertain ? <button type="button" onClick={back}>Check client grants</button>
        : <button className="mcp-primary" type="button" disabled={!canReview} onClick={prepare}>{busy === "review" ? "Preparing review…" : "Review access"}</button>}
    </div>
    {pgContext && <details className="mcp-section"><summary>More PostgreSQL grants</summary><div className="ai-access-specialized">
      {([ ["metadata", "Selected column definitions"], ["catalog", "Relationships"], ["row", "Review an exact row page"],
        ["query", "Review an estimate and editor handoff"], ["comparison", "Review a saved comparison"] ] as const).map(([kind, label]) =>
        <button key={kind} type="button" disabled={disabled || !!busy || uncertain} onClick={() => openSpecialized(kind)}>{label}</button>)}
    </div></details>}
  </section>;
}

export function AiDatabaseAccess({ replacement, client, active, target, back, openSpecialized, onGranted, canPropose = false }: {
  client: McpClient;
  replacement?:Replacement;
  active: boolean;
  target?: Target | null;
  back: () => void;
  openSpecialized: (kind: SpecializedAccess) => void;
  onGranted?: () => void;
  canPropose?: boolean;
}) {
  const title = useId();
  const heading = useRef<HTMLHeadingElement>(null);
  const access = useAiAccessConnections(active);
  const [bound, setBound] = useState<MovementEndpoint>();
  const [choosing, setChoosing] = useState(false);
  const [retry, setRetry] = useState(0);
  const [inspection, setInspection] = useState<{ token: string; scope?: McpAccessScope; error?: string }>();
  const [grantPending, setGrantPending] = useState(false);
  const [multiple, setMultiple] = useState(replacement?.kind==="set");
  const [serverGranted, setServerGranted] = useState(false);
  const [receipt, setReceipt] = useState<McpAccessGrant>();
  const hasSession = !!bound && access.endpoints.some(endpoint => endpointKey(endpoint) === endpointKey(bound));
  const disconnected = !!bound && !choosing && access.current && !hasSession;
  const selected = choosing || disconnected ? undefined : bound;
  const sessionId = selected?.id.sessionId;
  const workspaceId = selected?.id.workspaceId;
  const token = JSON.stringify([client.id, workspaceId, sessionId, retry]);
  const scope = inspection?.token === token ? inspection.scope : undefined;
  const inspectError = inspection?.token === token ? inspection.error : undefined;
  const canUse = active && client.connected && !access.connections?.disconnecting;
  useEffect(() => { heading.current?.focus(); }, []);
  useEffect(() => {
    if (!active || !client.connected || !workspaceId || !sessionId) return;
    let observing = true;
    void aiAccessNative.inspect(client.id, { workspaceId, sessionId }).then(result => {
      if (observing) setInspection({ token, scope: result });
    }, reason => {
      if (observing) setInspection({ token, error: accessError(reason, "The desktop could not verify the database role and access capabilities.") });
    });
    return () => { observing = false; };
  }, [active, client.connected, client.id, sessionId, workspaceId, token]);

  function reset(next: boolean) {
    setReceipt(undefined);
    setInspection(undefined);
    setBound(undefined);
    setChoosing(false);
    setMultiple(next);
  }

  return <div className="mcp-scroll"><section className="mcp-layout ai-access-layout" aria-labelledby={title}>
    <div className="ai-access-title"><h1 id={title} tabIndex={-1} ref={heading}>Share database access</h1>
      {!receipt && !serverGranted && <button type="button" disabled={grantPending} onClick={back}>Back to client</button>}</div>
    {replacement && !receipt && !serverGranted && <p role="status">Current permissions stay active until you approve the replacement. Select {replacement.kind==="set" ? text(replacement.set.server.connectionName) : text(replacement.grant.scope.connectionName)+" / "+text(replacement.grant.scope.database)} to review replacement permissions.</p>}
    {!replacement && !receipt && !serverGranted && <fieldset className="ai-access-mode" aria-label="Sharing method" disabled={grantPending}>
      <label><input type="radio" name={title} checked={!multiple} onChange={() => reset(false)}/>One database</label>
      <label><input type="radio" name={title} checked={multiple} onChange={() => reset(true)}/>Multiple databases</label>
    </fieldset>}
    {multiple ? <ServerAccess replacement={replacement?.kind==="set" ? replacement : undefined} finished={setServerGranted} client={client} connections={access.connections} disabled={!canUse}
      setGrantPending={setGrantPending} next={onGranted} back={back}/> : !receipt ? <>
      <section className="mcp-card" aria-label="Database to share">
        <header><h2>Database to share</h2><p>Choose the database <bdi>{text(client.label)}</bdi> will access.</p></header>
        <div className="mcp-section ai-access-connection">
          {!!access.connections?.saved?.length && <p>Choosing a saved connection opens it in this window.</p>}
          <MovementEndpointPicker routes={movementRoutes(access.endpoints, access.connections)} connections={access.connections} bound={bound}
            begin={() => { setChoosing(true); setInspection(undefined); }}
            accept={endpoint => { access.remember(endpoint); setBound(endpoint); setChoosing(false); setRetry(previous => previous + 1); }} disabled={!canUse || grantPending}/>
          {access.connections?.more && <button type="button" disabled={!canUse || grantPending || access.connections.loading}
            onClick={access.connections.more}>Load more saved connections</button>}
          {access.connections?.create && <button type="button" disabled={!canUse || grantPending || access.connections.atLimit}
            onClick={access.connections.create}>New connection…</button>}
          {!client.connected && <p role="status">Connect the paired client before granting database access.</p>}
          {disconnected && <p className="mcp-notice" role="status">The selected database disconnected. Choose a database and review access again.</p>}
          {access.error && <p className="mcp-notice" role="alert">{access.error} <button type="button" disabled={!canUse || grantPending} onClick={access.refresh}>Retry</button></p>}
          {inspectError && <p className="mcp-notice" role="alert">{inspectError} <button type="button" disabled={!canUse || grantPending} onClick={() => setRetry(previous => previous + 1)}>Check database access</button></p>}
          {selected && !scope && !inspectError && client.connected && <p role="status">Checking the database role…</p>}
        </div>
      </section>
      {scope && selected && replacement?.kind==="database" && (!matchesReplacement(replacement.grant.scope,scope) || scope.database!==replacement.grant.scope.database) ?
        <p role="status">Choose the original database and connection revision to replace this grant.</p> :
        scope && selected && <ConfigureAiAccess replaceGrantId={replacement?.kind==="database" ? replacement.grant.id : undefined} previous={replacement?.kind==="database" ? replacement.grant.options : undefined} key={scope.id} scope={scope} client={client} disabled={!canUse || !access.current}
        currentTarget={target} canPropose={canPropose} openSpecialized={openSpecialized} reinspect={() => setRetry(previous => previous + 1)}
        onGranted={setReceipt} setGrantPending={setGrantPending} back={back}/>}
    </> : <AccessGranted grant={receipt} clientLabel={client.label} next={onGranted} back={back} another={replacement ? undefined : () => {
      reset(false);
      heading.current?.focus();
    }}/>}
  </section></div>;
}
