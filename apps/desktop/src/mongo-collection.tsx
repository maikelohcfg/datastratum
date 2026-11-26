import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { KeyboardEvent, ReactNode } from "react";
import type { MongoDesktopError, MongoDesktopPage, MongoDocumentSummary, MongoEqualityFilter } from "../../../packages/contracts/src/index";
import { Icon, type IconName } from "./icons";
import { MongoFilter } from "./mongo-filter";
import { MongoInspector } from "./mongo-inspector";
import type { MongoEditing } from "./mongo-edit";
import { EditBanner, MongoEditPane } from "./mongo-edit-pane";
import { hasNext, useMongoRead } from "./mongo-read";
import type { Target } from "./native";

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

function Documents({ page, docs, number, before, busy, next, onStale, edit, target, collection, fresh, permission }: {
  page: MongoDesktopPage; docs: MongoDocumentSummary[]; number: number; before: number; busy: boolean; next: () => void; onStale: () => void;
  edit: MongoEditing; target: Target; collection: string; fresh: (id?: string) => void; permission: (readOnly: boolean) => void;
}) {
  const [selected, setSelected] = useState(0), [detail, setDetail] = useState(false);
  const list = useRef<HTMLDivElement>(null);
  const restoreList = useRef(false);
  const listFocus = (i: number) => list.current?.querySelectorAll<HTMLButtonElement>('[role="option"]')[i]?.focus();
  useLayoutEffect(() => { if (number > 1) listFocus(0); }, [number]);
  useLayoutEffect(() => {
    if (restoreList.current && !detail) {
      listFocus(selected);
      restoreList.current = false;
    }
  }, [detail, selected]);
  const back = () => {
    if (!detail) { listFocus(selected); return; }
    restoreList.current = true;
    setDetail(false);
  };
  function open(index: number, keyboard = false) {
    if (busy) return;
    const enter = keyboard || matchMedia("(max-width: 800px)").matches;
    const move = () => {
      setSelected(index); setDetail(enter);
      if (!enter) listFocus(index);
      else if (detail && index === selected) document.getElementById("detail")?.focus();
    };
    if (index !== selected) edit.beforeLeave(move); else move();
  }
  function keys(event: KeyboardEvent<HTMLDivElement>) {
    if (busy) return;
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
    if (i !== selected) edit.beforeLeave(() => { setSelected(i); setDetail(false); listFocus(i); });
  }
  return <div className="mg-browser" data-view={detail || edit.state.mode !== "browse" ? "detail" : "list"}>
    <section className="mg-master" aria-label="Document list">
      <header><h2>Documents</h2><span><MongoIcon name="sort" />_id ascending</span></header>
      <div className="mg-list-scroll"><div id="page-list" role="listbox" aria-label="Page documents"
        aria-describedby="mg-doc-keys" onKeyDown={keys} ref={list}>
        {docs.map((doc, i) => <button key={i} type="button" role="option" className="mg-doc-row"
          aria-selected={selected === i} disabled={busy} tabIndex={selected === i ? 0 : -1}
          aria-label={"Document " + (before + i + 1) + ", _id " + doc.id} title={doc.id}
          onClick={() => open(i)}><span className="mg-doc-symbol"><Icon name="file" /></span>
          <span className="mg-doc-lines"><strong>{doc.id}</strong><small>{doc.preview}</small></span></button>)}
      </div></div>
      <footer className="mg-list-pager"><div aria-live="polite"><strong>Page {number}</strong>
        <span>{docs.length} {docs.length === 1 ? "document" : "documents"}</span></div>
        <button id="next" className="mg-button" onClick={next} disabled={!hasNext(page) || busy}>Next page<Icon name="chevron" /></button>
      </footer>
    </section>
    <MongoInspector key={selected} page={page} index={selected} onBack={back} enterDetails={detail} onStale={() => { if (!busy) onStale(); }}
      edit={edit} target={target} collection={collection} fresh={fresh} permission={permission}/>
    <span id="mg-doc-keys" className="mg-sr">Use Up, Down, Home and End to select a document on this page. Enter opens its fields. Escape returns to the list.</span>
  </div>;
}

const terminalNotice = {
  document_too_large: "Browsing stopped before an oversized document. This page is available to inspect. The cursor has ended.",
  unrepresentable: "The next document has a BSON field structure that cannot be represented faithfully in JSON. This page is available to inspect. The cursor has ended.",
};

export function MongoCollection({ target, name, hold, reopen, stale, back, edit, aggregate, hidden, sourceReady }: {
  target: Target; name: string; hold: boolean; reopen: () => void; stale: () => void; back: () => void;
  edit: MongoEditing; aggregate: () => void; hidden: boolean; sourceReady: (ready: boolean) => void;
}) {
  const { page, number, before, busy, error, next, open, reset } = useMongoRead(target.sessionId, "collection");
  const [applied, setApplied] = useState<MongoEqualityFilter | null>(null), [limit, setLimit] = useState(25);
  const [filtering, setFiltering] = useState(false);
  const [readOnly, setReadOnly] = useState(true);
  useEffect(() => {
    if (hold) { reset(); setFiltering(false); }
    else void open(25, name);
    setApplied(null);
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
    ? "This page reached its byte budget. Next page continues with the next unread document." : "";
  const summary = applied ? applied.field + " = " + applied.valueEjson : "All documents";
  const ready = !!data && !busy && !hold && !edit.busy;
  const refresh = () => { void open(limit, name, applied); };
  const clear = () => { setApplied(null); void open(limit, name); };
  const fresh = (id?: string) => {
    if (hold) { reopen(); return; }
    const filter = id ? { field: "_id", valueEjson: JSON.stringify({ $oid: id }) } : applied;
    setApplied(filter); void open(limit, name, filter);
  };
  const restricted = readOnly || edit.denied.has(name);
  const status = hold || error ? "Cursor unavailable" : busy ? (data ? "Reading next page…" : "Reading first page…")
    : end === "document_too_large" ? "Cursor ended · document limit"
    : end === "unrepresentable" ? "Cursor ended · BSON representation" : end === "more" ? "Forward cursor available" : "End of this read";
  return <section hidden={hidden} className="mg-panel" id="collection-view" role="tabpanel" aria-labelledby="tab-collection">
    <header className="mg-heading"><div className="mg-title"><span className="mg-symbol"><MongoIcon name="collection" /></span>
      <div><h1 title={name}>{name}</h1><p>Collection</p></div></div><span className="mg-read-only"><Icon name={restricted ? "shield" : "edit"} />{restricted ? "Read only" : "Field editing"}</span></header>
    <div className="mg-tools">
      <button id="filter" className="mg-button" disabled={!ready} aria-haspopup="dialog" onClick={() => edit.beforeLeave(() => setFiltering(true))}><MongoIcon name="filter" />Filter…</button>
      <div className="mg-filter-state" data-active={!!applied}><span title={summary}>{summary}</span>
        {applied && <button className="icon-button" aria-label="Clear filter" disabled={!ready} onClick={() => edit.beforeLeave(clear)}><Icon name="close" /></button>}</div>
      <button id="refresh" className="mg-button" disabled={!ready} onClick={() => edit.beforeLeave(refresh)} title="Read again from the first document"><Icon name="refresh" />Refresh</button>
      <button id="open-aggregation" className="mg-button" disabled={hold || edit.busy} onClick={aggregate}><MongoIcon name="pipeline" />Aggregation…</button>
    </div>
    {notice && <div className="mg-notice" role="status"><Icon name="warning" />{notice}</div>}
    {(!docs.length || hold) && edit.state.mode === "browse" && <EditBanner edit={edit} collection={name}/>}
    {(!docs.length || hold) && edit.state.mode !== "browse" ? <MongoEditPane edit={edit} fresh={fresh}/>
      : hold ? <MongoState title="Collection session changed" icon="session" body="Open the collection again to read from the start on the new session.">
      <button id="mg-reopen" className="mg-button mg-primary" onClick={reopen}><MongoIcon name="collection" />Reopen collection</button></MongoState>
      : error ? <ErrorState fault={error} retry={refresh} back={back} />
      : !page || !data ? <MongoState title="Reading documents…" body="Waiting for the read on the current collection session." icon="file" />
      : docs.length ? <Documents key={page.pageId} page={page} docs={docs} number={number} before={before} busy={busy || edit.busy} next={() => edit.beforeLeave(() => void next())}
          onStale={stale} edit={edit} target={target} collection={name} fresh={fresh} permission={setReadOnly}/>
      : stopped ? <MongoState icon="warning" title="Read stopped before the first document" body={end === "document_too_large"
        ? "The next document exceeds the read limit. No part of that document was returned."
        : "The BSON field structure cannot be represented faithfully in JSON. The cursor has ended."} />
      : applied ? <MongoState title="No matching documents" icon="search" body="No document matched this field, BSON type and value on this read.">
          <button className="mg-button" onClick={clear}><Icon name="close" />Clear filter</button></MongoState>
      : <MongoState title="No documents on this read" icon="file" body="The collection returned an empty page." />}
    <footer className="mg-browse-foot"><span role="status" title="Up to 1 MiB of encoded document data per page and 256 KiB per raw BSON document.">
      <MongoIcon name="cursor" />{edit.state.receipt?.status === "unknown" ? "Original write outcome unknown" : status}</span><label htmlFor="page-size">Documents per page</label>
      <select id="page-size" value={limit} disabled={!ready} onChange={event => {
        const size = Number(event.target.value); edit.beforeLeave(() => { setLimit(size); void open(size, name, applied); });
      }}>{[10, 25, 50, 100].map(n => <option key={n}>{n}</option>)}</select>
    </footer>
    {filtering && <MongoFilter database={target.database} collection={name} applied={applied} dismiss={() => setFiltering(false)}
      submit={async value => {
        const result = await open(limit, name, value);
        if (result?.error?.kind === "invalid_filter") {
          void open(limit, name, applied);
          return result.error.message;
        }
        if (result) setApplied(value);
      }} />}
  </section>;
}
