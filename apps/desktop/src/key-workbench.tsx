import { InspectorNavigation, useBrowserPanes } from "./browser-panes";
import { keyGroups, KeySearch } from "./key-search";
import { mergeCommands, useLocalNavigation } from "./workbench-navigation";
import { useWindowWork } from "./window-work";
import { networkObject } from "./explorer-identity";
import {CommandButton,shortcutAria,shortcutText,useWorkbenchShortcuts} from "./workbench-shortcuts";
import { lazy, memo, Suspense, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type RefObject } from "react";
import type { KeyGridQuery, LiveDiagram } from "../../../packages/contracts/src/index";
import { SideHeading } from "./catalog";
import { DocumentTabs, useActiveExplorerObject, useExplorerAction, useRevealExplorerObject, useWorkspaceElements, WorkspacePresentation, useDocumentTabId } from "./workspace-documents";
import { Icon, type IconName } from "./icons";
import { KeyInspector, KeyName, KeyState } from "./key-inspector";
import { byteCount, escapedKey, sameBytes } from "./key-bytes";
import { useKeyEdit } from "./key-edit";
import { EditConfirmation, KeyEditPane, receiptLabels } from "./key-edit-pane";
import { HashBrowser } from "./hash-browser";
import { useHashRead } from "./hash-read";
import { keySearchBatches, useKeyRead, type KeyRead } from "./key-read";
import { invoke, keyFamily, type Target } from "./native";
import { navigateTabs } from "./layout";
import { connectedKeyIdentity, keyAuthentication } from "./key-profile";
import { NewConnection, SavedProfiles, type ExplorerProfiles } from "./profiles";
import { useGridSelection } from "./grid-edit-controls";
import type { KeyRecovery } from "./grid-recovery";
import { PageCheckbox, UncertainWrites, type GridDraftGuard } from "./nosql-grid-controls";
import { GridMore, isMenuKey, useGridActions } from "./grid-actions";
import { compareKeyBytes, emptyKeyQuery, keyIdentity, KeyGridEntry, KeyGridToolbar, KeyMutationReview, KeyQueryDialog, useKeyGrid } from "./key-grid";
import "./key-workbench.css";

const LiveDiagramWorkspace = lazy(() => import("./live-diagram-workspace"));

type RowEvents = {
  open: ReturnType<typeof useGridActions<number>>["open"];
  focus: (index: number) => void;
  toggle: (index: number, extend: boolean) => void;
  inspect: (index: number) => void;
  edit: (index: number) => void;
};

// A value edit must not redraw every key. Only the touched rows change
// during keyboard navigation, selection and disclosure.
const KeyRow = memo(function KeyRow({ index, full, label, length, wrap, checked, selected, tabIndex, disabled, events }: {
  index: number; full: string; label: string; length: number; wrap: boolean; checked: boolean;
  selected: boolean; tabIndex: number; disabled: boolean; events: RefObject<RowEvents>;
}) {
  return <div className="nosql-record-row" data-selected={checked}
    onContextMenu={event => events.current.open(event, index)}
    onKeyDown={event => { if (isMenuKey(event)) events.current.open(event, index); }}>
    <span className="nosql-row-checkbox"><PageCheckbox label={"Select key " + full} checked={checked}
      disabled={disabled} change={extend => events.current.toggle(index, extend)}/></span>
    <button role="option" className="kb-row" data-key-index={index} tabIndex={tabIndex} aria-selected={selected}
      title={full} aria-label={full + ", " + byteCount(length)} onFocus={() => events.current.focus(index)}
      onClick={() => events.current.inspect(index)} onDoubleClick={() => events.current.edit(index)}
      onKeyDown={event => { if (event.key === "F2") { event.preventDefault(); events.current.edit(index); } }}>
      <span><Icon name="key"/><code>{!wrap && label.length > 30
        ? <><span className="kb-key-head"><KeyName label={label.slice(0, -16)} empty={false}/></span><span className="kb-key-tail"><KeyName label={label.slice(-16)} empty={false}/></span></>
        : <KeyName label={label} empty={!length}/>}</code></span><small>{length}</small>
    </button>
    <button type="button" className="kb-row-edit" title="Edit a string or browse hash fields (F2). Other types open for inspection."
      aria-label={"Edit value for key " + full} tabIndex={tabIndex} disabled={disabled}
      onClick={() => events.current.edit(index)}><Icon name="edit"/><span>Edit</span></button>
    <GridMore label={"Actions for key " + full} disabled={disabled} open={event => events.current.open(event, index)}/>
  </div>;
});

const stops = {
  entry_limit: "The reply exceeded 256 key entries.", key_limit: "The next key exceeded the 4 KiB key limit.", byte_limit: "The next key exceeded the 128 KiB batch budget.",
};
function listState(read: KeyRead) {
  const { ended, scan } = read, error = scan.error, page = scan.page;
  if (ended) return { status: "Session ended", description: "Reconnect to start a fresh scan.", count: "Cursor discarded" + (read.endedCode ? " · " + read.endedCode : ""), icon: "plug" as IconName,
    title: "This key session ended", body: "The old cursor and key selections belonged to that session. Open a new session to scan from the beginning.", warning: true };
  if (scan.phase === "ready") return { status: "Ready to scan", description: "Current database", count: "Starts at cursor 0", icon: "scan" as IconName,
    title: "Scan this database", body: "Start a scan to request one batch of keys. COUNT 50 is a server hint." };
  if (scan.phase === "loading" && scan.search) return {
    status: scan.search.stopping ? "Stopping…" : "Searching…", description: "Batch " + scan.batch,
    count: scan.search.checked + " of up to " + keySearchBatches + " batches", icon: "scan" as IconName,
    title: scan.search.stopping ? "Stopping after this batch" : "Looking for matching keys",
    body: "Stops at the first batch with matches. You can continue from the same cursor." };
  if (scan.phase === "loading") return { status: "Scanning…", description: "Requesting batch " + scan.batch, count: "Waiting for the server", icon: "scan" as IconName,
    title: "Scanning database " + read.owner.database, body: "Waiting for the next server reply." };
  if (error) {
    const denied = error.kind === "denied", stale = error.kind === "stale";
    return { status: denied ? "Scan denied" : stale ? "Scan unavailable" : "Scan failed", description: "Discovery unavailable", count: error.code ?? "Restart to begin again",
      icon: "warning" as IconName, title: denied ? "SCAN permission denied" : stale ? "This scan is no longer current" : "Key scan failed",
      body: denied ? "The server denied SCAN for this account. No keys were returned by this request." : stale
        ? "Restart the scan to request a fresh batch on this session." : error.message, warning: true };
  }
  const end = page!.end, n = page!.keys.length, stopped = end !== "more" && end !== "complete";
  if (!stopped && !n && scan.search) {
    const more = end === "more";
    return { status: more ? "More to search" : "Search complete", description: "Batch " + scan.batch,
      count: scan.search.checked === 1 ? "1 batch checked" : scan.search.checked + " batches checked",
      icon: (more ? "search" : "check") as IconName,
      title: more ? "No matches yet" : scan.batch === scan.search.checked ? "No matching keys" : "No more matching keys",
      body: more ? "Search more to continue from here. Use Find exact… if you know the full key." : "Try a shorter name or clear the filter." };
  }
  return { status: stopped ? "Scan stopped" : end === "more" ? "Cursor available" : "Scan complete", description: "Batch " + scan.batch + " · Server return order",
    count: n + (n === 1 ? " key entry " : " key entries ") + (stopped ? "retained" : "returned"), icon: (stopped ? "warning" : end === "more" ? "scan" : "check") as IconName,
    title: stopped ? "Scan stopped at a limit" : n ? "" : end === "more" ? "Empty batch" : "No keys returned",
    body: stopped ? stops[end] + " Earlier complete keys remain available. Restart to scan again from cursor 0." : end === "more"
      ? "The server returned a continuation. Scan next to continue this iteration." : "The server returned cursor 0 for this batch. The iteration is complete.", warning: stopped };
}

export default function KeyWorkbench({ target, adopt, profiles: list, checkCurrent, dismiss, recovery }: {
  recovery: KeyRecovery;
  target: Target; adopt: (next: Target) => void; profiles?: ExplorerProfiles; checkCurrent?: () => void; dismiss?: () => void;
}) {
  const documentTabId = useDocumentTabId();
  const shared = useContext(WorkspacePresentation);
  const workspaceElement = useWorkspaceElements();
  const read = useKeyRead(target, adopt), { owner, ended, scan, detail } = read;
  const authentication = keyAuthentication(owner.keyUsername);
  const editing = useKeyEdit(target, read, key => recovery.entries.some(item =>
    item.review.items.some(change => sameBytes(change.key, key)))), change = editing.view;
  const hash=useHashRead(target,read), [hashTab,setHashTab]=useState(false);
  const hashDraftGuard: GridDraftGuard = useRef(null);
  function beforeHashLeave(proceed: () => void) {
    if (hashDraftGuard.current) hashDraftGuard.current(proceed);
    else proceed();
  }
  const [keyDocument,setKeyDocument]=useState(true), [hashDocument,setHashDocument]=useState(false);
  const [diagramOpen, setDiagramOpen] = useState(false), [diagramActive, setDiagramActive] = useState(false);
  const hasHash=hashDocument && !!hash.state, hashActive=hashTab && hasHash && !diagramActive;
  const revealExplorer = useRevealExplorerObject();
  const keyBrowserIdentity = networkObject(owner, "", "", "keys", "Browse keys");
  const hashIdentity = hash.state && !hash.state.ended
    ? networkObject(hash.state.entry.target, "", keyIdentity(hash.state.entry.key), "key", escapedKey(hash.state.entry.key)) : null;
  useActiveExplorerObject(ended || diagramActive ? null : hashActive ? hashIdentity : keyDocument ? keyBrowserIdentity : null);
  const profiles = list && {...list,open:(id:string | null) => editing.beforeLeave(() => list.open(id),true)};
  const [side, setSide] = useState(() => !matchMedia("(max-width: 980px)").matches), [commands, setCommands] = useState(false);
  const [serverExpanded, setServerExpanded] = useState(true), [dbExpanded, setDbExpanded] = useState(true);
  const [focused, setFocused] = useState(0), [showDetail, setShowDetail] = useState(!!change);
  const panes = useBrowserPanes(showDetail && !!(change || !ended && detail), "Key list width");
  const [wrap, setWrap] = useState(false);
  const options = useRef<HTMLDivElement>(null), region = useRef<HTMLElement>(null), masterFocus = useRef(false), detailFocus = useRef(false);
  const againFocus = useRef(false), afterReopen = useRef(false), returningToList = useRef(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const previousEdit = useRef(change?.phase);
  const state = listState(read), page = scan.page;
  const { labels, identities } = useMemo(() => ({
    labels:page?.keys.map(escapedKey) ?? [], identities:page?.keys.map(keyIdentity) ?? [],
  }), [page]);
  const grid = useKeyGrid(owner.sessionId, recovery), selection = useGridSelection();
  const [queryDialog, setQueryDialog] = useState<"pattern" | "exact" | null>(null), [sorted, setSorted] = useState(false);
  const [inserting, setInserting] = useState(false);
  useWindowWork(inserting || grid.busy || !!grid.review ||
    (!!change && change.phase !== "inspected" && change.receipt?.status !== "applied"));
  const editIndex = useRef<{ pageId: string; index: number } | null>(null);
  const gridKeys = page?.keys ?? [];
  const [grouped, setGrouped] = useState(false);
  const [folded, setFolded] = useState<Set<string>>(new Set());
  const { flat, groups } = useMemo(() => {
    const keys = page?.keys ?? [], flat = keys.map((_, index) => index);
    if (sorted) flat.sort((a, b) => compareKeyBytes(keys[a], keys[b]));
    return { flat, groups:keyGroups(keys, flat) };
  }, [page, sorted]);
  const canGroup = groups.some(g => g.prefix);
  const groupedView = grouped && canGroup;
  const { sections, order, ids, positions } = useMemo(() => {
    const sections = groupedView ? groups : [{prefix:"", indices:flat}];
    const order = groupedView ? sections.flatMap(g => folded.has(g.prefix) ? [] : g.indices) : flat;
    // SCAN may return duplicate keys. Select each byte identity once and keep
    // its original native index, even in a sorted, partially collapsed list.
    const positions = new Map<string, number>();
    for (const i of order) if (!positions.has(identities[i])) positions.set(identities[i], i);
    return { sections, order, ids:[...positions.keys()], positions };
  }, [groupedView, groups, folded, flat, identities]);
  const tabStop = order.includes(focused) ? focused : order[0];
  const gridDisabled = ended || scan.phase === "loading" || grid.busy || !!grid.review || !!change;
  const keysActive = keyDocument && !hashActive && !diagramActive && (!shared || shared.active);
  const rowActions = useGridActions<number>(!gridDisabled && keysActive, page?.pageId);
  // Retain the latest committed handlers so a cached row never acts on an
  // earlier page or skips the current draft guard.
  const handlers: RowEvents = { open:rowActions.open, focus:setFocused, inspect, edit:startRowEdit,
    toggle:(index, extend) => selection.toggle(identities[index], ids, extend) };
  const rowEvents = useRef(handlers);
  useLayoutEffect(() => { rowEvents.current = handlers; });
  useLayoutEffect(() => {
    if (!keysActive) { read.stopSearch(); masterFocus.current = false; }
  }, [keysActive, read.stopSearch]);
  const searchBusy = scan.phase === "loading" && scan.search;
  const nextLabel = read.query.pattern != null ? "Search more" : "Scan next";
  const ready = !ended && scan.phase === "ready", advance = !!page && page.end === "more" && !ended;
  const restart = !ready && !ended && scan.phase !== "loading", inspectable = !ended && !!detail && !detail.reading;
  useLayoutEffect(() => { if (!target.environmentLaunched) heading.current?.focus({ preventScroll: true }); }, [target.sessionId, target.environmentLaunched]);
  useEffect(() => { if (ended && !owner.environmentLaunched) checkCurrent?.(); }, [ended, owner.environmentLaunched, checkCurrent]);
  function focusRow(index: number) {
    const row = options.current?.querySelector<HTMLButtonElement>('[data-key-index="' + index + '"]');
    const fallback = options.current?.querySelector<HTMLElement>('.kb-row[tabindex="0"], .kb-prefix-row:enabled');
    const action = ["kb-next","kb-restart","kb-reopen"].map(workspaceElement).find(node => node?.matches(":enabled"));
    (row ?? fallback ?? action)?.focus();
  }
  useLayoutEffect(() => {
    if (ended) { setFocused(0); if (!change) setShowDetail(false); }
    if (scan.phase === "page" && masterFocus.current) {
      masterFocus.current = false;
      if (["kb-next", "kb-restart", "open-commands", ""].includes(document.activeElement?.id ?? "")) focusRow(0);
    }
    if (afterReopen.current && ready) { afterReopen.current = false; workspaceElement("kb-next")?.focus(); }
  }, [scan.phase, page, ended, ready, !!change]);
  useLayoutEffect(() => { selection.clear(); setFolded(new Set()); editIndex.current = null; }, [page?.pageId]);
  useEffect(() => {
    const captured = detail?.evidence, pending = editIndex.current;
    if (pending && !detail?.reading) {
      editIndex.current = null;
      if (!keyDocument || hashActive || diagramActive || shared && !shared.active || gridDisabled) return;
      if (captured?.pageId === pending.pageId && captured.index === pending.index && page?.keys[pending.index]) {
        if (browse) browse();
        else if (captured.captureId) editing.start(captured, page.keys[pending.index]);
      }
    }
  }, [detail, page]);
  useEffect(() => {
    if (grid.receipt?.status === "unknown" && !grid.missing && grid.review?.target.sessionId === owner.sessionId && !ended) read.endSession(grid.receipt.code);
  }, [grid.receipt]);
  useLayoutEffect(() => {
    if (change) setShowDetail(true);
    else if (previousEdit.current && showDetail && !document.activeElement?.matches(".kb-inline-value")) region.current?.querySelector<HTMLButtonElement>("#kb-edit-string:enabled, #kb-inspect-again:enabled")?.focus({preventScroll:true});
    previousEdit.current = change?.phase;
  }, [change?.phase]);
  useLayoutEffect(() => {
    if (detailFocus.current && showDetail) { detailFocus.current = false; region.current?.focus({ preventScroll: true }); }
    if (againFocus.current && detail && !detail.reading) { againFocus.current = false; workspaceElement("kb-inspect-again")?.focus({ preventScroll: true }); }
  }, [detail, showDetail]);
  useLayoutEffect(() => {
    if (returningToList.current && !showDetail) { returningToList.current=false; focusRow(focused); }
  }, [showDetail,focused,side]);
  useEffect(() => {
    const m = matchMedia("(max-width: 980px)"), resize = () => setSide(!m.matches);
    m.addEventListener("change", resize);
    return () => m.removeEventListener("change", resize);
  }, []);
  const keys=useWorkbenchShortcuts({palette:()=>setCommands(open=>!open),side:()=>shared ? shared.toggleExplorer() : setSide(open=>!open)});
  function back() {
    editIndex.current = null;
    if (change?.receipt?.status === "applied" && !change.busy) editing.beforeLeave(() => {});
    returningToList.current = true;
    setShowDetail(false);
    if (matchMedia("(max-width: 980px)").matches) setSide(false);
    if (!showDetail) { returningToList.current=false; focusRow(focused); }
  }
  function askScan(next: boolean, query?: KeyGridQuery) {
    editing.beforeLeave(() => {
      masterFocus.current = true; detailFocus.current = false; againFocus.current = false;
      setFocused(0); setShowDetail(false); void read.request(next, query);
    });
  }
  function startRowEdit(index: number) {
    if (!page || gridDisabled) return;
    if (detail?.evidence?.pageId === page.pageId && detail.index === index) {
      if (browse) { browse(); return; }
      if (!editing.blockReason(detail.evidence, page.keys[index])) {
        editing.start(detail.evidence, page.keys[index]);
        return;
      }
    }
    editIndex.current = { pageId: page.pageId, index };
    if (detail?.reading && detail.index === index) { setShowDetail(true); return; }
    inspect(index, true);
  }
  function remove(indices: number[]) {
    if (!page || !indices.length || gridDisabled) return;
    void grid.stage({ change: { kind: "delete_keys", generation: page.generation, pageId: page.pageId, indices } });
  }
  function inspect(i: number, again = false) {
    if (!page?.keys[i] || ended || grid.busy || grid.review) return;
    if (!again) {
      editIndex.current = null;
      if (!change && detail?.reading && detail.index === i) { setShowDetail(true); return; }
    }
    if (!again && change?.source.row?.pageId === page.pageId && change.source.row.index === i) { setShowDetail(true); return; }
    editing.beforeLeave(() => {
      setFocused(i); setShowDetail(true);
      options.current?.querySelector<HTMLElement>('[data-key-index="' + i + '"]')?.scrollIntoView({ block:"nearest" });
      detailFocus.current = !again || panes.width < 840; againFocus.current = again && !detailFocus.current;
      void read.inspect(i);
    });
  }
  function arrows(event: KeyboardEvent<HTMLDivElement>) {
    if (!order.length) return;
    if (!(event.target instanceof HTMLButtonElement) || event.target.dataset.keyIndex == null) return;
    const position = Math.max(0, order.indexOf(Number(event.target.dataset.keyIndex)));
    const next = event.key === "Home" ? 0 : event.key === "End" ? order.length - 1 : event.key === "ArrowUp" ? Math.max(0, position - 1)
      : event.key === "ArrowDown" ? Math.min(position + 1, order.length - 1) : null;
    if (next !== null) { event.preventDefault(); setFocused(order[next]); focusRow(order[next]); }
  }
  const selected=detail && page?.keys[detail.index], evidence=detail?.evidence;
  const browse=!ended && selected && evidence?.keyType.kind === "value" && evidence.keyType.value === "hash" && evidence.hashCaptureId
    ? () => {
      const show = () => { setHashDocument(true); setHashTab(true); void hash.open(evidence.hashCaptureId!,selected); };
      if (hash.state?.source && !hash.state.ended && sameBytes(hash.state.source.key, selected)) show();
      else beforeHashLeave(show);
    } : undefined;
  function showTab(fields:boolean, focus=false) {
    if (!fields) setKeyDocument(true);
    setDiagramActive(false);
    setHashTab(fields);
    if (focus) workspaceElement(fields ? "hash-tab" : "key-tab")?.focus({preventScroll:true});
  }
  function closeKeys() {
    editing.beforeLeave(() => {
      if (!hasHash && diagramOpen) { setKeyDocument(false); setDiagramActive(true); return; }
      if (!hasHash) { dismiss?.(); return; }
      setKeyDocument(false);
      showTab(true,shared?.active);
    },true);
  }
  function closeHash() {
    beforeHashLeave(() => {
      if (!keyDocument && diagramOpen) { setHashDocument(false); setDiagramActive(true); return; }
      if (!keyDocument) { dismiss?.(); return; }
      setHashDocument(false);
      showTab(false,hashActive && (!shared || shared.active));
    });
  }
  function tabKeys(e:KeyboardEvent<HTMLDivElement>) {
    if (diagramOpen) { navigateTabs(e); return; }
    if (!keyDocument || !hasHash || !["Home","End","ArrowLeft","ArrowRight"].includes(e.key)) return;
    e.preventDefault();showTab(e.key === "Home" ? false : e.key === "End" ? true : !hashActive,true);
  }
  function showDiagram() {
    editing.beforeLeave(() => { setDiagramOpen(true); setDiagramActive(true); });
  }
  function closeDiagram() {
    setDiagramOpen(false);
    if (!diagramActive) return;
    if (!keyDocument && !hasHash) { dismiss?.(); return; }
    showTab(hasHash && (!keyDocument || hashTab), true);
  }
  const actions = [...(hashActive ? [
    ...(hash.state?.ended && hash.state.source ? [{label:"Reopen session",run:()=>beforeHashLeave(()=>{void hash.reopen();})}] : []),
    ...(hash.state?.source && !hash.state.ended && !["opening","scan"].includes(hash.state.phase)
      ? [{label:hash.state.phase === "ready" ? "Start field scan" : "Restart field scan",run:()=>beforeHashLeave(()=>{void hash.scan(false);})}] : []),
  ] : [
    ...(ready || advance ? [{ label: ready ? "Start scan" : nextLabel, run: () => askScan(advance) }] : []),
    ...(restart ? [{ label: "Restart scan", run: () => askScan(false) }] : []),
    ...(inspectable && detail && !change ? [{ label: "Inspect again", run: () => inspect(detail.index, true) }] : []),
    ...(change ? [{label:"View current change",run:() => setShowDetail(true)}] : []),
    ...editing.archives.map((a,i) => ({label:"View unknown outcome " + (i + 1) + " · " + escapedKey(a.source.key),
      run:() => { editing.recall(a.review!.reviewId); setShowDetail(true); }})),
    ...(browse ? [{label:"Browse fields",run:browse}] : []),
  ]),
    ...(profiles?.available ? [{ label: "New connection", run: () => profiles.open(null) },
      { label: "Open connection profile", run: () => profiles.open(owner.connectionId) }] : []),
    { label: "Database diagram", run: showDiagram },
  ];
  const shown=hashActive ? hash.state!.entry.target : owner, shownEnded=hashActive ? hash.state!.ended || ended : ended;
  const environment = shown.environment.charAt(0).toUpperCase() + shown.environment.slice(1);
  const badge = change?.busy === "apply" ? "Applying change" : change?.receipt ? receiptLabels[change.receipt.status] : change?.phase === "lost"
    ? "Session ended" : change?.review ? "1 staged edit" : change ? "Editing string" : null;
  const previousUnknown = editing.archives.at(-1);
  const announcement = badge ?? (detail?.reading ? "Inspecting key." : detail?.evidence ? "Key inspected. Type and expiry are available." : [state.status, state.count].join(". "));
  useExplorerAction(action => {
    if (action.kind === "diagram") { showDiagram(); return true; }
    if (action.kind === "key-object") {
      if (hasHash && hashIdentity?.name === action.name) showTab(true);
      else {
        const index = identities.indexOf(action.name);
        showTab(false);
        if (index >= 0) inspect(index);
      }
      return true;
    }
    if (action.kind !== "keys") return false;
    showTab(false);
    if (ready) askScan(false);
    return true;
  });
  const localNav = useLocalNavigation(!shared, side, setSide, { palette: () => setCommands(true), unavailable: "This connection uses the key browser." });
  return <div ref={localNav.root} className="workbench kb-shell"
    data-guide={diagramActive ? "diagram" : hashActive ? "hash" : change ? "string" : "keys"} data-side={side} data-shared-explorer={!!shared}>
    {localNav.rail}
    <header className="top-bar"><span className="wordmark">DataStratum</span><span className="divider"/><span className="workspace-name"><Icon name="workspace"/>Local workspace</span>
      <div className="header-actions"><CommandButton shortcut={keys.palette} expanded={commands} open={() => setCommands(true)}/>
        <div className="panel-toggles"><button className="icon-button" aria-label="Toggle side panel" aria-keyshortcuts={shortcutAria(keys.side)} aria-pressed={shared?.explorerOpen ?? side} aria-controls="kb-side" onClick={() => shared ? shared.toggleExplorer() : setSide(v => !v)}><Icon name="side"/></button></div></div></header>
    <aside id="kb-side" className="side-panel" hidden={!side} aria-label="Workspace navigation">{localNav.panel || <><SideHeading name="Explorer">
      {profiles && <div className="side-actions"><NewConnection profiles={profiles}/></div>}</SideHeading><h2 className="side-section">Connections</h2>
      <ul className="catalog-tree"><li className="tree-connection"><button className="tree-line connection-line" aria-expanded={serverExpanded} onClick={() => setServerExpanded(v => !v)}>
        <Icon name="chevron" className="branch-arrow"/><span className="server-icon"><Icon name="collection"/></span>
        <span className="server-name"><strong title={owner.connectionName}>{owner.connectionName}</strong><small>{keyFamily(owner.engine)}</small></span>{!ended && <span className="connection-dot" title="Connected"/>}</button>
        <ul className="branch-children" hidden={!serverExpanded}><li><button className="tree-line" aria-expanded={dbExpanded} onClick={() => setDbExpanded(v => !v)}>
          <Icon name="chevron" className="branch-arrow"/><Icon name="database"/><span className="tree-label">Database {owner.database}</span></button>
          <ul className="branch-children" hidden={!dbExpanded}><li><button className="tree-item" aria-current={!hashActive && !diagramActive} onClick={()=>{showTab(false);back();}}><Icon name="key"/><span>Keys</span></button></li>
            <li><button className="tree-item" aria-current={diagramActive} onClick={showDiagram}><Icon name="table"/><span>Database diagram</span></button></li></ul></li></ul></li></ul>
      {profiles && <SavedProfiles profiles={profiles} activeId={owner.connectionId}/>}</>}</aside>
    <main className="workspace-main">{localNav.notice}<DocumentTabs label="Open documents" onKeyDown={tabKeys} explorerObjects={new Map([["key-tab", keyBrowserIdentity], ...(hashIdentity ? [["hash-tab", hashIdentity] as const] : [])])}>{keyDocument && <div className="table-doc-tab"><button className="editor-tab" id="key-tab" role="tab"
      tabIndex={hashActive || diagramActive ? -1 : 0} aria-selected={!hashActive && !diagramActive} aria-controls="kb-work" onClick={()=>{if(hashActive || diagramActive) showTab(false); else back();}}><Icon name="key"/>Keys</button>
      {shared && dismiss && <button className="table-close-tab" data-keep-workspace={!change} aria-label="Close key browser" onClick={closeKeys}><Icon name="close"/></button>}</div>}
      {hasHash && <div className="table-doc-tab"><button className="editor-tab" id="hash-tab" role="tab" aria-selected={hashActive} tabIndex={hashActive ? 0 : -1} aria-controls="hash-work" onClick={()=>showTab(true)}><Icon name="table"/>Hash fields</button>
        <button className="table-close-tab" data-keep-workspace aria-label="Close hash fields" onClick={closeHash}><Icon name="close"/></button></div>}
      {diagramOpen && <div className="table-doc-tab"><button className="editor-tab" id="key-diagram-tab" role="tab" aria-selected={diagramActive}
        tabIndex={diagramActive ? 0 : -1} aria-controls="key-diagram" onClick={showDiagram}><Icon name="table"/>Database diagram</button>
        <button className="table-close-tab" data-keep-workspace aria-label="Close database diagram" onClick={closeDiagram}><Icon name="close"/></button></div>}</DocumentTabs>
      <div className="target-bar" aria-label="Key browser target"><span className="target-tag">{!shownEnded && <span className="connection-dot"/>}{environment}</span>
        <strong className="target-connection" title={shown.connectionName}>{shown.connectionName}</strong><Icon name="database"/><span className="kb-db">DB {shown.database}</span>
        <span className="kb-engine">{shown.engine}</span></div>
      <section id="kb-work" role="tabpanel" aria-labelledby={documentTabId("key-tab")} hidden={!keyDocument || hashActive || diagramActive}><header className="kb-heading"><div className="kb-heading-copy"><span className="kb-glyph"><Icon name="keys"/></span>
        <div><h1 id="key-workbench-title" ref={heading} tabIndex={-1}>Key browser</h1></div></div><div className="kb-heading-actions">
          <button className="kb-button kb-primary" disabled={gridDisabled} onClick={() => setInserting(true)}><Icon name="plus"/>Add string key…</button>
          <button className="kb-button nosql-delete" disabled={gridDisabled || !selection.selected.size || selection.selected.size > 24}
            onClick={() => remove(ids.filter(id => selection.selected.has(id)).map(id => positions.get(id)!))}>
            <Icon name="trash"/>Delete selected{selection.selected.size ? " (" + selection.selected.size + ")" : ""}</button>
          {ready ? <button id="kb-next" className="kb-button kb-primary" disabled={grid.busy || !!grid.review} onClick={() => askScan(false)}>
            Start scan<Icon name="arrowRight"/></button> :
            <button id="kb-restart" className="kb-button" disabled={!restart || grid.busy || !!grid.review} onClick={() => askScan(false)}><Icon name="refresh"/>Restart scan</button>}
          {badge && <button className="ks-badge" data-warning={change?.phase === "lost" || !!change?.receipt && change.receipt.status !== "applied"} onClick={() => setShowDetail(true)}>{badge}</button>}
          {!badge && previousUnknown?.review && <button className="ks-badge" data-warning="true"
            onClick={() => { editing.recall(previousUnknown.review!.reviewId); setShowDetail(true); }}>Outcome unknown</button>}
          <UncertainWrites grid={grid} label="View uncertain key write" keys/>
          {!change && detail?.evidence?.editDenied && <span className="kb-read-only"><Icon name="shield"/>Read only</span>}{profiles?.available && <button className="kb-button kb-profile" aria-label="Connection profile" title="Connection profile" onClick={() => profiles.open(owner.connectionId)}>
            <Icon name="database"/><span>Connection profile</span></button>}</div></header>
        <KeyGridToolbar scope="keys" keys={ids} selected={selection.selected} disabled={gridDisabled} sorted={sorted} query={read.query}
          toggle={() => selection.togglePage(ids)} sort={() => setSorted(value => !value)}
          filter={() => setQueryDialog("pattern")} exact={() => setQueryDialog("exact")}
          clear={read.query.pattern !== null || read.query.exact !== null ? () => askScan(false, emptyKeyQuery) : undefined}
          search={<KeySearch keys={gridKeys} disabled={gridDisabled} submit={query => askScan(false, query)}/>}
          wrap={<button className="kb-button" aria-pressed={wrap} onClick={() => setWrap(!wrap)}>Wrap names</button>}/>
        <div className="kb-body" {...panes.container}><section className="kb-master" id={panes.id} aria-labelledby="master-title">
          <header className="kb-pane-heading"><div><h2 id="master-title">{labels.length && !showDetail ? "Select a key" : "Returned keys"}</h2>
            <p id="batch-label">{read.query.exact != null ? "Exact key lookup" : groupedView ? "Batch " + scan.batch + (sorted ? " · Grouped by prefix, sorted within groups" : " · Grouped by prefix") : sorted && page ? "Batch " + scan.batch + " · Byte order in this batch" : state.description}</p></div>
            {canGroup && <button className="kb-button kb-group-toggle" aria-pressed={groupedView} disabled={gridDisabled}
              title="Group names in this batch by the first two colon-separated segments"
              onClick={() => { setGrouped(!grouped); setFolded(new Set()); }}>Group prefixes</button>}
            {selection.selected.size > 24 && <small role="status">Select up to 24 keys per review.</small>}</header>
          {grid.error && !grid.review && !inserting && <p className="nosql-mutation-status" role="alert">{grid.error}</p>}
          {!!labels.length && <div className="kb-captions"><span><PageCheckbox label={groupedView ? "Select all expanded keys in this batch" : "Select all keys in this batch"} checked={!!ids.length && selection.selected.size === ids.length}
            mixed={selection.selected.size > 0 && selection.selected.size < ids.length} disabled={gridDisabled || !ids.length} change={() => selection.togglePage(ids)}/>Key <small>· escaped bytes</small></span><span>Bytes</span></div>}
          <div className="kb-list-scroll"><div id="key-list" ref={options} data-wrap={wrap} role={groupedView ? "group" : "listbox"} aria-label="Returned keys" aria-describedby="kb-keys-help" onKeyDown={arrows}>
            {page && sections.map(({ prefix, indices }) => {
              const collapsed = groupedView && folded.has(prefix);
              const checked = !!prefix && indices.some(i => selection.selected.has(identities[i]));
              return <div key={prefix}>
                {prefix && <button className="kb-prefix-row" aria-expanded={!collapsed} disabled={gridDisabled || checked}
                  title={checked ? "Clear the checked keys before collapsing this group" : prefix}
                  onClick={() => {
                    const next = new Set(folded);
                    if (!next.delete(prefix)) next.add(prefix);
                    setFolded(next);
                  }}>
                  <Icon name="chevron"/><code>{prefix}</code><small>{indices.length} in batch</small>
                </button>}
                {groupedView && !prefix && <div className="kb-prefix-row">Other keys <small>{indices.length} in batch</small></div>}
                {!collapsed && <div role={groupedView ? "listbox" : undefined} aria-label={groupedView ? prefix || "Other keys" : undefined}>
                  {indices.map(index => <KeyRow key={index} index={index} full={labels[index]} length={page.keys[index].length}
                    wrap={wrap} label={wrap ? labels[index] : labels[index].slice(prefix.length)}
                    checked={selection.selected.has(identities[index])} disabled={gridDisabled}
                    tabIndex={tabStop === index ? 0 : -1} events={rowEvents}
                    selected={change ? change.source.row?.pageId === page.pageId && change.source.row.index === index : detail?.index === index}/>)}
                </div>}
              </div>;
            })}</div>
            {state.title && <KeyState title={state.title} body={state.body} icon={state.icon} warning={state.warning}>{ready && !owner.environmentLaunched &&
              <dl className="kb-profile-facts"><dt>Server identity</dt><dd id="key-server-identity">{connectedKeyIdentity(owner.engine).text}</dd>
                <dt>{authentication.label}</dt><dd id="key-acl-user"><bdi>{authentication.value}</bdi></dd>
                <dt>Profile revision</dt><dd id="key-profile-revision">{owner.connectionRevision}</dd></dl>}{ended && <>
              <button className="kb-button" id="kb-reopen" disabled={read.opening || !!change?.busy} onClick={() => { afterReopen.current = true; void read.reopen(); }}>{read.opening ? "Opening session…" : "Open new session"}</button>
              {read.openError && <p role="status">{read.openError}</p>}</>}</KeyState>}</div>
          <footer className="kb-page"><div><strong><Icon name={state.icon}/><span id="cursor-label">{state.status}</span></strong><span id="page-count">{state.count}</span></div>
            {searchBusy ? <button type="button" className="kb-button" disabled={searchBusy.stopping} onClick={read.stopSearch}>Stop search</button>
              : !ready && <button id="kb-next" className="kb-button kb-primary" disabled={!advance || grid.busy || !!grid.review}
                title={read.query.pattern != null ? "Search up to " + keySearchBatches + " more batches, stopping at the first match" : undefined}
                onClick={() => askScan(true)}>{nextLabel}<Icon name="arrowRight"/></button>}</footer></section>
          {panes.splitter}
          {change && !(change.inline && change.phase === "edit") ? <KeyEditPane edit={editing} back={back}/> : <KeyInspector read={read} edit={editing} browse={browse} back={back} region={region}
            navigation={<InspectorNavigation unit="key" position={detail ? order.indexOf(detail.index) : -1} count={order.length}
              disabled={gridDisabled || !!detail?.reading} back={back} move={position => inspect(order[position])}/>}
            remove={!gridDisabled && detail ? () => remove([detail.index]) : undefined} again={() => { if (detail) inspect(detail.index, true); }}/>}</div></section>
      {hash.state && <HashBrowser hash={hash} recovery={recovery} active={hashActive} draftGuard={hashDraftGuard} revealInExplorer={revealExplorer && hashIdentity ? () => revealExplorer(hashIdentity) : undefined}/>}
      {diagramOpen && <div id="key-diagram" role="tabpanel" aria-labelledby={documentTabId("key-diagram-tab")} hidden={!diagramActive}>
        <Suspense fallback={<p role="status">Opening database diagram…</p>}><LiveDiagramWorkspace visible={diagramActive} catalogKind="key_group" layoutSource={!target.environmentLaunched ? { profileId: target.connectionId } : undefined}
          available={!ended} load={() => invoke<LiveDiagram>("key_live_diagram", { sessionId: owner.sessionId })}/></Suspense>
      </div>}</main>
    <footer className="status-bar"><span className="status-field"><Icon name="plug"/><strong>{shownEnded ? "Session ended" : "Connected"}</strong></span>
      <span className="status-host" title={shown.host + ":" + shown.port}>{shown.host}:{shown.port}</span><span className="status-engine">{shown.engine}</span>
      <span className="status-field session-status" title={shown.sessionId}><Icon name="session"/><span>{shownEnded ? "Ended session" : "Key session"}</span><span className="session-id" title={shown.sessionId}>{shown.sessionId}</span></span></footer>
    <span id="kb-keys-help" className="kb-sr">Use Up, Down, Home or End to choose a key. Press Enter to inspect the selected bytes. Escape returns to this list.</span>
    <span className="kb-sr" role="status" aria-live="polite" hidden={hashActive}>{announcement}</span>
    {commands && <KeyCommands actions={mergeCommands(actions, shared?.windowCommands)} close={() => setCommands(false)}/>}
    {queryDialog && <KeyQueryDialog mode={queryDialog} current={read.query} submit={query => askScan(false, query)} close={() => setQueryDialog(null)}/>}
    {inserting && <KeyGridEntry close={() => setInserting(false)} busy={grid.busy} error={grid.error}
      submit={(key, value) => grid.stage({ change: { kind: "insert_string", key, value } })}/>}
    {rowActions.render(index => {
      const key = gridKeys[index], id = identities[index];
      return [
        { label: "Inspect key", run: () => inspect(index) },
        { label: "Find this exact key", run: () => askScan(false, { pattern: null, exact: key }) },
        { label: "Copy escaped key name", run: () => void rowActions.copy(escapedKey(key)) },
        { label: selection.selected.has(id) ? "Deselect key" : "Select key", run: () => selection.toggle(id, ids) },
        { label: "Edit string", run: () => startRowEdit(index) },
        { label: "Review key deletion", run: () => remove([index]) },
      ];
    }, () => "Key actions")}
    <KeyMutationReview grid={grid} refresh={() => askScan(false)} reopen={ended ? () => { void read.reopen(); } : undefined}/>
    {editing.confirmation && <EditConfirmation edit={editing}/>}</div>;
}

function KeyCommands({ actions, close }: { actions: { label: string; run: () => void }[]; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const sheet = dialog.current!, previous = document.activeElement; sheet.showModal(); sheet.querySelector("button")?.focus();
    return () => { sheet.close(); if (previous instanceof HTMLElement && previous.isConnected && previous.getClientRects().length) previous.focus(); };
  }, []);
  return <dialog className="kb-commands" ref={dialog} aria-labelledby="kb-commands-title" onCancel={e => { e.preventDefault(); close(); }}>
    <h2 id="kb-commands-title">Key browser commands</h2><div>{actions.length ? actions.map(action => <button key={action.label} className="kb-button" onClick={() => {
      close(); action.run();
    }}>{action.label}</button>) : <p>No commands are available for this session.</p>}</div><button className="kb-button" onClick={close}>Close</button></dialog>;
}
