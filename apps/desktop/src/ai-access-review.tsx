import {DurationPicker,expiryLabel} from "./ai-access-duration";
import {grantedCapabilities,PolicySummary} from "./ai-permissions-editor";
import { useEffect, useId, useRef, useState } from "react";
import type { McpAccessGrant, McpAccessOptions, McpPermission, RestrictedIdentity, McpAccessObject, McpAccessReview, McpAccessScope } from "../../../packages/contracts/src/index";
import { ACCESS_MAX_OBJECTS, accessObjectKey, accessObjectLabel, aiAccessNative, type AccessCapability } from "./ai-access-native";
import { text } from "./mcp-grant-review";
import { kib } from "./mcp-sql-native";
import { engineLabels } from "./profiles";
import { nativeMessage } from "./sql-native";

export const capabilityLabels = {
  schema: "Schema and statistics",
  sql: "Read-only SQL",
  monitoring: "Server monitoring",
  navigate: "Open authorized work in DataStratum",
  propose: "Propose changes for review",
} satisfies Record<AccessCapability, string>;

const accessEngineLabels = { ...engineLabels, postgres: engineLabels.postgresql, sqlite: "SQLite" };

export function accessError(reason: unknown, fallback: string) {
  return text(nativeMessage(reason instanceof Error ? reason.message : reason, fallback));
}

function ObjectIdentity({ object }: { object: McpAccessObject }) {
  return <span className="ai-access-object-identity"><code><bdi dir="ltr">{accessObjectLabel(object)}</bdi></code><small>{text(object.kind)}</small></span>;
}

export function ObjectAccessScope({ scope, selected, select, disabled }: {
  scope: McpAccessScope;
  selected: McpAccessObject[];
  select: (objects: McpAccessObject[]) => void;
  disabled: boolean;
}) {
  const [objects, setObjects] = useState<McpAccessObject[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [search, setSearch] = useState("");
  const [page, setPage] = useState<{ after: string | null }>({ after: null });
  useEffect(() => {
    let observing = true;
    setLoading(true);
    setError("");
    void aiAccessNative.objects(scope, page.after).then(result => {
      if (!observing) return;
      setObjects(previous => [...new Map([...(page.after ? previous : []), ...result.objects].map(object => [accessObjectKey(object), object])).values()]);
      setNext(result.next);
    }, reason => {
      if (observing) setError(accessError(reason, "The role's available objects could not be listed."));
    }).finally(() => { if (observing) setLoading(false); });
    return () => { observing = false; };
  }, [scope, page]);
  const selectedIds = new Set(selected.map(accessObjectKey));
  const query = search.trim().toLocaleLowerCase();
  const results = objects.filter(object => accessObjectLabel(object).toLocaleLowerCase().includes(query)
    || [object.namespace, object.name].filter(Boolean).join(".").toLocaleLowerCase().includes(query));
  return <div className="ai-access-objects">
    <label>Filter listed objects<input type="text" value={search} onChange={event => setSearch(event.currentTarget.value)} /></label>
    <p>{selected.length} of {ACCESS_MAX_OBJECTS} objects selected</p>
    <div className="ai-access-object-list" aria-label="Objects available to this role">
      {results.map(object => {
        const key = accessObjectKey(object);
        const checked = selectedIds.has(key);
        return <label key={key} className="mcp-check"><input type="checkbox" checked={checked}
          disabled={disabled || !checked && selected.length >= ACCESS_MAX_OBJECTS}
          onChange={() => select(checked ? selected.filter(value => accessObjectKey(value) !== key) : [...selected, object])} />
          <ObjectIdentity object={object}/></label>;
      })}
    </div>
    {!loading && !error && !results.length && <p>{objects.length ? "No listed objects match the filter." : "This role cannot list any eligible objects."}</p>}
    {loading && <p role="status">Listing objects…</p>}
    {error && <p className="mcp-notice" role="alert">{error}</p>}
    {error ? <button type="button" disabled={disabled || loading} onClick={() => setPage({ after: page.after })}>Retry object list</button>
      : next && <button type="button" disabled={disabled || loading} onClick={() => setPage({ after: next })}>More objects</button>}
  </div>;
}

export function engineName(value: string) {
  const engine = value.toLowerCase();
  return Object.hasOwn(accessEngineLabels, engine) ? accessEngineLabels[engine as keyof typeof accessEngineLabels] : text(value);
}

export function AccessTarget({ scope }: { scope: McpAccessScope }) {
  const engine = scope.engine.toLowerCase();
  const sqlite = engine === "sqlite";
  const label = engineName(engine);
  return <dl className="ai-access-facts">
    <div><dt>{sqlite ? "File" : "Connection"}</dt><dd><bdi>{text(scope.connectionName)}</bdi></dd></div>
    <div><dt>{sqlite ? "Schema" : "Database"}</dt><dd><bdi>{text(scope.database)}</bdi></dd></div>
    <div><dt>Engine</dt><dd>{label}</dd></div>
    <div><dt>Environment</dt><dd>{text(scope.environment)}</dd></div>
    <div><dt>{sqlite ? "File access" : "Database role"}</dt><dd><code>{text(scope.role)}</code></dd></div>
    {!sqlite && <div><dt>Connection revision</dt><dd>{scope.connectionRevision}</dd></div>}
  </dl>;
}

export function AccessWarnings({ warnings }: { warnings: string[] }) {
  return !!warnings.length && <ul className="ai-access-warnings" aria-label="Access limits and warnings">
    {[...new Set(warnings)].map(warning => <li key={warning}>{text(warning)}</li>)}
  </ul>;
}

export function restrictedSql(identity: RestrictedIdentity) {
  return identity.canWrite || identity.superuser || identity.readsOtherSessions || identity.assumableRoles.length > 0;
}

export function SqlDatabaseBoundary({ engine, identity }: { engine: string; identity?: RestrictedIdentity }) {
  if (/^sqlite\b/i.test(engine)) return <p>DataStratum reads the main schema through a dedicated read-only handle to the selected SQLite file.</p>;
  if (identity && restrictedSql(identity)) return <>
    <p>DataStratum limits this login to SELECT on ordinary application tables in the reviewed database. Views, system objects and arbitrary functions are excluded. Use a dedicated read-only login to limit which tables the assistant can read.</p>
    {/* PostgreSQL runs table owners' code while planning; see ADR 0021. */}
    {/^postgres(?:ql)?\b/i.test(engine) && <p>The owner of a table or its schema can run code with this login's rights while a query is planned. For administrator logins and logins with server file rights, DataStratum reads only tables that no ordinary user controls; a login with fewer rights is safer.</p>}
  </>;
  if (/^(mysql|mariadb)\b/i.test(engine)) return <p>{identity ? "The selected database is the SQL default. Read-only SQL can also reach other databases this login can read." : "A regular read-only login can read other databases it can access. For privileged logins, DataStratum limits SQL to ordinary application tables in the reviewed database."}</p>;
  if (/^postgres(?:ql)?\b/i.test(engine)) return <p>{identity ? "Read-only SQL can read objects in the selected PostgreSQL database that this login can access, including other schemas." : "SQL stays within the selected PostgreSQL database. For privileged logins, DataStratum limits queries to ordinary application tables."}</p>;
  return null;
}

export function SqlReleasePolicy({ automatic }: { automatic: boolean }) {
  return <p>{automatic ? "The client receives bounded SQL results automatically, without a desktop review." : "DataStratum asks before sending each SQL result."}</p>;
}

export function MetadataScope({ options, scope }: Pick<McpAccessGrant, "options" | "scope">) {
  if (!options.capabilities.includes("schema") && !options.objects) return null;
  return <>
    <h3>{options.capabilities.includes("schema") ? "Metadata scope" : "Object scope"}</h3>
    {options.objects ? <details><summary>{options.objects.length} selected objects</summary><ul>{options.objects.map(object => <li key={accessObjectKey(object)}><ObjectIdentity object={object}/></li>)}</ul></details>
      : <p>All eligible objects in <bdi>{text(scope.database)}</bdi>. Live metadata can include newly visible objects.</p>}
  </>;
}

export function ReviewAiAccess({ review, clientLabel, disabled, busy, back, persistent, revise, schemaOnly, grant }: {
  review: McpAccessReview;
  clientLabel: string;
  disabled: boolean;
  busy: boolean;
  back: () => void;
  persistent: boolean;
  revise: (options:McpAccessOptions) => void;
  schemaOnly: () => void;
  grant: (acknowledgeWrite: boolean) => void;
}) {
  const title=useId(), heading=useRef<HTMLHeadingElement>(null);
  const {scope,options,sql}=review;
  const role=sql?.identity.role || sql?.identity.login || scope.role;
  const elevated=!!sql && (sql.identity.superuser || sql.identity.canWrite || sql.identity.readsOtherSessions);
  useEffect(()=>{heading.current?.focus();},[]);
  return <section className="mcp-card ai-review-compact" aria-labelledby={title}>
    <header><h2 id={title} ref={heading} tabIndex={-1}>Review database access</h2>
      <p><bdi>{text(clientLabel)}</bdi> · <bdi>{text(scope.connectionName)}</bdi> / <bdi>{text(scope.database)}</bdi> · {text(scope.environment)}</p></header>
    <div className="mcp-section"><p>{engineName(scope.engine)} · {scope.engine==="sqlite" ? "Selected file" : <>Signed in as <strong>{text(role)}</strong></>}</p>
      <div className="ai-review-choices">
        {sql && options.permissions && <label>Read-only SQL<select disabled={disabled} value={options.permissions.sql} onChange={e=>{
          const permissions={...options.permissions!,sql:e.currentTarget.value as McpPermission};
          const capabilities=grantedCapabilities(permissions);
          revise({...options,permissions,capabilities,automaticRelease:capabilities.includes("sql") && options.automaticRelease});
        }}><option value="allow">Allow</option><option value="ask">Ask before each query</option>
          <option value="block" disabled={!grantedCapabilities({...options.permissions,sql:"block"}).length}>Block</option></select></label>}
        {sql && <label>SQL results<select disabled={disabled} value={options.automaticRelease ? "share" : "review"} onChange={e=>revise({...options,automaticRelease:e.currentTarget.value==="share"})}>
          <option value="review">Review before sharing</option><option value="share">Share automatically</option></select></label>}
      </div>
      <DurationPicker value={options.minutes} disabled={disabled} persistent={persistent} change={minutes=>revise({...options,minutes})}/>
      <PolicySummary permissions={options.permissions}/>
      {sql && <><SqlReleasePolicy automatic={options.automaticRelease}/><p>Per query · {options.caps.maxRows} rows · {kib(options.caps.maxBytes)} · {options.caps.timeoutSeconds} seconds</p>
        <div className={restrictedSql(sql.identity)?"mcp-notice":"mcp-disclosure"}>{restrictedSql(sql.identity) && <strong>{sql.identity.superuser?"Administrator login":"Privileged login"} · Restricted SQL</strong>}
          <SqlDatabaseBoundary engine={scope.engine} identity={sql.identity}/></div></>}
      {sql && !sql.grantable && <p role="alert">{scope.environment==="production" && !scope.productionEnabled ? "Choose Edit access, then Enable production SQL access on this connection to review SQL permissions." : "SQL is unavailable for this connection. Edit access to choose supported operations or select another connection."}</p>}
      <MetadataScope options={options} scope={scope}/>
      <details><summary>Permission details</summary><AccessTarget scope={scope}/>
        <ul>{review.operations.map(op=><li key={op}><code>{text(op)}</code></li>)}</ul>
        <AccessWarnings warnings={[...scope.warnings,...review.warnings,...sql?.warnings ?? []]}/>
      </details><p>The assistant may retain shared information or send it to its provider.</p>
    </div><div className="mcp-actions"><button className="mcp-primary" disabled={disabled || !!sql && !sql.grantable}
      onClick={()=>grant(elevated)}>{busy?"Granting access…":sql && scope.engine!=="sqlite"?"Grant access as "+text(role):"Grant access"}</button>
      {sql && scope.capabilities.includes("schema") && <button disabled={disabled} onClick={schemaOnly}>Use schema only</button>}
      <button disabled={disabled} onClick={back}>Edit access</button></div></section>;
}

export function AccessGranted({ grant, clientLabel, next, another, back }: {
  grant: McpAccessGrant; clientLabel: string; next?: () => void; another?: () => void; back: () => void;
}) {

  const { options, scope } = grant;
  const permissions = options.capabilities.map(key => capabilityLabels[key as AccessCapability]);
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => { heading.current?.focus(); }, []);
  return <section className="mcp-card" aria-label="Access granted">
    <header><h2 tabIndex={-1} ref={heading}>Access granted</h2>
      <p><strong><bdi>{text(clientLabel)}</bdi></strong>{!options.permissions && <> · {permissions.join(" · ")}</>}</p>
      <p>{expiryLabel(grant.expiresAt,options.minutes)}</p>
    </header>
    <div className="mcp-section ai-access-summary ai-access-receipt">
      <AccessTarget scope={scope}/><PolicySummary permissions={options.permissions}/>
      <MetadataScope options={options} scope={scope}/>
      {options.capabilities.includes("sql") && <>
        <h3>SQL reach and release</h3>
        <SqlDatabaseBoundary engine={scope.engine}/><SqlReleasePolicy automatic={options.automaticRelease}/>
      </>}
      <details><summary>Permitted operations</summary>
        <ul>{grant.operations.map(operation => <li key={operation}><code>{text(operation)}</code></li>)}</ul>
      </details>
    </div>
    <div className="mcp-section">
      {next && <p>Verify the connection with a test prompt in your assistant.</p>}
      <p>Return to the client to review or revoke this database access.</p>
    </div>
    <div className="mcp-actions">
      {next && <button className="mcp-primary" type="button" onClick={next}>Verify assistant connection</button>}
      {another && <button type="button" onClick={another}>Add another connection</button>}
      <button type="button" onClick={back}>Back to client</button>
    </div>
  </section>;
}
