import {durationLabel,expiryLabel} from "./ai-access-duration";
import {PolicySummary} from "./ai-permissions-editor";
import { useEffect, useRef, useState } from "react";
import type { McpAccessOptions, McpAccessReview, McpSetGrant, McpSetReview, McpSetScope } from "../../../packages/contracts/src/index";
import type { AccessCapability } from "./ai-access-native";
import { AccessWarnings, capabilityLabels, engineName, restrictedSql, SqlDatabaseBoundary, SqlReleasePolicy } from "./ai-access-review";
import { databaseModes } from "./ai-access-selection";
import { text } from "./mcp-grant-review";
import { kib } from "./mcp-sql-native";

function permissions(options: McpAccessOptions) {
  return options.capabilities.map(key => capabilityLabels[key as AccessCapability]).join(" · ");
}

export function sqlBlocked(member: McpAccessReview) {
  const { sql } = member;
  return !!sql && !sql.grantable;
}

export function ServerSummary({ review, systems }: { review: McpSetReview; systems: Set<string> }) {
  const { server, selection, members } = review;
  const { defaults, mode } = selection;
  const future = mode === "future";
  const [onlyOverrides, setOnlyOverrides] = useState(false);
  const overrides = new Set(selection.overrides.map(item => item.database));
  const visible = onlyOverrides ? members.filter(member => overrides.has(member.scope.database)) : members;
  const futureSchema = future && defaults.capabilities.includes("schema");
  const sql = members.find(item => !!item.sql)?.options ?? (future && defaults.capabilities.includes("sql") ? defaults : null);
  const sqlMembers = members.filter(member=>member.sql);
  const mixed = sqlMembers.some(member=>restrictedSql(member.sql!.identity)) && sqlMembers.some(member=>!restrictedSql(member.sql!.identity));
  return <>
    <div className="mcp-section ai-access-summary">
      <h3><bdi>{text(server.connectionName)}</bdi> · {engineName(server.engine)}</h3>
      <p>{text(server.environment)} · Connection revision {server.connectionRevision}</p>
      <p>{databaseModes[mode]} · {members.length} {members.length === 1 ? "database" : "databases"} · {selection.overrides.length} {selection.overrides.length === 1 ? "override" : "overrides"}</p>
      <p>Default access · {permissions(defaults)}</p><PolicySummary permissions={defaults.permissions}/>
      {future && <p className="mcp-notice">Newly visible user databases may receive these defaults without another approval while this grant is active.
        Overrides apply only to the named databases. System databases are excluded.</p>}
      {(futureSchema || members.some(member => member.options.capabilities.includes("schema"))) &&
        <p>Schema access includes all eligible objects in each shared database, including objects that become visible later.</p>}
      {!members.length && future && <p>No current user databases. Only future access is included.</p>}
      {!!overrides.size && <label className="mcp-check">
        <input type="checkbox" checked={onlyOverrides} onChange={event => setOnlyOverrides(event.currentTarget.checked)}/>
        Show overrides only ({overrides.size} of {members.length})
      </label>}
      {onlyOverrides && <p role="status">Filtering the review does not change which databases will be shared.</p>}
      {!!members.length && <div key={String(onlyOverrides)} className="ai-server-members" role="list" aria-label="Database permissions" tabIndex={0}>
        {visible.map(member => {
          const { scope, sql } = member;
          return <div key={scope.database} role="listitem">
            <h3><bdi dir="ltr">{text(scope.database)}</bdi>{systems.has(scope.database) && <small> · System database</small>}</h3>
            <p><strong>{overrides.has(scope.database) ? "Overridden" : "Inherited"}</strong> · {permissions(member.options)}</p><PolicySummary permissions={member.options.permissions}/>
            <p>{sql && <>Login <code>{text(sql.identity.login)}</code> · </>}Role <code>{text(sql?.identity.role ?? scope.role)}</code></p>
            {sqlBlocked(member) && <p role="alert">{scope.environment==="production" && !scope.productionEnabled ? "Edit access and enable production SQL on this connection before reviewing again." : "This role cannot receive the requested SQL access. Edit access for this database."}</p>}
            {mixed && sql && <p>{restrictedSql(sql.identity) ? "Restricted SQL · Ordinary application tables in this database" : "Read-only SQL · Database login permissions apply"}</p>}
            <AccessWarnings warnings={[...scope.warnings, ...member.warnings, ...sql?.warnings ?? []]}/>
            <details><summary>Permitted operations</summary>
              <code>{member.operations.map(text).join(", ")}</code>
              {!!sql?.identity.writePrivileges.length && <p>Database write privileges · {sql.identity.writePrivileges.map(text).join(", ")}</p>}
            </details>
          </div>;
        })}
      </div>}
      <AccessWarnings warnings={review.warnings}/>
    </div>
    {sql && <div className="mcp-section">
      <div className="mcp-disclosure">
        <h3>SQL reach and release</h3>
        {mixed ? <p>Each database shows its SQL boundary above. {/^(mysql|mariadb)$/i.test(server.engine) && "Regular read-only logins may read other databases they can access. "}Use a dedicated read-only login to limit table access.</p> : <SqlDatabaseBoundary engine={server.engine} identity={sqlMembers[0]?.sql?.identity}/>}
        <p>{sql.caps.maxRows} rows · {kib(sql.caps.maxBytes)} · {sql.caps.timeoutSeconds} seconds per statement</p>
        <p>The limits and release setting apply to all databases with SQL access, including overrides.</p>
        <SqlReleasePolicy automatic={sql.automaticRelease}/>
      </div>
    </div>}
  </>;
}

type Report = { review: McpSetReview; scope: McpSetScope; label: string };
const systems = (scope: McpSetScope) => new Set(scope.databases.filter(db => db.system).map(db => db.name));

export function ServerGrantReview({ review, scope, label, disabled, busy, uncertain, problem, grant, edit }: Report & {
  disabled: boolean; busy: boolean; uncertain: boolean; problem: string;
  grant: (write: boolean, future: boolean) => void; edit: () => void;
}) {
  const heading = useRef<HTMLHeadingElement>(null);
  const [includeFuture, setIncludeFuture] = useState(false);
  useEffect(() => { heading.current?.focus(); }, []);
  const future = review.selection.mode === "future";
  const writable = review.members.some(item => item.sql && (item.sql.identity.canWrite || item.sql.identity.superuser || item.sql.identity.readsOtherSessions));
  const roles = [...new Set(review.members.flatMap(member=>member.sql ? [member.sql.identity.role || member.sql.identity.login] : []))];
  const blocked = disabled || review.members.some(sqlBlocked);
  const ready = !blocked && (!future || includeFuture);
  return <section className="mcp-card" aria-label="Review database access">
    <header><h2 tabIndex={-1} ref={heading}>Review database access</h2>
      <p>Sharing with <bdi>{text(label)}</bdi> for {durationLabel(review.selection.defaults.minutes)}.</p>
    </header>
    <ServerSummary review={review} systems={systems(scope)}/>
    <fieldset className="mcp-section" disabled={blocked}><legend>Consent</legend>
      <p>The assistant may forward permitted results to its provider and retain what it receives.</p>
      {future && <label className="mcp-check"><input type="checkbox" checked={includeFuture} onChange={event => setIncludeFuture(event.currentTarget.checked)}/>
        <span>Allow future user databases on this connection to receive the default access without another approval.
          {review.selection.defaults.automaticRelease && " Automatic release applies to the databases you review now. Databases added later start with result review."}
          {review.selection.defaults.capabilities.includes("schema") && " This includes metadata for all eligible objects, even those that become visible later."}</span></label>}
      {writable && <p className="mcp-notice">The reviewed login has privileges beyond this grant.</p>}
    </fieldset>
    {problem && <div className="mcp-section"><p role="alert" className="mcp-notice">{problem}</p>
      {uncertain && <p>Return to the client to check which databases are shared before trying again.</p>}</div>}
    <div className="mcp-actions">
      <button type="button" className="mcp-primary" disabled={!ready} onClick={() => {
        if (ready) grant(writable, includeFuture);
      }}>{busy ? "Granting access…" : roles.length===1 ? "Grant access as "+text(roles[0]) : roles.length>1 ? "Grant access using reviewed roles" : "Grant access"}</button>
      {!uncertain && <button type="button" disabled={busy} onClick={edit}>Edit access</button>}
    </div>
  </section>;
}

export function ServerReceipt({ review, scope, receipt, label, next, another, back }: Report & {
  receipt: McpSetGrant; next?: () => void; another?: () => void; back: () => void;
}) {
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => { heading.current?.focus(); }, []);
  return <section className="mcp-card" aria-label="Access granted">
    <header><h2 tabIndex={-1} ref={heading}>Access granted</h2>
      <p><strong><bdi>{text(label)}</bdi></strong> · {receipt.grantIds.length} {receipt.grantIds.length === 1 ? "database" : "databases"} shared</p>
      <p>{expiryLabel(receipt.expiresAt,receipt.defaults.minutes)}</p>
    </header>
    <ServerSummary review={review} systems={systems(scope)}/>
    <div className="mcp-section">
      {receipt.notice && <p role="status" className="mcp-notice">{text(receipt.notice)}</p>}
      {!!receipt.excluded.length && <p>Excluded databases · {receipt.excluded.map(text).join(", ")}</p>}
      <p>Return to the client to review or revoke access.</p>
    </div>
    <div className="mcp-actions">
      {next && <button className="mcp-primary" type="button" onClick={next}>Verify assistant connection</button>}
      {another && <button type="button" onClick={another}>Add another connection</button>}
      <button type="button" onClick={back}>Back to client</button>
    </div>
  </section>;
}
