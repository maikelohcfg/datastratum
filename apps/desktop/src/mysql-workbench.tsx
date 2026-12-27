import { ConnectedHome } from "./workbench-home";
import { mergeCommands, useLocalNavigation } from "./workbench-navigation";
import type { DiagramObjectRef } from "../../../packages/contracts/src/index";
import { useWindowWork } from "./window-work";
import { networkObject } from "./explorer-identity";
import {CommandButton,shortcutAria,shortcutText,useWorkbenchShortcuts} from "./workbench-shortcuts";
import { lazy, Suspense, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type RefObject } from "react";
import { SideHeading } from "./catalog";
import { Icon } from "./icons";
import { CommandPalette } from "./layout";
import { DocumentTabs, useActiveExplorerObject, useExplorerAction, useRevealExplorerObject, useDocumentTabFocus, useWorkspaceElements, WorkspacePresentation, useDocumentTabId } from "./workspace-documents";
import { MysqlCatalog } from "./mysql-catalog";
import { catalogOwner, useMysqlCatalog, type SourceStatus } from "./mysql-catalog-data";
import { admittedMysqlIdentity, mysqlFamily } from "./mysql-profile";
import { signalReady, type Target } from "./native";
import { engineLabels, environmentLabels, NewConnection, SavedProfiles, type ExplorerProfiles } from "./profiles";
import { mysqlSessionStatus } from "./mysql-sql-native";
import { useMysqlQueryTabs } from "./use-mysql-query-tabs";
import { useMysqlTableTabs } from "./use-mysql-table-tabs";
import { CloseReview } from "./workbench";
import { liveDiagram } from "./live-diagram-native";
import "./mysql-sql.css";
import "./mysql-receipt.css";

const MysqlTableWorkspace = lazy(()=>import("./mysql-table-workspace"));
const MysqlSqlWorkspace = lazy(()=>import("./mysql-sql-workspace"));
const LiveDiagramWorkspace = lazy(()=>import("./live-diagram-workspace"));

export default function MysqlWorkbench({ target, profiles, status, checkCurrent, onBrowse, editorRisk }: {
  target: Target; profiles: ExplorerProfiles; status:SourceStatus; checkCurrent:()=>void; onBrowse:()=>void;
  editorRisk:RefObject<boolean>;
}) {
  const documentTabId = useDocumentTabId();
  const shared = useContext(WorkspacePresentation);
  const workspaceElement = useWorkspaceElements();
  const focusDocumentTab = useDocumentTabFocus();
  const [receiptOpen, setReceiptOpen] = useState(!shared);
  const [receiptDismissed, setReceiptDismissed] = useState(false);
  const [side, setSide] = useState(() => !window.matchMedia("(max-width: 960px)").matches);
  const [palette, setPalette] = useState(false);
  const [branch, setBranch] = useState(true);
  const [opened, setOpened] = useState(false);
  const [catalogOpen, setCatalogOpen] = useState(false);
  const [diagramOpen, setDiagramOpen] = useState(false);
  const [diagramFocus, setDiagramFocus] = useState<{ object: DiagramObjectRef; request: number }>();
  const diagramRequest = useRef(0);
  const revealExplorer = useRevealExplorerObject();
  const heading = useRef<HTMLHeadingElement>(null);
  const engine = mysqlFamily(target.engine);
  const identity = target.mysqlIdentity;
  const confirmed = !!engine && !target.environmentLaunched && !!target.mysqlUsername && admittedMysqlIdentity(identity, engine, target.database)
    && target.engine === engineLabels[engine] + " " + identity?.version;
  const catalog = useMysqlCatalog(target,confirmed ? status : "unconfirmed",checkCurrent);
  const active = confirmed && catalog.status === "active";
  const hasDatabase = target.database !== "";
  const source = useMemo(()=>catalogOwner(target),[target.connectionId,target.connectionRevision,target.database,target.sessionId]);
  const queries = useMysqlQueryTabs(source,catalog.status,onBrowse);
  const panel = queries.panel==="connection" && receiptDismissed ? catalogOpen ? "catalog" : "none" : queries.panel;
  const selectedQuery=queries.docs.find(d=>d.initial.editorId===panel);
  const tables = useMysqlTableTabs(source,catalog.status,panel,queries.show,catalog.data.listing?.pageId,catalog.data.selected?.name);
  useWindowWork(queries.unsafe || tables.atRisk);
  const selectedTable = tables.documents.find(d=>d.snapshot.dataId===panel);
  useLayoutEffect(()=>{
    editorRisk.current=queries.unsafe || tables.atRisk;
    return ()=>{editorRisk.current=false;};
  },[editorRisk,queries.unsafe,tables.atRisk]);
  const canOpen = active && hasDatabase && !queries.opening;
  const openQuery=useRef(queries.open);openQuery.current=queries.open;
  const newQuery = useCallback(() => {if(window.matchMedia("(max-width:960px)").matches)setSide(false);void openQuery.current();},[]);
  const environment = environmentLabels[target.environment.toLowerCase() as keyof typeof environmentLabels] ?? target.environment;
  const endpoint = (target.host.includes(":") && !target.host.startsWith("[") ? "[" + target.host + "]" : target.host) + ":" + target.port;
  const profile = profiles.list.find(item => item.id === target.connectionId && item.revision === target.connectionRevision);
  useLayoutEffect(() => { heading.current?.focus({ preventScroll:true }); }, [target.sessionId]);
  useEffect(() => { if (active) signalReady(target.sessionId, "database-connection"); }, [active, target.sessionId]);
  useEffect(() => {
    const narrow = window.matchMedia("(max-width: 960px)");
    const resize = () => setSide(!narrow.matches);
    narrow.addEventListener("change", resize);
    return () => narrow.removeEventListener("change", resize);
  }, []);
  const keys=useWorkbenchShortcuts({palette:()=>setPalette(open=>!open),side:()=>shared ? shared.toggleExplorer() : setSide(open=>!open)});
  const open = () => profiles.open(target.connectionId);
  function showPanel(next: string) {
    if (next === "connection") {setReceiptOpen(true);setReceiptDismissed(false);}
    const firstRead = next === "catalog" && !opened;
    if (firstRead) {
      if (!active || !hasDatabase) return;
      onBrowse(); setOpened(true); catalog.refresh();
    }
    if(next==="catalog")setCatalogOpen(true);
    if (next === "diagram") {
      if (!diagramOpen && (!active || !hasDatabase)) return;
      onBrowse(); setDiagramOpen(true);
    }
    if (window.matchMedia("(max-width:960px)").matches) setSide(false);
    queries.show(next);
    if (firstRead) {
      const origin = document.activeElement;
      requestAnimationFrame(() => {
        if ((document.activeElement === origin || document.activeElement === document.body) &&
          !document.querySelector("dialog[open]")) workspaceElement("objects-heading")?.focus({preventScroll:true});
      });
    } else {
      focusDocumentTab((["connection", "catalog", "diagram"].includes(next) ? "tab-" : "mysql-tab-") + next);
    }
  }
  function closeOverview(next:"connection"|"catalog"|"diagram") {
    if(next==="connection"){setReceiptOpen(false);setReceiptDismissed(true);}else if (next === "catalog") setCatalogOpen(false); else setDiagramOpen(false);
    if(panel!==next)return;
    const fallback=queries.docs.at(-1)?.initial.editorId ?? tables.documents.at(-1)?.snapshot.dataId ??
      (next!=="catalog" && catalogOpen ? "catalog" : next!=="connection" && receiptOpen ? "connection" : next!=="diagram" && diagramOpen ? "diagram" : null);
    if(fallback)showPanel(fallback);
    else {queries.show("none");shared?.dismiss();}
  }
  const selectedForExplorer = tables.documents.find(doc => doc.snapshot.dataId === panel);
  const objectIdentity = (name: string) => networkObject(target, target.database, name);
  useActiveExplorerObject(active && selectedForExplorer ? objectIdentity(selectedForExplorer.snapshot.objectName) : null);
  useExplorerAction(action => {
    if (action.kind === "receipt") { showPanel("connection"); return true; }
    if (action.kind === "query" && action.sessionId !== target.sessionId) return true;
    if (!active || !hasDatabase) return false;
    if (action.kind === "ai-handoff") {
      if (!action.available()) return true;
      const { sql, object, scope } = action.approval;
      if (action.sessionId !== target.sessionId || scope.database !== target.database) return true;
      if (sql !== null) {
        if (!canOpen) action.fail("Finish opening the current editor before opening an assistant draft.");
        else void queries.open(sql, action.available);
      } else if (object && object.namespace === target.database) {
        onBrowse();
        void tables.openReviewed(object.name, object.kind === "view" ? "VIEW" : "BASE TABLE", action.available);
      }
      return true;
    }
    if (action.kind === "catalog") { showPanel("catalog"); return true; }
    if (action.kind === "diagram") { showPanel("diagram"); return true; }
    if (action.kind === "diagram-object") {
      setDiagramFocus({ object: action.object, request: ++diagramRequest.current });
      showPanel("diagram"); return true;
    }
    if (action.kind === "query") { newQuery(); return true; }
    if (action.kind === "mysql-object") { onBrowse(); void tables.openExplorer(action.after, action.name, action.search); return true; }
    return false;
  });
  const localNav = useLocalNavigation(!shared, side, setSide, { label: target.connectionName + " / " + target.database, newSql: canOpen ? newQuery : undefined, palette: () => setPalette(true), unavailable: "Open a database to start a SQL editor." });
  return <div ref={localNav.root} className="workbench mysql-shell"
    data-guide={panel === "diagram" ? "diagram" : selectedQuery ? "mysqlSql" : selectedTable ? "mysqlTable" : engine ?? "mysql"} data-side={side} data-shared-explorer={!!shared}>
    {localNav.rail}
    <header className="top-bar"><strong className="wordmark">DataStratum</strong><span className="divider"/>
      <span className="workspace-name"><Icon name="workspace"/>Local workspace</span>
      <div className="header-actions"><CommandButton shortcut={keys.palette} expanded={palette} open={() => setPalette(true)}/>
        <button className="icon-button" aria-label="Toggle side panel" aria-keyshortcuts={shortcutAria(keys.side)} aria-controls="mysql-side" aria-pressed={shared?.explorerOpen ?? side} onClick={() => shared ? shared.toggleExplorer() : setSide(value => !value)}><Icon name="side"/></button></div>
    </header>
    <aside id="mysql-side" className="side-panel" aria-label="Workspace navigation" hidden={!side}>{localNav.panel || <>
      <SideHeading name="Explorer"><NewConnection profiles={profiles}/></SideHeading><h2 className="side-section">Connections</h2>
      <button className="tree-line connection-line" aria-controls="mysql-tree" aria-expanded={branch} onClick={() => setBranch(value => !value)}>
        <Icon name="chevron" className="branch-arrow"/><span className="server-icon"><Icon name="database"/></span>
        <span className="server-name"><strong>{target.connectionName}</strong><small>{engine && engineLabels[engine]}</small></span>
        {active && <span className="connection-dot" title="Connected"/>}</button>
      <div className="branch-children mc-tree" id="mysql-tree" hidden={!branch}>
        <button className="tree-item" aria-current={panel === "connection"} onClick={() => showPanel("connection")}><Icon name="plug"/>Connection</button>
        {hasDatabase && <button className="tree-item" aria-current={panel === "catalog"} disabled={!active && !opened} onClick={() => showPanel("catalog")}><Icon name="schema"/>Database catalog</button>}
        {hasDatabase && <button className="tree-item" aria-current={panel === "diagram"} disabled={!active && !diagramOpen} onClick={() => showPanel("diagram")}><Icon name="schema"/>Database diagram</button>}
        {tables.documents.map(({snapshot})=><button className="tree-item" key={snapshot.dataId}
          aria-current={panel===snapshot.dataId} title={snapshot.objectName} onClick={()=>showPanel(snapshot.dataId)}><Icon name="table"/>Table Data · {snapshot.objectName}</button>)}
        {hasDatabase && <button className="tree-item" aria-label="New query from Explorer" disabled={!canOpen} onClick={newQuery}><Icon name="file"/>New query</button>}
      </div>
      <SavedProfiles profiles={profiles} activeId={active ? target.connectionId : undefined}/>
    </>}</aside>
    <main className="workspace-main" aria-label="Database workspace">{localNav.notice}
      <DocumentTabs label="Open documents" explorerObjects={new Map(tables.documents.map(({ snapshot }) => ["mysql-tab-" + snapshot.dataId, objectIdentity(snapshot.objectName)]))}>
        {receiptOpen && <span className="mysql-query-tab"><button className="editor-tab" id="tab-connection" role="tab" aria-selected={panel === "connection"} aria-controls="mysql-connection" tabIndex={panel === "connection" ? 0 : -1}
          onClick={() => showPanel("connection")}><Icon name="plug"/>Connection</button>
          <button className="icon-button" data-keep-workspace aria-label="Close connection details" onClick={()=>closeOverview("connection")}><Icon name="close"/></button></span>}
        {catalogOpen && <span className="mysql-query-tab"><button className="editor-tab" id="tab-catalog" role="tab" aria-selected={panel === "catalog"} aria-controls="mysql-catalog" tabIndex={panel === "catalog" ? 0 : -1}
          onClick={() => showPanel("catalog")}><Icon name="schema"/>Database catalog</button>
          <button className="icon-button" data-keep-workspace aria-label="Close database catalog" onClick={()=>closeOverview("catalog")}><Icon name="close"/></button></span>}
        {diagramOpen && <span className="mysql-query-tab"><button className="editor-tab" id="tab-diagram" role="tab" aria-selected={panel === "diagram"} aria-controls="mysql-diagram" tabIndex={panel === "diagram" ? 0 : -1}
          onClick={() => showPanel("diagram")} onKeyDown={event => { if (event.key === "Delete") { event.preventDefault(); closeOverview("diagram"); } }}><Icon name="schema"/>Database diagram</button>
          <button className="icon-button" data-keep-workspace aria-label="Close database diagram" onClick={()=>closeOverview("diagram")}><Icon name="close"/></button></span>}
        {tables.documents.map((doc,i)=>{
          const {dataId,objectName}=doc.snapshot, label=tables.documents.length===1?"Table Data":"Table Data "+(i+1)+" · "+objectName;
          return <span className="mysql-query-tab" key={dataId}><button className="editor-tab" id={"mysql-tab-"+dataId} role="tab"
            title={objectName} aria-selected={panel===dataId} aria-controls={"mysql-data-"+dataId} tabIndex={panel===dataId?0:-1}
            onClick={()=>showPanel(dataId)}><Icon name="table"/>{label}</button>
            <button className="icon-button" aria-label={"Close "+label} disabled={tables.busy || doc.busy} onClick={()=>tables.askClose(doc)}><Icon name="close"/></button></span>;
        })}
        {queries.docs.map(doc=><span className="mysql-query-tab" key={doc.initial.editorId}>
          <button className="editor-tab" id={"mysql-tab-"+doc.initial.editorId} data-sql-editor={doc.name} role="tab" aria-label={doc.name} aria-selected={panel===doc.initial.editorId}
            aria-controls={"mysql-query-"+doc.initial.editorId} tabIndex={panel===doc.initial.editorId?0:-1} onClick={()=>showPanel(doc.initial.editorId)}><Icon name="code"/>{doc.name}</button>
          <button className="icon-button" aria-label={"Close "+doc.name} disabled={!!queries.closing} onClick={()=>queries.askClose(doc)}><Icon name="close"/></button></span>)}
        {hasDatabase && <button className="mysql-new-tab" aria-label="New query tab" title="New query tab" disabled={!canOpen} onClick={newQuery}><Icon name="plus"/></button>}</DocumentTabs>
      {(queries.opening || queries.openError || queries.closeError || queries.closeWarning) && <div className="mysql-query-notice" role="status">
        <span>{queries.closeError || queries.closeWarning || queries.openError || "Opening query session…"}</span>
        {queries.closeError ? <button className="text-action" onClick={queries.retryClose}>Retry close</button> :
          queries.openError && queries.openingId && active && <button className="text-action" onClick={newQuery}>Check query opening</button>}</div>}
      {(tables.busy || tables.error) && <div className="mysql-query-notice" role="status">
        {tables.error || "Updating Table Data session…"}{tables.retry && active && <button className="text-action" onClick={tables.retry}>Check Table Data opening</button>}</div>}
      {panel==="none" && (active ? <ConnectedHome connection={{
        name: target.connectionName, database: target.database, engine: target.engine, environment,
        browse: hasDatabase ? () => showPanel("catalog") : undefined, newSql: canOpen ? newQuery : undefined,
        transfer: shared && hasDatabase ? () => shared.openMovement("copy", target.sessionId) : undefined,
      }}/> : <div className="window-workspace-empty"><Icon name="workspace"/><h2>Session unavailable</h2></div>)}
      <section id="mysql-connection" className="mysql-space" role="tabpanel" aria-labelledby={documentTabId("tab-connection")} hidden={panel !== "connection"}>
      <section className="mysql-receipt" aria-labelledby="workspace-title">
        <header className="mysql-receipt-head"><span className="mysql-glyph"><Icon name="database"/></span><div>
          <div className="eyebrow">{engine && engineLabels[engine]}</div><h1 id="workspace-title" ref={heading} tabIndex={-1}>{hasDatabase ? "Database connection" : "Server connection"}</h1></div>
          <button className="mysql-profile-action" onClick={open}>Connection profile</button></header>
        <div className="mysql-receipt-target"><span className="profile-target-tag" data-environment={target.environment.toLowerCase()}>{environment}</span>
          <strong><bdi>{target.connectionName}</bdi></strong>{hasDatabase && <><span>/</span><code><bdi>{target.database}</bdi></code></>}</div>
        <div className="mysql-receipt-facts"><strong>{active ? "Session open" : catalog.status === "revised" ? "Saved profile changed" : catalog.status === "closed" ? "Session closed" : "Session not confirmed"}</strong>
          {active && engine && identity?.family ? <dl aria-label="Connected session details">
            <dt>Configured family</dt><dd id="workspace-configured">{engineLabels[engine]}</dd>
            <dt>Server reported</dt><dd id="workspace-identity"><bdi>{engineLabels[identity.family] + " " + identity.version}</bdi></dd>
            <dt>Database user</dt><dd id="workspace-user"><bdi>{target.mysqlUsername}</bdi></dd>
            <dt>{profile && profile.fields.transport !== "plain" ? "Verified TLS hostname" : "Database host"}</dt><dd id="workspace-tls"><bdi>{target.host}</bdi></dd>
            {profile?.fields.transport === "plain" && <><dt>Database transport</dt><dd>{profile.fields.ssh ? "Unencrypted after the bastion" : "Unencrypted TCP"}</dd></>}
            <dt>Profile revision</dt><dd id="workspace-revision">{target.connectionRevision}</dd>
          </dl> : <dl><dt>Saved profile</dt><dd><bdi>{target.connectionName}</bdi></dd>{hasDatabase && <><dt>Database</dt><dd><bdi>{target.database}</bdi></dd></>}
            <dt>Previous revision</dt><dd>{target.connectionRevision}</dd></dl>}
          {active && !hasDatabase && <p className="mysql-receipt-guidance">{shared
            ? "Choose a database under this server in Explorer to browse its objects or open a query."
            : "Set a target database in the connection profile to browse its objects."}</p>}</div>
        <footer className="mysql-receipt-foot"><Icon name="plug"/><span>{active ? "Connected" : catalog.status === "unconfirmed" ? "Unconfirmed" : "Disconnected"}</span>
          {active && <><span>·</span><code><bdi>{endpoint}</bdi></code></>}{hasDatabase && <><button id="mysql-browse" className="mc-button" disabled={!active}
            onClick={() => showPanel("catalog")}>Browse objects</button><button id="mysql-new-query" className="mc-button primary" disabled={!canOpen} onClick={newQuery}><Icon name="file"/>New query</button></>}</footer>
      </section></section>
      {opened && <MysqlCatalog target={target} environment={environment} catalog={catalog} visible={panel === "catalog"} openProfile={open} checkCurrent={checkCurrent} newQuery={newQuery} canOpen={canOpen}
        openingData={tables.busy} openData={(pageId,name,fromList)=>{onBrowse();void tables.open(pageId,name,fromList);}}/>}
      {engine && diagramOpen && <div className="live-diagram-panel" id="mysql-diagram" role="tabpanel" aria-labelledby={documentTabId("tab-diagram")} hidden={panel !== "diagram"}>
        <Suspense fallback={<p role="status">Opening database diagram…</p>}><LiveDiagramWorkspace serverSearch visible={panel === "diagram"}
          focusObject={diagramFocus} layoutSource={!target.environmentLaunched ? { profileId: target.connectionId } : undefined}
          revealObject={revealExplorer ? object => revealExplorer(objectIdentity(object.name)) : undefined}
          openData={object => { onBrowse(); void tables.openNamed(object.name); }}
          schemaSource={{ engine, sessionId: target.sessionId }} available={active} load={page => liveDiagram({ engine, sessionId: target.sessionId }, page)}/></Suspense>
      </div>}
      {tables.documents.map(({snapshot})=><Suspense key={snapshot.dataId} fallback={panel===snapshot.dataId?<div role="status">Opening Table Data…</div>:null}>
        <MysqlTableWorkspace revealInExplorer={revealExplorer ? () => revealExplorer(objectIdentity(snapshot.objectName)) : undefined} initial={snapshot} target={target} name="Table Data" status={catalog.status} visible={panel===snapshot.dataId}
          update={tables.update} fresh={tables.fresh} openProfile={open} checkCurrent={checkCurrent}/></Suspense>)}
      {engine && queries.docs.map(doc=><Suspense key={doc.initial.editorId} fallback={panel===doc.initial.editorId ? <div className="mysql-query-notice" role="status">Opening SQL editor…</div>:null}>
        <MysqlSqlWorkspace initial={doc.initial} initialSql={doc.initialSql} target={target} environment={environment} family={engine} status={catalog.status} visible={panel===doc.initial.editorId}
          closing={queries.closing===doc.initial.editorId} name={doc.name} update={queries.update} newQuery={newQuery} openProfile={open} checkCurrent={checkCurrent}/></Suspense>)}
    </main>
    {selectedTable ? <footer className="status-bar mysql-editor-footer" aria-label={"Table Data session · "+selectedTable.snapshot.dataId+" · Profile revision "+target.connectionRevision}>
      <span className="status-field"><Icon name="plug"/><strong>{!active?"Disconnected":["outcome_unknown","archived"].includes(selectedTable.snapshot.receipt?.state??"")?"Data session closed":"Connected"}</strong></span>
      <span>{target.engine}</span><span className="mc-revision mysql-editor-owner">Data {selectedTable.snapshot.dataId} · Revision {target.connectionRevision}</span></footer> :
      selectedQuery ? <footer className="status-bar mysql-editor-footer" aria-label={"SQL session · "+selectedQuery.name+" · "+selectedQuery.initial.editorId+" · Profile revision "+target.connectionRevision+" · "+(active?mysqlSessionStatus(selectedQuery.snapshot):"Session unavailable")}>
      <span className="status-field"><Icon name="plug"/><strong>{!active?"Disconnected":selectedQuery.snapshot.available?"Connected":"Editor disconnected"}</strong></span><span>{target.engine}</span>
      <span className="mysql-editor-owner">{selectedQuery.name} · {selectedQuery.initial.editorId} · Profile revision {target.connectionRevision}</span>
      <strong className="mysql-editor-tx">{active?mysqlSessionStatus(selectedQuery.snapshot):"Session unavailable"}</strong></footer> :
      <footer className="status-bar" aria-label="Session status"><span className="status-field"><Icon name="plug"/><strong>{active ? "Connected" : catalog.status === "unconfirmed" ? "Unconfirmed" : "Disconnected"}</strong></span>
      <span>{engine && engineLabels[engine]}</span><span className="mc-revision">{active ? "Profile revision " : "Previous revision "}{target.connectionRevision}</span></footer>}
    {palette && <CommandPalette dismiss={() => setPalette(false)} commands={mergeCommands([
      { label: "Connection profile", run: open }, { label: "New connection", run: () => profiles.open(null) },
      { label: hasDatabase ? "Database connection" : "Server connection", run: () => showPanel("connection") }, ...(active && hasDatabase ? [{label:"Browse objects",run:() => showPanel("catalog")},{label:"Database diagram",run:() => showPanel("diagram")},{label:"New query",run:newQuery}] : []),
      { label: "Toggle side panel", run: () => setSide(value => !value) },
    ], shared?.windowCommands)}/>}
    {tables.toClose && <CloseReview title="Close Table Data?" action="Close Table Data"
      body="Closing releases this Data session and discards unsaved cell input, staged changes and retained receipts. Verify any unconfirmed commit first."
      apply={()=>void tables.close(tables.toClose!)} dismiss={tables.cancelClose}/>}
    {queries.review && <CloseReview title={"Close "+queries.review.name+"?"} action="Close query"
      body="Closing releases this editor’s session, temporary SQL and stored results. An open transaction may roll back. Verify any change whose acknowledgement is unavailable."
      apply={()=>void queries.close(queries.review!)} dismiss={queries.cancelReview}/>}
  </div>;
}
