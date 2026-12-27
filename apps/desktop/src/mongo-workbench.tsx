import { ConnectedHome } from "./workbench-home";
import { mergeCommands, useLocalNavigation } from "./workbench-navigation";
import { networkObject } from "./explorer-identity";
import {CommandButton,shortcutAria,shortcutText,useWorkbenchShortcuts} from "./workbench-shortcuts";
import { lazy, Suspense, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { WriteRecovery } from "./grid-recovery";
import type { DiagramObjectRef, LiveDiagram } from "../../../packages/contracts/src/index";
import { SideHeading } from "./catalog";
import { Icon } from "./icons";
import { CommandPalette, type Command } from "./layout";
import { DocumentTabs, useActiveExplorerObject, useExplorerAction, useRevealExplorerObject, useWorkspaceElements, WorkspacePresentation, useDocumentTabId } from "./workspace-documents";
import { ErrorState, MongoCollection, MongoIcon, MongoState } from "./mongo-collection";
import { hasNext, useMongoRead } from "./mongo-read";
import { useMongoEdit } from "./mongo-edit";
import { MongoAggregation, defaultPipeline, sameAggregateSource, type AggregateTab } from "./mongo-aggregation";
import { MongoValidator } from "./mongo-validator";
import { invoke, signalReady, type Target } from "./native";
import { NewConnection, SavedProfiles, type ExplorerProfiles } from "./profiles";
import type { GridDraftGuard } from "./nosql-grid-controls";
import "./mongo-workbench.css";

// Retain only the open tab name across a native reconnect in this WebView.
// Data, filters, page tokens and selections always belong to the original session.
let previousTab: { catalogKey: string; name: string } | null = null;
// Preserve only the foreground draft across replacement of its own target session.
// Result documents, run IDs and native leases stay in the mounted aggregation tab.
let previousAggregation: AggregateTab | null = null;
const LiveDiagramWorkspace = lazy(() => import("./live-diagram-workspace"));

export default function MongoWorkbench({ recovery, target, checkCurrent, sessionChanged = false, profiles: list }: {
  recovery: WriteRecovery;
  target: Target; checkCurrent: () => void; sessionChanged?: boolean; profiles?: ExplorerProfiles;
}) {
  const documentTabId = useDocumentTabId();
  const shared = useContext(WorkspacePresentation);
  const workspaceElement = useWorkspaceElements();
  const [catalogOpen, setCatalogOpen] = useState(!shared);
  const catalogKey = JSON.stringify([target.connectionId, target.connectionRevision, target.database]);
  const edit = useMongoEdit(target);
  const { documents, validators } = recovery;
  const draftGuard: GridDraftGuard = useRef(null);
  function beforeGridLeave(proceed: () => void) {
    if (draftGuard.current) draftGuard.current(proceed);
    else proceed();
  }
  const editRef = useRef(edit); editRef.current = edit;
  const profiles = list && { ...list, open: (id: string | null) => edit.openProfile(() => list.open(id)) };
  const restored = previousAggregation && sameAggregateSource(target, previousAggregation.owner)
    && previousAggregation.owner.sessionId !== target.sessionId ? previousAggregation : null;
  const retainedName = restored?.collection ?? (edit.state.mode === "stale" ? edit.state.review?.collection ?? null
    : sessionChanged && previousTab?.catalogKey === catalogKey ? previousTab.name : null);
  const [name, setName] = useState<string | null>(retainedName);
  const [view, setView] = useState<"catalog" | "collection" | "aggregation" | "diagram">(restored ? "aggregation" : retainedName ? "collection" : "catalog");
  const [diagramOpen, setDiagramOpen] = useState(false);
  const [diagramFocus, setDiagramFocus] = useState<{ object: DiagramObjectRef; request: number }>();
  const diagramRequest = useRef(0);
  const revealExplorer = useRevealExplorerObject();
  const identity = (collection: string) => networkObject(target, "", collection, "collection");
  useActiveExplorerObject(view === "collection" && name !== null ? identity(name) : null);
  const [aggregation, setAggregation] = useState<AggregateTab | null>(restored);
  const [lease, setLease] = useState<string | null>(null), [sourceReady, setSourceReady] = useState(false);
  const [hold, setHold] = useState(!!restored || sessionChanged || edit.state.mode === "stale");
  useLayoutEffect(() => { previousAggregation = view === "aggregation" ? aggregation : null; }, [view, aggregation]);
  const [side, setSide] = useState(() => !matchMedia("(max-width: 980px)").matches);
  const [serverExpanded, setServerExpanded] = useState(true), [dbExpanded, setDbExpanded] = useState(true);
  const [palette, setPalette] = useState(false);
  const focusTab = useRef(false);
  useLayoutEffect(() => {
    if (!shared && !target.environmentLaunched && !document.querySelector("dialog[open]")) workspaceElement("mongo-catalog-title")?.focus();
  }, [target.sessionId, target.environmentLaunched]);
  const catalog = useMongoRead(target.sessionId, "catalog");
  const { open, reset } = catalog;
  const data = catalog.page?.data.kind === "catalog" ? catalog.page.data : null;
  const names = data?.collections ?? [];
  const first = names[0];
  const readyName = useRef("");
  const stale = useCallback(() => { editRef.current.invalidate(); setHold(true); checkCurrent(); }, [checkCurrent]);
  useEffect(() => {
    if (hold) reset(); else if (catalogOpen) void open(100);
  }, [hold, catalogOpen, open, reset]);
  useEffect(() => { if (catalog.error?.kind === "stale") stale(); }, [catalog.error, stale]);
  useEffect(() => {
    if (first && !hold && (view === "catalog" || side && serverExpanded && dbExpanded) && readyName.current !== target.sessionId) {
      readyName.current = target.sessionId;
      signalReady(target.sessionId, first);
    }
  }, [first, hold, side, serverExpanded, dbExpanded, target.sessionId, view]);
  useEffect(() => {
    const media = matchMedia("(max-width: 980px)");
    const update = () => setSide(!media.matches);
    media.addEventListener("change", update);
    return () => media.removeEventListener("change", update);
  }, []);
  const keys=useWorkbenchShortcuts({palette:()=>setPalette(open=>!open),side:()=>shared ? shared.toggleExplorer() : setSide(open=>!open)});
  useLayoutEffect(() => {
    if (focusTab.current) {
      workspaceElement("tab-" + view)?.focus();
      focusTab.current = false;
    }
  }, [view, name]);
  function showCollection(collection: string) {
    if (hold) return;
    if (view === "collection" && name === collection) { if (matchMedia("(max-width: 980px)").matches) setSide(false); return; }
    const show = () => {
      previousTab = { catalogKey, name: collection }; focusTab.current = true;
      if (collection !== name) {
        if (aggregation?.collection !== collection) { setAggregation(null); setLease(null); }
        setSourceReady(false);
      }
      setName(collection); setView("collection");
      if (matchMedia("(max-width: 980px)").matches) setSide(false);
    };
    edit.beforeLeave(() => { if (collection !== name) beforeGridLeave(show); else show(); });
  }
  const showCatalog = () => edit.beforeLeave(() => {
    previousTab = null;
    focusTab.current = view !== "catalog";
    setCatalogOpen(true);
    setView("catalog");
    if (matchMedia("(max-width: 980px)").matches) setSide(false);
  });
  const refreshCatalog = () => { void open(100); };
  const toggleSide = () => shared ? shared.toggleExplorer() : setSide(s => !s);
  const reopen = () => { checkCurrent(); setHold(false); };
  function showAggregation() {
    const select = () => {
      focusTab.current = true; setView("aggregation");
      if (matchMedia("(max-width: 980px)").matches) setSide(false);
    };
    if (aggregation && view !== "collection") { select(); return; }
    edit.beforeLeave(() => {
      if (!aggregation) {
        if (!name || hold) return;
        setAggregation({ owner: target, collection: name, spec: defaultPipeline });
      }
      select();
    });
  }
  function reopenAggregation() {
    if (!aggregation || !sameAggregateSource(target, aggregation.owner)) return;
    setLease(null); setAggregation({ ...aggregation, owner: target }); reopen();
  }
  function showDiagram() {
    edit.beforeLeave(() => {
      setDiagramOpen(true);
      focusTab.current = view !== "diagram";
      setView("diagram");
    });
  }
  const commands: Command[] = [
    { label: "Show collections", run: showCatalog },
    { label: "Database diagram", run: showDiagram },
    { label: side ? "Hide side panel" : "Show side panel", run: toggleSide },
  ];
  if (profiles?.available) commands.push({ label: "New connection", run: () => profiles.open(null) },
    { label: "Open connection profile", run: () => profiles.open(target.connectionId) });
  if (hold) commands.push({ label: view === "aggregation" ? "Reopen aggregation" : view === "collection" ? "Reopen collection" : "Reopen collections",
    run: view === "aggregation" ? reopenAggregation : reopen });
  else {
    commands.push({ label: "Refresh collection names", run: refreshCatalog });
    names.forEach(collection => commands.push({ label: "Open " + collection + " collection", run: () => showCollection(collection) }));
    if (view === "catalog" && hasNext(catalog.page) && !catalog.busy) commands.push({ label: "Next collection names", run: catalog.next });
    if (view === "collection") for (const [id, label] of [["filter", "Filter documents"], ["refresh", "Refresh collection"]]) {
      const button = workspaceElement(id);
      if (button instanceof HTMLButtonElement && !button.disabled) commands.push({ label, run: () => button.click() });
    }
    if (view === "collection") for (const [step, label] of [["Previous", "Previous page"], ["Next", "Next page"], ["Last", "Last page"]]) {
      const button = workspaceElement("collection-view")?.querySelector(`.table-data-pager button[aria-label="${step} row page"]`);
      if (button instanceof HTMLButtonElement && !button.disabled) commands.push({ label, run: () => button.click() });
    }
    if (view === "collection") commands.push({ label: "Aggregation…", run: showAggregation });
  }
  const displayTarget = view === "aggregation" && aggregation ? aggregation.owner : target;
  const session = view === "aggregation" && lease ? lease : displayTarget.sessionId;
  const environment = displayTarget.environment.charAt(0).toUpperCase() + displayTarget.environment.slice(1);
  useExplorerAction(action => {
    if (action.kind === "catalog") { showCatalog(); return true; }
    if (action.kind === "collection") { showCollection(action.name); return true; }
    if (action.kind === "diagram") { showDiagram(); return true; }
    if (action.kind === "diagram-object") {
      setDiagramFocus({ object: action.object, request: ++diagramRequest.current }); showDiagram(); return true;
    }
    return false;
  });
  function closeDocument(document: "catalog" | "collection" | "aggregation" | "diagram") {
    const close = () => {
      if (document === "catalog") setCatalogOpen(false);
      if (document === "collection") { previousTab = null; setName(null); setSourceReady(false); }
      if (document === "aggregation") { setAggregation(null); setLease(null); }
      if (document === "diagram") setDiagramOpen(false);
      if (view === document) {
        focusTab.current = !shared || shared.active;
        if (document === "aggregation" && name) { setView("collection"); return; }
        if (document === "catalog" && name) { setView("collection"); return; }
        if (document === "diagram" && name) { setView("collection"); return; }
        if (document !== "aggregation" && aggregation && (document === "catalog" || !catalogOpen)) { setView("aggregation"); return; }
        if (document !== "diagram" && diagramOpen && (document === "catalog" || !catalogOpen)) { setView("diagram"); return; }
        setView("catalog");
        if (document === "catalog" || !catalogOpen) shared?.dismiss();
      }
    };
    if (document === "collection") edit.beforeLeave(() => beforeGridLeave(close));
    else close();
  }
  const localNav = useLocalNavigation(!shared, side, setSide, { palette: () => setPalette(true), unavailable: "MongoDB uses collections and aggregation instead of SQL." });
  return <div ref={localNav.root} className="workbench mg-shell"
    data-guide={view === "diagram" ? "diagram" : view === "aggregation" ? "aggregation" : view === "collection" ? "documents" : "mongodb"} data-side={side} data-shared-explorer={!!shared}>
    {localNav.rail}
    <header className="top-bar"><span className="wordmark">DataStratum</span><span className="divider" />
      <span className="workspace-name"><Icon name="workspace" />Local workspace</span>
      <div className="header-actions"><CommandButton shortcut={keys.palette} expanded={palette} open={() => setPalette(true)}/>
        <div className="panel-toggles"><button className="icon-button" aria-label="Toggle side panel" aria-keyshortcuts={shortcutAria(keys.side)} aria-pressed={shared?.explorerOpen ?? side}
          aria-controls="mg-side" onClick={toggleSide}><Icon name="side" /></button></div></div>
    </header>
    <aside id="mg-side" className="side-panel" aria-label="Workspace navigation" hidden={!side}>{localNav.panel || <>
      <SideHeading name="Explorer"><div className="side-actions">{profiles && <NewConnection profiles={profiles}/>}
        <button className="icon-button" aria-label="Refresh collection names" title="Refresh collection names"
          disabled={hold || catalog.busy} onClick={refreshCatalog}><Icon name="refresh" /></button></div></SideHeading>
      <h2 className="side-section">Connections</h2>
      <ul className="catalog-tree"><li className="tree-connection">
        <button className="tree-line connection-line" aria-expanded={serverExpanded} onClick={() => setServerExpanded(x => !x)}>
          <Icon name="chevron" className="branch-arrow" /><span className="server-icon"><Icon name="database" /></span>
          <span className="server-name"><strong title={target.connectionName}>{target.connectionName}</strong><small>MongoDB</small></span>
          <span className="connection-dot" title="Connected" /></button>
        <ul className="branch-children" hidden={!serverExpanded}><li>
          <button className="tree-line" aria-expanded={dbExpanded} onClick={() => setDbExpanded(x => !x)}>
            <Icon name="chevron" className="branch-arrow" /><Icon name="database" /><span className="tree-label" title={target.database}>{target.database}</span>
          </button><ul className="branch-children" hidden={!dbExpanded}><li>
            <button className="tree-item" aria-current={view === "catalog"} onClick={showCatalog}><Icon name="folder" /><span>Collections</span></button></li>
            <li><button className="tree-item" aria-current={view === "diagram"} onClick={showDiagram}><Icon name="table" /><span>Database diagram</span></button></li>
            {names.map(collection => <li key={collection}><button className="tree-item mg-tree-collection" aria-current={view !== "catalog" && name === collection}
              aria-label={collection + " collection"} onClick={() => showCollection(collection)}><MongoIcon name="collection" /><span>{collection}</span></button></li>)}
          </ul></li></ul>
      </li></ul>
      {profiles && <SavedProfiles profiles={profiles} activeId={target.connectionId} />}
    </>}</aside>
    <main className="workspace-main">{localNav.notice}
      {!catalogOpen && name === null && !aggregation && !diagramOpen && <ConnectedHome connection={{
        name: target.connectionName, database: target.database, engine: "MongoDB", environment: target.environment,
        icon: "collection", browse: showCatalog,
        transfer: shared ? () => shared.openMovement("copy", target.sessionId) : undefined,
      }}/>}
      <DocumentTabs label="Open documents" explorerObjects={name === null ? undefined : new Map([["tab-collection", identity(name)]])}>
        {catalogOpen && <div className="table-doc-tab"><button className="editor-tab" id="tab-catalog" role="tab" aria-controls="catalog-view" aria-selected={view === "catalog"}
          tabIndex={view === "catalog" ? 0 : -1} onClick={showCatalog}><Icon name="folder" /><span>Collections</span></button>
          <button className="table-close-tab" data-keep-workspace aria-label="Close collections" onClick={() => closeDocument("catalog")}><Icon name="close"/></button></div>}
        {name !== null && <div className="table-doc-tab"><button className="editor-tab" id="tab-collection" role="tab" aria-controls="collection-view" aria-selected={view === "collection"}
          tabIndex={view === "collection" ? 0 : -1} onClick={() => {
            if (hold) setView("collection"); else showCollection(name);
          }}><MongoIcon name="collection" /><span>{name}</span></button>
          <button className="table-close-tab" aria-label={"Close " + name} onClick={() => closeDocument("collection")}><Icon name="close"/></button></div>}
        {aggregation && <div className="table-doc-tab"><button className="editor-tab" id="tab-aggregation" role="tab" aria-controls="aggregation-view"
          aria-selected={view === "aggregation"} tabIndex={view === "aggregation" ? 0 : -1} onClick={showAggregation}><MongoIcon name="pipeline" /><span>Aggregation</span></button>
          <button className="table-close-tab" data-keep-workspace aria-label="Close aggregation" onClick={() => closeDocument("aggregation")}><Icon name="close"/></button></div>}
        {diagramOpen && <div className="table-doc-tab"><button className="editor-tab" id="tab-diagram" role="tab" aria-controls="mongo-diagram"
          aria-selected={view === "diagram"} tabIndex={view === "diagram" ? 0 : -1} onClick={showDiagram}><Icon name="table"/>Database diagram</button>
          <button className="table-close-tab" data-keep-workspace aria-label="Close database diagram" onClick={() => closeDocument("diagram")}><Icon name="close"/></button></div>}
      </DocumentTabs>
      <div className="target-bar" aria-label="Collection target"><span className="target-tag"><span className="connection-dot" />{environment}</span>
        <strong className="target-connection" title={displayTarget.connectionName}>{displayTarget.connectionName}</strong><Icon name="database" />
        <span className="target-database" title={displayTarget.database}>{displayTarget.database}</span><span className="mg-engine">MongoDB</span></div>
      <section className="mg-panel" id="catalog-view" role="tabpanel" aria-labelledby={documentTabId("tab-catalog")} hidden={view !== "catalog" || !catalogOpen}>
        <header className="mg-heading"><div><h1 id="mongo-catalog-title" tabIndex={-1}>Collections</h1><p>Collections visible to this account in {target.database}.</p></div>
          <div className="mg-catalog-actions">{profiles?.available &&
            <button className="mg-button" onClick={() => profiles.open(target.connectionId)}>Connection profile</button>}
            <button className="mg-button" disabled={catalog.busy || hold} onClick={refreshCatalog}><Icon name="refresh" />Refresh</button></div></header>
        {hold ? <MongoState title="Catalog session changed" icon="session" body="Reopen collections to read from the start on the new session.">
          <button className="mg-button mg-primary" onClick={reopen}><Icon name="folder" />Reopen collections</button></MongoState>
          : catalog.error ? <ErrorState fault={catalog.error} catalog retry={refreshCatalog} />
          : !data ? <MongoState title="Reading collections…" body="Waiting for collection names from this session." icon="folder" />
          : !names.length ? <MongoState title="No visible collections" body="This account has no visible collections in this database." icon="folder" />
          : <><div className="mg-catalog-list" aria-label="Visible collections">{names.map(collection => <button className="mg-catalog-row" key={collection}
            aria-label={"Open " + collection + " collection"} onClick={() => showCollection(collection)}><MongoIcon name="collection" />
            <strong>{collection}</strong><span>Open collection</span><Icon name="chevron" /></button>)}</div>
          {(data.hasMore || (catalog.number ?? 1) > 1) && <footer className="mg-catalog-pages"><span>Page {catalog.number} · {names.length} collections</span>
            <button className="mg-button" disabled={!data.hasMore || catalog.busy} onClick={catalog.next}>Next collection names<Icon name="chevron" /></button></footer>}</>}
      </section>
      {name !== null && <MongoCollection recovery={documents} key={"collection-" + name} target={target} name={name}
        revealInExplorer={revealExplorer ? () => revealExplorer(identity(name)) : undefined} hidden={view !== "collection"} sourceReady={setSourceReady} hold={hold} reopen={reopen} stale={stale} back={showCatalog} edit={edit} aggregate={showAggregation} draftGuard={draftGuard}/>}
      {aggregation && <MongoAggregation key={"aggregation-" + aggregation.collection} tab={aggregation} visible={view === "aggregation"}
        held={hold || aggregation.owner.sessionId !== target.sessionId} ready={!name || sourceReady || names.includes(aggregation.collection)} stale={stale}
        setSpec={spec => setAggregation({ ...aggregation, spec })} reopen={reopenAggregation} setLease={setLease}/>}
      {diagramOpen && <div className="mg-panel" id="mongo-diagram" role="tabpanel" aria-labelledby={documentTabId("tab-diagram")} hidden={view !== "diagram"}>
        <Suspense fallback={<p role="status">Opening database diagram…</p>}><LiveDiagramWorkspace serverSearch visible={view === "diagram"} available={!hold}
          catalogKind="collection" focusObject={diagramFocus} layoutSource={!target.environmentLaunched ? { profileId: target.connectionId } : undefined}
          revealObject={revealExplorer ? object => revealExplorer(identity(object.name)) : undefined}
          openData={object => showCollection(object.name)}
          load={page => invoke<LiveDiagram>("mongo_live_diagram", { sessionId: target.sessionId, page })}
          renderInspector={(object, refresh) => object.kind === "collection" && <MongoValidator
            key={object.name} recovery={validators} target={target} collection={object.name} refresh={refresh}/>}/></Suspense>
      </div>}
    </main>
    <footer className="status-bar"><span className="status-field"><Icon name="plug" /><strong>Connected</strong></span>
      <span className="status-host" title={displayTarget.host + ":" + displayTarget.port}>{displayTarget.host}:{displayTarget.port}</span><span className="status-engine">MongoDB</span>
      <span className="status-field session-status" title={session}><Icon name="session" /><span>{view === "aggregation" ? lease ? "Aggregation session" : "Target session" : view === "collection" ? "Collection session" : "Catalog session"}</span>
        <span className="session-id" title={session}>{session}</span></span>
    </footer>
    {palette && <CommandPalette commands={mergeCommands(commands, shared?.windowCommands)} dismiss={() => setPalette(false)} />}
    {edit.confirmation && <ConfirmEdit title={edit.confirmation.title} body={edit.confirmation.body} action={edit.confirmation.action}
      proceed={edit.confirmation.proceed} keep={edit.keep}/>}
  </div>;
}

function ConfirmEdit({ title, body, action, proceed, keep }: { title: string; body: string; action: string; proceed: () => void; keep: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const previous = document.activeElement, panel = dialog.current!;
    panel.showModal(); panel.querySelector("button")?.focus();
    return () => { panel.close(); if (previous instanceof HTMLElement && previous.isConnected) previous.focus(); };
  }, []);
  return <dialog ref={dialog} className="mg-filter-dialog" aria-labelledby="mg-confirm-title" onCancel={e => { e.preventDefault(); keep(); }}>
    <header><h2 id="mg-confirm-title">{title}</h2></header><div className="mg-filter-main">{body}</div>
    <footer><button className="mg-button" onClick={keep}>Keep editing</button><button className="mg-button mg-primary" onClick={proceed}>{action}</button></footer></dialog>;
}
