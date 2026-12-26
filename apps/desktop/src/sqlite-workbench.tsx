import { ConnectedHome } from "./workbench-home";
import { mergeCommands, useLocalNavigation } from "./workbench-navigation";
import { localObject } from "./explorer-identity";
import { useWindowWork } from "./window-work";
import {CommandButton,shortcutAria,shortcutText,useWorkbenchShortcuts} from "./workbench-shortcuts";
import { lazy, Suspense, useContext, useEffect, useRef, useState } from "react";
import { WorkspaceKey } from "./native";
import type { McpAccessObject, DiagramObjectRef, SqliteFileError, WorkbenchContext } from "../../../packages/contracts/src/index";
import { CommandPalette } from "./layout";
import { type ExplorerAction, DocumentTabs, useActiveExplorerObject, useExplorerAction, useRevealExplorerObject, useWorkspaceElements, WorkspacePresentation, useDocumentTabId } from "./workspace-documents";
import { SqliteCatalog } from "./sqlite-catalog";
import { catalogIssue, catalogObjects } from "./sqlite-catalog-native";
import { SideHeading } from "./catalog";
import { Icon } from "./icons";
import { NewConnection, SavedProfiles, type ExplorerProfiles } from "./profiles";
import { fileProblem, sqliteApi, type FileReceipt } from "./sqlite-file-native";
import { CloseReview } from "./workbench";
import { sqliteSessionStatus } from "./sqlite-editor-native";
import {useSqliteTableTabs} from "./use-sqlite-table-tabs";
import {catalogText} from "./catalog-identifier";
import { useSqliteQueryTabs } from "./use-sqlite-query-tabs";
import { liveDiagram } from "./live-diagram-native";
import "./sqlite-file.css";
import "./sqlite-query-shell.css";
const SqliteSqlWorkspace = lazy(()=>import("./sqlite-sql-workspace"));
const LiveDiagramWorkspace = lazy(()=>import("./live-diagram-workspace"));

const SqliteTableWorkspace=lazy(()=>import("./sqlite-table-workspace"));

export function SqliteWorkbench({ receipt, retired, confirmed, profiles, accept, checkCurrent, reselect }: {
  receipt: FileReceipt; retired: SqliteFileError | null; confirmed: boolean; profiles: ExplorerProfiles;
  accept: (value: WorkbenchContext) => void; checkCurrent: () => void; reselect: () => void;
}) {
  const documentTabId = useDocumentTabId();
  const workspace = useContext(WorkspaceKey);
  const shared = useContext(WorkspacePresentation);
  const fileName = shared?.target ?? receipt.name;
  const workspaceElement = useWorkspaceElements();
  const [receiptOpen, setReceiptOpen] = useState(!shared);
  const [receiptDismissed, setReceiptDismissed] = useState(false);
  const [side, setSide] = useState(() => !window.matchMedia("(max-width:680px)").matches);
  const [catalogOpen, setCatalogOpen] = useState(false);
  const [catalogTab, setCatalogTab] = useState(false);
  const [diagramOpen, setDiagramOpen] = useState(false);
  const [diagramFocus, setDiagramFocus] = useState<{ object: DiagramObjectRef; request: number }>();
  const diagramRequest = useRef(0);
  const revealExplorer = useRevealExplorerObject();
  const [pending, setPending] = useState(false);
  const [disconnectReview,setDisconnectReview] = useState(false);
  const [palette,setPalette] = useState(false);
  const queries = useSqliteQueryTabs(receipt.sessionId,receipt.access,confirmed && !pending,!!retired);
  // A table reached from Explorer can close before the catalog has ever been opened.
  const requested = queries.panel === "catalog" && !catalogTab ? "connection" : queries.panel;
  const panel = requested === "connection" && receiptDismissed
    ? catalogTab ? "catalog" : diagramOpen ? "diagram" : queries.docs.at(-1)?.initial.editorId ?? "none"
    : requested;
  const tables=useSqliteTableTabs(receipt,confirmed && !pending,!!retired,panel,queries.show);
  // Closing removes the temporary sample with every change made to it.
  useWindowWork(!!receipt.sample || queries.unsafe || tables.atRisk || tables.docs.some(tab => tab.busy));
  useEffect(() => {
    if (panel !== "none" || !shared?.active || shared.request) return;
    const data = tables.docs.at(-1);
    if (data) queries.show(data.snapshot.dataId);
    else shared.dismiss();
  }, [panel, shared?.active, shared?.request, tables.docs]);
  const currentData=tables.docs.find(doc=>doc.snapshot.dataId===panel);
  const currentQuery = queries.docs.find(doc=>doc.initial.editorId===panel);
  const canOpen = confirmed && !pending && !queries.opening && !queries.closing;
  function newQuery() {
    if (!canOpen) return;
    if (window.matchMedia("(max-width:960px)").matches) setSide(false);
    void queries.open();
  }
  const [version,setVersion] = useState<number|null>(null);
  function visit(next:string) {
    if (next === "connection") {setReceiptOpen(true);setReceiptDismissed(false);}
    if (next === "catalog") {
      if (!catalogOpen && !confirmed) return;
      setCatalogOpen(true);
      setCatalogTab(true);
    }
    if (next === "diagram") {
      if (!diagramOpen && !confirmed) return;
      setDiagramOpen(true);
    }
    queries.show(next);
    if (window.matchMedia("(max-width:960px)").matches) setSide(false);
    if (["catalog", "connection", "diagram"].includes(next)) requestAnimationFrame(()=>workspaceElement("sqlite-"+next+"-tab")?.focus({preventScroll:true}));
  }
  function closeOverview(next:"connection"|"catalog"|"diagram") {
    if(next==="connection"){setReceiptOpen(false);setReceiptDismissed(true);}else if (next === "catalog") setCatalogTab(false); else setDiagramOpen(false);
    if(panel!==next)return;
    const fallback=queries.docs.at(-1)?.initial.editorId ?? tables.docs.at(-1)?.snapshot.dataId ??
      (next!=="catalog" && catalogTab ? "catalog" : next!=="connection" && receiptOpen ? "connection" : next!=="diagram" && diagramOpen ? "diagram" : null);
    if(fallback)visit(fallback);
    else {queries.show("none");shared?.dismiss();}
  }
  const [error, setError] = useState("");
  const busy = useRef(false);
  const mounted = useRef(true);
  const heading = useRef<HTMLHeadingElement>(null);
  const access = receipt.access === "read_only" ? "Read only" : "Read and write";
  useEffect(() => {
    mounted.current = true;
    heading.current?.focus({ preventScroll: true });
    return () => { mounted.current = false; };
  }, []);
  useEffect(() => {
    const compact = window.matchMedia("(max-width:680px)");
    function resize() { setSide(!compact.matches); }
    compact.addEventListener("change", resize);
    return () => compact.removeEventListener("change", resize);
  }, []);
  const keys=useWorkbenchShortcuts({palette:()=>setPalette(open=>!open),side:()=>shared ? shared.toggleExplorer() : setSide(open=>!open)});
  function requestDisconnect() {
    if (receipt.sample || queries.unsafe || tables.atRisk) setDisconnectReview(true); else void disconnect();
  }
  async function disconnect() {
    setDisconnectReview(false);
    if (!confirmed || busy.current) return;
    busy.current = true; setPending(true); setError("");
    try {
      let result: WorkbenchContext;
      try { result = await sqliteApi.disconnect(receipt.sessionId); }
      catch (reason) {
        result = await sqliteApi.read(workspace);
        if (receipt.sample && result.state === "disconnected") {
          const detail = typeof reason === "object" && reason !== null && "kind" in reason
            ? fileProblem(reason, false).message : "DataStratum could not confirm that the temporary file was removed.";
          shared?.notice("Sample disconnected. " + detail);
        }
      }
      if (!mounted.current) return;
      if (result.state === "sqlite" && result.receipt.sessionId === receipt.sessionId) {
        setError("The file session is still open.");
      } else accept(result);
    } catch {
      if (mounted.current) { setError("Disconnect could not be confirmed. Check the file session."); checkCurrent(); }
    } finally {
      busy.current = false; if (mounted.current) setPending(false);
    }
  }
  const title = retired ? "Session closed" : !confirmed ? "File session unconfirmed" : receipt.sample ? "Explore your first order" : receipt.created ? "New database open" : "Session open";
  const status = retired ? "Disconnected" : confirmed ? receipt.sample ? "Temporary sample · SQLite" : "Connected · SQLite" : "Session unconfirmed";
  const bytes = /^\d+$/.test(receipt.sizeBytes) ? BigInt(receipt.sizeBytes).toLocaleString() + " bytes" : "Unavailable";
  const objectIdentity = (name: string) => localObject("sqlite", receipt.sessionId, receipt.name, "main", name);
  const lookup = useRef(0);
  const [lookupNote, setLookupNote] = useState("");
  useEffect(() => {
    setLookupNote("");
    return () => { lookup.current++; };
  }, [panel, confirmed, receipt.sessionId]);
  async function openDiagramRows(object: DiagramObjectRef) {
    if (!confirmed || pending || tables.busy || (object.schema && object.schema !== "main")) return;
    if (revealExplorer) {
      revealExplorer(objectIdentity(object.name), true);
      return;
    }
    // A standalone window has no mounted Explorer. Resolve the name through
    // its separate, bounded inventory without replacing the user's catalog.
    const ticket = ++lookup.current;
    setLookupNote("Finding the table…");
    try {
      let page = await catalogObjects(receipt.sessionId, null, "first", { workspace, explorer: true });
      while (ticket === lookup.current) {
        const selected = page.objects.find(row => row.name === object.name);
        if (selected && selected.kind !== "virtual") {
          setLookupNote("");
          await tables.openExplorer({ ...selected, pageId: page.pageId, schemaVersion: page.schemaVersion });
          return;
        }
        if (!page.hasNext || selected) {
          setLookupNote("This table is unavailable. Refresh the diagram or browse the catalog.");
          return;
        }
        page = await catalogObjects(receipt.sessionId, page, "next", { workspace, explorer: true });
      }
    } catch (reason) {
      if (ticket === lookup.current) setLookupNote(catalogIssue(reason).message);
    }
  }
  const selectedTable = tables.docs.find(doc => doc.snapshot.dataId === panel);
  useActiveExplorerObject(confirmed && selectedTable ? objectIdentity(selectedTable.snapshot.objectName) : null);
  useExplorerAction(action => {
    if (action.kind === "query" && action.sessionId !== receipt.sessionId) return true;
    if (action.kind === "ai-handoff") {
      if (!confirmed || pending || !workspace || !action.available()) return true;
      const { sql, object, scope } = action.approval;
      if (scope.sessionId !== receipt.sessionId) return true;
      if (sql !== null) {
        if (!canOpen) action.fail("Finish opening the current editor before opening an assistant draft.");
        else void queries.open(sql, action.available);
      } else if (object && object.namespace === "main") void openReviewedTable(action, workspace, object);
      return true;
    }
    if (action.kind === "receipt") { visit("connection"); return true; }
    if (action.kind === "catalog" && confirmed) { visit("catalog"); return true; }
    if (action.kind === "diagram" && confirmed) { visit("diagram"); return true; }
    if (action.kind === "diagram-object" && confirmed) {
      setDiagramFocus({ object: action.object, request: ++diagramRequest.current }); visit("diagram"); return true;
    }
    if (action.kind === "sqlite-object") {
      if (action.sessionId !== receipt.sessionId) return true;
      if (!confirmed) return !!retired;
      void tables.openExplorer(action.selection);
      return true;
    }
    if (action.kind === "query" && canOpen) { newQuery(); return true; }
    return false;
  });
  async function openReviewedTable(action: Extract<ExplorerAction, { kind: "ai-handoff" }>, key: string, object: McpAccessObject) {
    const scope = { workspace: key, explorer: true };
    try {
      let page = await catalogObjects(receipt.sessionId, null, "first", scope);
      while (action.available()) {
        const current = page.objects.find(item => item.name === object.name && item.kind === object.kind);
        if (current) { await tables.openExplorer({ ...current, pageId: page.pageId, schemaVersion: page.schemaVersion }, action.available); return; }
        if (!page.hasNext) break;
        page = await catalogObjects(receipt.sessionId, page, "next", scope);
      }
      action.fail("The reviewed SQLite object is no longer available.");
    } catch { action.fail("The reviewed SQLite object could not be located in its original database."); }
  }
  const localNav = useLocalNavigation(!shared, side, setSide, { label: receipt.name, newSql: canOpen ? newQuery : undefined, palette: () => setPalette(true), unavailable: "Open a SQLite file to start a SQL editor." });
  return <div ref={localNav.root} className="workbench sqlite-shell" data-side={side} data-shared-explorer={!!shared}>
    {localNav.rail}
    <header className="top-bar"><strong className="wordmark">DataStratum</strong><span className="divider"/>
      <span className="workspace-name"><Icon name="workspace"/>Local workspace</span><div className="header-actions">
        <CommandButton shortcut={keys.palette} expanded={palette} open={() => setPalette(true)}/>
        <button className="icon-button" aria-label="Toggle side panel" aria-keyshortcuts={shortcutAria(keys.side)} aria-pressed={shared?.explorerOpen ?? side} onClick={()=>shared ? shared.toggleExplorer() : setSide(old=>!old)}><Icon name="side"/></button></div></header>
    <aside className="side-panel" id="sqlite-explorer" hidden={!side} aria-label="Workspace navigation">{localNav.panel || <>
      <SideHeading name="Explorer"><NewConnection profiles={profiles}/></SideHeading><h2 className="side-section">Connections</h2>
      <div className="tree-line connection-line"><Icon name="database"/><div className="server-name">
        <strong title={fileName}>{catalogText(fileName).text}</strong><small>SQLite · {retired ? "Closed" : confirmed ? access : "Unconfirmed"}</small></div></div>
      <div className="branch-children">
        <button className="tree-item" aria-current={panel==="connection" ? "page" : undefined} onClick={()=>visit("connection")}><Icon name="plug"/>Connection</button>
        {catalogOpen && <button className="tree-item" aria-current={panel==="catalog" ? "page" : undefined} onClick={()=>visit("catalog")}><Icon name="schema"/>Database catalog</button>}
        {(confirmed || diagramOpen) && <button className="tree-item" aria-current={panel === "diagram" ? "page" : undefined} onClick={()=>visit("diagram")}><Icon name="schema"/>Database diagram</button>}
        {tables.docs.map(({snapshot:s})=><button key={s.dataId} className="tree-item" aria-current={panel===s.dataId?"page":undefined} onClick={()=>visit(s.dataId)}><Icon name="table"/>Table Data · {catalogText(s.objectName).text}</button>)}
        <button className="tree-item" aria-label="New query from Explorer" disabled={!canOpen} onClick={newQuery}><Icon name="code"/>New query</button>
      </div>
      <SavedProfiles profiles={profiles}/>
    </>}</aside>
    <main className="workspace-main" aria-label="SQLite workspace">{localNav.notice}
      <DocumentTabs label="Open documents" explorerObjects={new Map(tables.docs.map(({ snapshot }) => ["sqlite-data-tab-" + snapshot.dataId, objectIdentity(snapshot.objectName)]))}>{receiptOpen && <span className="sqlite-query-tab"><button role="tab" aria-selected={panel==="connection"} tabIndex={panel==="connection" ? 0 : -1} onClick={()=>visit("connection")}
        className="editor-tab" id="sqlite-connection-tab" aria-controls="sqlite-connection"><Icon name="plug"/>Connection</button>
        <button className="icon-button" data-keep-workspace aria-label="Close connection details" onClick={()=>closeOverview("connection")}><Icon name="close"/></button></span>}
        {catalogTab && <span className="sqlite-query-tab"><button role="tab" aria-selected={panel==="catalog"} tabIndex={panel==="catalog" ? 0 : -1} onClick={()=>visit("catalog")}
          className="editor-tab" id="sqlite-catalog-tab" aria-controls="sqlite-catalog"><Icon name="schema"/>Database catalog</button>
          <button className="icon-button" data-keep-workspace aria-label="Close database catalog" onClick={()=>closeOverview("catalog")}><Icon name="close"/></button></span>}
        {diagramOpen && <span className="sqlite-query-tab"><button role="tab" aria-selected={panel === "diagram"} tabIndex={panel === "diagram" ? 0 : -1} onClick={()=>visit("diagram")}
          onKeyDown={event => { if (event.key === "Delete") { event.preventDefault(); closeOverview("diagram"); } }} className="editor-tab" id="sqlite-diagram-tab" aria-controls="sqlite-diagram"><Icon name="schema"/>Database diagram</button>
          <button className="icon-button" data-keep-workspace aria-label="Close database diagram" onClick={()=>closeOverview("diagram")}><Icon name="close"/></button></span>}
        {tables.docs.map((doc,i)=>{const s=doc.snapshot, title=catalogText(s.objectName).text;
          const duplicate=tables.docs.some(other=>other!==doc && other.snapshot.objectName===s.objectName);
          const name=tables.docs.length===1?"Table Data":"Table Data · "+title+(duplicate?" ("+(i+1)+")":"");
          return <span key={s.dataId} className="sqlite-query-tab"><button role="tab" className="editor-tab" id={"sqlite-data-tab-"+s.dataId}
          aria-controls={"sqlite-data-"+s.dataId} aria-selected={panel===s.dataId} tabIndex={panel===s.dataId?0:-1} title={name+" · "+catalogText(s.objectName).text}
          onClick={()=>visit(s.dataId)}><Icon name="table"/>{name}</button>
          <button className="icon-button" disabled={tables.busy||doc.busy||pending} aria-label={"Close "+name} onClick={()=>tables.askClose(doc)}><Icon name="close"/></button></span>;})}
        {queries.docs.map(doc=><span className="sqlite-query-tab" key={doc.initial.editorId}>
          <button role="tab" className="editor-tab" id={"sqlite-tab-"+doc.initial.editorId} data-sql-editor={doc.name} aria-label={doc.name} tabIndex={panel===doc.initial.editorId?0:-1}
            aria-selected={panel===doc.initial.editorId} aria-controls={"sqlite-query-"+doc.initial.editorId} onClick={()=>visit(doc.initial.editorId)}><Icon name="code"/>{doc.name}</button>
          <button className="icon-button" aria-label={"Close "+doc.name} disabled={!!queries.closing || pending} onClick={()=>queries.askClose(doc)}><Icon name="close"/></button></span>)}
        {queries.docs.length>0 && <button className="sqlite-new-tab" aria-label="New query tab" disabled={!canOpen} onClick={newQuery}><Icon name="plus"/></button>}</DocumentTabs>
      {tables.error && <div className="sqlite-query-notice" role="status">{tables.error}</div>}
      {lookupNote && <div className="sqlite-query-notice" role="status">{lookupNote}</div>}
      {panel==="none" && (confirmed && !retired ? <ConnectedHome connection={{
        name: catalogText(fileName).text, database: receipt.name, engine: "SQLite",
        environment: receipt.sample ? "Temporary sample" : "Local file",
        browse: () => visit("catalog"), newSql: canOpen ? newQuery : undefined,
        transfer: shared && !receipt.sample ? () => shared.openMovement("copy", receipt.sessionId) : undefined,
      }}/> : <div className="window-workspace-empty"><Icon name="workspace"/><h2>Session unavailable</h2></div>)}
      {(queries.opening || queries.openError || queries.closeError || queries.closeWarning) && <div className="sqlite-query-notice" role="status">
        {queries.closeError || queries.closeWarning || queries.openError || "Opening query session…"}
        {queries.closeError ? <button className="text-action" onClick={queries.retryClose}>Retry close</button> :
          queries.openError && queries.openingId && canOpen && <button className="text-action" onClick={newQuery}>Check query opening</button>}</div>}
      <div className="sqlite-document" hidden={panel!=="connection"} role="tabpanel" id="sqlite-connection" aria-labelledby={documentTabId("sqlite-connection-tab")}><section className="sqlite-receipt" aria-label="SQLite connection receipt">
        <header><span className="title-icon"><Icon name="database"/></span><div><small>SQLite · {receipt.sample ? "Temporary sample" : "Local file"}</small>
          <h1 ref={heading} tabIndex={-1}>{catalogText(fileName).text}</h1></div>
          {shared && !receiptOpen && <button className="sqlite-dismiss" aria-label="Close connection details" onClick={() => closeOverview("connection")}><Icon name="close"/></button>}
        </header>
        <h2>{title}</h2>
        {retired ? <p role="alert">{retired.message}</p> : <p>{!confirmed ? "Check the current session to confirm this file is still open."
          : receipt.sample ? "Find order 101, then filter the status column by Shipped. Open the diagram to see how orders connect to customers."
          : receipt.created ? "The new database is ready." : "Choose a table in Explorer to see its rows, or browse the full list of tables and views."}</p>}
        {confirmed && receipt.sample && <p className="sqlite-sample-note"><Icon name="laptop"/>This sample stays on this device. Disconnecting discards all edits.</p>}
        {confirmed && !receipt.sample && <p className="sqlite-access">
          <strong>{access}</strong> · <span>File size at open</span> <span>{bytes}</span>
        </p>}
        {retired ? receipt.sample ? <p>Close the sample in Explorer to start again.</p> : <button className="primary" onClick={reselect}>Choose file again</button> : confirmed ?
          <div className="sqlite-receipt-actions">
            {receipt.sample && revealExplorer && <button className="primary" disabled={pending || tables.busy}
              onClick={() => revealExplorer(objectIdentity("orders"), true)}><Icon name="table"/>View orders</button>}
            <button className={receipt.sample && revealExplorer ? undefined : "primary"} disabled={pending} onClick={()=>visit("catalog")}>Browse tables</button>
            <button disabled={pending} onClick={()=>visit("diagram")}><Icon name="schema"/>Explore relationships</button>
            <button disabled={!canOpen} onClick={newQuery}><Icon name="code"/>New query</button>
            <button className="sqlite-disconnect" disabled={pending} onClick={requestDisconnect}>Disconnect</button>
          </div> : <button onClick={checkCurrent}>Check file session</button>}
        <details className="sqlite-session-details disclosure"><summary>Connection details</summary>
          <dl className="sqlite-facts">{[...(receipt.sample ? [] : [["File location", receipt.path]]), ["SQLite runtime", receipt.sqliteVersion],
            ["Session", receipt.sessionId]].map(([label, value]) =>
            <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>
        </details>
        {error && <p role="status">{error}</p>}
      </section></div>
      {catalogOpen && <SqliteCatalog receipt={receipt} visible={panel==="catalog"} confirmed={confirmed && !pending} retired={!!retired}
        openReceipt={()=>visit("connection")} checkCurrent={checkCurrent} setVersion={setVersion} newQuery={newQuery} canOpen={!!canOpen}
        openData={(selection,stillCurrent)=>{
          if(window.matchMedia("(max-width:960px)").matches)setSide(false);
          if (stillCurrent) void tables.openExplorer(selection,stillCurrent);
          else void tables.open(selection);
        }}
        canBrowse={confirmed && !pending && !tables.busy} selectionChanged={tables.selectionChanged}/>}
      {diagramOpen && <div className="live-diagram-panel" role="tabpanel" id="sqlite-diagram" aria-labelledby={documentTabId("sqlite-diagram-tab")} hidden={panel !== "diagram"}>
        <Suspense fallback={<p role="status">Opening database diagram…</p>}><LiveDiagramWorkspace serverSearch visible={panel === "diagram"}
          focusObject={diagramFocus} layoutSource={receipt.path ? { filePath: receipt.path } : undefined}
          revealObject={revealExplorer ? object => revealExplorer(objectIdentity(object.name)) : undefined}
          openData={object => void openDiagramRows(object)}
          schemaSource={receipt.access === "read_write" ? { engine: "sqlite", sessionId: receipt.sessionId } : undefined}
          available={confirmed && !pending} load={page => liveDiagram({ engine: "sqlite", sessionId: receipt.sessionId }, page)}/></Suspense>
      </div>}
      {tables.docs.map(doc=><Suspense key={doc.snapshot.dataId} fallback={panel===doc.snapshot.dataId?<p role="status">Opening Table Data…</p>:null}>
        <SqliteTableWorkspace revealInExplorer={revealExplorer ? () => revealExplorer(objectIdentity(doc.snapshot.objectName)) : undefined} filePath={receipt.path} initial={doc.snapshot} fileName={fileName} visible={panel===doc.snapshot.dataId} available={confirmed&&!pending} retired={!!retired}
          update={tables.update} catalog={()=>visit("catalog")} connection={()=>visit("connection")} closeTab={()=>void tables.close(doc)}/></Suspense>)}
      {queries.docs.map(doc=><Suspense key={doc.initial.editorId} fallback={panel===doc.initial.editorId ? <p role="status">Opening SQL editor…</p> : null}>
        <SqliteSqlWorkspace initial={doc.initial} initialSql={doc.initialSql} receipt={receipt} available={confirmed && !pending} retired={!!retired} visible={panel===doc.initial.editorId}
          name={doc.name} closing={!!queries.closing && queries.closing===doc.initial.editorId} update={queries.update} newQuery={newQuery}
          openReceipt={()=>visit("connection")} checkCurrent={checkCurrent}/></Suspense>)}
    </main>
    <footer className="status-bar" aria-label="Session status"><span className="status-field"><Icon name="plug"/>{status}</span>
      {panel==="catalog" && confirmed && version!==null && <span className="sc-version" role="status" aria-label={"Schema version " + version}>Schema version {version}</span>}
      {currentData && confirmed && <span className="sc-version" role="status">{currentData.snapshot.receipt?.state==="outcome_unknown"?"Data session ended · Receipt retained":"Schema version "+currentData.snapshot.schemaVersion}</span>}
      {currentQuery && confirmed && <span className="sqlite-query-status" role="status" aria-label={sqliteSessionStatus(currentQuery.snapshot)}>{sqliteSessionStatus(currentQuery.snapshot)}</span>}
      <span className="status-field session-status" title={currentQuery?.initial.editorId ?? currentData?.snapshot.dataId ?? receipt.sessionId}>{retired ? "Session closed" : access}</span></footer>
    {queries.review && <CloseReview title="Close query tab?" action="Close tab" body="Closing discards the SQL draft and results. SQLite rolls back any open transaction when the editor closes. Verify any unconfirmed write separately."
      dismiss={queries.cancelReview} apply={()=>void queries.close(queries.review!)}/>}
    {tables.review && <CloseReview title="Close Table Data?" action="Close tab" body="Closing discards unsaved cell input, staged changes and retained receipts in this tab. Verify any unconfirmed commit first."
      dismiss={tables.cancelClose} apply={()=>void tables.close(tables.review!)}/>}
    {disconnectReview && <CloseReview title={receipt.sample ? "Discard this sample?" : "Disconnect this file?"} action="Disconnect"
      body={receipt.sample ? "Disconnecting removes this temporary sample, your edits and any open queries. You can start again with a fresh sample."
        : tables.docs.length?"Disconnecting closes this file’s Data and query tabs and discards their drafts, results and retained receipts. Verify any unconfirmed write separately.":"Disconnecting closes this file’s query tabs and discards their drafts and results. Open transactions roll back when their editors close. Verify any unconfirmed write separately."}
      dismiss={()=>setDisconnectReview(false)} apply={()=>void disconnect()}/>}
    {palette && <CommandPalette dismiss={()=>setPalette(false)} commands={mergeCommands([
      ...(canOpen ? [{label:"New query",run:newQuery}] : []), {label:"Open connection receipt",run:()=>visit("connection")},
      ...(confirmed || catalogOpen ? [{label:"Browse tables",run:()=>visit("catalog")}] : []),
      ...(confirmed || diagramOpen ? [{label:"Database diagram",run:()=>visit("diagram")}] : []),
      {label:"Toggle side panel",run:()=>setSide(old=>!old)}], shared?.windowCommands)}/>}
  </div>;
}
