import { ContextHelp } from "./context-help";
import { lazy, Suspense, useContext, useEffect, useRef, useState } from "react";
import {initializeAppearance} from "./appearance";
import { isTauri } from "@tauri-apps/api/core";
import { invoke } from "./native";
import { createRoot } from "react-dom/client";
import { createPortal } from "react-dom";
import { keySource, useWriteRecovery, type WriteRecovery } from "./grid-recovery";
import { keyFamily, signalReady, startPage, usePageFailure, useWorkbenchContext, type Target } from "./native";
import type { HeldDesigner } from "./use-designer-documents";
import {usePortableWorkspace} from "./use-portable-workspace";
import {ScheduleClose} from "./schedule-close";
import {UsageStatisticsPrompt} from "./usage-statistics";
import { WindowCloseReview } from "./window-close-review";
import { ConnectedHome } from "./workbench-home";
import { CloseReview, Workbench } from "./workbench";
import { profileApi, useProfileList } from "./profiles";
import { mysqlFamily } from "./mysql-profile";
import { isSqlServer } from "./sqlserver-native";
import type { SourceStatus } from "./mysql-catalog-data";
import { nativeMessage } from "./sql-native";
import { useExportJobs } from "./use-export-jobs";
import type { DuckdbSourceReceipt, DuckdbSourceKind } from "./duckdb-source-native";
import type { FileReceipt } from "./sqlite-file-native";
import { ConnectionShell, type PaneProps } from "./connection-shell";
import { useExplorerAction, WorkspacePresentation } from "./workspace-documents";
import { WorkbenchOpening } from "./brand";
import AiRequestNotices from "./ai-request-notices";
import "./workbench.css";

const ConnectionSheet=lazy(()=>import("./connection-sheet").then(m=>({default:m.ConnectionSheet})));
const SqliteWorkbench=lazy(()=>import("./sqlite-workbench").then(m=>({default:m.SqliteWorkbench})));
const ExportDetails=lazy(()=>import("./export-jobs").then(m=>({default:m.ExportDetails})));
const SqlServerWorkbench = lazy(() => import("./sqlserver-workbench"));
const AnalyticsWorkbench = lazy(() => import("./analytics-workspace"));
const DuckdbWorkbench = lazy(() => import("./duckdb-workbench"));
const MongoWorkbench = lazy(() => import("./mongo-workbench"));
const KeyWorkbench = lazy(() => import("./key-workbench"));
const MysqlWorkbench = lazy(() => import("./mysql-workbench"));

type Pane = Partial<PaneProps>;

function Desktop({ workspace, initial, report, request = null, profiles, prepareClose, connectionUpdate, finishRequest }: Pane) {
  const workbench = useWorkbenchContext(workspace ?? null, initial);
  useEffect(() => { if (connectionUpdate) workbench.accept(connectionUpdate); }, [connectionUpdate, workbench.accept]);
  useEffect(() => { report?.(workbench.context, workbench.checkCurrent); }, [report, workbench.context, workbench.checkCurrent]);
  const shared = useContext(WorkspacePresentation);
  const [analyticsLobby,setAnalyticsLobby]=useState(false);
  const [analyticsDocumentOpen,setAnalyticsDocumentOpen]=useState(true);
  const { context, refresh, checkCurrent } = workbench;
  useExplorerAction(action => {
    if (action.kind !== "analytics") return false;
    setAnalyticsLobby(true);
    setAnalyticsDocumentOpen(true);
    return true;
  });
  const lastMongo = useRef<{session: string; changed: boolean} | null>(null);
  const lastKey = useRef<Target | null>(null);
  useEffect(() => { signalReady(); }, []);
  const key = !shared && context.state === "connected" && context.target.environmentLaunched && keyFamily(context.target.engine) ? context.target : null;
  const receipts = useWriteRecovery(context.state === "connected" ? context.target
    : context.state === "unavailable" || context.state === "loading" ? undefined : null);
  if (key) { lastKey.current = key; lastMongo.current = null; }
  else if (context.state === "connected" || context.state === "disconnected" || context.state === "profile_closed" || context.state === "sqlite" || context.state === "sqlite_closed" || context.state === "duckdb" || context.state === "duckdb_closed") lastKey.current = null;
  if (context.state==="analytics" || (analyticsLobby && (context.state==="disconnected" || context.state==="profile_closed"))) {
    return <Suspense fallback={<div className="empty-workspace" role="status">Opening local analytics…</div>}>
      <AnalyticsWorkbench workspaceId={context.state==="analytics"?context.workspaceId:null} documentOpen={analyticsDocumentOpen}
        reopen={()=>setAnalyticsDocumentOpen(true)} opened={id=>{setAnalyticsLobby(true);setAnalyticsDocumentOpen(true);workbench.accept({state:"analytics",workspaceId:id});}}
        closed={()=>{setAnalyticsLobby(true);workbench.accept({state:"disconnected"});}}
        exit={()=>{
          if(context.state==="analytics")setAnalyticsDocumentOpen(false);
          else setAnalyticsLobby(false);
          shared?.dismiss();
        }}/>
    </Suspense>;
  }
  if (key) return <Suspense fallback={<div className="empty-workspace" role="status">Opening key browser…</div>}>
    <KeyWorkbench key={keySource(key)} recovery={receipts.keys}
      target={key} adopt={target => workbench.accept({ state: "connected", target })}/>
  </Suspense>;
  if (context.state === "unavailable" && (context.engine === "redis" || context.engine === "valkey" || !context.engine && lastKey.current)) {
    const family = context.engine === "redis" ? "Redis" : context.engine === "valkey" ? "Valkey" : keyFamily(lastKey.current!.engine);
    return <main className="empty-workspace" aria-label={family + " connection"}><h2>{family} connection unavailable</h2>
      <p role="status">{context.message ?? "The native workbench could not verify this connection."}</p><button className="text-action" onClick={refresh}>Try again</button></main>;
  }
  if (!shared && context.state === "connected" && context.target.engine === "MongoDB" && context.target.environmentLaunched) {
    const session = context.target.sessionId;
    if (lastMongo.current?.session !== session) lastMongo.current = { session, changed: lastMongo.current !== null };
    return <Suspense fallback={<div className="empty-workspace" role="status">Opening collections…</div>}>
      <MongoWorkbench recovery={receipts} key={session} target={context.target} checkCurrent={checkCurrent} sessionChanged={lastMongo.current.changed}/>
    </Suspense>;
  }
  if (context.state === "unavailable" && (context.engine === "mongodb" || lastMongo.current)) {
    return <main className="empty-workspace" aria-label="MongoDB connection">
      <h2>MongoDB connection unavailable</h2><p role="status">{context.message ?? "The workbench could not verify this session."}</p>
      <button className="text-action" onClick={refresh}>Try again</button>
    </main>;
  }
  if (context.state === "connected" || context.state === "disconnected" || context.state === "profile_closed" || context.state === "sqlite" || context.state === "sqlite_closed" || context.state === "duckdb" || context.state === "duckdb_closed") lastMongo.current = null;
  return <ProfileDesktop receipts={receipts} workbench={workbench} workspace={workspace} openAnalytics={()=>{setAnalyticsLobby(true);setAnalyticsDocumentOpen(true);}} request={request} finishRequest={finishRequest} sharedProfiles={profiles} prepareClose={prepareClose}/>;
}

function ProfileDesktop({ receipts,workbench,workspace,openAnalytics,request,finishRequest,sharedProfiles,prepareClose }: { receipts: WriteRecovery; workbench: ReturnType<typeof useWorkbenchContext>;openAnalytics:()=>void; sharedProfiles:Pane["profiles"] } & Pick<Pane,"workspace"|"request"|"prepareClose"|"finishRequest">) {
  const { context, refresh, checkCurrent, accept } = workbench;
  const soloProfiles = useProfileList(!sharedProfiles);
  const profiles = sharedProfiles ?? soloProfiles;
  const shared = useContext(WorkspacePresentation);
  const [keyBrowserOpen, setKeyBrowserOpen] = useState(false);
  useExplorerAction(action => {
    // Keep the request queued until the key workspace can perform the user's first read.
    if ((action.kind === "keys" || action.kind === "diagram" || action.kind === "key-object") && !keyBrowserOpen && context.state === "connected" && keyFamily(context.target.engine)) {
      setKeyBrowserOpen(true);
      return false;
    }
    return false;
  });
  const jobs = useExportJobs();
  const portable=usePortableWorkspace();
  const [sheet, setSheet] = useState<{ id: string | null; sqlite?: boolean; duckdb?: DuckdbSourceKind } | null>(null);
  const [sessionNotice, setSessionNotice] = useState("");
  const [disconnectReview, setDisconnectReview] = useState<{ resolve: (allow: boolean) => void } | null>(null);
  const editorRisk = useRef(false);
  const designerTab = useRef<HeldDesigner|null>(null);
  const administrationTab = useRef<{ target: Target; active: boolean } | null>(null);
  const flushDrafts = useRef<(() => Promise<void>) | null>(null);
  // Closing the connection saves private drafts as Disconnect does.
  useEffect(() => {
    if (!prepareClose) return;
    prepareClose(async () => { await flushDrafts.current?.(); });
    return () => prepareClose(null);
  }, [prepareClose]);
  const disconnecting = useRef(false);
  const currentTarget = useRef<Target | null>(null);
  const lastFile = useRef<FileReceipt | null>(null);
  if (context.state === "sqlite" || context.state === "sqlite_closed") lastFile.current = context.receipt;
  else if (context.state !== "unavailable" && context.state !== "loading") lastFile.current = null;
  const file = lastFile.current;
  const lastDuck = useRef<DuckdbSourceReceipt | null>(null);
  if (context.state === "duckdb" || context.state === "duckdb_closed") lastDuck.current = context.receipt;
  else if (context.state !== "unavailable" && context.state !== "loading") lastDuck.current = null;
  const duck = lastDuck.current;
  const browsedMysql = useRef<Target | null>(null);
  currentTarget.current = context.state === "connected" ? context.target : null;
  async function disconnect(target: Target) {
    if (disconnecting.current) return false;
    disconnecting.current = true;
    try {
      await flushDrafts.current?.();
      if (editorRisk.current && !await new Promise<boolean>(resolve => setDisconnectReview({ resolve }))) return false;
      if (currentTarget.current?.sessionId !== target.sessionId) return false;
      try {
        await profileApi.disconnect(target.connectionId, target.sessionId);
        if (browsedMysql.current?.sessionId === target.sessionId) browsedMysql.current = null;
      }
      catch (reason) {
        const message = nativeMessage(reason, "Native shutdown could not be confirmed. Verify outstanding work before retrying.");
        setSessionNotice(`${target.connectionName} · ${target.sessionId} · ${message}`);
        throw message;
      } finally { await Promise.all([checkCurrent(), profiles.reload()]); }
      return true;
    } finally { disconnecting.current = false; }
  }
  function finishDisconnect(allow: boolean) { disconnectReview?.resolve(allow); setDisconnectReview(null); }
  useEffect(() => {
    if (context.state === "profile_closed") void profiles.reload();
  }, [context.state, profiles.reload]);
  const lastConfirmedKey = useRef<string | null>(null);
  const currentKey = context.state === "connected" ? JSON.stringify([
    context.target.connectionId, context.target.connectionRevision, context.target.sessionId, context.target.schema,
  ]) : null;
  if (currentKey || context.state === "profile_closed" || context.state === "disconnected") lastConfirmedKey.current = currentKey;
  // Keep the in-memory query documents during a status transport failure.
  // A confirmed generation change unmounts the old workbench and its sessions.
  const key = currentKey ?? lastConfirmedKey.current ?? context.state;
  const explorerProfiles = sharedProfiles ?? { ...profiles, open: (id: string | null) => setSheet({ id }) };
  const requested = request?.serial;
  useEffect(() => {
    if (request) setSheet({ id: request.profile, sqlite: request.file === "sqlite",
      duckdb: request.file === "sqlite" ? undefined : request.file });
  }, [requested]);
  const mongo = context.state === "connected" && context.target.engine === "MongoDB" ? context.target : null;
  const keys = context.state === "connected" && keyFamily(context.target.engine) ? context.target : null;
  const connectedMysql = context.state === "connected" && (context.target.mysqlIdentity || mysqlFamily(context.target.engine)) ? context.target : null;
  const savedSqlServer = useRef<Target | null>(null);
  if (context.state === "connected") savedSqlServer.current = isSqlServer(context.target.engine) ? context.target : null;
  else if (context.state !== "loading" && context.state !== "unavailable") savedSqlServer.current = null;
  const sqlServer = savedSqlServer.current;
  if (context.state === "connected" && browsedMysql.current && (!connectedMysql
    || connectedMysql.sessionId !== browsedMysql.current.sessionId || connectedMysql.connectionId !== browsedMysql.current.connectionId
    || connectedMysql.connectionRevision !== browsedMysql.current.connectionRevision || connectedMysql.database !== browsedMysql.current.database)) browsedMysql.current = null;
  if (file || duck) browsedMysql.current = null;
  const mysql = connectedMysql ?? browsedMysql.current;
  const mysqlStatus: SourceStatus = connectedMysql ? "active" : context.state === "profile_closed" && context.changed ? "revised"
    : context.state === "profile_closed" || context.state === "disconnected" ? "closed" : "unconfirmed";
  const profileSheet = sheet && <Suspense fallback={<p role="status">Opening connection profile…</p>}><ConnectionSheet profileId={sheet.id} startEngine={request?.engine} initialMessage={request?.message} startSqlite={sheet.sqlite} startDuckdb={sheet.duckdb} context={context} close={() => {
    setSheet(null);
    if (request) finishRequest?.(request.serial);
  }} accept={next => {
    accept(next);
    // A new source belongs in Explorer. Never steal focus from an open document.
    if (shared && (next.state === "sqlite" || next.state === "duckdb" || next.state === "connected")) {
      const keepDocument = !!shared.tabHost?.querySelector('[role="tab"][aria-selected="true"]');
      const session = next.state === "connected" ? next.target.sessionId : next.receipt.sessionId;
      if (shared.connected) shared.connected(session, keepDocument);
      else if (!keepDocument) shared.activate();
    }
  }} disconnect={disconnect}
    reload={async () => { await Promise.all([profiles.reload(), checkCurrent()]); }} /></Suspense>;
  return <>
    {duck ? <Suspense fallback={<div className="empty-workspace" role="status">Opening local source…</div>}>
      <DuckdbWorkbench key={duck.sessionId} receipt={duck} confirmed={context.state === "duckdb"} accept={accept}
        retired={context.state === "duckdb_closed" ? context.error : null} reselect={() => setSheet({ id: null, duckdb: duck.kind })}/>
    </Suspense> : sqlServer ? <Suspense fallback={<div className="empty-workspace" role="status">Opening SQL Server…</div>}>
      <SqlServerWorkbench key={sqlServer.sessionId} saved={{workspace,target:sqlServer}} editorRisk={editorRisk}/>
    </Suspense> : file ? <Suspense fallback={<div className="empty-workspace" role="status">Opening SQLite…</div>}><SqliteWorkbench key={file.sessionId} receipt={file} retired={context.state === "sqlite_closed" ? context.error : null}
      confirmed={context.state === "sqlite"} profiles={explorerProfiles} accept={accept} checkCurrent={checkCurrent}
      reselect={() => setSheet({ id: null, sqlite: true })}/></Suspense> : mysql ? <Suspense fallback={<div className="empty-workspace" role="status">Opening database connection…</div>}>
      <MysqlWorkbench key={JSON.stringify([mysql.connectionId,mysql.connectionRevision,mysql.database,mysql.sessionId])}
        target={mysql} profiles={explorerProfiles} editorRisk={editorRisk} status={mysqlStatus} checkCurrent={checkCurrent} onBrowse={() => { browsedMysql.current = mysql; }}/>
    </Suspense> : keys && (!shared || keyBrowserOpen) ? <Suspense fallback={<div className="empty-workspace" role="status">Opening key browser…</div>}>
      <KeyWorkbench key={keySource(keys)} recovery={receipts.keys}
        target={keys} adopt={target => accept({ state: "connected", target })} profiles={explorerProfiles}
        checkCurrent={checkCurrent} dismiss={() => { setKeyBrowserOpen(false); shared?.dismiss(); }} />
    </Suspense> : (keys && shared) ? <ConnectedHome connection={{
      name: keys.connectionName, database: keys.database, engine: keys.engine, environment: keys.environment, icon: "keys",
      browse: () => shared.openKeys?.(keys.sessionId),
    }}/> : mongo ? <Suspense fallback={<div className="empty-workspace" role="status">Opening collections…</div>}>
      <MongoWorkbench recovery={receipts} key={key} target={mongo} checkCurrent={checkCurrent} profiles={explorerProfiles} />
    </Suspense> : <Workbench key={key} portable={portable} acceptTarget={target=>accept({state:"connected",target})} context={context} refresh={refresh} checkCurrent={checkCurrent} jobs={jobs}
      profiles={explorerProfiles} administrationTab={administrationTab} designerTab={designerTab} openAnalytics={openAnalytics} disconnect={disconnect} editorRisk={editorRisk} flushDrafts={flushDrafts}
      sessionNotice={sessionNotice} setSessionNotice={setSessionNotice} />}
    {jobs.detailsId && <Suspense fallback={<p role="status">Opening export details…</p>}><ExportDetails store={jobs}/></Suspense>}
    {shared ? createPortal(profileSheet, document.body) : profileSheet}
    {disconnectReview && createPortal(<CloseReview title="Disconnect this session?" action="Disconnect"
      body={mysql || sqlServer ? "Disconnecting closes this profile’s query and Table Data sessions. Unsent SQL, stored results and staged edits will be discarded. An open transaction may roll back. Verify changes whose acknowledgements are unavailable." :
        "Disconnecting closes this target’s tabs and discards temporary text, unconfirmed edits, staged changes and results. Confirmed private drafts stay on this device. PostgreSQL rolls back open transactions when those sessions end."}
      dismiss={() => finishDisconnect(false)} apply={() => finishDisconnect(true)} />, document.body)}
  </>;
}

function LaunchSurface(){
  const [sqlServer,setSqlServer]=useState<boolean|null>(()=>isTauri()?null:false);
  useEffect(()=>{let active=true;if(isTauri())void invoke<boolean>("sqlserver_launcher").then(value=>{if(active)setSqlServer(value===true);},()=>{if(active)setSqlServer(false);});
    return ()=>{active=false;};},[]);
  if(sqlServer===null)return <WorkbenchOpening/>;
  return sqlServer ? <Suspense fallback={<WorkbenchOpening message="Opening SQL Server workbench…"/>}><SqlServerWorkbench/></Suspense>
    : <ConnectionShell single={<Desktop/>} pane={props => <Desktop {...props}/>}/>;
}
/** The window shows nothing that could send a command once its page cannot be confirmed. */
function PageStart({ children }: { children: React.ReactNode }) {
  const failure = usePageFailure();
  if (!failure) return children;
  return <main className="empty-workspace" aria-label="Window start">
    <h2>This window could not start</h2>
    <p role="alert">{failure}</p>
    <p>Reload the window to try again. Open connections stay open.</p>
    <button className="text-action" onClick={() => window.location.reload()}>Reload window</button>
  </main>;
}
initializeAppearance();
if (isTauri()) startPage().catch(() => {});
const container = document.getElementById("root");
if (!container) throw new Error("Missing desktop root element");
createRoot(container).render(<PageStart><LaunchSurface/><WindowCloseReview/><ScheduleClose/><AiRequestNotices/><UsageStatisticsPrompt/><ContextHelp/></PageStart>);
