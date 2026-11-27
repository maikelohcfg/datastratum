import { useLayoutEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import type { MysqlCatalogColumn, MysqlCatalogError, MysqlCatalogObject } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import type { useMysqlCatalog } from "./mysql-catalog-data";
import type { Target } from "./native";
import "./mysql-catalog.css";

type Catalog = ReturnType<typeof useMysqlCatalog>;
const kind = (object: MysqlCatalogObject) => object.objectType === "VIEW" ? "view" : "table";
const diagnosticCode = (error: MysqlCatalogError) => [error.code, error.sqlstate && "SQLSTATE " + error.sqlstate].filter(item => item != null && item !== "").join(" · ");

const whitespaceNames: Record<string, string> = { " ": "space", "\t": "tab", "\n": "line feed", "\r": "carriage return", "\u00a0": "nonbreaking space" };

// Accessibility APIs can collapse the whitespace of distinct quoted identifiers.
export function accessibleIdentifier(name: string): string | undefined {
  const details: string[] = [];
  for (const match of name.matchAll(/(\s)\1*/gu)) {
    const [run, character] = match, start = match.index;
    if (run === " " && /\S/u.test(name[start - 1] ?? "") && /\S/u.test(name[start + 1] ?? "")) continue;
    const whitespace = whitespaceNames[character] ?? "U+" + character.charCodeAt(0).toString(16).toUpperCase().padStart(4, "0") + " space";
    const position = Array.from(name.slice(0, start)).length + 1;
    details.push((run.length === 1 ? whitespace : run.length + " " + whitespace + "s") + " at character " + position);
  }
  return details.length ? name + " · " + details.join(", ") : undefined;
}

function Message({ title, body, detail, issue, code, children }: {
  title:string; body:string; detail?:boolean; issue?:boolean; code?:string; children?:ReactNode;
}) {
  return <div className={"mc-message" + (issue ? " mc-issue" : "")}><Icon name={issue ? "warning" : "table"}/>
    <h2 id={detail ? "detail-title" : undefined} tabIndex={detail ? -1 : undefined}>{title}</h2><p>{body}</p>
    {code && <small>{code}</small>}{children}</div>;
}
function ReadIssue({ error, area, reload }: { error:MysqlCatalogError; area:"objects" | "columns"; reload:()=>void }) {
  const detail = area === "columns";
  if (error.kind === "gone" || error.kind === "stale_page") {
    return <Message issue detail={detail} title={error.kind === "gone" ? "Object no longer visible" : "Object listing changed"}
      body={error.message}
      code={diagnosticCode(error)}><button className="mc-button" onClick={reload}>Reload objects</button></Message>;
  }
  if (error.kind === "limit") return <Message issue detail={detail} title={detail ? "Column definition exceeds the limit" : "Object metadata exceeds the limit"}
    body={error.message + (detail ? " Choose another object to continue." : "")} code={diagnosticCode(error)}/>;
  return <Message issue detail={detail} title={error.kind === "denied" ? "Metadata request denied" : "Metadata read unavailable"}
    body={error.message}
    code={diagnosticCode(error)}/>;
}
function Pager({ area, count, page, previous, next, change, busy }: {
  area:"objects" | "columns"; count:number; page:number; previous:boolean; next:boolean; change:(forward:boolean)=>void; busy:boolean;
}) {
  const id = area === "objects" ? "object" : "column";
  const countId = id + "-count";
  const label = count + " " + (area === "columns" ? "visible column" : "object") + (count === 1 ? "" : "s") + " · Page " + page;
  return <div className="mc-paging" role="group" aria-label={label}><span id={countId}>{label}</span><div>
    <button className="mc-page prev" id={id + "-prev"} aria-label={"Previous " + area} aria-describedby={countId} disabled={busy || !previous} onClick={() => change(false)}><Icon name="chevron"/></button>
    <button className="mc-page" id={id + "-next"} aria-label={"Next " + area} aria-describedby={countId} disabled={busy || !next} onClick={() => change(true)}><Icon name="chevron"/></button>
  </div></div>;
}
function PrimaryKey({ position, compact }: { position:number; compact?:boolean }) {
  const label = "PRIMARY KEY · position " + position;
  return <span className="mc-key" role="img" title={label} aria-label={label}>{!compact && <Icon name="key"/>}Primary</span>;
}
function Columns({ object, columns }: { object:MysqlCatalogObject; columns:MysqlCatalogColumn[] }) {
  return <table aria-label={"Column structure of " + (accessibleIdentifier(object.name) ?? object.name)}><thead><tr><th scope="col" className="mc-order" aria-label="Ordinal">#</th>
    <th scope="col">Column</th><th scope="col">Native type</th><th scope="col" className="mc-null">Nullable</th><th scope="col" className="mc-membership">Key</th>
  </tr></thead><tbody>{columns.map(column => {
    const label = accessibleIdentifier(column.name), flags = "mc-field-flags-" + column.ordinal;
    return <tr key={column.ordinal}><td className="mc-order">{column.ordinal}</td>
    <th scope="row" className="mc-field" aria-label={label} aria-describedby={label ? flags : undefined}><bdi>{column.name}</bdi><small className="mc-compact-info" id={flags}>
      {column.primaryKeyOrdinal !== null && <><PrimaryKey compact position={column.primaryKeyOrdinal}/> · </>}{column.nullable ? "Nullable" : "NOT NULL"}</small></th>
    <td className="mc-type"><bdi>{column.nativeType}</bdi></td><td className="mc-null">{column.nullable ? "Yes" : "No"}</td>
    <td className="mc-membership">{column.primaryKeyOrdinal !== null ? <PrimaryKey position={column.primaryKeyOrdinal}/>
      : <span aria-label="No visible primary-key membership">—</span>}</td></tr>;
  })}</tbody></table>;
}
export function MysqlCatalog({ target, environment, catalog, visible, openProfile, checkCurrent, newQuery, canOpen, openData, openingData }: {
  target:Target; environment:string; catalog:Catalog; visible:boolean; openProfile:()=>void; checkCurrent:()=>void;
  newQuery:()=>void; canOpen:boolean; openData:(pageId:string, objectName:string)=>void; openingData:boolean;
}) {
  const { data, status, refresh, retiredDiagnostic } = catalog;
  const [mobile, setMobile] = useState<"objects" | "detail">("objects");
  const objectContent = useRef<HTMLDivElement>(null), detailPanel = useRef<HTMLElement>(null);
  const active = status === "active", busy = data.pending !== null;
  const objects = data.listing?.objects ?? [], detail = data.detail;
  const browse = () => { setMobile("objects"); refresh(); };
  const choose = (object: MysqlCatalogObject) => { setMobile("detail"); catalog.select(object); };
  function back() {
    setMobile("objects");
    requestAnimationFrame(() => (objectContent.current?.querySelector<HTMLElement>('[aria-current="true"]') ?? document.getElementById("objects-heading"))?.focus({preventScroll:true}));
  }
  useLayoutEffect(() => {
    if (data.pending === "objects" && objectContent.current) objectContent.current.scrollTop = 0;
    if (data.pending && detailPanel.current) detailPanel.current.scrollTop = 0;
  }, [data.pending, data.selected, data.columnsCursor]);
  useLayoutEffect(() => {
    if (!data.finished || document.querySelector("dialog[open]")) return;
    const id = data.finished === "objects" ? "objects-heading" : "detail-title";
    const node = document.getElementById(id);
    if (node?.getClientRects().length) node.focus({preventScroll:true});
  }, [data.finished, data.detail, data.listing, data.detailError, data.listError]);
  const subtitle = active ? "Tables and views in the connected database" : status === "unconfirmed"
    ? "The current session could not be confirmed" : "The previous session’s metadata has been cleared";
  return <section id="mysql-catalog" role="tabpanel" aria-labelledby="tab-catalog" hidden={!visible} data-mobile={active && data.selected ? mobile : "objects"}>
    <div className="target-bar mc-target" aria-label="Database catalog target"><div><span className="target-tag">{environment}</span>
      <strong><bdi>{target.connectionName}</bdi></strong><span className="target-slash">/</span><code><bdi>{target.database}</bdi></code></div>
      <span className="mc-reported" id="catalog-reported" dir="auto">{active ? "" : "Previously reported · "}{target.engine}</span></div>
    <header className="mc-header"><div><span className="mysql-glyph"><Icon name="schema"/></span><div>
      <h1>Database catalog</h1><p>{subtitle}</p></div></div>
      <div className="mysql-catalog-actions"><button id="catalog-refresh" className="mc-button" disabled={!active || busy} onClick={browse}><Icon name="refresh"/>Refresh catalog</button>
        <button id="mysql-catalog-query" className="mc-button primary" disabled={!canOpen} onClick={newQuery}><Icon name="file"/>New query</button></div></header>
    <div className="mc-body"><section className="mc-objects" aria-labelledby="objects-heading">
      <header className="mc-list-head"><h2 id="objects-heading" tabIndex={-1}>Objects</h2>{active && objects.length > 0 &&
        <span className="mc-tally" aria-label={objects.length + " objects on this page"}>{objects.length}</span>}</header>
      <div className="mc-object-content" ref={objectContent}>{!active ? <Message issue
        title={status === "revised" ? "Saved profile changed" : status === "closed" ? "Connection closed" : "Session unavailable"}
        body={retiredDiagnostic?.message ?? (status === "revised" ? "Open the current profile and connect again to browse its database." : status === "closed" ? "Open the saved profile to connect again." : subtitle + ".")}
        code={retiredDiagnostic ? diagnosticCode(retiredDiagnostic) : undefined}>
        {status === "unconfirmed" ? <button className="text-action" onClick={checkCurrent}>Check session</button> : <button className="text-action" onClick={openProfile}>Open saved profile</button>}</Message>
        : data.pending === "objects" ? <Message title="Reading objects…" body="Requesting one page from the connected database."/>
        : data.listError ? <ReadIssue error={data.listError} area="objects" reload={browse}/>
        : !data.listing ? <Message title="Read the catalog" body="Refresh the catalog to request its first page."/>
        : !objects.length ? <Message title="No visible objects" body={"No tables or views were returned for " + target.database + " and account " + target.mysqlUsername + "."}/>
        : objects.map(object => <button key={object.name} className="mc-object-row" aria-current={data.selected?.name === object.name ? "true" : undefined}
          aria-label={"Inspect " + kind(object) + " " + (accessibleIdentifier(object.name) ?? object.name)} onClick={() => choose(object)}><span className="mc-object-mark"><Icon name={kind(object)}/></span>
          <span className="mc-object-text"><bdi>{object.name}</bdi><small>{object.objectType === "VIEW" ? "View" : "Table"}</small></span></button>)}</div>
      {active && data.listing && (objects.length > 0 || data.objectsCursor.page > 1) && <Pager area="objects" count={objects.length} page={data.objectsCursor.page}
        previous={!!data.objectsCursor.previous.length} next={data.listing.nextAfter !== null} change={forward => { setMobile("objects"); catalog.objectsPage(forward); }} busy={busy}/>}
    </section>
    <section className="mc-detail" ref={detailPanel} aria-labelledby="detail-title">
      <button id="catalog-back" className="mc-back" onClick={back}><Icon name="chevron"/>Objects</button>
      {!active ? <Message detail title="Structure unavailable" body={subtitle + "."}/>
        : data.pending === "columns" ? <Message detail title="Reading columns…" body={"Requesting visible column definitions for " + data.selected?.name + "."}/>
        : data.detailError ? <ReadIssue error={data.detailError} area="columns" reload={browse}/>
        : !detail ? <Message detail title="Select an object" body="Choose a visible table or view to inspect its column definitions."/>
        : <><header className="mc-detail-title"><Icon name={kind(detail.object)}/><h2 id="detail-title" tabIndex={-1} aria-label={accessibleIdentifier(detail.object.name)}><bdi>{detail.object.name}</bdi></h2>
          <button className="mc-button primary mc-open-data" disabled={openingData || busy || !data.listing} onClick={() => {
            if (data.listing) openData(data.listing.pageId, detail.object.name);
          }}><Icon name="table"/>Open Table Data</button></header>
          <dl id="object-facts" className="mc-facts"><div><dt>Object type</dt><dd>{detail.object.objectType}</dd></div>
            <div><dt>Storage engine</dt><dd><bdi>{detail.object.engine ?? "Not reported"}</bdi></dd></div></dl>
          <section className="mc-columns" aria-label="Visible columns"><header><Icon name="columns"/><h3>Columns</h3><small>Ordinal order</small></header>
            <Columns object={detail.object} columns={detail.columns}/>
            <Pager area="columns" count={detail.columns.length} page={data.columnsCursor.page} previous={!!data.columnsCursor.previous.length}
              next={detail.nextAfter !== null} change={catalog.columnsPage} busy={busy}/></section></>}
    </section></div>
    <span className="mc-announce" role="status">{!active ? subtitle : data.pending ? "Reading " + data.pending + "…"
      : data.listError?.message ?? data.detailError?.message ?? (detail ? detail.columns.length + " visible columns returned." : data.listing ? objects.length + " objects returned." : "")}</span>
  </section>;
}
