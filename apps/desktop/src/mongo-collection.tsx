import { InspectorNavigation, useBrowserPanes } from "./browser-panes";
import { useDocumentTabId } from "./workspace-documents";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { KeyboardEvent, ReactNode } from "react";
import type { MongoDesktopError, MongoDesktopPage, MongoDocumentSummary, MongoEditField, MongoEqualityFilter, MongoGridChange, MongoGridComparison, MongoGridSort } from "../../../packages/contracts/src/index";
import { Icon, type IconName } from "./icons";
import { MongoFilter } from "./mongo-filter";
import { connectedGridSource } from "./grid-column-order";
import { GridQueryChip } from "./grid-query-form";
import { MongoInspector } from "./mongo-inspector";
import type { MongoEditing } from "./mongo-edit";
import { EditBanner, MongoEditPane } from "./mongo-edit-pane";
import { hasNext, readError, rowStart, useMongoRead } from "./mongo-read";
import { SlowReadNotice, TableDataPager, type SlowRead } from "./table-data-controls";
import { MongoGridRows, MongoInsert, MongoMutationReview, useMongoGrid, type DocumentForm, type InspectedFields, type MongoFieldSearch } from "./mongo-grid";
import type { DocumentRecovery } from "./grid-recovery";
import { UncertainWrites, type GridDraftGuard } from "./nosql-grid-controls";
import { invoke, type Target } from "./native";

const symbols = {
  collection: "M4 7 12 3 20 7 12 11ZM4 12l8 4 8-4M4 17l8 4 8-4",
  filter: "M3 5h18l-7 8v6l-4 2v-8z",
  sort: "M6 4v16M3 7l3-3 3 3M12 6h9M12 11h6M12 16h3",
  cursor: "M5 3h9l4 4v5M5 3v17h5m4-6 6 3-6 3z",
  pipeline: "M3 4h6v6H3zM15 14h6v6h-6zM9 7h4q3 0 3 3v4M4 17h10",
  group: "M3 4h5v5H3zM3 15h5v5H3zM15 9h6v6h-6zM8 7h2q2 0 2 3v2h3M8 17h2q2 0 2-3v-2",
  limit: "M4 5h16M4 10h13M4 15h9m3-1 3 3 3-3m-3-2v8",
};

export function MongoIcon({ name }: { name: keyof typeof symbols }) {
  return <svg className="icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65"
    strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false"><path d={symbols[name]} /></svg>;
}

export function MongoState({ title, body, icon = "database", children }: {
  title: string; body?: string; icon?: IconName; children?: ReactNode;
}) {
  return <div className="mg-state"><Icon name={icon} /><h2>{title}</h2>{body && <p>{body}</p>}{children}</div>;
}

export function ErrorState({ fault, catalog, retry, back }: {
  fault: MongoDesktopError; catalog?: boolean; retry: () => void; back?: () => void;
}) {
  const title = fault.kind === "permission_denied" ? "Read permission denied"
    : fault.kind === "unavailable" ? (catalog ? "Catalog unavailable" : "Collection unavailable")
    : fault.kind === "timeout" ? "Collection read timed out" : "Collection read failed";
  return <MongoState title={title} icon={fault.kind === "permission_denied" ? "shield" : "warning"}
    body={fault.message + (fault.code === null ? "" : " · Server code " + fault.code)}>
    {back && <button className="mg-button" onClick={back}><Icon name="folder" />Back to collections</button>}
    <button className="mg-button" onClick={retry}><Icon name="refresh" />Try again</button>
  </MongoState>;
}

function Documents({ page, docs, before, busy, onStale, edit, target, collection, fresh, permission, stage, sort, findIdentity, visible, writable, filterField, setSort, appliedField, draftGuard, appliedUpdate, verifyFirst, checkingAccess, restoreField }: {
  page: MongoDesktopPage; docs: MongoDocumentSummary[]; before: number; busy: boolean; onStale: () => void;
  edit: MongoEditing; target: Target; collection: string; fresh: (id?: string) => void; permission: (readOnly: boolean) => void;
  stage: (change: MongoGridChange) => Promise<boolean>; sort: MongoGridSort | null;
  findIdentity: (identity: string) => void; visible: boolean; writable: boolean; verifyFirst: boolean; checkingAccess: boolean;
  filterField: (field: string, valueEjson?: string) => void; setSort: (next: MongoGridSort | null) => void; appliedField?: string;
  draftGuard: GridDraftGuard; appliedUpdate?: { index: number; reviewId: string };
  restoreField?: string;
}) {
  const grid = docs.every(doc => Array.isArray(doc.cells));
  const [selected, setSelected] = useState(0);
  const [detail, setDetail] = useState<boolean | "wide">(grid ? false : "wide");
  const [form, setForm] = useState<DocumentForm | null>(null);
  const [lookup, setLookup] = useState<(MongoFieldSearch & { row: number; restore?: boolean }) | null>(null);
  useLayoutEffect(() => {
    if (grid && restoreField) {
      setLookup({row:0, term:restoreField, restore:true});
      setDetail(true);
    }
  }, [grid, restoreField]);
  const [inspection, setInspection] = useState<InspectedFields>();
  const extra = inspection?.row === selected ? inspection : undefined;
  const [inline, setInline] = useState(false);
  const panes = useBrowserPanes(edit.state.mode !== "browse" || detail, "Document list width");
  // Opening a review from the list should return to the document it concerns.
  useLayoutEffect(() => { if (edit.state.mode !== "browse") setDetail(true); }, [edit.state.mode]);
  const list = useRef<HTMLDivElement>(null);
  const restoreList = useRef(false);
  const listFocus = (i: number) => list.current?.querySelectorAll<HTMLButtonElement>('[role="option"]')[i]?.focus();
  useLayoutEffect(() => { if (before > 0) listFocus(0); }, [page.pageId, before]);
  useLayoutEffect(() => {
    if (restoreList.current && !detail) {
      listFocus(selected);
      restoreList.current = false;
    }
  }, [detail, selected]);
  const back = () => {
    if (!detail) { listFocus(selected); return; }
    restoreList.current = true;
    setLookup(null); setDetail(false);
  };
  function open(index: number, keyboard = false, search?: MongoFieldSearch) {
    if (busy) return;
    const enter = keyboard || grid || panes.width < 840;
    const move = () => {
      setLookup(search ? {row:index, ...search} : null);
      setSelected(index); setDetail(enter || "wide");
      list.current?.querySelectorAll<HTMLElement>('[role="option"]')[index]?.scrollIntoView({block:"nearest",inline:"nearest"});
      if (!enter) listFocus(index);
      else if (!search && detail && index === selected) list.current?.closest(".mg-browser")?.querySelector<HTMLElement>(".mg-detail")?.focus();
    };
    if (index !== selected) edit.beforeLeave(move); else move();
  }
  function selectCell(index: number, focus?: () => void) {
    if (busy) return;
    if (index === selected) focus?.();
    else edit.beforeLeave(() => { setSelected(index); focus?.(); });
  }
  function keys(event: KeyboardEvent<HTMLDivElement>) {
    if (busy || !(event.target instanceof HTMLButtonElement) || event.target.getAttribute("role") !== "option") return;
    let i = selected;
    switch (event.key) {
      case "ArrowDown": i = Math.min(i + 1, docs.length - 1); break;
      case "ArrowUp": i = Math.max(i - 1, 0); break;
      case "Home": i = 0; break;
      case "End": i = docs.length - 1; break;
      case "Enter": event.preventDefault(); open(i, true); return;
      default: return;
    }
    event.preventDefault();
    if (i !== selected) edit.beforeLeave(() => { setSelected(i); listFocus(i); });
  }
  const rowButton = (doc: MongoDocumentSummary, i: number) => <button key={i} type="button" role="option" className="mg-doc-row"
    aria-selected={selected === i} disabled={busy} tabIndex={selected === i ? 0 : -1}
    aria-label={"Document " + (before + i + 1) + ", _id " + doc.id} title={doc.identity ?? doc.id}
    onClick={() => open(i)}><span className="mg-doc-symbol"><Icon name="file" /></span>
    <span className="mg-doc-lines"><strong>{grid && doc.id.length > 17 ? doc.id.slice(0, 7) + "…" + doc.id.slice(-9) : doc.id}</strong>
      {!grid && <small>{doc.preview}</small>}</span></button>;
  return <div className="mg-browser" {...panes.container}>
    <section className="mg-master" id={panes.id} aria-label="Document list">
      {!grid && <header><h2>Documents</h2><span><MongoIcon name="sort" />{sort?.field ?? "_id"} {sort?.descending ? "descending" : "ascending"}</span></header>}
      <div className={grid ? "mg-grid-host" : "mg-list-scroll"} id="page-list" role="listbox" aria-label="Page documents"
        aria-describedby="mg-doc-keys" onKeyDown={keys} ref={list}>
        {grid ? <MongoGridRows docs={docs} before={before} busy={busy}
          visible={visible} writable={writable && !edit.state.capture && !edit.state.review} pageId={page.pageId} layoutSource={connectedGridSource(target, collection)}
          rowButton={rowButton} inspect={(row, search) => open(row, true, search)} stage={stage} findIdentity={findIdentity}
          current={selected} extra={extra} selectCell={selectCell} form={form} setForm={setForm} setInline={setInline} showGrid={back}
          draftGuard={draftGuard} appliedUpdate={appliedUpdate}
          filterField={filterField} sort={sort} setSort={setSort} appliedField={appliedField}/> : docs.map(rowButton)}
      </div>
    </section>
    {panes.splitter}
    {(!grid || detail || form || extra || edit.state.mode !== "browse") &&
    <MongoInspector verifyFirst={verifyFirst} checkingAccess={checkingAccess} key={selected} page={page} index={selected} onBack={back} enterDetails={detail === true}
      navigation={(search, resolving) => <InspectorNavigation unit="document" position={selected} count={docs.length}
        disabled={busy || inline || resolving} back={back} move={position => open(position, true, search)}/>}
      inspected={grid ? setInspection : undefined} lookup={lookup?.row === selected ? lookup : null}
      editCell={grid && writable && !busy && !inline ? field => setForm({ row: selected, field, extra }) : undefined} onStale={() => { if (!busy) onStale(); }}
      edit={edit} target={target} collection={collection} fresh={fresh} permission={permission}/>}
    <span id="mg-doc-keys" className="mg-sr">Use Up, Down, Home and End to select a document on this page. Enter opens its fields. Escape returns to the list.</span>
  </div>;
}

/** A collection read or count that runs longer than this offers Keep waiting and Cancel. */
export const MONGO_READ_BUDGET_MS = 5000;
const MONGO_PAGE_SIZES = [10, 25, 50, 100];

const terminalNotice = {
  document_too_large: "Browsing stopped before an oversized document. This page is available to inspect. The cursor has ended.",
  unrepresentable: "The next document has a BSON field structure that cannot be represented faithfully in JSON. This page is available to inspect. The cursor has ended.",
};

export function MongoCollection({ target, name, hold, reopen, stale, back, edit, aggregate, hidden, sourceReady, draftGuard, revealInExplorer, recovery }: {
  recovery: DocumentRecovery;
  target: Target; name: string; hold: boolean; reopen: () => void; stale: () => void; back: () => void;
  edit: MongoEditing; aggregate: () => void; hidden: boolean; sourceReady: (ready: boolean) => void; revealInExplorer?: () => void;
  draftGuard: GridDraftGuard;
}) {
  const documentTabId = useDocumentTabId();
  const { page, number, before, busy, error, open, reset, turn, cancel, reading, problem } = useMongoRead(target.sessionId, "collection");
  const [slowAfter, setSlowAfter] = useState(MONGO_READ_BUDGET_MS), [clock, setClock] = useState(() => Date.now());
  const [sizeProblem, setSizeProblem] = useState("");
  useEffect(() => {
    if (!reading) return;
    setSlowAfter(MONGO_READ_BUDGET_MS); setClock(Date.now());
    const timer = setInterval(() => setClock(Date.now()), 500);
    return () => clearInterval(timer);
  }, [reading]);
  const slow: SlowRead | null = reading && clock - reading.startedAt >= slowAfter ? { startedAt: reading.startedAt, label: reading.label,
    keepWaiting: () => setSlowAfter(Date.now() - reading.startedAt + MONGO_READ_BUDGET_MS), cancel } : null;
  const [applied, setApplied] = useState<MongoEqualityFilter | null>(null), [limit, setLimit] = useState(25);
  const [filtering, setFiltering] = useState<{ kind: "filter" | "identity"; field?: string; valueEjson?: string } | null>(null);
  const sortField = useRef<HTMLSelectElement>(null);
  const [sort, setSort] = useState<MongoGridSort | null>(null);
  const [comparison, setComparison] = useState<MongoGridComparison | null>(null);
  const [inserting, setInserting] = useState(false);
  const [reviewedUpdate, setReviewedUpdate] = useState<{ pageId: string; index: number } | null>(null);
  const grid = useMongoGrid(target.sessionId, recovery, name);
  const [restored, setRestored] = useState<{ scope: string; field: string }>();
  const [access, setAccess] = useState<{ scope: string; readOnly: boolean }>();
  const pageScope = (p: MongoDesktopPage) => JSON.stringify([name, p.sessionId, p.generation, p.pageId]);
  const scope = page && pageScope(page);
  const setReadOnly = useCallback((readOnly: boolean) => {
    if (scope) setAccess(previous => previous?.scope === scope && previous.readOnly === readOnly
      ? previous : { scope, readOnly });
  }, [scope]);
  const readOnly = !access || access.scope !== scope || access.readOnly;
  useEffect(() => { if (hidden) setFiltering(null); }, [hidden]);
  useEffect(() => {
    if (hold) { reset(); setFiltering(null); setInserting(false); }
    else void open(25, name);
    setApplied(null);
    setSort(null);
    setComparison(null);
    setLimit(25);
  }, [name, hold, open, reset]);
  useEffect(() => { if (error?.kind === "stale") stale(); }, [error, stale]);
  const data = page?.data.kind === "documents" ? page.data : null;
  useEffect(() => {
    sourceReady(!!data && !hold && !error);
    return () => sourceReady(false);
  }, [data, hold, error, sourceReady]);
  const docs = data?.documents ?? [];
  const end = data?.end;
  const stopped = end === "document_too_large" || end === "unrepresentable";
  const notice = stopped && docs.length ? terminalNotice[end] : end === "more" && docs.length < limit
    ? "This page reached its byte budget. Next continues with the next unread document." : "";
  const summary = applied ? applied.field + (comparison?.kind === "contains" ? " contains " : comparison?.kind === "between" ? " between " : " = ")
    + applied.valueEjson + (comparison?.kind === "between" ? " and " + comparison.upperEjson : "") : "All documents";
  const ready = !!data && !busy && !hold && !edit.busy && !grid.busy && !grid.review;
  function beforeGridLeave(proceed: () => void) {
    if (draftGuard.current) draftGuard.current(proceed);
    else proceed();
  }
  const beforeRead = (proceed: () => void) => edit.beforeLeave(() => beforeGridLeave(proceed));
  function changeSort(next: MongoGridSort | null) {
    if (!ready) return;
    beforeRead(() => { setSort(next); void open(limit, name, applied, { sort: next, comparison }); });
  }
  function filterField(field: string, valueEjson?: string) {
    if (ready) edit.beforeLeave(() => setFiltering({ kind: "filter", field, valueEjson }));
  }
  const refresh = () => beforeGridLeave(() => { void open(limit, name, applied, { sort, comparison }); });
  const clear = () => beforeGridLeave(() => { setApplied(null); setComparison(null); void open(limit, name, null, { sort, comparison: null }); });
  const resetQuery = () => { setApplied(null); setComparison(null); setSort(null); void open(limit, name); };
  async function stage(change: MongoGridChange) {
    if (!page || !await grid.stage({ generation: page.generation, pageId: page.pageId, change })) return false;
    setReviewedUpdate(change.kind === "update" ? { pageId: page.pageId, index: change.index } : null);
    return true;
  }
  const appliedUpdate = reviewedUpdate && reviewedUpdate.pageId === page?.pageId && grid.receipt?.results[0]?.status === "applied"
    ? { index: reviewedUpdate.index, reviewId: grid.receipt.reviewId } : undefined;
  const fresh = (id?: string) => beforeGridLeave(() => {
    if (hold) { reopen(); return; }
    const filter = id ? { field: "_id", valueEjson: JSON.stringify({ $oid: id }) } : applied;
    const nextComparison = id ? { kind: "identity" as const } : comparison;
    setApplied(filter); setComparison(nextComparison);
    const review = edit.applied;
    void open(limit, name, filter, { sort, comparison: nextComparison }).then(result => {
      const next = result?.page;
      if (!id || !review || review.collection !== name || review.documentId !== id
        || next?.sessionId !== review.target.sessionId || next.data.kind !== "documents") return;
      // Only this exact ObjectId on this fresh read can reopen the field.
      // Never infer a match from a row index or the rendered preview.
      const rows = next.data.documents;
      if (rows.length === 1 && rows[0].id === id && rows[0].identity === filter?.valueEjson)
        setRestored({ scope:pageScope(next), field:review.field });
    });
  });
  const findIdentity = (identity: string) => beforeRead(() => {
    const filter = { field: "_id", valueEjson: identity }, next = { kind: "identity" as const };
    setApplied(filter); setComparison(next); void open(limit, name, filter, { sort, comparison: next });
  });
  // The Int64 field editor and the grid use different native ledgers.
  // Do not offer the other editor as a way to resubmit an unresolved write.
  const uncertainField = [edit.state, ...edit.archives(name)].some(s => s.review?.collection === name
    && s.receipt?.status === "unknown" && (!s.observation || s.observation.kind === "unavailable"));
  const verifyFirst = uncertainField || grid.archives.length > 0;
  // Check collection access once per page. The immutable _id cannot take an
  // Int64 write capture. Only an inspector or document form needs full BSON.
  const checkingAccess = !!scope && !!docs.length && docs.every(doc => Array.isArray(doc.cells))
    && access?.scope !== scope && !hold && !verifyFirst && !edit.state.capture && !edit.state.review;
  useEffect(() => {
    if (!checkingAccess || !page || hidden) return;
    let active = true;
    const { sessionId, generation, pageId } = page;
    invoke<MongoEditField>("mongo_edit_field", { sessionId, generation, pageId, index:0, field:"_id" }).then(result => {
      if (!active) return;
      setReadOnly(!(result?.field === "_id" && result.captureId === null
        && typeof result.databaseUser === "string" && result.readOnly === false));
    }).catch(reason => {
      if (!active) return;
      setReadOnly(true);
      if (readError(reason).kind === "stale") stale();
    });
    return () => { active = false; };
  }, [checkingAccess, page, hidden, setReadOnly, stale]);
  const restricted = readOnly || edit.denied.has(name);
  const status = hold || error ? "Read unavailable" : busy ? (data ? "Reading documents…" : "Reading first page…")
    : end === "document_too_large" ? "Read stopped · document limit"
    : end === "unrepresentable" ? "Read stopped · BSON representation" : "Paged by key in both directions";
  const statusLine = <span className="mg-read-status" role="status" title="Up to 1 MiB of encoded document data per page and 256 KiB per raw BSON document.">
    <MongoIcon name="cursor" />{edit.state.receipt?.status === "unknown" ? "Original write outcome unknown" : status}</span>;
  const paged = !!data && docs.length > 0 && !hold && !error;
  const step = (next: Parameters<typeof turn>[0]) => beforeRead(() => { setSizeProblem(""); void turn(next); });
  const pager = data && <TableDataPager page={number} rowCount={docs.length} pageSize={limit} pageSizeLabel="Documents per page"
    onPageSize={size => {
      if (!MONGO_PAGE_SIZES.includes(size)) { setSizeProblem("MongoDB pages hold at most 100 documents. Choose 25, 50 or 100."); return; }
      beforeRead(() => { setSizeProblem(""); setLimit(size); void open(size, name, applied, { sort, comparison }); });
    }}
    first={() => step("first")} previous={() => step("previous")} next={() => step("next")} last={() => step("last")}
    canPrevious={!!data.hasPrevious} canNext={hasNext(page)} fromEnd={!!data.fromEnd} rowStart={rowStart(page)}
    total={data.rowCount ?? null} estimate={data.estimate ?? null} count={() => step("count")}
    counting={reading?.label === "Counting documents"} slow={slow} disabled={!ready}
    goToKey={{ label: "_id", go: text => step({ key: text }) }} navigationProblem={sizeProblem || problem}>{statusLine}</TableDataPager>;
  return <section hidden={hidden} className="mg-panel" id="collection-view" role="tabpanel" aria-labelledby={documentTabId("tab-collection")}>
    <header className="mg-heading"><div className="mg-title"><span className="mg-symbol"><MongoIcon name="collection" /></span>
      <div><h1 title={name}>{name}</h1></div></div><span className="mg-read-only"><Icon name={restricted ? "shield" : "edit"} />{verifyFirst ? "Verify the earlier write to resume editing"
        : checkingAccess ? "Checking edit access…" : restricted ? "Read only" : "Field editing"}</span></header>
    <div className="mg-tools">
      <button id="filter" className="mg-button" disabled={!ready} aria-haspopup="dialog" onClick={() => edit.beforeLeave(() => setFiltering({ kind: "filter" }))}><MongoIcon name="filter" />Filter…</button>
      <button className="mg-button" disabled={!ready} aria-haspopup="dialog" onClick={() => edit.beforeLeave(() => setFiltering({ kind: "identity" }))}>Find _id…</button>
      {data && <div className="mg-sort">
      <label><span>Sort field </span><select aria-label="Sort field" ref={sortField} value={sort?.field ?? "_id"} disabled={!ready} onChange={event =>
        changeSort({ field: event.target.value, descending: sort?.descending ?? false })}>{[...new Set(["_id", ...(sort ? [sort.field] : []), ...docs.flatMap(doc => doc.cells?.filter(cell =>
        !cell.field.startsWith("$") && !cell.field.includes(".")).map(cell => cell.field) ?? [])])].map(field => <option key={field}>{field}</option>)}</select></label>
      <button className="mg-button" disabled={!ready} aria-label={sort?.descending ? "Sort ascending" : "Sort descending"} onClick={() =>
        changeSort({ field: sort?.field ?? "_id", descending: !(sort?.descending ?? false) })}>
        <span>{sort?.descending ? "Sort ascending" : "Sort descending"}</span>
        <span aria-hidden="true">{sort?.descending ? "↑ Asc" : "↓ Desc"}</span>
      </button>
    </div>}
      <button id="refresh" className="mg-button" disabled={!ready} onClick={() => edit.beforeLeave(refresh)} title="Read again from the first document"><Icon name="refresh" />Refresh</button>
      {error && (applied || sort) && <button className="mg-button" disabled={busy || hold} onClick={resetQuery}>Reset filter and sort</button>}
      <button className="mg-button mg-primary" disabled={!ready || !!docs.length && restricted || edit.denied.has(name) || verifyFirst} onClick={() => edit.beforeLeave(() => setInserting(true))}><Icon name="plus"/>Insert document…</button>
      <UncertainWrites grid={grid} label="View uncertain document write"/>
      {revealInExplorer && <button className="mg-button mg-reveal" aria-label="Reveal in Explorer" title="Reveal in Explorer" onClick={revealInExplorer}>
        <Icon name="search"/><span>Reveal in Explorer</span></button>}
      <button id="open-aggregation" className="mg-button" disabled={hold || edit.busy} onClick={aggregate}><MongoIcon name="pipeline" />Aggregation…</button>
    </div>
    {grid.error && !grid.review && !inserting && <p role="alert" className="nosql-mutation-status">{grid.error}</p>}
    {(applied || sort) && <div role="group" aria-label="Active filters and sorts" className="grid-query-chips">
      {applied && <GridQueryChip label={summary} description={"filter " + applied.field} disabled={!ready}
        edit={() => edit.beforeLeave(() => setFiltering({ kind: comparison?.kind === "identity" ? "identity" : "filter" }))}
        remove={() => edit.beforeLeave(clear)}/>}
      {sort && <GridQueryChip label={"1 " + sort.field + (sort.descending ? " ↓" : " ↑")}
        description={"sort 1 " + sort.field + (sort.descending ? " descending" : " ascending")} disabled={!ready}
        edit={() => sortField.current?.focus()} remove={() => changeSort(null)}/>}
    </div>}
    {notice && <div className="mg-notice" role="status"><Icon name="warning" />{notice}</div>}
    {edit.state.mode === "browse" && <EditBanner edit={edit} collection={name}/>}
    {(!docs.length || hold) && edit.state.mode !== "browse" ? <MongoEditPane edit={edit} fresh={fresh}/>
      : hold ? <MongoState title="Collection session changed" icon="session" body="Open the collection again to read from the start on the new session.">
      <button id="mg-reopen" className="mg-button mg-primary" onClick={reopen}><MongoIcon name="collection" />Reopen collection</button></MongoState>
      : error ? <ErrorState fault={error} retry={refresh} back={back} />
      : !page || !data ? <MongoState title="Reading documents…" body="Waiting for the read on the current collection session." icon="file">
        {slow && <SlowReadNotice read={slow}/>}</MongoState>
      : docs.length ? <Documents key={scope} checkingAccess={checkingAccess} page={page} docs={docs} before={before} busy={busy || edit.busy || grid.busy || !!grid.review}
          restoreField={restored?.scope === scope ? restored?.field : undefined}
          onStale={stale} edit={edit} target={target} collection={name} fresh={fresh} permission={setReadOnly} stage={stage} sort={sort}
          findIdentity={findIdentity} visible={!hidden} verifyFirst={verifyFirst} writable={!restricted && !verifyFirst} filterField={filterField} setSort={changeSort} appliedField={applied?.field}
          draftGuard={draftGuard} appliedUpdate={appliedUpdate}/>
      : stopped ? <MongoState icon="warning" title="Read stopped before the first document" body={end === "document_too_large"
        ? "The next document exceeds the read limit. No part of that document was returned."
        : "The BSON field structure cannot be represented faithfully in JSON. The cursor has ended."} />
      : applied ? <MongoState title="No matching documents" icon="search" body="No document matched this field, BSON type and value on this read.">
          <button className="mg-button" onClick={clear}><Icon name="close" />Clear filter</button></MongoState>
      : <MongoState title="No documents on this read" icon="file" body="The collection returned an empty page." />}
    {paged ? pager : <footer className="mg-browse-foot">{statusLine}</footer>}
    {filtering && <MongoFilter docs={docs} database={target.database} collection={name} applied={applied} identity={filtering.kind === "identity"}
      preferredField={filtering.field} preferredValue={filtering.valueEjson} comparison={comparison} dismiss={() => setFiltering(null)} submit={async (value, nextComparison) => {
        const guard = draftGuard.current;
        if (guard && !await new Promise<boolean>(resolve => guard(() => resolve(true), () => resolve(false)))) return false;
        const result = await open(limit, name, value, { sort, comparison: nextComparison });
        if (result?.error?.kind === "invalid_filter") {
          void open(limit, name, applied, { sort, comparison });
          return result.error.message;
        }
        if (result) { setApplied(value); setComparison(nextComparison); }
      }} />}
    {inserting && <MongoInsert close={() => setInserting(false)} stage={fields => stage({ kind: "insert", fields })} busy={grid.busy} error={grid.error}/>}
    <MongoMutationReview grid={grid} refresh={refresh}/>
  </section>;
}
