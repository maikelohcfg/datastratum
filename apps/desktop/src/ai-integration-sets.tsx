import {expiryLabel} from "./ai-access-duration";
import {PolicySummary} from "./ai-permissions-editor";
import { useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { McpAccessGrant, McpSetGrant } from "../../../packages/contracts/src/index";
import type { AccessCapability } from "./ai-access-native";
import { capabilityLabels, engineName, SqlReleasePolicy } from "./ai-access-review";
import { databaseModes } from "./ai-access-selection";
import { text } from "./mcp-grant-review";
import { kib } from "./mcp-sql-native";
import "./ai-integration-sets.css";

const pageSize = 12;

export type DatabaseSetAction =
  | { kind: "refresh" | "revoke"; setId: string }
  | { kind: "exclude"; setId: string; grantId: string };

type Row = { name: string; grant?: McpAccessGrant; excluded: boolean };

export function setSqlReachWarning(engine: string) {
  return /^(mysql|mariadb)\b/i.test(engine)
    ? "A separate SQL grant using a regular read-only login can still read this database if its privileges allow cross-database access."
    : "";
}

export function DatabaseSet({ set, members, busy, action, grantDetails, replace, durationEditor }: {
  set: McpSetGrant;
  members: McpAccessGrant[];
  busy: boolean;
  durationEditor?:ReactNode;replace?:()=>void;
  action: (value: DatabaseSetAction) => void;
  grantDetails: (grant: McpAccessGrant) => ReactNode;
}) {
  const title = useId();
  const [filter, setFilter] = useState("");
  const [page, setPage] = useState(1);
  const [expanded, setExpanded] = useState(false);
  const future = set.mode === "future";
  const futureNeedsCheck = future && !!set.notice;
  const count = members.length;
  const exclusions = set.excluded.length;
  const excluded = new Set(set.excluded);
  const memberNames = new Set(members.map(grant => grant.scope.database));
  const rows: Row[] = [...members.map(grant => ({ name: grant.scope.database, grant, excluded: excluded.has(grant.scope.database) })),
    ...set.excluded.filter(name => !memberNames.has(name)).map(name => ({ name, excluded: true }))];
  const query = filter.trim().toLocaleLowerCase();
  const matches = rows.filter(({ name }) => name.toLocaleLowerCase().includes(query) || text(name).toLocaleLowerCase().includes(query));
  const maxPage = Math.max(1, Math.ceil(matches.length / pageSize));
  const currentPage = Math.min(page, maxPage);
  const offset = (currentPage - 1) * pageSize;
  const pages = matches.slice(offset, offset + pageSize);
  const defaults = set.defaults.capabilities.map(kind => capabilityLabels[kind as AccessCapability] ?? text(kind));
  const reachWarning = setSqlReachWarning(set.server.engine);
  return <section className="mcp-card ai-database-set" aria-labelledby={title}>
    <header><h2 id={title}>Database set · <bdi>{text(set.server.connectionName)}</bdi></h2>
      <p>{engineName(set.server.engine)} · {text(set.server.environment)} · {set.mode === "selected" ? "Selected databases" : databaseModes[set.mode]}</p>
    </header>
    <div className="mcp-section ai-set-summary">
      <p><strong>{count} {count === 1 ? "database" : "databases"} shared</strong>{future && <> · {futureNeedsCheck ? "Check future access" : "Future access active"}</>}</p>
      <p>{expiryLabel(set.expiresAt,set.defaults.minutes)}</p>
      <h3>Default permissions</h3><p>{defaults.join(" · ")}</p><PolicySummary permissions={set.defaults.permissions}/>
      {set.defaults.capabilities.includes("sql") && <>
        <p>{set.defaults.caps.maxRows} rows · {kib(set.defaults.caps.maxBytes)} · {set.defaults.caps.timeoutSeconds} seconds per statement</p>
        <SqlReleasePolicy automatic={set.defaults.automaticRelease}/>
        {future && set.defaults.automaticRelease && <p>Automatic release applies to the databases you review now. Databases added later start with result review. Review the policy again to release their results automatically.</p>}
      </>}
      {future && (futureNeedsCheck ? <p>Review the notice below before relying on access to newly visible databases.</p>
        : <p>Newly visible user databases can receive these defaults until the set expires. System databases are excluded.</p>)}
      {set.notice && <p className="mcp-notice" role="status">{text(set.notice)}</p>}
      {!!exclusions && (future ? <p>{exclusions} {exclusions === 1 ? "future sharing exclusion" : "future sharing exclusions"} recorded for this set.</p>
        : <p>{exclusions} {exclusions === 1 ? "database with" : "databases with"} restricted or ended access in this set.</p>)}
    </div>
    {!!rows.length && <details className="mcp-section ai-set-members" onToggle={event => setExpanded(event.currentTarget.open)}>
      <summary>Databases and exclusions</summary>
      {expanded && <>
        {!!exclusions && <div className="mcp-disclosure"><p>{future
          ? "Exclusions prevent this set from granting access to a database automatically. They can be recorded after a grant ends, a database becomes unavailable, or SQL access ends while metadata access continues."
          : "Some database grants in this set have ended or lost SQL access. Review each current grant for its remaining permissions."}</p>
          {reachWarning && <p>{reachWarning}</p>}</div>}
        {(rows.length > 1 || filter) && <label>Search databases<input type="text" value={filter} onChange={event => {
          setFilter(event.currentTarget.value); setPage(1);
        }}/></label>}
        {!pages.length ? <p>No matching databases.</p> : <>
          <ul className="ai-set-list" aria-label="Databases in this set">
            {pages.map(({ grant, name, excluded }) => <li key={grant?.id ?? "excluded:" + name}>
              {grant ? <>{grantDetails(grant)}
                {excluded && <p>{future ? "Excluded from future sharing. Review the grant above for current permissions."
                  : "Access was restricted. Review the grant above for current permissions."}</p>}
                <button type="button" aria-label={`Revoke ${text(name)} from database set`} disabled={busy}
                  onClick={() => action({ kind: "exclude", setId: set.id, grantId: grant.id })}>Revoke from set…</button></>
                : <><h3><bdi>{text(name)}</bdi></h3><p>{future ? "Excluded from future sharing by this set."
                  : "This set has no active grant for this database."}</p></>}
            </li>)}
          </ul>
          {maxPage > 1 && <div className="ai-buttons ai-set-pagination" aria-label="Database pages">
            <p role="status">Showing {offset + 1}–{offset + pages.length} of {matches.length}</p>
            <button type="button" disabled={currentPage === 1} onClick={() => setPage(currentPage - 1)}>Previous page</button>
            <button type="button" disabled={currentPage === maxPage} onClick={() => setPage(currentPage + 1)}>Next page</button>
          </div>}
        </>}
      </>}
    </details>}
    <div className="mcp-actions">
      {durationEditor}{replace && <button type="button" disabled={busy} onClick={replace}>Change permissions…</button>}
      {future && <button type="button" disabled={busy} onClick={() => action({ kind: "refresh", setId: set.id })}>Refresh database set…</button>}
      <button type="button" disabled={busy} onClick={() => action({ kind: "revoke", setId: set.id })}>Revoke database set…</button>
    </div>
  </section>;
}

const labels = {
  refresh: ["Refresh database set?", "Refresh database set"],
  revoke: ["Revoke database set?", "Revoke database set"],
  exclude: ["Revoke database from set?", "Revoke database access"],
} as const;

export function DatabaseSetConfirmation({ kind, set, member, assistant, dismiss, confirm }: {
  kind: DatabaseSetAction["kind"];
  set: McpSetGrant;
  member?: McpAccessGrant;
  assistant: string;
  dismiss: () => void;
  confirm: () => void;
}) {
  const id = useId(), body = useId();
  const dialog = useRef<HTMLDialogElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const reachWarning = setSqlReachWarning(set.server.engine);
  const future = set.mode === "future";
  useLayoutEffect(() => {
    const dialogNode = dialog.current!;
    const trigger = document.activeElement;
    dialogNode.showModal();
    cancel.current?.focus();
    return () => {
      dialogNode.close();
      if (trigger instanceof HTMLElement && trigger.isConnected) trigger.focus();
    };
  }, []);
  return <dialog ref={dialog} className="mcp-modal" aria-labelledby={id} aria-describedby={body}
    onCancel={event => { event.preventDefault(); dismiss(); }}>
    <h2 id={id}>{labels[kind][0]}</h2>
    <div id={body}>
      <p><bdi>{text(assistant)}</bdi> · <bdi>{text(set.server.connectionName)}</bdi>{member && <> / <bdi>{text(member.scope.database)}</bdi></>}</p>
      {kind === "refresh" && <p>{set.notice ? "Try to refresh this set and check the resulting status."
        : "Check for newly eligible user databases and apply this set’s approved defaults."} Refresh from the window that owns this connection.</p>}
      {kind === "revoke" && <p>{future ? set.notice ? "End this set’s database grants and close its future access policy."
        : "End this set’s database grants and any future access granted by this set." : "End this set’s database grants."} The assistant may retain data it has already received.</p>}
      {kind === "exclude" && <p>{future ? "Revoke this database grant and exclude the database from future sharing by this set until the set expires."
        : set.grantIds.length === 1 ? "Revoke this database grant and close the set." : "Revoke this database grant from the set."}</p>}
      {kind !== "refresh" && reachWarning && <p>{reachWarning}</p>}
    </div>
    <div className="mcp-actions"><button ref={cancel} type="button" onClick={dismiss}>Cancel</button>
      <button type="button" className="mcp-primary" onClick={confirm}>{labels[kind][1]}</button></div>
  </dialog>;
}
