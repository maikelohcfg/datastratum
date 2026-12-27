import type { GuideTopic } from "./context-help";
import { ConnectedHome, ProfilesHome } from "./workbench-home";
import { mergeCommands, useNativeWorkbenchMenu } from "./workbench-navigation";
import { RailBrand } from "./brand";
import { useWindowWork } from "./window-work";
import {DeferredEditor} from "./deferred-editor";
import "./sql-dialog.css";
import {CommandButton,ShortcutPreferences,shortcutAria,shortcutText,useWorkbenchShortcuts} from "./workbench-shortcuts";
import { listen } from "@tauri-apps/api/event";
import type {PortableController} from "./use-portable-workspace";
import type { ProposalCell } from "./mcp-change-native";
import { Fragment, lazy, Suspense, useCallback, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, RefObject } from "react";
import type { DiagramObjectRef, BuilderEditor, EditorCloseError, EditorSnapshot, ObjectSummary, PrivateDraftSummary, SnapshotReceipt } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { CatalogExplorer, SideHeading, type CatalogRead } from "./catalog";
import { PrivateDraftSession } from "./private-draft-session";
import { Icon, type IconName } from "./icons";
import { clamp, CommandPalette, Splitter, useLayout, usePaneSize, type Command } from "./layout";
import { DocumentTabs, useActiveExplorerObject, useDocumentTabFocus, useDocumentTabId, useExplorerAction, useRevealExplorerObject, useWorkspaceElements, WorkspacePresentation } from "./workspace-documents";
import { useAiInbox } from "./ai-inbox";
import { useAssistantTrust } from "./ai-trust";
import { liveDiagram } from "./live-diagram-native";
import { networkObject } from "./explorer-identity";
import { editorAdoption, useMcpQueryHandoff } from "./use-mcp-query-handoff";
import { useMcpPlanHandoff } from "./use-mcp-plan-handoff";
import { closeApply } from "./migration-apply-native";
import { closedProfileMessage, isForegroundWorkspace, workbenchWindowLabel, WorkspaceKey, type SessionContext, type Target } from "./native";
import { NewConnection, SavedProfiles, type ExplorerProfiles } from "./profiles";
const ExportDock=lazy(()=>import("./export-jobs").then(m=>({default:m.ExportDock})));
const ExportHistory=lazy(()=>import("./export-jobs").then(m=>({default:m.ExportHistory})));
import type { ExportSource } from "./export-formats";
import type { ExportJobs } from "./use-export-jobs";

import { useDesignerDocuments, type HeldDesigner } from "./use-designer-documents";
import { aiContextKey, builderKey, customerCompareKey, importKey, transferKey, useTableDocuments, type TableDocument } from "./use-table-documents";
import { checkEditor, editorApi, nativeMessage, transactionNames } from "./sql-native";
import type { DocStatus } from "./sql-workspace";
const ScheduleWorkspace=lazy(()=>import("./schedule-workspace"));
const ExportPlugins=lazy(()=>import("./export-plugins"));
const PortableWorkspace=lazy(()=>import("./portable-workspace"));
const SqlWorkspace = lazy(() => import("./sql-workspace"));
const QueryHistory = lazy(() => import("./query-history"));
const PrivateDrafts = lazy(() => import("./private-drafts"));
const draftsDocument = "private-drafts";
const historyDocument = "query-history";
const SchemaSnapshotWorkspace = lazy(() => import("./schema-snapshot-workspace"));
const PhysicalErWorkspace = lazy(() => import("./physical-er-workspace"));
const LiveDiagramWorkspace = lazy(() => import("./live-diagram-workspace"));
const diagramDocument = "pg-physical-er";
const liveDiagramDocument = "pg-live-diagram";
const SchemaComparisonWorkspace = lazy(() => import("./schema-comparison-workspace"));
const MigrationPlanWorkspace = lazy(() => import("./migration-plan-workspace"));
const MigrationApplyWorkspace = lazy(() => import("./migration-apply-workspace"));
const applyDocument = "pg-migration-apply";
const migrationDocument = "pg-migration-plan";
const comparisonDocument = "pg-schema-comparison";
const schemaDocument = "pg-schema-overview";
const snapshotDocument = "pg-schema-snapshots";
const DesignerWorkspace = lazy(() => import("./table-designer-workspace"));
const externalClientsDocument = "external-mcp-clients";
const ExternalClientsWorkspace = lazy(() => import("./mcp-clients-workspace"));
const indexDocKey = (id: string) => "index-proposal-" + id;
type IndexDocument = {id: string; sourceKey: string; sourceSession: string; connectionId: string; revision: number; table: string};
const IndexProposalWorkspace = lazy(() => import("./index-proposal-workspace"));
const AiContextWorkspace = lazy(() => import("./ai-context-workspace"));
const TableWorkspace = lazy(() => import("./table-workspace").then(module => ({ default: module.TableWorkspace })));
const BuilderWorkspace = lazy(() => import("./builder-workspace").then(module => ({ default: module.BuilderWorkspace })));
const BackupWorkspace = lazy(() => import("./backup-workspace"));
const PrivateFixtureWorkspace = lazy(() => import("./private-fixture-workspace"));
const fixtureDocument = "pg-private-fixture";
const AdministrationWorkspace = lazy(() => import("./pg-admin-workspace"));
const adminDocument = "pg-administration";
const databaseDocument = "pg-database-overview";
const backupDocument = "pg-backup-restore";
const CustomerComparisonWorkspace = lazy(() => import("./customer-comparison-workspace"));
const TransferWorkspace = lazy(() => import("./transfer-workspace"));
const ImportWorkspace = lazy(() => import("./import-workspace"));
const ExportSetup = lazy(() => import("./export-setup").then(module => ({ default: module.ExportSetup })));
type QueryTab = { id: string; name: string; target: Target; initial: EditorSnapshot; initialSql: string; preserveSource?:boolean; storage: PrivateDraftSession; status: DocStatus; handoffUnknown?:boolean; closing?: "pending" | "unconfirmed" };

export function CloseReview({ title, body, action, keep = "Keep editing", note, dismiss, apply }: {
  title: string; body: string; action: string; keep?: string; note?: string; dismiss: () => void; apply: () => void;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const description = useId();
  useLayoutEffect(() => {
    const previous = document.activeElement;
    const panel = ref.current!;
    panel.showModal();
    return () => { panel.close(); if (previous instanceof HTMLElement && previous.isConnected) previous.focus(); };
  }, []);
  return <dialog ref={ref} className="sql-dialog close-review" aria-label={title} aria-describedby={description}
    onCancel={e => { e.preventDefault(); dismiss(); }}>
    <header><strong>{title}</strong></header>
    <p id={description}>{body}</p>
    {note && <p role="status">{note}</p>}
    <footer>
      <button className="sql-button sql-primary" autoFocus onClick={dismiss}>{keep}</button>
      <button className="sql-button close-discard" onClick={apply}>{action}</button>
    </footer>
  </dialog>;
}
const areas = ["Explorer", "SQL", "Activity"] as const;
type Area = typeof areas[number];
const areaIcons: Record<Area, IconName> = { Explorer: "database", SQL: "code", Activity: "activity" };

function connectionState(context: SessionContext) {
  switch (context.state) {
    case "connected": return "Connected";
    case "disconnected":
    case "profile_closed": return "Disconnected";
    case "loading": return "Checking session";
    case "unavailable": return "Session unavailable";
  }
}

function TargetBar({ context }: { context: SessionContext }) {
  if (context.state !== "connected") return (
    <section className="target-bar" aria-label="Execution target">
      <span className="target-tag inactive"><span className="connection-dot" />{connectionState(context)}</span>
      <span className="target-detail">{context.state === "disconnected" || context.state === "profile_closed" ? "No execution target" : "Execution target unavailable"}</span>
    </section>
  );
  const target = context.target;
  return (
    <section className="target-bar" aria-label="Execution target">
      <span className="target-tag" title={target.connectionName}><span className="connection-dot" />{target.environment}</span>
      {target.connectionName !== target.environment && <span className="target-connection" title={target.connectionName}>{target.connectionName}</span>}
      <Icon name="database" /><strong className="target-database" title={target.database}>{target.database}</strong>
      <span className="target-slash" aria-hidden="true">/</span><span className="target-schema" title={target.schema}>{target.schema}</span>
    </section>
  );
}

function SessionStatus({ context, editor, pendingEditor, data, builder, history, drafts, importing, snapshot }: { pendingEditor?:boolean;snapshot?: "Explorer" | "Saved metadata"; importing?: boolean; context: SessionContext; editor?: EditorSnapshot; data?: TableDocument; builder?: boolean; history?: boolean; drafts?: boolean }) {
  const target = context.state === "connected" ? context.target : null;
  const sessionId = data?.table?.tabId ?? editor?.editorId ?? target?.sessionId;
  const transaction = importing ? data?.importStatus ?? "Checking jobs" : data?.table ? data.status : editor ? transactionNames[editor.transaction] : target?.transaction;
  return (
    <footer className="status-bar" aria-label="Session status">
      <span className="status-field" aria-live="polite"><Icon name="plug" /><strong>{data?.status === "Outcome unknown" || data?.status === "Session lost" ? "Session lost" : connectionState(context)}</strong></span>
      {target && <>
        <span className="status-host" title="Server address">{target.host.includes(":") ? `[${target.host}]` : target.host}:{target.port}</span>
        <span className="status-engine" title="Database engine">{target.engine}</span>
      </>}
      {pendingEditor ? <span className="status-field session-status"><Icon name="code"/>Query ready · Opens a session on Run</span> : history || drafts || snapshot ? <span className="status-field session-status"><Icon name="laptop" />{snapshot || (drafts ? "This device" : "Local history")}</span> :
      <span className="status-field session-status"><Icon name="session" />
        {target ? <><span>{importing ? "Import target" : builder ? "Builder draft" : data?.table ? "Data session" : editor ? "Editor session" : "Session"}</span><span className="session-id" title={sessionId}>{sessionId}</span></>
          : <span>{context.state === "disconnected" || context.state === "profile_closed" ? "No active session" : "Session unknown"}</span>}
      </span>}
      {target && !pendingEditor && !history && !drafts && !snapshot && <span className="status-field status-transaction" title="Transaction state">
        <Icon name={transaction === "Idle" ? "check" : "activity"} /><span>{importing ? "Import" : data?.table && transaction !== "Idle" ? "Data session" : "Transaction"}</span><span>{transaction}</span>
      </span>}
    </footer>
  );
}

function EmptyWorkspace({ context, retry }: { context: SessionContext; retry: () => void }) {
  const detail = {
    connected: "Select an object in Explorer to inspect its metadata.",
    disconnected: "Database objects appear here when a session is connected.",
    analytics: "Local analytics workspace open.",
    duckdb: "DuckDB source open.",
    duckdb_closed: "DuckDB source session closed.",
    sqlite: "SQLite file open.",
    sqlite_closed: "SQLite file session closed.",
    profile_closed: context.state === "profile_closed" ? closedProfileMessage(context.changed) : "",
    loading: "Reading the current session…",
    unavailable: "Check the connection and try again. Your saved connections are in Explorer.",
  }[context.state];
  return (
    <div className="empty-workspace">
      <span className="empty-icon"><Icon name="workspace" /></span>
      <h2>{context.state === "unavailable" ? "Session unavailable" : context.state === "loading" ? "Opening workspace" : "No object open"}</h2>
      <p>{detail}</p>
      {context.state === "unavailable" && <button className="command-button session-retry" type="button" onClick={retry}>
        <Icon name="refresh" /> Check session again
      </button>}
    </div>
  );
}

function ObjectDetails({ object, target, close }: { object: ObjectSummary; target: Target; close: () => void }) {
  return <div className="object-details">
    <div className="object-heading"><Icon name="table" /><h2>{target.schema}.{object.name}</h2>
      <button className="icon-button" title="Close object tab" aria-label="Close object tab" onClick={close}><Icon name="close" /></button></div>
    <dl className="metadata-facts">
      <dt>Object type</dt><dd>{object.kind}</dd><dt>Schema</dt><dd>{target.schema}</dd><dt>Database</dt><dd>{target.database}</dd>
    </dl>
  </div>;
}

export function Workbench({ portable,acceptTarget,context, refresh, checkCurrent, profiles, jobs, disconnect, editorRisk, flushDrafts, sessionNotice, setSessionNotice, openAnalytics, administrationTab, designerTab }: {
  portable:PortableController;acceptTarget:(t:Target)=>void;context: SessionContext; refresh: () => void; checkCurrent: () => void; profiles: ExplorerProfiles;
  designerTab: RefObject<HeldDesigner|null>;
  administrationTab: RefObject<{ target: Target; active: boolean } | null>;
  jobs: ExportJobs; openAnalytics: () => void;
  disconnect: (target: Target) => Promise<boolean>; editorRisk: RefObject<boolean>; flushDrafts: RefObject<(() => Promise<void>) | null>; sessionNotice: string; setSessionNotice: (text: string) => void;
}) {
  const target = context.state === "connected" ? context.target : null;
  const shared = useContext(WorkspacePresentation);
  const documentTabId = useDocumentTabId();
  const focusDocumentTab = useDocumentTabFocus();
  const workspaceElement = useWorkspaceElements();
  const [layout, setLayout] = useLayout();
  const [area, setArea] = useState<Area>("Explorer");
  const [exportSource, setExportSource] = useState<ExportSource | null>(null);
  useEffect(() => {
    if (!target || (exportSource && target.sessionId !== exportSource.target.sessionId)) setExportSource(null);
  }, [target, exportSource]);
  const [activeName, setActiveName] = useState<string | null>(() => designerTab.current?.active ? designerTab.current.document.key : administrationTab.current?.active ? adminDocument : null);
  const [adminTarget, setAdminTarget] = useState<Target | null>(() => administrationTab.current?.target ?? null);
  const [adminOpening, setAdminOpening] = useState(0);
  const adminProfile = adminTarget ? profiles.list.find(p => p.id === adminTarget.connectionId) : null;
  const [utilities,setUtilities]=useState<string[]>([]);
  const openUtility=(key:string)=>{setUtilities(old=>old.includes(key)?old:[...old,key]);showObject(key);};
  const closeUtility=(key:string)=>{setUtilities(old=>old.filter(v=>v!==key));if(activeName===key)showObject(null);};
  const [externalOpen, setExternalOpen] = useState(false);
  const [queuedChange,setQueuedChange]=useState<string|null>(null);
  const [reviewClient,setReviewClient]=useState<{clientId:string}|null>(null);
  const workspace=useContext(WorkspaceKey);
  useEffect(()=>{
    let alive=true;
    const registration=listen<{clientId:string}>("mcp-change-request",({payload})=>{
      // Several connection panes stay mounted; only the one on screen opens the review.
      if(alive && isForegroundWorkspace(workspace) && typeof payload?.clientId==="string" && payload.clientId)setQueuedChange(payload.clientId);
    },{target:workbenchWindowLabel()}).catch(()=>null);
    return ()=>{alive=false;void registration.then(remove=>remove?.()).catch(()=>{});};
  },[workspace]);
  const [proposalCell,setProposalCell]=useState<ProposalCell|null>(null);
  const [preferredTable, setPreferredTable] = useState<{ schema: string; name: string; sessionId: string; revision: number } | null>(null);
  const [indexDocs, setIndexDocs] = useState<IndexDocument[]>([]);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [draftsOpen, setDraftsOpen] = useState(false);
  const [chosenSchema, setChosenSchema] = useState(target?.schema ?? "");
  const snapshotTarget = useMemo(() => target ? { ...target, schema: chosenSchema || target.schema } : null, [target, chosenSchema]);
  const lastSnapshotTarget = useRef(snapshotTarget);
  if (snapshotTarget) lastSnapshotTarget.current = snapshotTarget;
  const [databaseOpen, setDatabaseOpen] = useState(false);
  const [backupOpen, setBackupOpen] = useState(false);
  const [fixtureOpen, setFixtureOpen] = useState(false);
  const [schemaOpen, setSchemaOpen] = useState(false);
  const [snapshotsOpen, setSnapshotsOpen] = useState(false);
  const [diagram, setDiagram] = useState<{ receipt: SnapshotReceipt; initialFocus: string | null; opening: number } | null>(null);
  const [liveDiagramSession, setLiveDiagramSession] = useState<string | null>(null);
  const [diagramFocus, setDiagramFocus] = useState<{ object: DiagramObjectRef; request: number }>();
  const diagramRequest = useRef(0);
  const revealExplorer = useRevealExplorerObject();
  const [comparison, setComparison] = useState<{ reference: SnapshotReceipt; target: SnapshotReceipt } | null>(null);
  const [apply, setApply] = useState<{ reference: SnapshotReceipt; target: SnapshotReceipt; fingerprint: string } | null>(null);
  const [planOpen, setPlanOpen] = useState(false);
  const [globalSnapshots, setGlobalSnapshots] = useState(false);
  const [snapshotNavigation, setSnapshotNavigation] = useState(false);
  const [queryTabs, setQueryTabs] = useState<QueryTab[]>([]);
  const [activeQuery, setActiveQuery] = useState<string | null>(null);
  const [workspaceTabClosed,setWorkspaceTabClosed]=useState(false);
  const showObject = useCallback((key: string | null) => { setActiveQuery(null); setActiveName(key); }, []);
  function openLiveDiagram() {
    if (!target) return;
    setLiveDiagramSession(target.sessionId);
    setSnapshotNavigation(false);
    showObject(liveDiagramDocument);
  }
  function closeLiveDiagram() {
    setLiveDiagramSession(null);
    setDiagramFocus(undefined);
    if (activeName === liveDiagramDocument) showObject(null);
  }
  function showWorkspace(choose=false) {
    setWorkspaceTabClosed(false);showObject(null);
    if(choose)portable.choose();
  }
  const mcpPlans=useMcpPlanHandoff(planOpen ? comparison : null, migrationDocument, activeQuery ? null : activeName, key=>{
    setSnapshotNavigation(false);showObject(key);
  },()=>{setActiveName(activeName);setActiveQuery(activeQuery);});
  const designer = useDesignerDocuments(designerTab,activeQuery ? null : activeName,showObject);
  const [catalogReload, setCatalogReload] = useState(0);
  const data = useTableDocuments(target, activeQuery ? null : activeName, showObject);
  const objectTabs = data.documents;
  const [sqlError, setSqlError] = useState("");
  const [opening, setOpening] = useState(false);
  const [confirm, setConfirm] = useState<string | null>(null);
  const [confirmBuilder, setConfirmBuilder] = useState<string | null>(null);
  const sequence = useRef(0);
  const openingNow = useRef(false);
  const connectedNow = useRef(target); connectedNow.current = target;
  const live = useRef(true);
  const closing = useRef(new Set<string>());
  const selectedQuery = queryTabs.find(tab => tab.id === activeQuery);
  const latestTabs = useRef(queryTabs); latestTabs.current = queryTabs;
  const openDraftIds = useMemo(() => new Set(queryTabs.flatMap(t => t.status.draftId ? [t.status.draftId] : [])), [queryTabs]);
  useLayoutEffect(() => {
    flushDrafts.current = async () => { await Promise.all(latestTabs.current.map(tab => tab.storage.flush())); };
    return () => { flushDrafts.current = null; };
  }, [flushDrafts]);
  const selectedId = useRef(activeQuery); selectedId.current = activeQuery;
  const selectedName = useRef(activeName); selectedName.current = activeName;
  const queryHandoff=useMcpQueryHandoff({target,active:activeQuery,place:activeQuery ?? activeName,
    install:(open,name)=>!!target && !latestTabs.current.some(t=>t.id===open.editor.editorId) && addEditor(target,open.editor,open.sql,null,name),
    retire:id=>{const tab=latestTabs.current.find(t=>t.id===id);tab?.storage.dispose();setQueryTabs(items=>items.filter(t=>t.id!==id));},
    unconfirmed:id=>setQueryTabs(tabs=>tabs.map(t=>t.id===id ? {...t,handoffUnknown:true} : t)),
    restore:()=>{
      const focused = document.activeElement;
      setActiveName(activeName);setActiveQuery(activeQuery);
      requestAnimationFrame(()=>{
        if(!live.current || !isForegroundWorkspace(workspace) || selectedId.current!==activeQuery || selectedName.current!==activeName ||
          document.activeElement!==document.body && document.activeElement!==focused) return;
        const selection = '[role=tab][aria-selected="true"]';
        const tab = shared?.tabHost && workspace ?
          shared.tabHost.querySelector<HTMLElement>(selection + `[data-workspace-selection="${CSS.escape(workspace)}"]`) :
          dock.current?.closest(".workbench")?.querySelector<HTMLElement>(".editor-tabs " + selection);
        tab?.focus({preventScroll:true});
      });
    }
  });
  const [latest, setLatest] = useState<CatalogRead | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const risk = objectTabs.some(t => t.dirty || t.builderDirty) || queryTabs.some(t => !!t.closing || t.status.dirty || t.status.busy || t.status.snapshot.transaction !== "idle");
  useWindowWork(risk);
  useLayoutEffect(() => { editorRisk.current = risk; return () => { editorRisk.current = false; }; }, [risk, editorRisk]);
  const dock = useRef<HTMLDivElement>(null);
  const { width, height } = usePaneSize(dock);
  const sideMax = Math.min(400, Math.floor(width * 0.4));
  const sideMin = Math.min(sideMax, 180);
  const defaultSideWidth = width > 1100 ? 250 : width > 850 ? 220 : 190;
  const sideWidth = clamp(layout.sideWidth ?? defaultSideWidth, sideMin, sideMax);
  const resultsMax = Math.max(0, height - 110);
  const resultsMin = Math.min(198, resultsMax);
  const resultsHeight = clamp(layout.resultsHeight ?? height * 0.49, resultsMin, resultsMax);
  const historyActive = !activeQuery && historyOpen && activeName === historyDocument;
  const draftsActive = !activeQuery && draftsOpen && activeName === draftsDocument;
  const libraryActive = historyActive || draftsActive;
  const activeObject = activeQuery ? undefined : objectTabs.find(object => object.key === activeName);
  const objectIdentity = (doc: TableDocument) => networkObject(doc.target, doc.schema, doc.name);
  useActiveExplorerObject(activeObject && objectIdentity(activeObject));
  const activeBuilder = activeQuery ? undefined : objectTabs.find(doc => doc.builderOpen && builderKey(doc.key) === activeName);
  const activeIndex = activeQuery ? undefined : indexDocs.find(d => activeName === indexDocKey(d.id));
  const indexSession = target && target.connectionId === activeIndex?.connectionId && target.connectionRevision === activeIndex.revision
    ? target.sessionId : null;
  const activeAi = activeQuery ? undefined : objectTabs.find(doc => doc.aiOpen && aiContextKey(doc.key) === activeName);
  const activeCustomerCompare = activeQuery ? undefined : objectTabs.find(doc => doc.compareOpen && customerCompareKey(doc.key) === activeName);
  const activeTransfer = activeQuery ? undefined : objectTabs.find(doc => doc.transferOpen && transferKey(doc.key) === activeName);
  const activeImport = activeQuery ? undefined : objectTabs.find(doc => doc.importOpen && importKey(doc.key)===activeName);
  const schemaActive = !activeQuery && schemaOpen && activeName === schemaDocument;
  const snapshotsActive = !activeQuery && snapshotsOpen && activeName === snapshotDocument;
  const comparisonActive = !activeQuery && !!comparison && activeName === comparisonDocument;
  const diagramActive = !activeQuery && !!diagram && activeName === diagramDocument;
  const liveDiagramActive = !activeQuery && !!liveDiagramSession && activeName === liveDiagramDocument;
  const planActive = !activeQuery && !!comparison && planOpen && activeName === migrationDocument;
  const applyActive = !activeQuery && !!apply && activeName === applyDocument;
  const databaseActive = !activeQuery && databaseOpen && activeName === databaseDocument;
  const backupActive = !activeQuery && backupOpen && activeName === backupDocument;
  const fixtureActive = !activeQuery && fixtureOpen && activeName === fixtureDocument;
  const adminActive = !activeQuery && !!adminTarget && activeName === adminDocument;
  useLayoutEffect(() => {
    administrationTab.current = adminTarget ? { target: adminTarget, active: adminActive } : null;
  }, [administrationTab, adminTarget, adminActive]);
  const externalActive = !activeQuery && externalOpen && activeName === externalClientsDocument;
  const standaloneInbox = useAiInbox(!shared, externalActive);
  const signIns = useAssistantTrust(false), signInsWaiting = signIns.failed ? 0 : signIns.state?.logins.length ?? 0;
  const assistantStatus = shared ? shared.aiInbox?.inbox : standaloneInbox.inbox;
  const refreshWindowInbox = shared?.aiInbox?.refreshInbox;
  useEffect(() => { if (externalActive && (!shared || shared.active)) refreshWindowInbox?.(); }, [externalActive, shared?.active, refreshWindowInbox]);
  const snapshotPanel = !!mcpPlans.activeTab || !!activeIndex || externalActive || !!designer.active || fixtureActive || adminActive || databaseActive || backupActive || schemaActive || snapshotsActive || diagramActive || comparisonActive || planActive || applyActive;
  const compactSnapshot = (snapshotPanel || !!activeAi || !!activeCustomerCompare || !!activeTransfer) && window.matchMedia("(max-width:820px)").matches;
  const sideShown = shared ? shared.explorerOpen : compactSnapshot ? snapshotNavigation && layout.sideOpen : layout.sideOpen;
  const portableActive=portable.opened && !workspaceTabClosed && !activeQuery && activeName===null;
  function closeWorkspaceTab() {
    setWorkspaceTabClosed(true);
    if(activeName!==null || activeQuery)return;
    if(queryTabs.length)setActiveQuery(queryTabs.at(-1)!.id);
    else if(objectTabs.length)showObject(objectTabs.at(-1)!.key);
    else shared?.dismiss();
  }
  const utilityActive=!activeQuery && !!activeName && utilities.includes(activeName);
  const dedicatedPanel = utilityActive || portableActive || snapshotPanel || liveDiagramActive || !!activeAi || !!activeBuilder || !!activeImport || !!activeCustomerCompare || !!activeTransfer || libraryActive;
  const explorerSelection = activeObject ?? activeAi ?? activeBuilder ?? activeImport ?? activeTransfer ?? activeCustomerCompare;
  const activeTabId = activeObject ? `object-tab-${activeObject.key}` : "workspace-tab";
  const resultsVisible = !!activeQuery && layout.resultsOpen;
  const explorerVisible = area === "Explorer" && layout.sideOpen;
  const home = !activeQuery && !activeObject && !dedicatedPanel;
  const showJobDock = !!(jobs.pending.length || jobs.jobs.length || jobs.expanded);
  const { refresh: refreshJobs, setExpanded: expandJobs } = jobs;

  const showArea = useCallback((nextArea: Area) => {
    setArea(nextArea);
    if (compactSnapshot && nextArea !== "Explorer") { showObject(null); setSnapshotNavigation(false); }
    if (libraryActive && nextArea !== "SQL" && width <= 980) showObject(null);
    if (nextArea === "Activity") { void refreshJobs(); }
    setLayout(previous => previous.sideOpen ? previous : { ...previous, sideOpen: true });
  }, [refreshJobs, setLayout, libraryActive, compactSnapshot, width, showObject]);
  function showDatabase(backup: boolean) {
    if (!target) return;
    if (backup) setBackupOpen(true); else setDatabaseOpen(true);
    setSnapshotNavigation(false);
    showObject(backup ? backupDocument : databaseDocument);
    requestAnimationFrame(() => workspaceElement((backup ? backupDocument : databaseDocument) + "-tab")?.focus());
  }
  function showFixture() {
    if (!target || target.environmentLaunched) return;
    setFixtureOpen(true); setSnapshotNavigation(false); showObject(fixtureDocument);
    requestAnimationFrame(() => workspaceElement(fixtureDocument + "-tab")?.focus());
  }
  function closeFixture() {
    setFixtureOpen(false);
    if (fixtureActive) returnToDatabase();
  }
  function openAdministration() {
    if (!target) return;
    setAdminTarget({...target});
    setAdminOpening(n => n + 1);
    setSnapshotNavigation(false);
    showObject(adminDocument);
    requestAnimationFrame(() => workspaceElement(adminDocument + "-tab")?.focus());
  }
  function returnToDatabase() {
    setDatabaseOpen(true); showObject(databaseDocument);
    requestAnimationFrame(() => workspaceElement(databaseDocument + "-tab")?.focus());
  }
  function closeAdministration() {
    setAdminTarget(null);
    if (adminActive) {
      if (databaseOpen) returnToDatabase();
      else {
        showObject(null);
        requestAnimationFrame(() => workspaceElement("workspace-tab")?.focus());
      }
    }
  }
  function closeDatabase(backup: boolean) {
    if (backup) setBackupOpen(false); else setDatabaseOpen(false);
    if (backup ? backupActive : databaseActive) {
      const next = backup && databaseOpen ? databaseDocument : !backup && backupOpen ? backupDocument : null;
      showObject(next);
      requestAnimationFrame(() => workspaceElement((next ?? "workspace") + "-tab")?.focus());
    }
  }
  function showSchema(schema = chosenSchema || target?.schema) {
    if (!target) return;
    if (schema) setChosenSchema(schema);
    setSchemaOpen(true); setGlobalSnapshots(false); setSnapshotNavigation(false); showObject(schemaDocument);
  }
  function showSnapshots(global: boolean) {
    setSnapshotsOpen(true); setGlobalSnapshots(global); setSnapshotNavigation(false); showObject(snapshotDocument);
  }
  function showComparison(reference: SnapshotReceipt, target: SnapshotReceipt) {
    setPlanOpen(false);
    setComparison({ reference, target });
    setSnapshotNavigation(false);
    showObject(comparisonDocument);
  }
  function showDiagram(receipt: SnapshotReceipt, initialFocus: string | null) {
    setDiagram(previous => ({ receipt, initialFocus, opening: (previous?.opening ?? 0) + 1 }));
    setSnapshotNavigation(false);
    showObject(diagramDocument);
  }
  function closeDiagram() {
    setDiagram(null);
    if (diagramActive) {
      const next = snapshotsOpen ? snapshotDocument : null;
      showObject(next);
      requestAnimationFrame(() => workspaceElement((next ?? "workspace") + "-tab")?.focus());
    }
  }
  function showPlan() {
    setPlanOpen(true);
    showObject(migrationDocument);
  }
  function prepareApply(fingerprint: string, pair = comparison) {
    if (!pair) return;
    if (apply && (apply.reference.id !== pair.reference.id || apply.target.id !== pair.target.id)) releaseApply();
    setApply({ reference:pair.reference, target:pair.target, fingerprint });
    showObject(applyDocument);
  }
  function releaseApply() {
    if (apply) void closeApply(apply.reference, apply.target).catch(() => {});
  }
  function closeApplyTab() {
    releaseApply();
    setApply(null);
    if (applyActive) showObject(planOpen ? migrationDocument : null);
  }
  function closePlan() {
    setPlanOpen(false);
    if (planActive) showObject(comparisonDocument);
  }
  function closeComparison() {
    setPlanOpen(false);
    setComparison(null);
    if (comparisonActive || planActive) showObject(snapshotsOpen ? snapshotDocument : null);
  }
  function newTable(schema = target?.schema) {
    if (!target || !schema) return;
    setSnapshotNavigation(false); designer.create(target, schema);
  }
  function closeSnapshotTab(schema: boolean) {
    if (schema) setSchemaOpen(false); else setSnapshotsOpen(false);
    if (schema ? schemaActive : snapshotsActive) showObject(null);
  }
  function openRailArea(name: Area) {
    if (name === "Explorer" && compactSnapshot) {
      showArea("Explorer"); setSnapshotNavigation(!snapshotNavigation);
    } else showArea(name);
  }
  function showHistory() {
    if (!target) return;
    showArea("SQL");
    setHistoryOpen(true);
    showObject(historyDocument);
    requestAnimationFrame(() => workspaceElement("history-tab")?.focus({ preventScroll: true }));
  }
  function closeHistory() {
    setHistoryOpen(false);
    if (historyActive) {
      showObject(null);
      requestAnimationFrame(() => workspaceElement("workspace-tab")?.focus());
    }
  }
  function showDrafts() {
    if (!target) return;
    showArea("SQL"); setDraftsOpen(true); showObject(draftsDocument);
    requestAnimationFrame(() => workspaceElement("private-drafts-tab")?.focus({ preventScroll: true }));
  }
  function closeDrafts() {
    setDraftsOpen(false);
    if (draftsActive) {
      showObject(null);
      requestAnimationFrame(() => workspaceElement("workspace-tab")?.focus());
    }
  }
  const toggleSide = useCallback(() => {
    if (shared) { shared.toggleExplorer(); return; }
    if (compactSnapshot) {
      setLayout(prev => ({ ...prev, sideOpen: true }));
      setSnapshotNavigation(v => !v);
      return;
    }
    const focus = document.activeElement;
    if (workspaceElement("side-panel")?.contains(focus)
      || (focus?.getAttribute("aria-controls") === "side-panel" && focus.getAttribute("role") === "separator")) {
      workspaceElement("toggle-side")?.focus();
    }
    setLayout(previous => ({ ...previous, sideOpen: !previous.sideOpen }));
  }, [setLayout, compactSnapshot, shared]);
  const toggleResults = useCallback(() => {
    if (dedicatedPanel) return;
    if (activeObject?.table) {
      if (workspaceElement("background-job-body")?.contains(document.activeElement)) workspaceElement("toggle-results")?.focus();
      expandJobs(open => !open);
      return;
    }
    if (!activeQuery || activeObject) return;
    if (workspaceElement(`sql-results-${activeQuery}`)?.contains(document.activeElement)) workspaceElement("toggle-results")?.focus();
    setLayout(previous => ({ ...previous, resultsOpen: !previous.resultsOpen }));
  }, [activeObject, activeQuery, dedicatedPanel, expandJobs, setLayout]);
  const revealResults = useCallback(() => setLayout(previous => previous.resultsOpen ? previous : { ...previous, resultsOpen: true }), [setLayout]);

  const keys=useWorkbenchShortcuts({palette:()=>setPaletteOpen(open=>!open),side:toggleSide,
    results:!dedicatedPanel && (activeQuery || activeObject?.table) ? toggleResults : undefined});

  useEffect(() => { live.current = true; return () => {
    live.current = false; latestTabs.current.forEach(tab => tab.storage.dispose());
  }; }, []);
  const updateQuery = useCallback((id: string, status: DocStatus) => {
    setQueryTabs(tabs => {
      const old = tabs.find(t => t.id === id)?.status;
      if (!old || (old.snapshot === status.snapshot && old.busy === status.busy && old.dirty === status.dirty && old.draftId === status.draftId && old.draftTitle === status.draftTitle)) return tabs;
      return tabs.map(tab => tab.id === id ? { ...tab, status } : tab);
    });
  }, []);
  function addEditor(owner: Target, initial: EditorSnapshot, initialSql = "", kept: PrivateDraftSummary | null = null, suppliedName?:string,deferred?:DeferredEditor) {
    const current = connectedNow.current;
    if (!live.current || !current || current.sessionId !== owner.sessionId ||
        current.connectionId !== owner.connectionId || current.connectionRevision !== owner.connectionRevision) return false;
    if (kept && latestTabs.current.some(tab => tab.storage.snapshot().saved?.id === kept.id && tab.id !== initial.editorId)) return false;
    if (!latestTabs.current.some(tab => tab.id === initial.editorId)) {
      const name = kept?.title ?? suppliedName ?? `query-${++sequence.current}.sql`;
      const storage = new PrivateDraftSession(owner, initial.editorId, name, initialSql, kept,deferred);
      const tab = { id: initial.editorId, target: owner, name, initial, initialSql, preserveSource:suppliedName!==undefined, storage,
        status: { snapshot: initial, dirty: !kept && !!initialSql, busy: false, draftId: kept?.id, draftTitle: kept?.title } };
      latestTabs.current = [...latestTabs.current, tab];
      setQueryTabs(old => old.some(t => t.id === tab.id) ? old : [...old, tab]);
    }
    setSqlError(""); setActiveName(null); setActiveQuery(initial.editorId);
    return true;
  }

  function receiveBuilderEditor(doc: TableDocument, result: BuilderEditor) {
    if (!data.ownsBuilder(doc) || !result.sql || !doc.table) return false;
    return addEditor(doc.target, checkEditor(result.editor, doc.target), result.sql);
  }
  function importAvailable(doc: TableDocument) {
    return target?.sessionId === doc.target.sessionId &&
      target.connectionId === doc.target.connectionId && target.connectionRevision === doc.target.connectionRevision &&
      !doc.closing && !["Session lost", "Session status unknown", "Outcome unknown"].includes(doc.status);
  }
  function showIndex(id: string) {
    setSnapshotNavigation(false);
    showObject(indexDocKey(id));
    requestAnimationFrame(() => workspaceElement("tab-" + indexDocKey(id))?.focus());
  }
  function openIndex(doc: TableDocument, id: string) {
    if (!importAvailable(doc)) return;
    setIndexDocs(existing => existing.some(p => p.id === id) ? existing : [...existing,
      {id, sourceKey:doc.key, sourceSession:doc.target.sessionId, connectionId:doc.target.connectionId, revision:doc.target.connectionRevision, table:doc.name}]);
    showIndex(id);
  }
  function closeIndex(doc: IndexDocument) {
    setIndexDocs(existing => existing.filter(p => p.id !== doc.id));
    if (activeIndex?.id !== doc.id) return;
    const source = objectTabs.find(t => t.key === doc.sourceKey);
    const key = source?.aiOpen ? aiContextKey(source.key) : source?.key ?? null;
    showObject(key);
    const tab = source?.aiOpen ? "tab-" + key : source ? "object-tab-" + source.key : "workspace-tab";
    requestAnimationFrame(() => workspaceElement(tab)?.focus());
  }
  function openAi(doc: TableDocument) {
    if (doc.target.environmentLaunched || !importAvailable(doc)) return;
    data.report(doc.key, "aiOpen", true);
    setSnapshotNavigation(false);
    showObject(aiContextKey(doc.key));
    requestAnimationFrame(() => workspaceElement("tab-" + aiContextKey(doc.key))?.focus());
  }
  function closeAi(doc: TableDocument) {
    data.report(doc.key, "aiOpen", false);
    if (activeAi?.key === doc.key) {
      showObject(doc.key);
      requestAnimationFrame(() => workspaceElement("object-tab-" + doc.key)?.focus());
    }
  }
  function openCustomerCompare(doc: TableDocument) {
    if (doc.table?.kind !== "table" || doc.dirty || !importAvailable(doc) || doc.schema !== "public" || doc.name !== "customers") return;
    data.report(doc.key, "compareOpen", true);
    setSnapshotNavigation(false);
    showObject(customerCompareKey(doc.key));
    requestAnimationFrame(() => workspaceElement("tab-" + customerCompareKey(doc.key))?.focus());
  }
  function closeCustomerCompare(doc: TableDocument) {
    data.report(doc.key, "compareOpen", false);
    if (activeCustomerCompare?.key === doc.key) {
      showObject(doc.key);
      requestAnimationFrame(() => workspaceElement("table-compare-" + doc.table?.tabId)?.focus());
    }
  }
  function openTransfer(doc: TableDocument) {
    if (!doc.table || doc.table.kind !== "table" || !importAvailable(doc)) return;
    data.report(doc.key, "transferOpen", true);
    setSnapshotNavigation(false);
    showObject(transferKey(doc.key));
    requestAnimationFrame(() => workspaceElement("tab-" + transferKey(doc.key))?.focus());
  }
  function closeTransfer(doc: TableDocument) {
    data.report(doc.key, "transferOpen", false);
    if (activeTransfer?.key === doc.key) {
      showObject(doc.key);
      requestAnimationFrame(() => workspaceElement("table-transfer-" + doc.table?.tabId)?.focus());
    }
  }
  function openImport(doc: TableDocument) {
    if (!doc.table || !importAvailable(doc)) return;
    data.report(doc.key,"importOpen",true);
    showObject(importKey(doc.key));
    if(width<=760)setLayout(previous=>({...previous,sideOpen:false}));
    requestAnimationFrame(()=>workspaceElement("tab-"+importKey(doc.key))?.focus());
  }
  function closeImport(doc:TableDocument) {
    data.report(doc.key,"importOpen",false);
    if(activeImport?.key===doc.key){
      showObject(doc.key);
      requestAnimationFrame(()=>workspaceElement("table-import-"+doc.table?.tabId)?.focus());
    }
  }
  function openBuilder(doc: TableDocument) {
    if (!target || !doc.table || doc.closing) return;
    data.setBuilder(doc.key, true);
    showObject(builderKey(doc.key));
    requestAnimationFrame(() => workspaceElement(`tab-${builderKey(doc.key)}`)?.focus());
  }
  function closeBuilder(doc: TableDocument, discard = false) {
    if (doc.builderDirty && !discard) { setConfirmBuilder(doc.key); return; }
    setConfirmBuilder(null);
    data.setBuilder(doc.key, false);
    if (activeBuilder?.key === doc.key) {
      showObject(doc.key);
      requestAnimationFrame(() => workspaceElement("table-builder-" + doc.table?.tabId)?.focus());
    }
  }
  async function newQuery(verification=false) {
    if (!target || openingNow.current) return;
    if(!verification){
      const lazy=new DeferredEditor(target,()=>{if(live.current)setQueryTabs(old=>[...old]);});
      addEditor(target,lazy.initial,"",null,undefined,lazy);
      return;
    }
    openingNow.current = true; setOpening(true); setSqlError("");
    try {
      const initial = checkEditor(await editorApi.open(target.sessionId), target);
      if (!addEditor(target, initial)) await editorApi.close({ sessionId: target.sessionId, editorId: initial.editorId });
    } catch (error) { if (live.current) setSqlError(nativeMessage(error, "Couldn’t open an SQL editor on this target.")); }
    finally { openingNow.current = false; if (live.current) setOpening(false); }
  }
  // An assistant draft is model text. It opens as unsent text in an ordinary editor on the same
  // connection, exactly as if it had been typed there. Nothing is run.
  async function openAiDraft(doc: TableDocument, sql: string) {
    if (!importAvailable(doc) || openingNow.current) return false;
    openingNow.current = true; setOpening(true); setSqlError("");
    try {
      const initial = checkEditor(await editorApi.open(doc.target.sessionId), doc.target);
      if (addEditor(doc.target, initial, sql)) return true;
      await editorApi.close({ sessionId: doc.target.sessionId, editorId: initial.editorId });
      return false;
    } catch { return false; }
    finally { openingNow.current = false; if (live.current) setOpening(false); }
  }
  async function checkHandoff(tab: QueryTab) {
    try{
      const state=await editorAdoption(tab.target.sessionId,tab.id);
      if(!live.current || !latestTabs.current.some(t=>t===tab || t.id===tab.id && t.handoffUnknown))return;
      if(state==="retired")retireTab(tab);
      if(state==="opened")setQueryTabs(tabs=>tabs.map(t=>t.id===tab.id ? {...t,handoffUnknown:false} : t));
    }catch{ /* Keep the unsent draft read-only until native can confirm it. */ }
  }
  function markClosing(id: string, state: QueryTab["closing"]) {
    setQueryTabs(tabs => tabs.map(tab => tab.id === id ? { ...tab, closing: state } : tab));
  }
  function retireTab(tab: QueryTab) {
    if (!live.current) return;
    tab.storage.dispose();
    setQueryTabs(tabs => tabs.filter(t => t.id !== tab.id));
    if (selectedId.current !== tab.id) return;
    const next = latestTabs.current.filter(t => t.id !== tab.id && !t.closing).at(-1)?.id ?? null;
    setActiveQuery(next); setActiveName(null);
    requestAnimationFrame(() => workspaceElement(next ? `sql-tab-${next}` : "workspace-tab")?.focus());
  }
  async function checkClosure(tab: QueryTab) {
    if (closing.current.has(tab.id)) return;
    closing.current.add(tab.id);
    try {
      const attached = tab.storage.deferred ? await tab.storage.deferred.stillAttached() : await editorApi.attached({ editorId: tab.id, sessionId: tab.target.sessionId });
      if (!live.current) return;
      if (attached === false) {
        retireTab(tab);
        setSessionNotice(`${tab.name} · ${tab.id} · Editor released. Native shutdown and activity recording were not confirmed. Verify outstanding work before retrying.`);
      } else if (attached === true) {
        markClosing(tab.id, undefined);
        setSqlError(`${tab.name} is still attached to its original session.`);
      } else throw new Error();
    } catch {
      if (live.current) setSqlError("Close status is unavailable. The draft and last displayed result remain here.");
    } finally { closing.current.delete(tab.id); }
  }
  async function closeQuery(id: string, approved = false) {
    if(queryHandoff.request?.open.editor.editorId===id)return;
    let tab = latestTabs.current.find(t => t.id === id);
    if (!tab || closing.current.has(id)) return;
    if (tab.closing === "unconfirmed") { await checkClosure(tab); return; }
    if (tab.status.snapshot.batch?.active) { setSqlError("Cancel the running query and wait for its outcome before closing this editor."); return; }
    if (!approved) {
      closing.current.add(id);
      try { await tab.storage.flush(); } finally { closing.current.delete(id); }
      tab = latestTabs.current.find(t => t.id === id);
      if (!live.current || !tab) return;
      if (tab.status.snapshot.batch?.active) {
        setSqlError("Cancel the running query and wait for its outcome before closing this editor."); return;
      }
      const phase = tab.storage.snapshot().phase;
      if ((phase === "temporary" ? !!tab.storage.source : phase !== "saved") || tab.status.busy || tab.status.snapshot.transaction !== "idle") {
        setConfirm(id); return;
      }
    }
    closing.current.add(id); markClosing(id, "pending"); setSqlError("");
    try {
      if(tab.storage.deferred)await tab.storage.deferred.close();else await editorApi.close({ editorId: id, sessionId: tab.target.sessionId });
      retireTab(tab);
    } catch (error) {
      if (!live.current) return;
      const reply = error as Partial<EditorCloseError> | null;
      if (reply?.kind === "released") {
        retireTab(tab);
        setSessionNotice(`${tab.name} · ${id} · ${nativeMessage(reply.message, "Editor released. Native shutdown and activity recording were not confirmed.")}`);
      } else {
        markClosing(id, "unconfirmed"); setActiveQuery(id);
        setSqlError(nativeMessage(reply?.message, "Close was not confirmed. Check the original editor’s close status."));
      }
    } finally { closing.current.delete(id); }
  }
  async function disconnectCurrent() {
    if (!target) return;
    try { await disconnect(target); } catch { /* Desktop retains the native confirmation message across the context change. */ }
  }
  function openExternalClients() {
    if (explorerSelection?.kind === "BASE TABLE" && target && importAvailable(explorerSelection)) {
      setPreferredTable({ schema: explorerSelection.schema, name: explorerSelection.name, sessionId: target.sessionId, revision: target.connectionRevision });
    } else if (!externalActive) setPreferredTable(null);
    setExternalOpen(true);
    setSnapshotNavigation(false);
    showObject(externalClientsDocument);
    requestAnimationFrame(() => workspaceElement("external-clients-tab")?.focus());
  }
  function closeExternalClients() {
    setExternalOpen(false);
    setProposalCell(null);setReviewClient(null);
    setPreferredTable(null);
    if (externalActive) {
      showObject(null);
      requestAnimationFrame(() => workspaceElement("workspace-tab")?.focus());
    }
  }
  useExplorerAction(action => {
    // A newly allocated pane remounts after its first native context arrives.
    // Leave the request in the window queue until the receiving pane is stable.
    if (context.state === "loading") return false;
    switch (action.kind) {
      case "ai-handoff": {
        if (!target || target.sessionId !== action.sessionId || target.database !== action.approval.scope.database || !action.available()) break;
        if (action.approval.sql !== null) {
          const deferred = new DeferredEditor(target, () => { if (live.current) setQueryTabs(old => [...old]); });
          addEditor(target, deferred.initial, action.approval.sql, null, `assistant-draft-${++sequence.current}.sql`, deferred);
        }
        break;
      }
      case "query": if (target?.sessionId === action.sessionId) void newQuery(); break;
      case "object": if (!target) return false; data.inspect(action.object, false, action.schema); break;
      case "schema": if (!target) return false; showSchema(action.schema); break;
      case "new-table": if (!target) return false; newTable(action.schema); break;
      case "database": case "backup": if (!target) return false; showDatabase(action.kind === "backup"); break;
      case "diagram": if (!target) return false; openLiveDiagram(); break;
      case "diagram-object": if (!target) return false;
        setDiagramFocus({ object: action.object, request: ++diagramRequest.current });
        openLiveDiagram(); break;
      case "administration": if (!target) return false; openAdministration(); break;
      case "history": if (!target) return false; showHistory(); break;
      case "drafts": if (!target) return false; showDrafts(); break;
      case "portable": showWorkspace(true); break;
      case "snapshots": showSnapshots(true); break;
      case "plugins": openUtility("export-plugins"); break;
      case "schedules": openUtility("workspace-schedules"); break;
      case "clients": openExternalClients(); break;
      default: return false;
    }
    return true;
  });
  const commands: Command[] = [
    { label: "AI integrations", run: shared?.openAiIntegrations ?? openExternalClients },
    ...(!shared ? [
      { label: "Show Explorer", run: () => showArea("Explorer") },
      { label: "Show SQL", run: () => showArea("SQL") },
      { label: "Show activity", run: () => showArea("Activity") },
    ] : []),
    { label: "Show workspace", run: () => showObject(null) },
    ...(target ? [{ label: "Inspect PostgreSQL schema", run: showSchema }, { label: "Database diagram", run: openLiveDiagram }, { label: "New table…", run: newTable }] : []),
    ...(profiles.available ? [{ label: "Open saved schema snapshots", run: () => showSnapshots(true) }] : []),
    ...(profiles.available ? [{ label: "New connection", run: () => profiles.open(null) }] : []),
    ...(target ? [{ label: "Open query history", run: showHistory }, { label: "Open private drafts", run: showDrafts }, { label: "New SQL editor", run: () => void newQuery() }, { label: "Disconnect current session", run: () => void disconnectCurrent() }] : []),
    { label: "Toggle side panel", shortcut: shortcutText(keys.side), run: toggleSide },
    ...(activeObject && revealExplorer ? [{ label: "Reveal in Explorer", run: () => revealExplorer(objectIdentity(activeObject)) }] : []),
    ...(activeObject?.table && target ? [{label:"Query builder", run:() => workspaceElement("table-builder-"+activeObject.table!.tabId)?.click()},
      {label:"Compare with MySQL…", run:() => workspaceElement("table-compare-"+activeObject.table!.tabId)?.click()},
      {label:"Transfer to MySQL…", run:() => workspaceElement("table-transfer-"+activeObject.table!.tabId)?.click()},
      {label:"Import…", run:() => workspaceElement("table-import-"+activeObject.table!.tabId)?.click()},
      {label:"Export…", run:() => workspaceElement("table-export-"+activeObject.table!.tabId)?.click()},
      {label:"Toggle background jobs",shortcut:shortcutText(keys.results),run:toggleResults}] : []),
    ...(profiles.available ? [{label:"Open workspace…",run:()=>showWorkspace(true)}] : []),
    ...(profiles.available ? [{label:"Export formatters",run:()=>openUtility("export-plugins")}] : []),
    ...(portable.view && !portable.view.problem ? [{label:"Jobs and schedules",run:()=>openUtility("workspace-schedules")}] : []),
    ...(activeQuery && !dedicatedPanel ? [{ label: "Toggle results panel", shortcut: shortcutText(keys.results), run: toggleResults }] : []),
    ...objectTabs.map(object => ({ label: `Inspect ${object.schema}.${object.name}`, run: () => showObject(object.key) })),
  ];

  useNativeWorkbenchMenu(!shared, command => {
    switch (command) {
      case "new-connection": if (profiles.available) profiles.open(null); break;
      case "open-workspace": if (profiles.available) showWorkspace(true); break;
      case "close-tab": if (activeQuery) void closeQuery(activeQuery); else if (activeObject) void data.close(activeObject.key); break;
      case "home": showObject(null); break;
      case "explorer": showArea("Explorer"); break;
      case "sql": showArea("SQL"); break;
      case "activity": showArea("Activity"); break;
      case "results": toggleResults(); break;
      case "commands": setPaletteOpen(true); break;
      case "snapshots": showSnapshots(true); break;
      case "analytics": openAnalytics(); break;
      case "formatters": openUtility("export-plugins"); break;
      case "mcp": (shared?.openAiIntegrations ?? openExternalClients)(); break;
    }
  });

  function guideTopic(): GuideTopic {
    if (activeQuery) return "sql";
    if (activeObject) return "tables";
    if (activeBuilder) return "builder";
    if (activeImport) return "importData";
    if (activeCustomerCompare) return "comparison";
    if (fixtureActive) return "privateFixture";
    if (activeTransfer) return "transfer";
    if (activeAi || activeIndex) return "assistant";
    if (mcpPlans.activeTab || externalActive) return "clients";
    if (historyActive) return "history";
    if (draftsActive) return "drafts";
    if (liveDiagramActive || diagramActive) return "diagram";
    if (designer.active) return "designer";
    if (adminActive) return "admin";
    if (backupActive) return "backup";
    if (planActive) return "migration";
    if (comparisonActive) return "schemaCompare";
    if (snapshotPanel) return "schema";
    if (portableActive) return "workspace";
    if (utilityActive) return activeName === "export-plugins" ? "formatters" : "jobs";
    return target ? "postgresql" : "home";
  }

  return (
    <div data-guide={guideTopic()}
      className={`workbench${activeQuery ? " sql-active" : ""}${libraryActive ? " history-active" : ""}${(snapshotPanel || activeTransfer || activeCustomerCompare) ? " snapshot-active" : ""}${snapshotNavigation ? " snapshot-nav-open" : ""}`} data-shared-explorer={!!shared && area === "Explorer"} style={{ "--side-width": (layout.sideOpen ? sideWidth : 0) + "px" } as CSSProperties}>
      <nav className="rail" aria-label="Workbench areas">
        <RailBrand/>
        {areas.map(name => <button className="rail-button" key={name} aria-controls="side-panel"
          aria-pressed={area === name && sideShown} onClick={() => { if (shared && name === "Explorer" && area === "Explorer") shared.toggleExplorer(); else openRailArea(name); }}><Icon name={areaIcons[name]} />{name}</button>)}
        <ShortcutPreferences/>
      </nav>
      <header className="top-bar">
        <strong className="wordmark">DataStratum</strong><span className="divider" />
        <span className="workspace-name"><Icon name="workspace" />{portable.view && !portable.view.problem ? catalogText(portable.view.name).text : "Local workspace"}</span>
        <div className="header-actions">
          <CommandButton shortcut={keys.palette} expanded={paletteOpen} open={() => setPaletteOpen(true)}/>
          <div className="panel-toggles" role="group" aria-label="Panel visibility">
            <button id="toggle-side" className="icon-button" aria-label="Toggle side panel" aria-controls="side-panel"
              aria-keyshortcuts={shortcutAria(keys.side)} title={`Toggle side panel${keys.side ? " ("+shortcutText(keys.side)+")" : ""}`} aria-pressed={sideShown} onClick={toggleSide}><Icon name="side" /></button>
            {!dedicatedPanel && (activeQuery || activeObject?.table) && <button id="toggle-results" className="icon-button" aria-label={activeObject?.table ? "Toggle background jobs" : "Toggle results panel"} aria-controls={activeObject?.table ? "background-job-body" : `sql-results-${activeQuery}`}
              aria-keyshortcuts={shortcutAria(keys.results)} title={`Toggle ${activeObject?.table ? "background jobs" : "results panel"}${keys.results ? " ("+shortcutText(keys.results)+")" : ""}`} aria-pressed={activeObject?.table ? jobs.expanded : resultsVisible}
              disabled={!!activeObject && !activeObject.table} onClick={toggleResults}><Icon name="bottom" /></button>}
          </div>
        </div>
      </header>
      <aside id="side-panel" className="side-panel" aria-label="Workspace navigation" hidden={!layout.sideOpen}>
        {!shared && target && <CatalogExplorer target={target} visible={explorerVisible} selected={explorerSelection?.schema === target.schema ? explorerSelection.name : null} inspect={data.inspect} inspectSchema={showSchema} newTable={() => newTable(target.schema)} reload={catalogReload} inspectDatabase={() => showDatabase(false)} openDiagram={openLiveDiagram} openAdministration={openAdministration} fixture={fixtureOpen ? {active:fixtureActive,open:showFixture} : undefined}
          onRead={setLatest} checkCurrent={checkCurrent} profiles={profiles} />}
        {!target && area === "Explorer" && <>
          <SideHeading name="Explorer"><NewConnection profiles={profiles} /></SideHeading><h2 className="side-section">Connections</h2>
          <div className="side-note" role="status"><Icon name="plug" /><span>{context.state === "disconnected" || context.state === "profile_closed" ? "No active connections."
            : context.state === "loading" ? "Checking connection…" : "Couldn’t read the current session."}
            {context.state === "unavailable" && context.sqlstate && <small className="error-code">SQLSTATE {context.sqlstate}</small>}</span></div>
          {context.state === "unavailable" && <button className="text-action side-retry" onClick={refresh}>Try again</button>}
        </>}
        {area==="Explorer" && profiles.available && <section aria-label="Portable workspaces"><h2 className="side-section">Workspace</h2>
          {portable.view && <button className="tree-item history-nav" aria-current={portableActive?"page":undefined} onClick={()=>showWorkspace()}><Icon name="folder"/>{catalogText(portable.view.name).text}</button>}
          <button className="tree-item history-nav" disabled={portable.busy} onClick={()=>showWorkspace(true)}><Icon name="folder"/>Open workspace…</button>
          {portable.view && <button className="tree-item history-nav" aria-current={activeName==="workspace-schedules"?"page":undefined}
          onClick={()=>openUtility("workspace-schedules")}><Icon name="activity"/>Jobs and schedules</button>}
          <button className="tree-item history-nav" aria-current={activeName==="export-plugins"?"page":undefined} onClick={()=>openUtility("export-plugins")}><Icon name="plug"/>Export formatters</button></section>}
        {area === "Explorer" && <button className="tree-item history-nav" aria-current={externalActive ? "page" : undefined}
          onClick={openExternalClients}><Icon name="message" />AI integrations</button>}
        {area==="Explorer" && queuedChange && <button className="tree-item history-nav" onClick={()=>{setReviewClient({clientId:queuedChange});setQueuedChange(null);openExternalClients();}}>
          <Icon name="activity"/>Review staging row change</button>}
        {area === "Explorer" && indexDocs.length > 0 && <section aria-label="Assistant proposals"><h2 className="side-section">Assistant</h2>
          {indexDocs.map(doc => <button key={doc.id} className="tree-item history-nav" aria-current={activeIndex?.id === doc.id ? "page" : undefined}
            onClick={() => showIndex(doc.id)}><Icon name="code"/>Index proposal · {catalogText(doc.table).text}</button>)}</section>}
        {area === "Explorer" && <SavedProfiles profiles={profiles} activeId={target?.connectionId} />}
        {area === "Explorer" && !target && profiles.available && <button className="tree-item history-nav" onClick={() => showSnapshots(true)}><Icon name="folder" />Saved schema snapshots</button>}
        {area==="Explorer" && (context.state==="disconnected" || context.state==="profile_closed") && <section aria-label="Analytics">
          <h2 className="side-section">Analytics</h2><button className="tree-item history-nav" onClick={openAnalytics}><Icon name="activity"/>Join DuckDB &amp; Parquet</button>
        </section>}
        {area === "SQL" && <><SideHeading name="SQL"/>
          <div className="window-nav-actions">{target ? <button className="sql-button sql-primary" disabled={opening}
            onClick={() => void newQuery()}><Icon name="plus"/>New SQL</button> : profiles.available &&
            <button className="sql-button" onClick={() => showArea("Explorer")}>Choose a connection</button>}</div>
          {target && <><h2 className="side-section">Current connection</h2>
            <button className="tree-item history-nav" aria-current={historyActive ? "true" : undefined} onClick={showHistory}><Icon name="history" />Query history</button>
            <button className="tree-item history-nav" aria-current={draftsActive ? "true" : undefined} onClick={showDrafts}><Icon name="code" />Private drafts</button></>}
          <h2 className="side-section">Open editors</h2>
          {queryTabs.map(tab => <button key={tab.id} className="tree-item" aria-current={activeQuery === tab.id ? "true" : undefined}
            onClick={() => setActiveQuery(tab.id)}><Icon name="code" />{tab.status.draftTitle ?? tab.name}</button>)}
          {!queryTabs.length && <p className="side-note"><Icon name="code" />No SQL editors open.</p>}</>}
        {area === "Activity" && <><SideHeading name="Activity" /><Suspense fallback={<p role="status">Opening export history…</p>}><ExportHistory store={jobs}/></Suspense><h2 data-guide-panel="activity" className="side-section">Current session</h2>
          {latest ? <div className="side-note"><Icon name="check" /><span title={latest.operation}>Read schema {latest.schema}
            <small>{latest.count} {latest.count === 1 ? "object" : "objects"} on the last page</small></span></div>
            : <p className="side-note"><Icon name="activity" />No session activity to display.</p>}</>}
      </aside>
      {layout.sideOpen && <Splitter side value={sideWidth} min={sideMin} max={sideMax}
        onResize={sideWidth => setLayout(previous => ({ ...previous, sideWidth }))} />}
      <main className="workspace-main" aria-label="Workbench">
        <DocumentTabs explorerObjects={new Map(objectTabs.map(doc => ["object-tab-" + doc.key, objectIdentity(doc)]))} label="Workspace tabs" omit={portable.opened ? [] : ["workspace-tab"]}>
          {!workspaceTabClosed && <div className="table-doc-tab"><button role="tab" className="editor-tab" id="workspace-tab" aria-selected={portableActive || !activeObject && !activeQuery && !dedicatedPanel}
            tabIndex={portableActive || !activeObject && !activeQuery && !dedicatedPanel ? 0 : -1} aria-controls={portable.opened?"portable-workspace-panel":"workspace-panel"} onClick={() => showWorkspace()}>
            <Icon name="workspace" />Workspace</button>
            <button className="table-close-tab" data-keep-workspace aria-label="Close workspace tab" onClick={closeWorkspaceTab}><Icon name="close"/></button></div>}
          {[{ key: databaseDocument, open: databaseOpen, active: databaseActive, label: target?.database ?? adminTarget?.database ?? "Database", backup: false },
            { key: backupDocument, open: backupOpen, active: backupActive, label: "Backup & restore", backup: true }].map(tab => tab.open && <div className="table-doc-tab" key={tab.key}>
            <button role="tab" className="editor-tab" id={tab.key + "-tab"} aria-controls="pg-backup-panel" aria-selected={tab.active}
              tabIndex={tab.active ? 0 : -1} onClick={() => tab.backup ? showDatabase(true) : returnToDatabase()}
              onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeDatabase(tab.backup); } }}>
              <Icon name={tab.backup ? "folder" : "database"} />{tab.label}</button>
            <button className="table-close-tab" aria-label={tab.backup ? "Close backup and restore" : "Close database overview"}
              tabIndex={tab.active ? 0 : -1} onClick={() => closeDatabase(tab.backup)}><Icon name="close" /></button>
          </div>)}
          {utilities.map(key=><div className="table-doc-tab" key={key}><button role="tab" className="editor-tab" id={key+"-tab"} aria-controls={key+"-panel"}
            aria-selected={utilityActive && activeName===key} tabIndex={utilityActive && activeName===key?0:-1} onClick={()=>showObject(key)}
            onKeyDown={e=>{if(e.key==="Delete"){e.preventDefault();closeUtility(key);}}}><Icon name={key==="export-plugins"?"plug":"activity"}/>{key==="export-plugins"?"Export formatters":"Jobs and schedules"}</button>
            <button className="table-close-tab" aria-label={"Close "+(key==="export-plugins"?"export plugins":"jobs and schedules")} onClick={()=>closeUtility(key)}><Icon name="close"/></button></div>)}
          {externalOpen && <div className="table-doc-tab">
            <button role="tab" className="editor-tab" id="external-clients-tab" aria-controls="external-clients-panel" aria-selected={externalActive}
              tabIndex={externalActive ? 0 : -1} onClick={() => showObject(externalClientsDocument)}
              onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeExternalClients(); } }}><Icon name="message" />AI integrations</button>
            <button className="table-close-tab" aria-label="Close AI integrations" tabIndex={externalActive ? 0 : -1} onClick={closeExternalClients}><Icon name="close" /></button>
          </div>}
          {fixtureOpen && <div className="table-doc-tab">
            <button role="tab" className="editor-tab" id={fixtureDocument + "-tab"} aria-controls="pg-fixture-panel" aria-selected={fixtureActive}
              tabIndex={fixtureActive ? 0 : -1} onClick={showFixture}
              onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeFixture(); } }}><Icon name="table" />Private fixture</button>
            <button className="table-close-tab" aria-label="Close private fixture" tabIndex={fixtureActive ? 0 : -1} onClick={closeFixture}><Icon name="close" /></button>
          </div>}
          {adminTarget && <div className="table-doc-tab">
            <button role="tab" className="editor-tab" id={adminDocument + "-tab"} aria-controls="pg-admin-panel" aria-selected={adminActive}
              tabIndex={adminActive ? 0 : -1} onClick={() => showObject(adminDocument)}
              onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeAdministration(); } }}><Icon name="activity" />Administration</button>
            <button className="table-close-tab" aria-label="Close administration" tabIndex={adminActive ? 0 : -1} onClick={closeAdministration}><Icon name="close" /></button>
          </div>}
          {[{ key: schemaDocument, open: schemaOpen, active: schemaActive, label: chosenSchema || target?.schema || "Schema", schema: true },
            { key: snapshotDocument, open: snapshotsOpen, active: snapshotsActive, label: "Schema snapshots", schema: false }].map(t => t.open && <div className="table-doc-tab" key={t.key}>
            <button role="tab" className="editor-tab" id={t.key + "-tab"} aria-controls="schema-snapshot-panel" aria-selected={t.active} tabIndex={t.active ? 0 : -1}
              onClick={() => t.schema ? showSchema() : showSnapshots(globalSnapshots)} onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeSnapshotTab(t.schema); } }}>
              <Icon name={t.schema ? "schema" : "folder"} />{t.label}</button>
            <button className="table-close-tab" aria-label={"Close " + (t.schema ? "schema overview" : "schema snapshots")} tabIndex={t.active ? 0 : -1} onClick={() => closeSnapshotTab(t.schema)}><Icon name="close" /></button>
          </div>)}
          {designer.docs.map(d=><div className="table-doc-tab" key={d.key}>
            <button role="tab" className="editor-tab" id={"tab-"+d.key} aria-controls={"panel-"+d.key} aria-selected={designer.active?.key===d.key}
              tabIndex={designer.active?.key===d.key?0:-1} onClick={()=>showObject(d.key)} onKeyDown={e=>{if(e.key==="Delete"){e.preventDefault();designer.close(d.key);}}}
              title={catalogText(d.schema).text+"."+catalogText(d.table).text}><Icon name="schema"/>{d.create?"New table":"Table designer"}{d.table && " · "+catalogText(d.table).text}</button>
            <button aria-label={d.table?"Close table designer for "+catalogText(d.table).text:"Close new table"} className="table-close-tab" tabIndex={designer.active?.key===d.key?0:-1}
              onClick={()=>designer.close(d.key)}><Icon name="close"/></button>
          </div>)}
          {liveDiagramSession && <div className="table-doc-tab">
            <button role="tab" className="editor-tab" id="pg-live-diagram-tab" aria-selected={liveDiagramActive} tabIndex={liveDiagramActive ? 0 : -1}
              aria-controls="pg-live-diagram-panel" onClick={() => showObject(liveDiagramDocument)}
              onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeLiveDiagram(); } }}><Icon name="schema"/>Database diagram</button>
            <button className="table-close-tab" aria-label="Close database diagram" onClick={closeLiveDiagram}><Icon name="close"/></button>
          </div>}
          {diagram && <div className="table-doc-tab">
            <button role="tab" className="editor-tab" id="pg-diagram-tab" aria-selected={diagramActive} tabIndex={diagramActive ? 0 : -1}
              aria-controls="pg-diagram-panel" onClick={() => showObject(diagramDocument)}
              onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeDiagram(); } }}><Icon name="schema" />Physical diagram</button>
            <button className="table-close-tab" aria-label="Close physical diagram" tabIndex={diagramActive ? 0 : -1} onClick={closeDiagram}><Icon name="close" /></button>
          </div>}
          {comparison && <div className="table-doc-tab">
            <button role="tab" className="editor-tab" id="comparison-tab" aria-selected={comparisonActive} tabIndex={comparisonActive ? 0 : -1}
              aria-controls="comparison-panel" onClick={() => showObject(comparisonDocument)}
              onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeComparison(); } }}><Icon name="schema" />Schema comparison</button>
            <button className="table-close-tab" aria-label="Close schema comparison" tabIndex={comparisonActive ? 0 : -1} onClick={closeComparison}><Icon name="close" /></button>
          </div>}
          {comparison && planOpen && <div className="table-doc-tab">
            <button role="tab" className="editor-tab" id="pg-plan-tab" aria-selected={planActive} tabIndex={planActive ? 0 : -1}
              aria-controls="pg-plan-panel" onClick={() => showObject(migrationDocument)}
              onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closePlan(); } }}><Icon name="code" />Migration plan</button>
            <button className="table-close-tab" aria-label="Close migration plan" tabIndex={planActive ? 0 : -1} onClick={closePlan}><Icon name="close" /></button>
          </div>}
          {mcpPlans.tabs.map(tab=><div className="table-doc-tab" key={tab.key}>
            <button role="tab" id={tab.key+"-tab"} className="editor-tab" aria-selected={tab.key===mcpPlans.activeTab?.key}
              tabIndex={tab.key===mcpPlans.activeTab?.key ? 0 : -1} aria-controls={tab.key+"-panel"} onClick={()=>showObject(tab.key)}
              onKeyDown={e=>{if(e.key==="Delete"){e.preventDefault();mcpPlans.close(tab.key);}}}><Icon name="code"/>Migration plan · {catalogText(tab.target.connectionName).text}</button>
            <button className="table-close-tab" aria-label={"Close migration plan for "+catalogText(tab.target.connectionName).text}
              tabIndex={tab.key===mcpPlans.activeTab?.key ? 0 : -1} onClick={()=>mcpPlans.close(tab.key)}><Icon name="close"/></button></div>)}
          {apply && <div className="table-doc-tab">
            <button role="tab" className="editor-tab" id="pg-apply-tab" aria-selected={applyActive} tabIndex={applyActive ? 0 : -1}
              aria-controls="pg-apply-panel" onClick={() => showObject(applyDocument)}
              onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeApplyTab(); } }}><Icon name="code" />Apply migration</button>
            <button className="table-close-tab" aria-label="Close migration application" tabIndex={applyActive ? 0 : -1} onClick={closeApplyTab}><Icon name="close" /></button>
          </div>}
          {draftsOpen && <div className="table-doc-tab">
            <button role="tab" className="editor-tab" id="private-drafts-tab" aria-selected={draftsActive} tabIndex={draftsActive ? 0 : -1}
              aria-controls="private-drafts-panel" onClick={() => showObject(draftsDocument)}
              onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeDrafts(); } }}><Icon name="code" />Private drafts</button>
            <button className="table-close-tab" aria-label="Close private drafts" tabIndex={draftsActive ? 0 : -1} onClick={closeDrafts}><Icon name="close" /></button>
          </div>}
          {historyOpen && <div className="table-doc-tab">
            <button role="tab" className="editor-tab" id="history-tab" aria-selected={historyActive} tabIndex={historyActive ? 0 : -1}
              aria-controls="history-panel" onClick={() => showObject(historyDocument)}
              onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeHistory(); } }}><Icon name="history" />Query history</button>
            <button className="table-close-tab" aria-label="Close query history" tabIndex={historyActive ? 0 : -1} onClick={closeHistory}><Icon name="close" /></button>
          </div>}
          {indexDocs.map(doc => <div className="table-doc-tab" key={doc.id}><button className="editor-tab" role="tab"
            id={"tab-" + indexDocKey(doc.id)} aria-controls={"panel-" + indexDocKey(doc.id)} aria-selected={activeIndex?.id === doc.id}
            tabIndex={activeIndex?.id === doc.id ? 0 : -1} onClick={() => showIndex(doc.id)}
            onKeyDown={e => {if(e.key === "Delete"){e.preventDefault(); closeIndex(doc);}}}><Icon name="code"/>Index proposal · {catalogText(doc.table).text}</button>
            <button className="table-close-tab" aria-label={"Close index proposal for " + catalogText(doc.table).text} tabIndex={activeIndex?.id === doc.id ? 0 : -1}
              onClick={() => closeIndex(doc)}><Icon name="close"/></button></div>)}
          {objectTabs.map(object => <Fragment key={object.key}><div className="table-doc-tab">
            <button role="tab" className="editor-tab" id={`object-tab-${object.key}`} aria-selected={activeObject?.key === object.key}
              tabIndex={activeObject?.key === object.key ? 0 : -1} title={`${object.schema}.${object.name}`}
              aria-controls={object.table ? `data-panel-${object.key}` : "workspace-panel"} onClick={() => showObject(object.key)}
              onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); void data.close(object.key); } }}>
              <Icon name="table" /><span>{object.schema}.{object.name}</span></button>
            <button className="table-close-tab" tabIndex={activeObject?.key === object.key ? 0 : -1} aria-label={`Close ${object.schema}.${object.name}`}
              onClick={() => void data.close(object.key)}><Icon name="close" /></button></div>
            {object.aiOpen && <div className="table-doc-tab">
              <button role="tab" className="editor-tab" id={"tab-" + aiContextKey(object.key)} aria-selected={activeAi?.key === object.key}
                aria-controls={"panel-" + aiContextKey(object.key)} tabIndex={activeAi?.key === object.key ? 0 : -1}
                onClick={() => showObject(aiContextKey(object.key))} onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeAi(object); } }}>
                <Icon name="schema"/>AI context · {catalogText(object.name).text}</button>
              <button className="table-close-tab" aria-label={"Close AI context for " + catalogText(object.name).text} tabIndex={activeAi?.key === object.key ? 0 : -1}
                onClick={() => closeAi(object)}><Icon name="close"/></button></div>}
            {object.compareOpen && <div className="table-doc-tab">
              <button role="tab" className="editor-tab" id={"tab-" + customerCompareKey(object.key)} aria-selected={activeCustomerCompare?.key === object.key}
                aria-controls={"panel-" + customerCompareKey(object.key)} tabIndex={activeCustomerCompare?.key === object.key ? 0 : -1} title={"Compare " + object.schema + "." + object.name}
                onClick={() => showObject(customerCompareKey(object.key))} onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeCustomerCompare(object); } }}>
                <Icon name="table"/>Data comparison</button>
              <button className="table-close-tab" aria-label={"Close comparison for " + object.schema + "." + object.name} tabIndex={activeCustomerCompare?.key === object.key ? 0 : -1}
                onClick={() => closeCustomerCompare(object)}><Icon name="close"/></button>
            </div>}
            {object.transferOpen && <div className="table-doc-tab">
              <button role="tab" className="editor-tab" id={"tab-" + transferKey(object.key)} aria-selected={activeTransfer?.key === object.key}
                aria-controls={"panel-" + transferKey(object.key)} tabIndex={activeTransfer?.key === object.key ? 0 : -1} title={"Transfer from " + object.schema + "." + object.name}
                onClick={() => showObject(transferKey(object.key))} onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeTransfer(object); } }}>
                <Icon name="activity"/>Transfer data</button>
              <button className="table-close-tab" aria-label={"Close transfer for " + object.schema + "." + object.name} tabIndex={activeTransfer?.key === object.key ? 0 : -1}
                onClick={() => closeTransfer(object)}><Icon name="close"/></button>
            </div>}
            {object.importOpen && <div className="table-doc-tab">
              <button role="tab" className="editor-tab" id={"tab-"+importKey(object.key)} aria-selected={activeImport?.key===object.key}
                aria-controls={"panel-"+importKey(object.key)} tabIndex={activeImport?.key===object.key?0:-1} title={"Import into "+object.schema+"."+object.name}
                onClick={()=>showObject(importKey(object.key))} onKeyDown={e=>{if(e.key==="Delete"){e.preventDefault();closeImport(object);}}}>
                <Icon name="folder"/>Import rows</button>
              <button className="table-close-tab" aria-label={"Close import for "+object.schema+"."+object.name} tabIndex={activeImport?.key===object.key?0:-1}
                onClick={()=>closeImport(object)}><Icon name="close"/></button>
            </div>}
            {object.builderOpen && <div className="table-doc-tab">
              <button role="tab" className="editor-tab" id={`tab-${builderKey(object.key)}`} aria-selected={activeBuilder?.key === object.key}
                aria-controls={`panel-${builderKey(object.key)}`} tabIndex={activeBuilder?.key === object.key ? 0 : -1}
                title={`Query builder · ${object.schema}.${object.name}`} onClick={() => showObject(builderKey(object.key))}
                onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); closeBuilder(object); } }}>
                <Icon name="schema" /><span>{object.name} · builder</span></button>
              <button className="table-close-tab" tabIndex={activeBuilder?.key === object.key ? 0 : -1} aria-label={`Close ${object.name} query builder`}
                onClick={() => closeBuilder(object)}><Icon name="close" /></button>
            </div>}</Fragment>)}
          {queryTabs.map(tab => <div className="sql-doc-tab" key={tab.id}>
            <button role="tab" className="editor-tab" data-sql-editor={tab.status.draftTitle ?? tab.name} id={`sql-tab-${tab.id}`} aria-selected={activeQuery === tab.id}
              tabIndex={activeQuery === tab.id ? 0 : -1} aria-controls={`sql-panel-${tab.id}`} title={tab.status.draftTitle ?? tab.name}
              onClick={() => { setActiveQuery(tab.id); setSqlError(""); }} onKeyDown={e => { if (e.key === "Delete") { e.preventDefault(); void closeQuery(tab.id); } }}>
              <span className="sql-file-icon" aria-hidden="true">SQL</span>{tab.status.draftTitle ?? tab.name}</button>
            <button className="sql-close-tab" tabIndex={activeQuery === tab.id ? 0 : -1} aria-label={`Close ${tab.status.draftTitle ?? tab.name}`}
              onClick={() => void closeQuery(tab.id)}><Icon name="close" /></button></div>)}
          {target && <button className="new-sql-tab" disabled={opening} aria-label="New SQL editor" title="New SQL editor" onClick={() => void newQuery()}>
            <Icon name="plus" /><span>New SQL</span></button>}
        </DocumentTabs>
        {sessionNotice && <div className="session-notice" role="status">{sessionNotice}
          <button className="text-action" aria-label="Dismiss session notice" onClick={() => setSessionNotice("")}>Dismiss</button></div>}
        {sqlError && <div className="sql-warning" role="status">{sqlError}<button className="text-action" onClick={() => setSqlError("")}>Dismiss</button></div>}
        {data.message && <div className="sql-warning" role="status">{data.message}<button className="text-action" onClick={() => data.setMessage("")}>Dismiss</button></div>}
        {!activeQuery && !activeAi && !snapshotPanel && !activeBuilder && !activeImport && !activeTransfer && !activeCustomerCompare && !activeObject?.table && (!home || !shared) && (libraryActive && target
          ? <div className="history-target"><TargetBar context={context} /><span className="history-revision">Revision {target.connectionRevision}</span></div>
          : <TargetBar context={context} />)}
        {libraryActive && width <= 980 && <nav aria-label="Query libraries" className="query-library-switch">
          <button aria-current={historyActive ? "page" : undefined} onClick={showHistory}>Query history</button>
          <button aria-current={draftsActive ? "page" : undefined} onClick={showDrafts}>Private drafts</button>
        </nav>}
        <div className="workspace-dock" ref={dock}>
        <div className="workspace-dock" id="workspace-panel" role={shared && !activeObject ? undefined : "tabpanel"} aria-labelledby={shared && !activeObject ? undefined : documentTabId(activeTabId)} tabIndex={0} hidden={!!activeQuery || dedicatedPanel || !!activeObject?.table}>
          {activeObject && target ? <><ObjectDetails object={activeObject} target={target} close={() => void data.close(activeObject.key)} />
            {activeObject.kind==="BASE TABLE" && <button className="text-action" onClick={()=>{setSnapshotNavigation(false);designer.open(activeObject);}}>Open table designer</button>}
            {activeObject.kind === "BASE TABLE" && <button className="text-action" disabled={!!target.environmentLaunched}
              title={target.environmentLaunched ? "Requires a saved PostgreSQL profile" : undefined} onClick={() => openAi(activeObject)}>Configure one turn</button>}
            <div className="table-open-status" role="status">{activeObject.error ? <>{activeObject.error} <button className="text-action" onClick={() => void data.load(activeObject)}>Try again</button></> : "Opening Data session…"}</div></>
            : target ? <ConnectedHome connection={{
              name: target.connectionName, database: target.database, engine: target.engine, environment: target.environment,
              browse: shared?.browse ? () => shared.browse?.(target.sessionId) : () => openRailArea("Explorer"), newSql: opening ? undefined : () => void newQuery(),
              transfer: shared ? () => shared.openMovement("copy", target.sessionId) : undefined,
            }}/> : context.state === "disconnected" || context.state === "profile_closed" ? <>
              {context.state === "profile_closed" && <p className="session-notice" role="status">{closedProfileMessage(context.changed)}</p>}
              {shared?.home ?? <ProfilesHome profiles={profiles} create={profiles.available ? () => profiles.open(null) : undefined}
                openWorkspace={profiles.available ? () => showWorkspace(true) : undefined}/>}
            </> : <EmptyWorkspace context={context} retry={refresh}/>}
        </div>
        {utilities.map(key=><div key={key} className="workspace-dock" id={key+"-panel"} role="tabpanel" aria-labelledby={documentTabId(key+"-tab")} hidden={!utilityActive || activeName!==key}>
          <Suspense fallback={<p className="side-note">Loading…</p>}>{key==="export-plugins" ? <ExportPlugins active={utilityActive && activeName===key}/> :
          portable.view ? <ScheduleWorkspace key={portable.view.id} workspace={portable.view} active={utilityActive && activeName===key}/> : <p className="side-note">Open a portable workspace to view its schedules.</p>}</Suspense></div>)}
        {portable.opened && <div className="workspace-dock" id="portable-workspace-panel" role="tabpanel" aria-labelledby={documentTabId("workspace-tab")} hidden={!portableActive}>
          <Suspense fallback={<p className="side-note">Opening workspace…</p>}>
          <PortableWorkspace key={JSON.stringify([portable.view?.id,portable.view?.fingerprint])} store={portable} target={target} active={portableActive} accept={acceptTarget} disconnect={disconnect} receive={queryHandoff.receive}
            openSchedules={shared ? () => { openUtility("workspace-schedules"); focusDocumentTab("workspace-schedules-tab"); } : undefined}/></Suspense></div>}
        {(databaseOpen || backupOpen) && <div className="workspace-dock" id="pg-backup-panel" role="tabpanel"
          hidden={!databaseActive && !backupActive} aria-labelledby={documentTabId((databaseActive ? databaseDocument : backupDocument) + "-tab")}>
          {target ? <Suspense fallback={<p className="side-note" role="status">Opening database…</p>}>
            <BackupWorkspace target={target} overview={databaseActive} active={backupActive} opened={backupOpen} open={() => showDatabase(true)} openAdministration={openAdministration} openFixture={showFixture} />
          </Suspense> : databaseActive && adminTarget ? <section className="snap-surface" aria-label="Database overview">
            <div className="snap-crumb">{catalogText(adminProfile?.fields.name ?? adminTarget.connectionName).text}</div>
            <header className="snap-title"><h1>{catalogText(adminProfile?.fields.database ?? adminTarget.database).text}</h1></header>
            <div className="snap-notice" role="status"><strong>Disconnected{adminProfile && " · Revision " + adminProfile.revision}</strong>
              <p>Reconnect this PostgreSQL profile to open administration.</p></div>
            {adminProfile && <button className="snap-button" onClick={() => profiles.open(adminProfile.id)}>Open connection profile</button>}
          </section> : <p className="side-note" role="status">Reconnect the PostgreSQL profile to open its backup receipts.</p>}
        </div>}
        {target && fixtureOpen && <div className="workspace-dock" role="tabpanel" id="pg-fixture-panel" aria-labelledby={documentTabId(fixtureDocument + "-tab")} hidden={!fixtureActive}>
          <Suspense fallback={<p className="side-note" role="status">Opening private fixture…</p>}>
            <PrivateFixtureWorkspace key={JSON.stringify([target.sessionId,target.connectionRevision])} target={target} active={fixtureActive}/>
          </Suspense></div>}
        {adminTarget && <div className="workspace-dock" role="tabpanel" id="pg-admin-panel" aria-labelledby={documentTabId(adminDocument + "-tab")} hidden={!adminActive}>
          <Suspense fallback={<p className="side-note" role="status">Opening administration…</p>}>
            <AdministrationWorkspace key={adminOpening} target={adminTarget} current={target} returnToDatabase={returnToDatabase} />
          </Suspense></div>}
        {(schemaOpen || snapshotsOpen) && <div role="tabpanel" aria-labelledby={documentTabId((schemaActive ? schemaDocument : snapshotDocument) + "-tab")} id="schema-snapshot-panel" className="workspace-dock" hidden={!schemaActive && !snapshotsActive}>
          <Suspense fallback={<p role="status" className="side-note">Opening schema snapshots…</p>}>
            <SchemaSnapshotWorkspace key={JSON.stringify([chosenSchema,globalSnapshots])} target={snapshotTarget} scopeTarget={lastSnapshotTarget.current} entry={schemaActive} visible={schemaActive || snapshotsActive} global={globalSnapshots} compare={showComparison} openDiagram={showDiagram}
              showSaved={() => showSnapshots(globalSnapshots)} showSchema={showSchema} openProfile={profiles.open} hasProfile={id => profiles.list.some(p => p.id === id)} />
          </Suspense></div>}
        {designer.docs.map(d=><div className="workspace-dock" key={d.key} role="tabpanel" id={"panel-"+d.key} aria-labelledby={documentTabId("tab-"+d.key)} hidden={designer.active?.key!==d.key}>
          <Suspense fallback={<p className="side-note" role="status">Opening table designer…</p>}>
            <DesignerWorkspace document={d} active={designer.active?.key===d.key} current={target} retain={v=>designer.retain(d.key,v)}
              rename={(table,columns)=>designer.rename(d.key,table,columns)} adopt={()=>{designer.adopt(d.key);setCatalogReload(n=>n+1);}}/>
          </Suspense></div>)}
        {liveDiagramSession && <div className="live-diagram-panel" id="pg-live-diagram-panel" role="tabpanel" aria-labelledby={documentTabId("pg-live-diagram-tab")} hidden={!liveDiagramActive}>
          <Suspense fallback={<p role="status">Opening database diagram…</p>}><LiveDiagramWorkspace serverSearch visible={liveDiagramActive}
            focusObject={diagramFocus} layoutSource={target && !target.environmentLaunched ? { profileId: target.connectionId } : undefined}
            revealObject={target && revealExplorer ? object => revealExplorer(networkObject(target, object.schema, object.name)) : undefined}
            openData={object => data.inspect({ name: object.name, kind: "BASE TABLE" }, false, object.schema)}
            available={target?.sessionId === liveDiagramSession}
            schemaSource={{ engine: "postgres", sessionId: liveDiagramSession }}
            load={page => liveDiagram({ engine: "postgres", sessionId: liveDiagramSession }, page)}/></Suspense>
        </div>}
        {diagram && <div className="workspace-dock" id="pg-diagram-panel" role="tabpanel" aria-labelledby={documentTabId("pg-diagram-tab")} hidden={!diagramActive}>
          <Suspense fallback={<p className="side-note" role="status">Opening physical diagram…</p>}>
            <PhysicalErWorkspace key={diagram.opening} receipt={diagram.receipt} initialFocus={diagram.initialFocus} visible={diagramActive} />
          </Suspense>
        </div>}
        {comparison && <div className="workspace-dock" id="comparison-panel" role="tabpanel" aria-labelledby={documentTabId("comparison-tab")} hidden={!comparisonActive}>
          <Suspense fallback={<p className="side-note" role="status">Opening schema comparison…</p>}>
            <SchemaComparisonWorkspace key={JSON.stringify([comparison.reference.id, comparison.target.id])} {...comparison} visible={comparisonActive} compare={showComparison} reviewPlan={showPlan} />
          </Suspense>
        </div>}
        {comparison && planOpen && <div className="workspace-dock" id="pg-plan-panel" role="tabpanel" aria-labelledby={documentTabId("pg-plan-tab")} hidden={!planActive}>
          {planActive && <Suspense fallback={<p className="side-note" role="status">Reading migration plan…</p>}>
            <MigrationPlanWorkspace key={JSON.stringify([comparison.reference.id, comparison.target.id])} {...comparison}
              compare={showComparison} back={() => showObject(comparisonDocument)} prepare={prepareApply}
              handoffId={mcpPlans.request?.key===migrationDocument ? mcpPlans.request.id : undefined} confirmHandoff={mcpPlans.confirm} />
          </Suspense>}
        </div>}
        {mcpPlans.tabs.map(tab=><div className="workspace-dock" key={tab.key} id={tab.key+"-panel"} role="tabpanel" aria-labelledby={documentTabId(tab.key+"-tab")} hidden={mcpPlans.activeTab?.key!==tab.key}>
          {mcpPlans.activeTab?.key===tab.key && <Suspense fallback={<p className="side-note" role="status">Reading migration plan…</p>}>
            <MigrationPlanWorkspace reference={tab.reference} target={tab.target} compare={showComparison} back={()=>showComparison(tab.reference,tab.target)}
              prepare={fingerprint=>prepareApply(fingerprint,tab)} handoffId={mcpPlans.request?.key===tab.key ? mcpPlans.request.id : undefined} confirmHandoff={mcpPlans.confirm}/>
          </Suspense>}</div>)}
        {apply && <div className="workspace-dock" id="pg-apply-panel" role="tabpanel" aria-labelledby={documentTabId("pg-apply-tab")} hidden={!applyActive}>
          {applyActive && <Suspense fallback={<p className="side-note" role="status">Reading migration receipt…</p>}>
            <MigrationApplyWorkspace key={JSON.stringify([apply.reference.id, apply.target.id])} {...apply} compare={showComparison} openCaptures={() => showSnapshots(true)} />
          </Suspense>}
        </div>}
        {draftsOpen && <div className="workspace-dock" id="private-drafts-panel" role="tabpanel" aria-labelledby={documentTabId("private-drafts-tab")} hidden={!draftsActive}>
          {draftsActive && (target ? <Suspense fallback={<p className="side-note" role="status">Opening private drafts…</p>}>
            <PrivateDrafts target={target} openIds={openDraftIds} onNewEditor={() => void newQuery()}
              onFocus={id => { const tab = latestTabs.current.find(t => t.storage.snapshot().saved?.id === id); if (tab) setActiveQuery(tab.id); }}
              onDraft={(saved, result) => addEditor(target, result.editor, result.sql, saved)}
              onRemove={id => { if (connectedNow.current?.sessionId === target.sessionId) latestTabs.current.forEach(t => t.storage.remove(id)); }} />
          </Suspense> : <p className="side-note">The saved connection is unavailable.</p>)}
        </div>}
        {historyOpen && <div className="workspace-dock" id="history-panel" role="tabpanel" aria-labelledby={documentTabId("history-tab")} hidden={!historyActive}>
          {historyActive && (target ? <Suspense fallback={<p className="side-note" role="status">Opening query history…</p>}>
            <QueryHistory target={target} onDraft={result => addEditor(target, result.editor, result.sql)} /></Suspense> :
            <p role="status" className="side-note">The connection revision could not be verified. <button className="text-action" onClick={refresh}>Check connection</button></p>)}
        </div>}
        {objectTabs.map(doc => doc.table && <div className="workspace-dock" key={doc.key} id={`data-panel-${doc.key}`} role="tabpanel"
          aria-labelledby={documentTabId(`object-tab-${doc.key}`)} hidden={!target || activeObject?.key !== doc.key}>
          <Suspense fallback={<p className="side-note" role="status">Opening Data tab…</p>}>
            <TableWorkspace revealInExplorer={revealExplorer ? () => revealExplorer(objectIdentity(doc)) : undefined} target={doc.target} table={doc.table} initialQuery={doc.query} active={!!target && activeObject?.key === doc.key}
              onProposal={cell=>{if(importAvailable(doc)){setReviewClient(null);setProposalCell({...cell});openExternalClients();}}}
              onAi={() => openAi(doc)} importRefresh={doc.importRefresh} onExport={setExportSource} onImport={()=>openImport(doc)} onTransfer={() => openTransfer(doc)} onCompare={() => openCustomerCompare(doc)}
              onDesigner={()=>{setSnapshotNavigation(false);designer.open(doc);}} onBuilder={() => openBuilder(doc)}
              onReopen={() => data.inspect(doc, true, doc.schema)}
              onFollow={(row, fk) => data.follow(doc, row, fk)} onBack={doc.source && objectTabs.some(t => t.key === doc.source) ? () => showObject(doc.source!) : undefined}
              onRisk={dirty => data.report(doc.key, "dirty", dirty)} onSessionState={state => data.report(doc.key, "status", state)} />
          </Suspense></div>)}
        {activeObject?.table && !target && <p role="status" className="side-note">Checking this Data tab’s connection…</p>}
        {externalOpen && <div className="workspace-dock" id="external-clients-panel" role="tabpanel" aria-labelledby={documentTabId("external-clients-tab")} hidden={!externalActive}>
          <Suspense fallback={<p className="side-note" role="status">Opening AI integrations…</p>}>
            <ExternalClientsWorkspace {...(shared?.aiInbox ?? { inbox: standaloneInbox.inbox, refreshInbox: standaloneInbox.refresh })}
              reviewClient={reviewClient} proposalCell={target && proposalCell?.target.sessionId===target.sessionId && proposalCell.target.connectionRevision===target.connectionRevision ? proposalCell : null} active={externalActive} target={target} catalog={latest}
              preferred={target && preferredTable?.sessionId === target.sessionId && preferredTable.revision === target.connectionRevision ? preferredTable : null} />
          </Suspense></div>}
        {activeIndex && <div className="workspace-dock" key={activeIndex.id} role="tabpanel" id={"panel-" + indexDocKey(activeIndex.id)}
          aria-labelledby={documentTabId("tab-" + indexDocKey(activeIndex.id))}>
          <Suspense fallback={<p className="side-note" role="status">Opening index proposal…</p>}>
            <IndexProposalWorkspace proposalId={activeIndex.id} connected={!!indexSession} sessionId={indexSession ?? activeIndex.sourceSession}/>
          </Suspense></div>}
        {objectTabs.map(doc => doc.aiOpen && <div className="workspace-dock" key={aiContextKey(doc.key)} id={"panel-" + aiContextKey(doc.key)}
          role="tabpanel" aria-labelledby={documentTabId("tab-" + aiContextKey(doc.key))} hidden={activeAi?.key !== doc.key}>
          {target && importAvailable(doc) ? <Suspense fallback={<p className="side-note" role="status">Opening assistant context…</p>}>
            <AiContextWorkspace target={doc.target} schema={doc.schema} table={doc.name} active={activeAi?.key === doc.key} openProposal={id => openIndex(doc,id)} openSql={sql => openAiDraft(doc,sql)}/>
          </Suspense> : <p className="side-note" role="status">The connection changed. This turn’s context has expired.</p>}</div>)}
        {objectTabs.map(doc => doc.table && doc.compareOpen && <div className="workspace-dock" key={customerCompareKey(doc.key)} id={"panel-" + customerCompareKey(doc.key)}
          role="tabpanel" aria-labelledby={documentTabId("tab-" + customerCompareKey(doc.key))} hidden={activeCustomerCompare?.key !== doc.key}>
          <Suspense fallback={<p className="side-note" role="status">Opening customer comparison…</p>}>
            <CustomerComparisonWorkspace target={doc.target} table={doc.table} active={activeCustomerCompare?.key === doc.key}
              available={importAvailable(doc) && !doc.dirty}/>
          </Suspense></div>)}
        {objectTabs.map(doc => doc.table && doc.transferOpen && <div className="workspace-dock" key={transferKey(doc.key)} id={"panel-" + transferKey(doc.key)}
          role="tabpanel" aria-labelledby={documentTabId("tab-" + transferKey(doc.key))} hidden={activeTransfer?.key !== doc.key}>
          <Suspense fallback={<p className="side-note" role="status">Opening customer transfer…</p>}>
            <TransferWorkspace target={doc.target} table={doc.table} active={activeTransfer?.key === doc.key}
              available={importAvailable(doc)} />
          </Suspense></div>)}
        {objectTabs.map(doc=>doc.table && doc.importOpen && <div className="workspace-dock" key={importKey(doc.key)} id={"panel-"+importKey(doc.key)}
          role="tabpanel" aria-labelledby={documentTabId("tab-"+importKey(doc.key))} hidden={activeImport?.key!==doc.key}>
          <Suspense fallback={<p role="status" className="side-note">Opening import…</p>}>
            <ImportWorkspace table={doc.table} target={doc.target} visible={activeImport?.key===doc.key}
              available={importAvailable(doc)}
              onStatus={(state,settledJob)=>{
                data.report(doc.key,"importStatus",state);
                if(settledJob)data.report(doc.key,"importRefresh",settledJob);
              }} openData={()=>showObject(doc.key)} reopenData={()=>data.inspect(doc,true,doc.schema)}/>
          </Suspense></div>)}
        {objectTabs.map(doc => doc.table && doc.builderOpen && <div className="workspace-dock" key={doc.key} id={`panel-${builderKey(doc.key)}`}
          role="tabpanel" aria-labelledby={documentTabId(`tab-${builderKey(doc.key)}`)} hidden={activeBuilder?.key !== doc.key}>
          <Suspense fallback={<p className="side-note" role="status">Opening query builder…</p>}>
            <BuilderWorkspace target={doc.target} table={doc.table} active={activeBuilder?.key === doc.key}
              available={target?.sessionId === doc.target.sessionId && !doc.closing && !["Session lost", "Outcome unknown"].includes(doc.status)}
              onBack={() => showObject(doc.key)} onEditor={result => receiveBuilderEditor(doc, result)}
              onDirty={dirty => data.report(doc.key, "builderDirty", dirty)} />
          </Suspense></div>)}
        {queryTabs.map(tab => <Suspense key={tab.id} fallback={activeQuery === tab.id ? <p className="side-note" role="status">Opening SQL editor…</p> : null}>
          <SqlWorkspace openPlugins={()=>openUtility("export-plugins")} handoffId={queryHandoff.request?.open.editor.editorId===tab.id ? queryHandoff.request.id : undefined}
            handoffUnknown={!!tab.handoffUnknown} checkHandoff={()=>void checkHandoff(tab)} confirmHandoff={queryHandoff.confirm} initial={tab.initial} initialSql={tab.initialSql} preserveSource={tab.preserveSource} storage={tab.storage} name={tab.name} target={tab.target} closing={tab.closing} checkClosure={() => void checkClosure(tab)} available={!!target} checkConnection={refresh} visible={activeQuery === tab.id} catalog={target ? latest : null}
            layout={{ visible: layout.resultsOpen, preferred: layout.resultsHeight, height: resultsHeight, min: resultsMin, max: resultsMax,
              resize: resultsHeight => setLayout(prev => ({ ...prev, resultsHeight })) }} revealResults={revealResults} update={updateQuery} verify={() => void newQuery(true)} />
        </Suspense>)}</div>
        {showJobDock && <Suspense fallback={<p role="status">Opening export activity…</p>}><ExportDock store={jobs} canRetry={p => target?.sessionId === p.args.sessionId && objectTabs.some(t => t.table?.tabId === p.args.tabId)}/></Suspense>}
      </main>
      {externalActive ? <footer className="status-bar" aria-label="Assistant status">
        <span className="status-field"><Icon name="message"/>{assistantStatus
          ? `${assistantStatus.paired} paired ${assistantStatus.paired === 1 ? "assistant" : "assistants"}`
          : "Assistant status unavailable"}</span>
        {assistantStatus && <span className="session-status">{assistantStatus.pending + signInsWaiting
          ? `${assistantStatus.pending + signInsWaiting} awaiting review` : signIns.failed ? "Sign-in requests not checked" : "No requests pending"}</span>}
      </footer> : portableActive ? <footer className="status-bar" aria-label="Workspace status"><span className="status-field"><Icon name="workspace"/>{portable.view?.trusted ? "Reviewed workspace trusted" : "Inspection only"}</span>
        <span className="status-field"><Icon name="laptop"/>Local device</span><span className="session-status">{target ? catalogText(target.connectionName).text+" · Connected" : "Disconnected"}</span></footer> : fixtureActive && target ? <footer className="status-bar" aria-label="Session status">
        <span className="status-field"><Icon name="database"/>{catalogText(target.connectionName).text} · Revision {target.connectionRevision}</span>
        <span className="status-field session-status"><Icon name="laptop"/>Local SQLite fixture</span>
      </footer> : adminActive && adminTarget ? <footer className="status-bar" aria-label="Session status">
        <span className="status-field"><Icon name="laptop" />Local workspace</span>
        <span className="status-field session-status"><Icon name="database" />{catalogText(adminTarget.connectionName).text} · Revision {adminTarget.connectionRevision}</span>
      </footer> : backupActive ? <footer className="status-bar" aria-label="Session status">
        <span className="status-field"><Icon name="laptop"/>Local workspace</span>
        <span className="status-field session-status"><Icon name="database"/>PostgreSQL · Local utilities</span>
      </footer> : activeCustomerCompare ? <footer className="status-bar" aria-label="Session status">
        <span className="status-field"><Icon name="laptop"/>Local workspace</span>
        <span className="status-field session-status"><Icon name="database"/>Read-only · PostgreSQL and MySQL</span>
      </footer> : activeTransfer ? <footer className="status-bar" aria-label="Session status">
        <span className="status-field"><Icon name="laptop"/>Local workspace</span>
        <span className="status-field session-status"><Icon name="database"/>PostgreSQL → MySQL</span>
      </footer> : applyActive && apply ? <footer className="status-bar" aria-label="Session status">
        <span className="status-field"><Icon name="laptop"/>Local workspace</span>
        <span className="status-field session-status"><Icon name="database"/>Migration target · {apply.target.connectionName} · {apply.target.role}</span>
      </footer> : <SessionStatus context={context} pendingEditor={!!selectedQuery?.storage.deferred && !selectedQuery.storage.deferred.opened} editor={selectedQuery?.storage.deferred?.opened && selectedQuery.status.snapshot.editorId===selectedQuery.id ? selectedQuery.storage.deferred.opened : selectedQuery?.status.snapshot} data={explorerSelection} builder={!!activeBuilder} importing={!!activeImport} snapshot={schemaActive ? "Explorer" : (snapshotsActive || diagramActive || comparisonActive || planActive) ? "Saved metadata" : undefined} history={historyActive} drafts={draftsActive} />}
      {confirmBuilder && <CloseReview title="Close query builder?" action="Close query builder"
        body="Closing discards this builder draft. SQL tabs you already opened keep their own copy."
        dismiss={() => setConfirmBuilder(null)} apply={() => { const doc = objectTabs.find(t => t.key === confirmBuilder); if (doc) closeBuilder(doc, true); }} />}
      {data.confirm && <CloseReview title="Close Data tab?" action="Close Data tab"
        body={objectTabs.find(t => t.key === data.confirm)?.builderOpen
          ? "Closing discards unfinished cell edits, staged changes and the query builder draft. Open SQL tabs keep their own copy. An unconfirmed commit may already have reached PostgreSQL."
          : "Closing discards unfinished cell edits and staged changes. An unconfirmed commit may already have reached PostgreSQL."}
        dismiss={() => data.setConfirm(null)} apply={() => { if (data.confirm) void data.close(data.confirm, true); }} />}
      {confirm && <CloseReview title="Close SQL editor?" action="Close editor"
        body="Closing discards temporary text, unconfirmed edits and stored results. Your last confirmed device copy stays in Private drafts. PostgreSQL rolls back any open transaction when its session ends. A previously uncertain outcome still needs independent verification."
        dismiss={() => setConfirm(null)} apply={() => { setConfirm(null); void closeQuery(confirm, true); }} />}
      {paletteOpen && <CommandPalette commands={mergeCommands(commands, shared?.windowCommands)} dismiss={() => setPaletteOpen(false)} />}
      {exportSource && target?.sessionId === exportSource.target.sessionId && <Suspense fallback={null}>
        <ExportSetup source={exportSource} close={() => setExportSource(null)} start={jobs.start}/></Suspense>}
    </div>
  );
}
