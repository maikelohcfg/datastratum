import { ExplorerSearch, useExplorerBranch } from "./explorer-search";
import { createPortal } from "react-dom";
import { createContext, useContext, useEffect, useLayoutEffect, useRef, useState, type FocusEvent, type ReactNode } from "react";
import type { ProfileSummary, SqliteCatalogObjects } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { copyExplorerName, ExplorerActionMenu, type ExplorerMenuItem } from "./explorer-action-menu";
import { explorerObjectKey, explorerObjectName, localObject, networkObject, qualifiedExplorerName, type ExplorerObject, type ExplorerReveal, type ScopedExplorerObject } from "./explorer-identity";
import { catalogObjects, watchSqliteSchema } from "./sqlite-catalog-native";
import type { FileReceipt } from "./sqlite-file-native";
import { duckdbDataRelations } from "./duckdb-source-native";
import { discoverNames } from "./explorer-native";
import { Icon, type IconName } from "./icons";
import { catalogOwner, mysqlObjects } from "./mysql-catalog-data";
import { mysqlFamily } from "./mysql-profile";
import { keyFamily, schemaObjects, signalReady, type SessionContext, type Target } from "./native";
import { engineLabels, environmentLabels, profileEngine, savedLabel, type ExplorerProfiles } from "./profiles";
import { nativeMessage } from "./sql-native";
import { isSqlServer, server as sqlServer } from "./sqlserver-native";
import type { ExplorerAction } from "./workspace-documents";

export type Source = { workspace: string; context: SessionContext; fileLabel?: string };
export type DatabaseSource = { workspace: string; target: Target };
export type RetainedDatabase = DatabaseSource | { workspace: string; target: null; label: string; unavailable: boolean };
type Dispatch = (workspace: string, action: ExplorerAction) => void;
type ReserveSelection = () => Select;
type Selection = { workspace: string; sessionId: string; query: boolean; label: string; schema?: string };
type Select = (selection: Selection | null) => void;
type Page<T> = { entries: T[]; next: string | null; message?: string | null };

type Navigation = {
  activeObject: ScopedExplorerObject | null;
  reveal: ExplorerReveal | null;
  liveDatabases: DatabaseSource[];
  sessionAvailable: (workspace: string, sessionId: string) => boolean;
  checkCatalog: (workspace: string, sessionId: string, message: string) => void;
  parentWorkspace: (key: string) => string;
  notice: (message: string) => void;
  clearReveal: () => void;
  browse?: { workspace: string; sessionId: string; serial: number; quiet?: boolean } | null;
  home?: { workspace: string; sessionId: string; schema: string; node: HTMLDivElement; select: (selection: Selection) => void } | null;
};
const ExplorerNavigation = createContext<Navigation | null>(null);

function useObjectNavigation(workspace: string, sessionId: string, schema?: string) {
  const navigation = useContext(ExplorerNavigation)!;
  const reveal = navigation.reveal?.workspace === workspace && navigation.reveal.object.sessionId === sessionId
    && (schema === undefined || navigation.reveal.object.schema === schema) ? navigation.reveal : null;
  const current = navigation.activeObject?.workspace === workspace && navigation.activeObject.object.sessionId === sessionId
    ? navigation.activeObject.object : null;
  return { reveal, current, notice: navigation.notice };
}

function transferSupported(object: ExplorerObject) {
  return object.kind === "relation" || object.kind === "collection";
}

function objectMenu(workspace: string, object: ExplorerObject, run: () => void, dispatch: Dispatch, notice: Navigation["notice"], diagram: boolean, data = true, transfer = true): ExplorerMenuItem[] {
  return [
    ...(data ? [{ label: object.kind === "collection" ? "Open collection" : "Open Table Data", icon: "table" as const, run }] : []),
    ...(diagram ? [{ label: "Show in diagram", icon: "schema" as const, run: () => dispatch(workspace, { kind: "diagram-object", object: { schema: object.schema, name: object.name } }) }] : []),
    { label: "Copy qualified name", icon: "file", run: () => copyExplorerName(qualifiedExplorerName(object), notice) },
    ...(data && diagram && transfer && transferSupported(object) ? [{ label: "Transfer data…", icon: "activity" as const, run: () => dispatch(workspace, { kind: "transfer-object", object }) }] : []),
  ];
}

function focusedObject(reveal: ExplorerReveal | null) {
  return reveal ? { key: explorerObjectKey(reveal.object), serial: reveal.serial } : null;
}

function usePages<T>(workspace: string, sessionId: string, read: (after: string | null) => Promise<Page<T>>) {
  const { checkCatalog } = useContext(ExplorerNavigation)!;
  const [pages, setPages] = useState<Page<T>>({ entries: [], next: null });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const ticket = useRef(0);
  const pending = useRef(false);
  const [started, setStarted] = useState(false);
  async function load(after: string | null) {
    if (pending.current) return;
    pending.current = true;
    const issued = ++ticket.current;
    setStarted(true); setBusy(true); setError("");
    try {
      const page = await read(after);
      if (issued === ticket.current) setPages(previous => ({ ...page, entries: after ? [...previous.entries, ...page.entries] : page.entries }));
    } catch (reason) {
      if (issued === ticket.current) {
        const message = nativeMessage(reason, "Could not list these objects.");
        setError(message);
        checkCatalog(workspace, sessionId, message);
      }
    } finally {
      if (issued === ticket.current) { pending.current = false; setBusy(false); }
    }
  }
  useEffect(() => {
    void load(null);
    return () => { ticket.current++; pending.current = false; };
  }, []);
  function invalidate() {
    // Restart even during pagination. The new ticket retires an older reply.
    pending.current = false;
    setPages({ entries: [], next: null });
    void load(null);
  }
  return { ...pages, busy, error, started, more: () => void load(pages.next), reload: () => void load(null), invalidate };
}

function parentToggle(list: Element | null) {
  return list?.parentElement?.querySelector<HTMLButtonElement>(":scope > .explorer-line > button[aria-expanded]");
}

// A Retry button disappears as loading starts. Return keyboard users to
// the same search or branch, and announce only the text as a live status.
function TreeNote({ children, retry }: { children: ReactNode; retry?: () => void }) {
  return <li className="tree-note"><span role="status">{children}</span>
    {retry && <> <button className="text-action" onClick={event => {
      const list = event.currentTarget.closest("ul");
      const search = list?.querySelector<HTMLInputElement>(":scope > .explorer-catalog-search input");
      (search ?? parentToggle(list))?.focus();
      retry();
    }}>Retry</button></>}
  </li>;
}

function PageStatus({ page, empty, partial, more, auto = false }: {
  page: Pick<ReturnType<typeof usePages>, "busy" | "error" | "message" | "entries" | "next" | "more" | "reload" | "started">;
  empty: string; partial?: string; more: string; auto?: boolean;
}) {
  const sentinel = useRef<HTMLLIElement>(null);
  const morePage=useRef(page.more); morePage.current=page.more;
  useEffect(() => {
    if (!auto || page.busy || page.error || !page.next || !sentinel.current) return;
    const node=sentinel.current;
    const observer=new IntersectionObserver(entries=>{if(entries.some(entry=>entry.isIntersecting))morePage.current();},
      {root:node.closest(".window-explorer"),rootMargin:"0px 0px 55px"});
    observer.observe(node);
    return () => observer.disconnect();
  },[auto,page.busy,page.error,page.next]);
  const emptyMessage = page.next ? partial : empty;
  return <>{page.busy && <TreeNote>Loading…</TreeNote>}
    {page.error && <TreeNote retry={page.reload}>{page.error}</TreeNote>}
    {page.message && <TreeNote>{page.message}</TreeNote>}
    {page.started && !page.busy && !page.error && !page.message && !page.entries.length && emptyMessage && <TreeNote>{emptyMessage}</TreeNote>}
    {page.next && <li ref={sentinel}><button className="text-action explorer-more" disabled={page.busy} onClick={page.more}>{more}</button></li>}
  </>;
}

function Branch({ name, icon, open, toggle, children, meta, actions, current, menu, anchorRef, profileId }: {
  name: string; icon: IconName; open: boolean; toggle: () => void; children?: ReactNode;
  meta?: string; actions?: ReactNode; current?: boolean; menu?: ExplorerMenuItem[];
  anchorRef?: React.Ref<HTMLButtonElement>; profileId?: string;
}) {
  const anchor = <button ref={anchorRef} className="tree-line" title={catalogText([name, meta].filter(Boolean).join(" · ")).text} aria-expanded={open} aria-current={current ? "true" : undefined} onClick={toggle}>
      <Icon name="chevron" className="branch-arrow"/><Icon name={icon}/>
      <span className="explorer-node-label"><bdi>{catalogText(name).text}</bdi>{meta && <small>{meta}</small>}</span>
    </button>;
  return <li data-live-profile={profileId}><div className="explorer-line">{menu?.length ? <ExplorerActionMenu anchor={anchor} label={"Actions for " + catalogText(name).text} items={menu}/> : anchor}{actions}
  </div>{children}</li>;
}

function useBrowseBranch(browse: Navigation["browse"], expand: () => void) {
  const anchor = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    if (!browse) return;
    expand();
    if (browse.quiet) return;
    const frame = requestAnimationFrame(() => {
      anchor.current?.scrollIntoView({ block: "nearest" });
      anchor.current?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(frame);
  }, [browse?.serial]);
  return anchor;
}

function Action({ icon, children, run, label }: { icon: IconName; children: ReactNode; run: () => void; label?: string }) {
  return <li><button className="tree-item" onClick={run} aria-label={label}><Icon name={icon}/><span>{children}</span></button></li>;
}

export type ObjectRow = {
  name: string; icon: IconName; run: () => void; id?: number; label?: string; current?: boolean; disabled?: boolean;
  object?: ExplorerObject; menu?: ExplorerMenuItem[]; catalogOnly?: boolean;
};
type HomeList = {
  sessionId: string; schema?: string; collections?: boolean; allRows?: ObjectRow[];
  page: Pick<ReturnType<typeof usePages>, "started" | "busy" | "error" | "message" | "next" | "more" | "reload">;
};
const objectRowHeight = 26;

export function ObjectRows({ rows, workspace, catalog, scrollContainer = ".window-explorer", reveal = null }: {
  rows: ObjectRow[]; workspace?: string; catalog?: HomeList; scrollContainer?: string; reveal?: { key: string; serial: number } | null;
}) {
  const navigation = useContext(ExplorerNavigation);
  useExplorerBranch(workspace, catalog?.allRows ?? rows);
  const home = navigation?.home;
  const sessionId = catalog?.sessionId ?? rows[0]?.object?.sessionId;
  const schema = catalog?.schema;
  const atHome = home && (catalog || rows[0]?.object?.kind === "relation") && workspace === home.workspace && sessionId === home.sessionId
    && (schema === undefined || schema === home.schema);
  const list = useRef<HTMLUListElement>(null);
  const [bounds, setBounds] = useState<[number, number]>([0, 80]);
  const [focused, setFocused] = useState<number | null>(null);
  const [requestedFocus, setRequestedFocus] = useState<number | null>(null);
  const lastReveal = useRef<number | undefined>(undefined);
  const revealIndex = reveal && lastReveal.current !== reveal.serial ? rows.findIndex(row => row.object && explorerObjectKey(row.object) === reveal.key) : -1;
  const windowed = rows.length > 80;
  useLayoutEffect(() => {
    const node = list.current, viewport = node?.closest<HTMLElement>(scrollContainer);
    if (!windowed || !node || !viewport) return;
    function measure() {
      if (!node || !viewport) return;
      const top = viewport.getBoundingClientRect().top - node.getBoundingClientRect().top;
      const from = Math.max(0, Math.floor(top / objectRowHeight) - 10);
      const to = Math.min(rows.length, Math.max(0, Math.ceil((top + viewport.clientHeight) / objectRowHeight) + 10));
      setBounds(bounds => bounds[0] === from && bounds[1] === to ? bounds : [from, to]);
    }
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(viewport); observer.observe(node);
    viewport.addEventListener("scroll", measure, { passive: true });
    return () => { observer.disconnect(); viewport.removeEventListener("scroll", measure); };
  }, [windowed, rows.length, scrollContainer]);
  useLayoutEffect(() => {
    const index = revealIndex >= 0 ? revealIndex : requestedFocus;
    if (index === null) return;
    const button = list.current?.querySelector<HTMLButtonElement>(`button[data-object-row="${index}"]`);
    if (!button || !button.getClientRects().length) return;
    if (revealIndex >= 0) lastReveal.current = reveal?.serial;
    button.focus({ preventScroll: true });
    button.scrollIntoView({ block: "nearest" });
    setRequestedFocus(null);
  });
  const results = atHome && createPortal(<HomeObjects key={JSON.stringify([home.workspace, sessionId, schema])} rows={catalog?.allRows ?? rows}
    schema={schema} collections={!!catalog?.collections} page={catalog?.page}
    available={() => !!navigation?.sessionAvailable(home.workspace, home.sessionId)}/>, home.node);
  if (!rows.length) return results || null;
  const [start, end] = windowed ? bounds : [0, rows.length];
  const visible = rows.slice(start, end).map((row, index) => ({ row, index: index + start }));
  for (const index of new Set([focused, requestedFocus, revealIndex])) {
    if (index !== null && rows[index] && (index < start || index >= end)) visible.push({ row: rows[index], index });
  }
  visible.sort((a, b) => a.index - b.index);
  return <li><ul ref={list} className="explorer-object-rows" data-windowed={windowed}
    style={windowed ? { height: rows.length * objectRowHeight } : undefined}
    onBlur={event => {
      if (!event.currentTarget.contains(event.relatedTarget) && !(event.relatedTarget instanceof Element && event.relatedTarget.closest(".explorer-context-menu"))) setFocused(null);
    }}
    onKeyDown={event => {
      if (event.defaultPrevented || !(event.target instanceof HTMLButtonElement) || event.target.dataset.objectRow === undefined) return;
      const index = Number(event.target.dataset.objectRow);
      const next = event.key === "ArrowDown" ? index + 1 : event.key === "ArrowUp" ? index - 1
        : event.key === "Home" ? 0 : event.key === "End" ? rows.length - 1
        : event.key === "Tab" ? index + (event.shiftKey ? -1 : 1) : index;
      if (next === index || next < 0 || next >= rows.length) return;
      event.preventDefault(); setRequestedFocus(next);
    }}>
    {visible.map(({ row, index }) => {
      const anchor = <button className="tree-item" data-object-row={index} aria-current={row.current || undefined} disabled={row.disabled}
        onFocus={() => setFocused(index)} onClick={row.run}><Icon name={row.icon}/><span><bdi>{row.label ?? catalogText(row.name).text}</bdi></span></button>;
      return <li key={row.id ?? (row.object ? explorerObjectKey(row.object) : row.name)} style={windowed ? { top: index * objectRowHeight } : undefined}
        aria-posinset={windowed ? index + 1 : undefined} aria-setsize={windowed ? rows.length : undefined}>
        <div className="explorer-line">{row.menu ? <ExplorerActionMenu anchor={anchor} label={"Actions for " + (row.object ? explorerObjectName(row.object) : row.name)} items={row.menu}/> : anchor}</div>
      </li>;
    })}
  </ul>
    {results}
  </li>;
}

// Reuse Explorer's current object identities, cursors and grants. A second catalog
// request here can invalidate the first page in engines such as SQLite.
function HomeObjects({ rows, collections, databases, schema, page, available }: {
  rows: ObjectRow[]; collections?: boolean; databases?: boolean; schema?: string; page?: HomeList["page"]; available: () => boolean;
}) {
  const [filter, setFilter] = useState("");
  const [limit, setLimit] = useState(12);
  const query = filter.trim().toLowerCase();
  const matches = query ? rows.filter(row => (row.label ?? row.name).toLowerCase().includes(query)) : rows;
  const title = databases ? "Databases" : collections ? "Collections" : "Tables and views";
  const loading = page && (!page.started || page.busy);
  function open(row: ObjectRow) {
    if (!row.disabled && available()) row.run();
  }
  return <section className="home-objects" aria-label={title}>
    <div><h3>{title}</h3><small>{schema && <><bdi>{catalogText(schema).text}</bdi> · </>}{rows.length.toLocaleString()} loaded</small></div>
    <input type="search" aria-label={"Find in loaded " + title.toLowerCase()} placeholder={databases ? "Find a database…" : collections ? "Find a collection…" : "Find a table or view…"}
      maxLength={128} value={filter} onChange={event => { setFilter(event.target.value); setLimit(12); }}
      onKeyDown={event => {
        if (event.key === "Enter" && !event.nativeEvent.isComposing && !event.repeat && matches.length === 1) {
          event.preventDefault(); open(matches[0]);
        }
      }}/>
    <ul>{matches.slice(0, limit).map(row => {
      const text = row.label ?? catalogText(row.name).text;
      return <li key={row.object ? explorerObjectKey(row.object) : text}>
        <button type="button" aria-label={(databases ? "Open database " : row.catalogOnly ? "Show catalog for " : "Open data for ") + text} title={text} disabled={row.disabled} onClick={() => open(row)}>
          <Icon name={row.icon}/><bdi>{text}</bdi><span>{databases ? "Open database" : row.catalogOnly ? "Catalog" : "Open data"}</span><Icon name="chevron"/>
        </button>
      </li>;
    })}</ul>
    {matches.length > limit && <button className="text-action" onClick={() => setLimit(limit + 24)}>Show more loaded objects</button>}
    {loading && <p role="status">Loading {title.toLowerCase()}…</p>}
    {!loading && !matches.length && !page?.error && <p role="status">{query
      ? "No match in the loaded list." : "No visible " + title.toLowerCase() + ". Check the database or search in Explorer."}</p>}
    {page?.message && <p role="status">{page.message}</p>}
    {page?.error && <><p role="status">{page.error}</p>
      <button className="text-action" onClick={() => { if (available()) (page.next ? page.more : page.reload)(); }}>Retry listing</button></>}
    {page?.next && !page.error && matches.length <= limit && <button className="text-action" disabled={loading}
      onClick={() => { if (available()) { setLimit(limit + 24); page.more(); } }}>Load more {title.toLowerCase()}</button>}
  </section>;
}

function matchingObject(current: ExplorerObject | null, object: ExplorerObject) {
  return !!current && explorerObjectKey(current) === explorerObjectKey(object);
}

function usePinnedObject<T>(reveal: ExplorerReveal | null, listed: boolean, find: (name: string, signal: AbortSignal) => Promise<T | null>, notice: Navigation["notice"]) {
  const { checkCatalog } = useContext(ExplorerNavigation)!;
  const [pin, setPin] = useState<{ serial: number; object: T } | null>(null);
  const request = reveal?.serial;
  useEffect(() => {
    if (!reveal || listed) return;
    const controller = new AbortController();
    const { signal } = controller;
    void find(reveal.object.name, signal).then(object => {
      if (signal.aborted) return;
      if (object) setPin({ serial: reveal.serial, object });
      else notice("This object is unavailable in Explorer.");
    }, reason => {
      if (signal.aborted) return;
      const message = nativeMessage(reason, "This object could not be revealed in Explorer.");
      notice(message);
      checkCatalog(reveal.workspace, reveal.object.sessionId, message);
    });
    return () => controller.abort();
  }, [request, listed]);
  return pin?.serial === request ? pin?.object : undefined;
}

function useReachObject<T>(reveal: ExplorerReveal | null, page: ReturnType<typeof usePages<T>>, matches: (row: T) => boolean, notice: Navigation["notice"]) {
  const done = useRef<number | null>(null);
  useEffect(() => {
    if (!reveal || done.current === reveal.serial || !page.started || page.busy) return;
    if (page.entries.some(matches)) { done.current = reveal.serial; return; }
    if (!page.error && page.next) { page.more(); return; }
    done.current = reveal.serial;
    notice(page.error || "This object is unavailable in Explorer.");
  }, [reveal?.serial, page.started, page.entries, page.next, page.busy, page.error]);
}

function SchemaBranch({ source, schema, dispatch, select }: { source: DatabaseSource; schema: string; dispatch: Dispatch; select: Select }) {
  const { reveal } = useObjectNavigation(source.workspace, source.target.sessionId, schema);
  const { browse, home } = useContext(ExplorerNavigation)!;
  const homeDefault = home?.workspace === source.workspace && home.sessionId === source.target.sessionId && schema === home.schema;
  const browseDefault = browse?.workspace === source.workspace && browse.sessionId === source.target.sessionId && schema === source.target.schema;
  const launchDefault = !!source.target.environmentLaunched && schema === source.target.schema;
  const [open, setOpen] = useState(launchDefault);
  const [visited, setVisited] = useState(launchDefault);
  useLayoutEffect(() => { if (reveal || browseDefault || homeDefault) { setVisited(true); setOpen(true); } }, [reveal?.serial, browseDefault && browse?.serial, homeDefault]);
  return <Branch name={schema} icon="schema" open={open} toggle={() => {
    select({ workspace: source.workspace, sessionId: source.target.sessionId, query: true, schema, label: source.target.connectionName + " / " + source.target.database });
    setVisited(true); setOpen(value => !value);
  }}>
    {visited && <ul className="explorer-children" hidden={!open}>
      <Action icon="schema" run={() => dispatch(source.workspace, { kind: "schema", schema })}>Schema overview</Action>
      <Action icon="plus" run={() => dispatch(source.workspace, { kind: "new-table", schema })}>New table…</Action>
      <ObjectSearch>{search=><PostgresObjects key={search} source={source} schema={schema} dispatch={dispatch} search={search}/>}</ObjectSearch>
    </ul>}
  </Branch>;
}

function PostgresObjects({ source, schema, dispatch, search }: { source: DatabaseSource; schema: string; dispatch: Dispatch; search: string }) {
  const page = usePages(source.workspace, source.target.sessionId, async after => {
    const response = await schemaObjects({ ...source.target, schema }, after, search);
    return { entries: response.objects, next: response.nextAfter };
  });
  const first = page.entries[0]?.name;
  useEffect(() => {
    if (source.target.environmentLaunched && first && !search) signalReady(source.target.sessionId, first);
  }, [first, source.target.sessionId, source.target.environmentLaunched, search]);
  const { reveal, current, notice } = useObjectNavigation(source.workspace, source.target.sessionId, schema);
  const pinned = usePinnedObject(page.started && !page.busy ? reveal : null, page.entries.some(object => object.name === reveal?.object.name), async (name, signal) => {
    let after: string | null = null;
    const cursors = new Set<string>();
    do {
      const result = await schemaObjects({ ...source.target, schema }, after, name);
      const object = result.objects.find(object => object.name === name);
      if (object) return object;
      after = result.nextAfter;
      if (after && cursors.has(after)) break;
      if (after) cursors.add(after);
    } while (after && !signal.aborted);
    return null;
  }, notice);
  const entries = pinned && !page.entries.some(object => object.name === pinned.name) ? [pinned, ...page.entries] : page.entries;
  return <><ObjectRows workspace={source.workspace} catalog={{sessionId:source.target.sessionId, schema, page}} reveal={focusedObject(reveal)} rows={entries.map(object => {
    const id = networkObject(source.target, schema, object.name);
    const view = object.kind.toLowerCase().includes("view");
    const run = () => dispatch(source.workspace, { kind: "object", schema, object });
    return { name: object.name, icon: view ? "view" : "table", object: id, current: matchingObject(current, id), run,
      menu: objectMenu(source.workspace, id, run, dispatch, notice, !view) };
  })}/>
    <PageStatus page={{ ...page, entries }} empty={search ? "No matching objects" : "No visible objects"} more="More objects" auto/>
  </>;
}

function ObjectSearch({children}:{children:(search:string)=>ReactNode}) {
  const navigation = useContext(ExplorerNavigation)!;
  const [input, setInput] = useState("");
  const [search, setSearch] = useState("");
  useEffect(() => {
    const timer = setTimeout(() => setSearch(input.trim()), 175);
    return () => clearTimeout(timer);
  }, [input]);
  return <>
    <li className="explorer-catalog-search"><input type="search" aria-label="Search tables and views" placeholder="Search tables and views"
      value={input} maxLength={64} onChange={event => { navigation.clearReveal(); setInput(event.target.value); }}/></li>
    {children(search)}
  </>;
}

function MysqlObjectPages({ source, dispatch, search }: { source: DatabaseSource; dispatch: Dispatch; search: string }) {
  const owner = catalogOwner(source.target);
  const page = usePages(source.workspace, source.target.sessionId, async after => {
    const result = await mysqlObjects(owner, after, source.workspace, search, "discover");
    return { entries: result.objects.map(object => ({ ...object, after })), next: result.nextAfter };
  });
  const { reveal, current, notice } = useObjectNavigation(source.workspace, source.target.sessionId, source.target.database);
  const pinned = usePinnedObject(page.started && !page.busy ? reveal : null, page.entries.some(object => object.name === reveal?.object.name), async (name, signal) => {
    let after: string | null = null;
    do {
      const result = await mysqlObjects(owner, after, source.workspace, name, "discover");
      const object = result.objects.find(object => object.name === name);
      if (object) return { ...object, after };
      after = result.nextAfter;
    } while (after && !signal.aborted);
    return null;
  }, notice);
  const entries = pinned && !page.entries.some(object => object.name === pinned.name) ? [pinned, ...page.entries] : page.entries;
  return <><ObjectRows workspace={source.workspace} catalog={{sessionId:source.target.sessionId, page}} reveal={focusedObject(reveal)} rows={entries.map(object => {
    const id = networkObject(source.target, source.target.database, object.name);
    const view = object.objectType === "VIEW";
    const run = () => dispatch(source.workspace, { kind: "mysql-object", after: object.after, name: object.name, search: object === pinned ? object.name : search });
    return { name: object.name, icon: view ? "view" : "table", object: id, current: matchingObject(current, id), run,
      menu: objectMenu(source.workspace, id, run, dispatch, notice, !view) };
  })}/>
    <PageStatus page={{ ...page, entries }} empty={search ? "No matching objects" : "No visible objects"} more="More objects" auto/>
  </>;
}

function DiscoveredSchemas({ source, known, extra, children }: {
  source: DatabaseSource; known: string; extra?: string; children: (name: string) => ReactNode;
}) {
  const page = usePages(source.workspace, source.target.sessionId, async after => {
    if (source.target.environmentLaunched) return { entries: [], next: null };
    const result = await discoverNames("schemas", source.workspace, source.target, after);
    return { entries: result.names, next: result.next, message: result.message ?? (result.limited ? "The server limited discovery." : null) };
  });
  const entries = [...new Set([known, ...page.entries, extra].filter((name): name is string => !!name))];
  return <>{entries.map(children)}<PageStatus page={{ ...page, entries }} empty="No visible schemas" more="More schemas"/></>;
}

function CollectionRows({ source, dispatch }: { source: DatabaseSource; dispatch: Dispatch }) {
  const { workspace, target } = source;
  const { reveal, current, notice } = useObjectNavigation(workspace, target.sessionId, "");
  const page = usePages(workspace, target.sessionId, async after => {
    const result = await discoverNames("collections", workspace, target, after);
    return { entries: result.names, next: result.next, message: result.message };
  });
  const first = page.entries[0];
  useEffect(() => {
    if (target.environmentLaunched && first) signalReady(target.sessionId, first);
  }, [first, target.environmentLaunched, target.sessionId]);
  useReachObject(reveal, page, name => name === reveal?.object.name, notice);
  const navigation = useContext(ExplorerNavigation)!;
  const [search, setSearch] = useState("");
  const searchable = page.entries.length > 6 || !!page.next;
  const query = searchable ? search.trim().toLowerCase() : "";
  const rows: ObjectRow[] = page.entries.map(name => {
    const object = networkObject(target, "", name, "collection");
    const run = () => dispatch(workspace, { kind: "collection", name });
    return { name, icon: "collection", object, current: matchingObject(current, object), run, menu: objectMenu(workspace, object, run, dispatch, notice, true) };
  });
  const matches = query ? rows.filter(row => row.name.toLowerCase().includes(query)) : rows;
  const visible = reveal && query ? rows.filter(row => row.name === reveal.object.name || row.name.toLowerCase().includes(query)) : matches;
  return <>
    {searchable && <li className="explorer-catalog-search"><input type="search" aria-label="Search loaded collections" placeholder="Find a collection…"
      value={search} maxLength={128} onChange={event => { navigation.clearReveal(); setSearch(event.target.value); }}
      onKeyDown={event => {
        if (event.key === "Enter" && !event.nativeEvent.isComposing && !event.repeat && matches.length === 1
          && navigation.sessionAvailable(workspace, target.sessionId)) {
          event.preventDefault(); matches[0].run();
        }
      }}/></li>}
    <ObjectRows workspace={workspace} catalog={{sessionId:target.sessionId, collections:true, page, allRows:rows}}
      reveal={focusedObject(reveal)} rows={visible}/>
    <PageStatus page={{ ...page, entries:visible }} empty={query ? "No matching collections" : "No visible collections"}
      partial={query ? "No matches loaded" : undefined} more="More collections"/>
  </>;
}

function DatabaseContents({ source, dispatch, select }: { source: DatabaseSource; dispatch: Dispatch; select: Select }) {
  const target = source.target;
  const workspace = source.workspace;
  const { reveal, current } = useObjectNavigation(workspace, target.sessionId);
  useEffect(() => {
    if (target.environmentLaunched && keyFamily(target.engine)) signalReady(target.sessionId, "ready-to-scan");
  }, [target.engine, target.environmentLaunched, target.sessionId]);
  if (target.engine === "MongoDB") return <>
    <Action icon="folder" run={() => dispatch(workspace, { kind: "catalog" })}>Collection catalog</Action>
    <Action icon="schema" run={() => dispatch(workspace, { kind: "diagram" })}>Collection diagram</Action>
    <CollectionRows source={source} dispatch={dispatch}/>
  </>;
  if (keyFamily(target.engine)) {
    const keys = networkObject(target, "", "", "keys", "Browse keys");
    const key = current?.kind === "key" ? current : reveal?.object.kind === "key" ? reveal.object : null;
    return <><ObjectRows workspace={workspace} reveal={focusedObject(reveal)} rows={[
      { name: "Browse keys", icon: "keys", object: keys, current: matchingObject(current, keys), run: () => dispatch(workspace, { kind: "keys" }) },
      ...(key ? [{ name: key.name, label: key.label, icon: "key" as const, object: key, current: matchingObject(current, key),
        run: () => dispatch(workspace, { kind: "key-object", name: key.name }) }] : []),
    ]}/><Action icon="schema" run={() => dispatch(workspace, { kind: "diagram" })}>Keyspace diagram</Action></>;
  }
  if (isSqlServer(target.engine)) return <>
    <Action icon="code" run={() => dispatch(workspace, { kind: "query", sessionId: target.sessionId })}>New SQL editor</Action>
    <Action icon="schema" run={() => dispatch(workspace, { kind: "diagram" })}>Database diagram</Action>
    <ObjectSearch>{search => <SqlServerObjectPages key={search} source={source} dispatch={dispatch} search={search}/>}</ObjectSearch>
  </>;
  return <>
    <Action icon="code" run={() => dispatch(workspace, { kind: "query", sessionId: target.sessionId })}>New SQL editor</Action>
    {mysqlFamily(target.engine) ? <>
      <Action icon="plug" run={() => dispatch(workspace, { kind: "receipt" })}>Connection details</Action>
      <Action icon="schema" run={() => dispatch(workspace, { kind: "catalog" })}>Database catalog</Action>
      <Action icon="schema" run={() => dispatch(workspace, { kind: "diagram" })}>Database diagram</Action>
      <ObjectSearch>{search=><MysqlObjectPages key={search} source={source} dispatch={dispatch} search={search}/>}</ObjectSearch>
    </> : <>
      <Action icon="schema" run={() => dispatch(workspace, { kind: "diagram" })}>Database diagram</Action>
      <li><details className="explorer-tool-group"><summary className="tree-item">Database tools</summary>
        <ul className="explorer-children">
          <Action icon="database" run={() => dispatch(workspace, { kind: "database" })}>Database overview</Action>
          <Action icon="activity" run={() => dispatch(workspace, { kind: "administration" })}>Administration</Action>
          <Action icon="history" run={() => dispatch(workspace, { kind: "history" })}>Query history</Action>
          <Action icon="file" run={() => dispatch(workspace, { kind: "drafts" })}>Private drafts</Action>
        </ul>
      </details></li>
      <DiscoveredSchemas source={source} known={source.target.schema} extra={reveal?.object.schema}>
        {schema => <SchemaBranch key={schema} source={source} schema={schema} dispatch={dispatch} select={select}/>}
      </DiscoveredSchemas>
    </>}
  </>;
}

function SqlServerObjectPages({ source, dispatch, search }: { source: DatabaseSource; dispatch: Dispatch; search: string }) {
  const { workspace, target } = source;
  const { checkCatalog } = useContext(ExplorerNavigation)!;
  const { reveal, current, notice } = useObjectNavigation(workspace, target.sessionId);
  const focus = reveal?.object;
  const page = usePages(workspace, target.sessionId, async after => {
    const result = await sqlServer.catalogObjects(workspace, target.sessionId, after === null ? 0 : Number(after), search);
    return { entries: result.items, next: result.after === null ? null : String(result.after) };
  });
  const { entries } = page;
  const [revealed, setRevealed] = useState<(typeof entries)[number] | null>(null);
  useEffect(() => {
    if (!focus || entries.some(item => item.name === focus.name && item.schema === focus.schema)) return;
    let live = true;
    void sqlServer.catalogObjects(workspace, target.sessionId, 0, focus.name, focus.schema, true).then(result => {
      if (live) setRevealed(result.items.find(item => item.name === focus.name && item.schema === focus.schema) ?? null);
    }, reason => {
      if (!live) return;
      const message = nativeMessage(reason, "This table could not be revealed in Explorer.");
      notice(message);
      checkCatalog(workspace, target.sessionId, message);
    });
    return () => { live = false; };
  }, [reveal?.serial, entries]);
  const items = revealed && focus?.name === revealed.name && focus?.schema === revealed.schema && !entries.some(item => item.id === revealed.id)
    ? [revealed, ...entries] : entries;
  return <><ObjectRows workspace={workspace} catalog={{sessionId:target.sessionId, page}} reveal={focusedObject(reveal)} rows={items.map(item => {
    const label = [item.schema, item.name].map(value => catalogText(value).text).join(".");
    const object = networkObject(target, item.schema, item.name, "relation", label);
    const run = () => dispatch(workspace, { kind: "sqlserver-object", id: item.id, schema: item.schema, name: item.name, objectKind: item.kind });
    return { name: item.name, label, icon: item.kind === "view" ? "view" as const : "table" as const,
      object, current: matchingObject(current, object), run, menu: objectMenu(workspace, object, run, dispatch, notice, item.kind !== "view") };
  })}/><PageStatus page={page} empty="No visible tables or views" more="More objects"/></>;
}

function DatabaseBranch({ server, name, connect, dispatch, select, reserveSelection, current, initiallyOpen = false, homeRequest, close }: {
  server: DatabaseSource; name: string; connect?: (server: DatabaseSource, name: string) => Promise<DatabaseSource>;
  dispatch: Dispatch; select: Select; reserveSelection: ReserveSelection; current: string | null; initiallyOpen?: boolean; homeRequest?: () => void;
  close: (scope: string) => void;
}) {
  const navigation = useContext(ExplorerNavigation)!;
  // Without a server connection this branch represents just the existing
  // database session. It has no way to open a new session implicitly.
  const retained = !connect;
  const reveal = navigation.reveal && (retained ? navigation.reveal.workspace === server.workspace
    : navigation.parentWorkspace(navigation.reveal.workspace) === server.workspace && navigation.reveal.object.database === name)
    ? navigation.reveal : null;
  const known = retained ? server : navigation.liveDatabases.find(candidate => navigation.parentWorkspace(candidate.workspace) === server.workspace
    && candidate.target.connectionId === server.target.connectionId && candidate.target.database === name);
  const [open, setOpen] = useState(initiallyOpen || !!reveal);
  const [visited, setVisited] = useState(initiallyOpen || !!reveal);
  const [heldSource, setSource] = useState<DatabaseSource | null>(name === server.target.database ? server : null);
  const candidate = known ?? heldSource;
  const source = candidate && navigation.sessionAvailable(candidate.workspace, candidate.target.sessionId) ? candidate : null;
  const browse = source && navigation.browse?.workspace === source.workspace && navigation.browse.sessionId === source.target.sessionId ? navigation.browse : null;
  const anchor = useBrowseBranch(browse, () => { setVisited(true); setOpen(true); });
  useLayoutEffect(() => { if (reveal) { setVisited(true); setOpen(true); } }, [reveal?.serial]);
  const [error, setError] = useState("");
  const [pending, setPending] = useState(false);
  const mounted = useRef(true);
  const opening = useRef(false);
  const query = server.target.engine !== "MongoDB" && !keyFamily(server.target.engine);
  const label = server.target.connectionName + " / " + name;
  const selected = (source: DatabaseSource): Selection => ({ workspace: source.workspace, sessionId: source.target.sessionId, query, label });
  useEffect(() => { mounted.current = true; return () => { mounted.current = false; }; }, []);
  async function admit() {
    if (source) { select(selected(source)); return; }
    if (!connect || opening.current) return;
    opening.current = true;
    const choose = reserveSelection();
    setError(""); setPending(true);
    try {
      const connected = await connect(server, name);
      if (mounted.current) { setSource(connected); choose(selected(connected)); }
    } catch (reason) {
      if (mounted.current) {
        const message = nativeMessage(reason, "The server could not open this database.");
        setError(message);
        navigation.checkCatalog(server.workspace, server.target.sessionId, message);
      }
    } finally {
      opening.current = false;
      if (mounted.current) setPending(false);
    }
  }
  useEffect(() => { if (initiallyOpen) { setVisited(true); setOpen(true); void admit(); } }, [initiallyOpen]);
  // A Home choice uses the same admission, pending guard and selection ticket as Explorer.
  useLayoutEffect(() => {
    if (!homeRequest) return;
    homeRequest();
    setVisited(true); setOpen(true);
    void admit();
  }, [!!homeRequest]);
  const home = navigation.home;
  const display = keyFamily(server.target.engine) ? "Database " + name : name;
  return <Branch name={display} icon="database" open={open} anchorRef={anchor}
    profileId={retained ? server.target.connectionId : undefined}
    meta={retained ? catalogText(server.target.connectionName).text + " · " + server.target.environment : undefined}
    current={!!source && current === source.workspace}
    menu={source ? [{ label: "Transfer data…", icon: "activity",
      run: () => dispatch(source.workspace, { kind: "transfer-database", sessionId: source.target.sessionId }) },
      { label: "Migrate schema and data…", icon: "activity",
      run: () => dispatch(source.workspace, { kind: "migrate-database", sessionId: source.target.sessionId }) }] : undefined}
    actions={source && (retained || source.workspace !== server.workspace) ? <button className="icon-button explorer-node-action"
      aria-label={"Disconnect database " + (retained ? label : name)} title={"Disconnect " + label} onClick={() => close(source.workspace)}><Icon name="plug"/></button> : undefined}
    toggle={() => { if (!open) { setVisited(true); void admit(); } else if (source) select(selected(source)); setOpen(!open); }}>
    {visited && <ul className="explorer-children" hidden={!open}>
      {source && <DatabaseContents source={source} dispatch={dispatch} select={select}/>}
      {connect && !source && !pending && !error && <Action icon="plug" run={() => void admit()}>Open database</Action>}
      {home?.workspace === server.workspace && !server.target.database && (pending || error) && createPortal(
        <p role="status"><bdi>{catalogText(name).text}</bdi> · {pending ? "Opening database…" : error}</p>, home.node)}
      {pending && <TreeNote>Opening database…</TreeNote>}
      {error && <TreeNote retry={() => void admit()}>{error}</TreeNote>}
    </ul>}
  </Branch>;
}

function ServerDatabases({ server, connect, dispatch, select, reserveSelection, current, hidden, close }: {
  server: DatabaseSource; connect: (server: DatabaseSource, name: string) => Promise<DatabaseSource>;
  dispatch: Dispatch; select: Select; reserveSelection: ReserveSelection; current: string | null; hidden: boolean;
  close: (scope: string) => void;
}) {
  const page = usePages(server.workspace, server.target.sessionId, async after => {
    if (server.target.environmentLaunched) return { entries: [], next: null };
    const result = await discoverNames("databases", server.workspace, server.target, after);
    return { entries: result.names, next: result.next, message: result.message ?? (result.limited ? "The server limited database discovery." : null) };
  });
  const navigation = useContext(ExplorerNavigation)!;
  const [manual, setManual] = useState(false);
  const [name, setName] = useState("");
  const [submitted, setSubmitted] = useState<string[]>([]);
  const held = navigation.liveDatabases.filter(candidate => navigation.parentWorkspace(candidate.workspace) === server.workspace).map(candidate => candidate.target.database);
  const all = new Set([server.target.database, ...page.entries, ...submitted, ...held].filter(Boolean));
  const [requested, setRequested] = useState<string | null>(null);
  const home = navigation.home;
  const choose = home && home.workspace === server.workspace && home.sessionId === server.target.sessionId && !server.target.database;
  return <ul className="explorer-children" hidden={hidden}>
    {choose && createPortal(<HomeObjects key={server.target.sessionId} databases page={page}
      rows={[...all].map(database => ({ name:database, icon:"database", run:() => setRequested(database) }))}
      available={() => navigation.sessionAvailable(server.workspace, server.target.sessionId)}/>, home.node)}
    {[...all].map(database => <DatabaseBranch key={database} name={database} server={server} connect={connect} dispatch={dispatch}
      homeRequest={choose && requested === database ? () => setRequested(null) : undefined}
      select={select} reserveSelection={reserveSelection} current={current} initiallyOpen={submitted.includes(database) || server.target.environmentLaunched && database === server.target.database} close={close}/>)}
    {!server.target.environmentLaunched && <>
      <PageStatus page={page} empty="No additional databases listed" more="More databases"/>
      <Action icon="plus" run={() => setManual(value => !value)}>Enter database name…</Action>
    </>}
    {manual && <li><form className="explorer-manual" onSubmit={event => {
      event.preventDefault();
      if (!name) return;
      setSubmitted(names => names.includes(name) ? names : [...names, name]); setName("");
    }}>
      <label>Database name<input value={name} onChange={event => setName(event.target.value)} maxLength={256} autoFocus required/></label>
      <button className="text-action" type="submit">Open database</button>
    </form></li>}
  </ul>;
}

function ConnectedServer({ source, connect, dispatch, select, reserveSelection, current, expand, menu, close }: {
  source: DatabaseSource; connect: (source: DatabaseSource, name: string) => Promise<DatabaseSource>;
  dispatch: Dispatch; select: Select; reserveSelection: ReserveSelection; current: string | null;
  expand?: { workspace: string; sessionId: string }; menu: ExplorerMenuItem[]; close: (scope: string) => void;
}) {
  const navigation = useContext(ExplorerNavigation)!;
  const reveal = navigation.reveal && navigation.parentWorkspace(navigation.reveal.workspace) === source.workspace ? navigation.reveal : null;
  const browse = navigation.browse && navigation.parentWorkspace(navigation.browse.workspace) === source.workspace ? navigation.browse : null;
  const [open, setOpen] = useState(source.target.environmentLaunched || !!reveal || !!expand);
  const [visited, setVisited] = useState(source.target.environmentLaunched || !!reveal || !!expand);
  useLayoutEffect(() => { if (reveal || expand || browse) { setVisited(true); setOpen(true); } }, [reveal?.serial, expand, browse?.serial]);
  const { workspace, target } = source;
  return <Branch name={target.connectionName} icon="server" open={open} profileId={target.connectionId}
    meta={`${target.engine} · ${target.environment} · Connected`} toggle={() => {
      select({ workspace, sessionId: target.sessionId, query: !!target.database && !keyFamily(target.engine) && target.engine !== "MongoDB",
        label: target.connectionName + " / " + target.database });
      setVisited(true); setOpen(value => !value);
    }} menu={menu}>
    {visited && <ServerDatabases server={source} connect={connect} dispatch={dispatch} select={select} reserveSelection={reserveSelection} current={current} hidden={!open} close={close}/>}
  </Branch>;
}

function SavedServer({ profile, name, connect, menu, connecting, atLimit }: {
  name: string;
  profile: ProfileSummary; connect: () => void; menu: ExplorerMenuItem[]; connecting: boolean; atLimit: boolean;
}) {
  const state = connecting ? "Connecting…" : atLimit ? "Workspace limit reached" : "Connect";
  const description = engineLabels[profileEngine(profile.fields)] + " · " + environmentLabels[profile.fields.environment];
  return <li className="explorer-line">
    <ExplorerActionMenu label={"Actions for " + name} items={menu} anchor={
      <button className="tree-line saved-server-line" aria-label={"Connect to " + name} aria-disabled={connecting || atLimit || undefined}
        data-saved-profile={profile.id} title={catalogText(name).text + " · " + description}
        onClick={() => { if (!connecting && !atLimit) connect(); }}>
        <Icon name="server"/><span className="explorer-node-label"><bdi>{catalogText(name).text}</bdi>
          <small>{description}</small>
          <small className="saved-server-action">{state}</small></span>
      </button>}/>
  </li>;
}

function SqliteObjectRows({ workspace, receipt, dispatch }: { workspace: string; receipt: FileReceipt; dispatch: Dispatch }) {
  const navigation = useContext(ExplorerNavigation)!;
  const { reveal, current, notice } = useObjectNavigation(workspace, receipt.sessionId, "main");
  const pages = useRef(new Map<string, SqliteCatalogObjects>());
  const page = usePages(workspace, receipt.sessionId, async after => {
    const inventory = pages.current;
    const result = await catalogObjects(receipt.sessionId, after ? inventory.get(after) ?? null : null, after ? "next" : "first", { workspace, explorer: true });
    if (!after) inventory.clear();
    inventory.set(result.pageId, result);
    return { entries: result.objects.map(object => ({ object, pageId: result.pageId, schemaVersion: result.schemaVersion })),
      next: result.hasNext ? result.pageId : null };
  });
  // Native schema changes invalidate both inventories. Keep the row component
  // mounted so refreshing its grants never replays a prior Reveal in Explorer.
  const invalidate = useRef(page.invalidate);
  invalidate.current = page.invalidate;
  useLayoutEffect(() => watchSqliteSchema(receipt.sessionId, version => {
    const first = pages.current.values().next().value;
    if (first?.schemaVersion === version) return;
    pages.current = new Map();
    invalidate.current();
  }), [receipt.sessionId]);
  const [search, setSearch] = useState("");
  useReachObject(reveal, page, row => row.object.name === reveal?.object.name, notice);
  function openRow({ object, pageId, schemaVersion }: typeof page.entries[number]) {
    if (object.kind === "virtual") dispatch(workspace, { kind: "catalog" });
    else dispatch(workspace, { kind: "sqlite-object", sessionId: receipt.sessionId,
      selection: { name: object.name, kind: object.kind, objectId: object.objectId, pageId, schemaVersion } });
  }
  // The sample and diagram must use the same native page and object grants as
  // an Explorer click. Reading a second inventory would invalidate those grants.
  const opened = useRef<number | null>(null);
  useEffect(() => {
    if (!reveal?.openRows || opened.current === reveal.serial || !page.started || page.busy) return;
    const row = page.entries.find(row => row.object.name === reveal.object.name);
    if (!row && !page.error && page.next) return;
    opened.current = reveal.serial;
    navigation.clearReveal();
    if (row && navigation.sessionAvailable(workspace, receipt.sessionId)) openRow(row);
  }, [reveal?.serial, page.entries, page.started, page.next, page.busy, page.error]);
  const key = search.trim().toLowerCase();
  const entries = page.entries.filter(row => !key || row.object.name.toLowerCase().includes(key) || row.object.name === reveal?.object.name);
  return <><li className="explorer-catalog-search"><input type="search" aria-label="Search Explorer tables and views" placeholder="Search tables and views"
    value={search} maxLength={128} onChange={event => { navigation.clearReveal(); setSearch(event.target.value); }}/></li>
    <ObjectRows workspace={workspace} catalog={{sessionId:receipt.sessionId, page}} reveal={focusedObject(reveal)} rows={entries.map(row => {
      const { object } = row;
      const id = localObject("sqlite", receipt.sessionId, receipt.name, "main", object.name);
      const run = () => openRow(row);
      return { name: object.name, catalogOnly:object.kind === "virtual", icon: object.kind === "view" ? "view" : "table", object: id, current: matchingObject(current, id), run,
        menu: objectMenu(workspace, id, run, dispatch, notice, object.kind === "table", object.kind !== "virtual", !receipt.sample) };
    })}/>
    <PageStatus page={{ ...page, entries }} empty={key ? "No matching objects" : receipt.access === "read_write"
      ? "No tables or views. Use New SQL editor to run CREATE TABLE."
      : "No tables or views. To create a table, reopen with Read and write."}
      partial={key ? "No matches in the loaded objects." : undefined} more={key ? "Search more objects" : "More objects"} auto={!key}/></>;
}

function LocalSource({ source, dispatch, select, close }: { source: Source; dispatch: Dispatch; select: Select; close: () => void }) {
  const { context, workspace } = source;
  const hasSession = context.state === "sqlite" || context.state === "duckdb";
  const browse = useContext(ExplorerNavigation)?.browse;
  const sample = context.state === "sqlite" && context.receipt.sample;
  const { reveal, current, notice } = useObjectNavigation(workspace, hasSession ? context.receipt.sessionId : "");
  const sessionId = hasSession ? context.receipt.sessionId : null;
  const [open, setOpen] = useState(!!reveal || !!sessionId);
  const [visited, setVisited] = useState(!!reveal || !!sessionId);
  const anchor = useBrowseBranch(hasSession && browse?.workspace === workspace && browse.sessionId === context.receipt.sessionId ? browse : null,
    () => { setVisited(true); setOpen(true); });
  useLayoutEffect(() => { if (reveal || sessionId) { setVisited(true); setOpen(true); } }, [reveal?.serial, sessionId]);
  if (context.state !== "sqlite" && context.state !== "sqlite_closed" && context.state !== "duckdb" && context.state !== "duckdb_closed" && context.state !== "analytics") return null;
  const live = context.state === "sqlite" || context.state === "duckdb" || context.state === "analytics";
  const name = context.state === "analytics" ? "Local analytics" : source.fileLabel ?? context.receipt.name;
  return <Branch name={name} icon="file" open={open} anchorRef={anchor} meta={sample ? "Temporary sample" : live ? "Open" : "Closed"} toggle={() => {
    const query = context.state === "sqlite" || context.state === "duckdb" && !context.receipt.writable;
    select(hasSession ? { workspace, sessionId: context.receipt.sessionId, query, label: name } : null);
    setVisited(true); setOpen(value => !value);
  }} menu={hasSession && !sample && (context.state === "sqlite" || context.state === "duckdb")
    ? [{ label: "Transfer data…", icon: "activity", run: () => dispatch(workspace, { kind: "transfer-database", sessionId: context.receipt.sessionId }) },
      ...(context.state === "sqlite" || context.receipt.kind === "database" ? [{ label: "Migrate schema and data…", icon: "activity" as const,
        run: () => dispatch(workspace, { kind: "migrate-database", sessionId: context.receipt.sessionId }) }] : [])] : undefined}
    actions={<button className="icon-button explorer-node-action" aria-label={"Close " + name} onClick={close}><Icon name="close"/></button>}>
    {visited && <ul className="explorer-children" hidden={!open}>
      <Action icon="file" run={() => dispatch(workspace, { kind: context.state === "analytics" ? "analytics" : "receipt" })}>
        {context.state === "analytics" ? "Open analytics" : "Connection details"}</Action>
      {live && context.state !== "analytics" && !(context.state === "duckdb" && context.receipt.writable) &&
        <Action icon="code" run={() => dispatch(workspace, { kind: "query", sessionId: context.receipt.sessionId })}>New SQL editor</Action>}
      {context.state === "sqlite" && <Action icon="schema" run={() => dispatch(workspace, { kind: "catalog" })}>Database catalog</Action>}
      {(context.state === "sqlite" || context.state === "duckdb") &&
        <Action icon="schema" run={() => dispatch(workspace, { kind: "diagram" })}>{context.state === "duckdb" && context.receipt.kind === "parquet" ? "Parquet schema" : "Database diagram"}</Action>}
      {context.state === "sqlite" && <SqliteObjectRows key={context.receipt.sessionId} workspace={workspace} receipt={context.receipt} dispatch={dispatch}/>}
      {context.state === "duckdb" && (context.receipt.kind === "parquet"
        ? <ObjectRows workspace={workspace} reveal={focusedObject(reveal)} rows={[{ name: "Browse data", icon: "table", object: localObject("duckdb", context.receipt.sessionId, context.receipt.databaseName, "", context.receipt.name, "file"),
          current: current?.kind === "file", run: () => dispatch(workspace, { kind: "duck-data", tableId: null }) }]}/>
        : <ObjectRows workspace={workspace} reveal={focusedObject(reveal)} rows={duckdbDataRelations(context.receipt).map(table => {
          const object = localObject("duckdb", context.receipt.sessionId, context.receipt.databaseName, table.schema, table.name);
          const run = () => dispatch(workspace, { kind: "duck-data", tableId: table.tableId });
          return { name: table.name, icon: "table", label: explorerObjectName(object), object, current: matchingObject(current, object), run,
            menu: objectMenu(workspace, object, run, dispatch, notice, true) };
        })}/>)}
    </ul>}
  </Branch>;
}

// A session can close during discovery. Restore focus only when the focused
// control itself has disappeared. Never interrupt someone typing elsewhere.
function useConnectionFocus() {
  const last = useRef<{ control: HTMLElement; parent?: HTMLButtonElement | null; profile?: string } | null>(null);
  useLayoutEffect(() => {
    const previous = last.current;
    if (!previous || previous.control.isConnected) return;
    last.current = null;
    if (document.activeElement !== document.body) return;
    const saved = previous.profile && document.querySelector<HTMLButtonElement>(
      `#window-explorer [data-saved-profile="${CSS.escape(previous.profile)}"]`);
    const parent = previous.parent?.isConnected && previous.parent;
    (parent || saved || document.querySelector<HTMLButtonElement>("#window-explorer #new-connection"))?.focus();
  });
  return ({ target, currentTarget }: FocusEvent<HTMLUListElement>) => {
    if (!currentTarget.contains(target)) return;
    last.current = {
      control: target,
      parent: parentToggle(target.closest("ul.explorer-children")),
      profile: target.closest<HTMLElement>("[data-live-profile]")?.dataset.liveProfile,
    };
  };
}

export function Explorer({ sources, retained, profiles, connect, dispatch, close, openWindow, hidden, atLimit, openTransfer,
  selectedConnection, connecting, connectProfile, renameProfile, removeProfile, ...navigation }: {
  sources: Source[]; retained: RetainedDatabase[]; profiles: ExplorerProfiles; connect: (server: DatabaseSource, name: string) => Promise<DatabaseSource>;
  dispatch: Dispatch; close: (workspace: string) => void; openWindow: (profile: string) => void;
  hidden: boolean; atLimit: boolean; openTransfer: () => void;
  selectedConnection: { workspace: string; sessionId: string } | null;
  connecting: ReadonlySet<string>;
  connectProfile: (profile: ProfileSummary) => void; renameProfile: (profile: ProfileSummary) => void; removeProfile: (profile: ProfileSummary) => void;
} & Navigation) {
  const [selection, setSelection] = useState<Selection | null>(null);
  const finder = useContext(ExplorerSearch);
  const rememberConnection = useConnectionFocus();
  const selectionTicket = useRef(0);
  const reserveSelection: ReserveSelection = () => {
    const issued = ++selectionTicket.current;
    if (navigation.reveal?.openRows) navigation.clearReveal();
    setSelection(null);
    return choice => {
      if (selectionTicket.current !== issued) return;
      setSelection(choice);
      if (choice) navigation.home?.select(choice);
    };
  };
  const select: Select = (...choice) => reserveSelection()(...choice);
  const valid = selection && navigation.sessionAvailable(selection.workspace, selection.sessionId);
  const chosen = valid && selection.query ? selection : null;
  useLayoutEffect(() => { if (selection && !valid) setSelection(null); }, [selection, valid]);
  useLayoutEffect(() => {
    const source = navigation.liveDatabases.find(({ workspace, target }) => workspace === selectedConnection?.workspace
      && target.sessionId === selectedConnection?.sessionId);
    if (!source?.target.database) return;
    const { workspace, target } = source;
    select({ workspace, sessionId: target.sessionId, query: !keyFamily(target.engine) && target.engine !== "MongoDB",
      label: target.connectionName + " / " + target.database });
  }, [selectedConnection]);
  const activeProfiles = new Set(sources.flatMap(s => s.context.state === "connected" ? [s.context.target.connectionId] : []));
  // Only a live kept session on the same revision lets the server rejoin its old workspace.
  const rejoinable = new Set(retained.flatMap(row => row.target ? [row.target.connectionId + "@" + row.target.connectionRevision] : []));
  const empty = !retained.length && !profiles.loading && !profiles.loadIssue && !profiles.list.length && !sources.some(({ context }) =>
    context.state === "connected" || context.state === "sqlite" || context.state === "sqlite_closed"
    || context.state === "duckdb" || context.state === "duckdb_closed" || context.state === "analytics");
  const current = valid ? selection.workspace : null;
  function profileMenu(id: string, profile: ProfileSummary | undefined, active: boolean): ExplorerMenuItem[] {
    const disabledReason = active ? "Disconnect first" : !profile ? "Reload saved profiles" : connecting.has(id) ? "Connecting…" : undefined;
    return [
      { label: "Edit profile…", icon: "edit", run: () => profiles.open(id) },
      { label: "Rename…", icon: "edit", run: () => { if (profile) renameProfile(profile); }, disabledReason },
      { label: "Open in New Window", icon: "external", run: () => openWindow(id) },
      { label: "Remove saved connection…", icon: "trash", run: () => { if (profile) removeProfile(profile); }, disabledReason },
    ];
  }
  const home = navigation.home;
  const schema = valid && home && selection.workspace === home.workspace && selection.sessionId === home.sessionId && selection.schema;
  return <ExplorerNavigation.Provider value={schema && home ? { ...navigation, home:{ ...home, schema } } : navigation}><div id="window-explorer" className="window-explorer" hidden={hidden}>
    <div className="side-heading"><h1>Explorer</h1><div className="side-actions">
      {finder && <button type="button" className="icon-button" aria-label="Find data" title="Find data across open connections"
        aria-haspopup="dialog" onClick={finder.open}><Icon name="search"/></button>}
      <button className="icon-button" aria-label="New SQL for selected database" disabled={!chosen}
        title={chosen ? "New SQL · " + chosen.label : "Select a SQL database to open an editor"}
        onClick={() => { if (chosen) dispatch(chosen.workspace, { kind: "query", sessionId: chosen.sessionId }); }}><Icon name="code"/></button><button className="icon-button" id="new-connection" aria-label="New connection"
      title="New connection" disabled={atLimit} onClick={() => profiles.open(null)}><Icon name="plus"/></button></div></div>
    <h2 id="explorer-connections-heading" className="side-section">Connections</h2>
    {profiles.loadIssue && <p className="tree-note" role="status">{profiles.loadIssue} <button className="text-action" disabled={profiles.loading} onClick={() => void profiles.reload()}>Reload profiles</button></p>}
    <ul className="explorer-tree" aria-labelledby="explorer-connections-heading" onFocusCapture={rememberConnection}>
      {empty && !atLimit && <Action icon="plus" run={() => profiles.open(null)}>Create a connection</Action>}
      {sources.map(({ workspace, context, fileLabel }) => context.state === "connected"
        ? <ConnectedServer key={workspace + context.target.sessionId} source={{ workspace, target: context.target }} connect={connect}
          dispatch={dispatch} select={select} reserveSelection={reserveSelection} current={current} close={close}
          expand={selectedConnection && navigation.parentWorkspace(selectedConnection.workspace) === workspace ? selectedConnection : undefined}
          menu={[
            { label: "Disconnect", icon: "plug", run: () => close(workspace) },
            ...(!context.target.environmentLaunched ? profileMenu(context.target.connectionId,
              profiles.list.find(profile => profile.id === context.target.connectionId), true) : []),
            ...(mysqlFamily(context.target.engine) ? [{ label: context.target.database ? "Connection details" : "Server connection",
              icon: "plug" as const, run: () => dispatch(workspace, { kind: "receipt" }) }] : []),
          ]}/>
        : <LocalSource key={workspace} source={{ workspace, context, fileLabel }} dispatch={dispatch} select={select} close={() => close(workspace)}/>)}
      {profiles.list.filter(profile => !activeProfiles.has(profile.id)).map(profile => {
        // A lost server reconnects in its own closed workspace, so the limit does not apply.
        const limited = atLimit && !rejoinable.has(profile.id + "@" + profile.revision);
        return <SavedServer key={profile.id} profile={profile} name={savedLabel(profile, profiles.list)}
        connect={() => connectProfile(profile)} connecting={connecting.has(profile.id)} atLimit={limited}
        menu={[{ label: "Connect", icon: "plug", run: () => connectProfile(profile),
          disabledReason: connecting.has(profile.id) ? "Connecting…" : limited ? "Workspace limit reached" : undefined },
          ...profileMenu(profile.id, profile, false)]}/>;
      })}
    </ul>
    {profiles.after && <button className="text-action more-profiles" disabled={profiles.loading} onClick={profiles.more}>Load more profiles</button>}
    {retained.length > 0 && <>
      <h2 id="explorer-sessions-heading" className="side-section explorer-sessions-heading">Database sessions</h2>
      <ul className="explorer-tree explorer-sessions" aria-labelledby="explorer-sessions-heading" onFocusCapture={rememberConnection}>
        {retained.map(row => row.target
          ? <DatabaseBranch key={row.workspace + row.target.sessionId} server={row} name={row.target.database}
            dispatch={dispatch} select={select} reserveSelection={reserveSelection} current={current} close={close}/>
          : <li key={row.workspace} className="explorer-line">
            <span className="explorer-node-label tree-note"><bdi>{catalogText(row.label).text}</bdi>
              <small>{row.unavailable ? "Session unavailable" : "Session closed"}</small></span>
            <button className="icon-button explorer-node-action" aria-label={"Close database session " + row.label}
              title="Close session" onClick={() => close(row.workspace)}><Icon name="close"/></button>
          </li>)}
      </ul>
    </>}
    <button className="tree-item explorer-transfer" onClick={openTransfer}><Icon name="activity"/><span>Transfer data…</span></button>
  </div></ExplorerNavigation.Provider>;
}
