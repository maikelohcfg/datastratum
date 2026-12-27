import { ConnectedHome } from "./workbench-home";
import { mergeCommands, useLocalNavigation } from "./workbench-navigation";
import { localObject } from "./explorer-identity";
import { useWindowWork } from "./window-work";
import {CommandButton,shortcutAria,shortcutText,useWorkbenchShortcuts} from "./workbench-shortcuts";
import { lazy, Suspense, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import { WorkspaceKey } from "./native";
import type { DiagramObjectRef, DuckdbDataPage, DuckdbSourceError, DuckdbSourceReceipt, WorkbenchContext } from "../../../packages/contracts/src/index";
import { SideHeading } from "./catalog";
import { catalogText } from "./catalog-identifier";
import {observeDuckdbEditorErrors} from "./duckdb-editor-native";
import { DuckdbPreview } from "./duckdb-preview";
import { checkedDuckdbData, duckdbDataCommand, DuckdbTableData } from "./duckdb-table-data";
import { duckdbDataRelations, duckdbSource, sameSource, sourceLabel, sourceProblem } from "./duckdb-source-native";
import { Icon } from "./icons";
import {CommandPalette} from "./layout";
import {DocumentTabs,useActiveExplorerObject,useExplorerAction,useRevealExplorerObject,WorkspacePresentation, useDocumentTabId } from "./workspace-documents";
import {CloseReview} from "./workbench";
import {useDuckdbQueryTabs} from "./use-duckdb-query-tabs";
import {liveDiagram} from "./live-diagram-native";
import "./sqlite-query-shell.css";
import {SlowReadNotice} from "./table-data-controls";
import {useSlowRead} from "./table-slow-read";
const DuckdbSqlWorkspace=lazy(()=>import("./duckdb-sql-workspace"));
const LiveDiagramWorkspace=lazy(()=>import("./live-diagram-workspace"));
import "./duckdb-source.css";

export default function DuckdbWorkbench({ receipt, confirmed, retired, accept, reselect }: {
  receipt: DuckdbSourceReceipt; confirmed: boolean; retired: DuckdbSourceError | null;
  accept: (next: WorkbenchContext) => void; reselect: () => void;
}) {
  const documentTabId = useDocumentTabId();
  const workspace = useContext(WorkspaceKey);
  const shared = useContext(WorkspacePresentation);
  const [receiptOpen, setReceiptOpen] = useState(!shared);
  const [receiptDismissed, setReceiptDismissed] = useState(false);
  const [diagramOpen, setDiagramOpen] = useState(false);
  const [side, setSide] = useState(() => !window.matchMedia("(max-width:680px)").matches);
  const [checking, setChecking] = useState(false);
  const [unconfirmed, setUnconfirmed] = useState(false);
  const [closing, setClosing] = useState(false);
  const [message, setMessage] = useState("");
  const heading = useRef<HTMLHeadingElement>(null);
  const mounted = useRef(true);
  const working = useRef(false);
  const checkGeneration = useRef(0);
  const database = receipt.kind === "database";
  const access = database ? receipt.writable ? "Read and write database" : "Read-only database" : "Read-only source file";
  const fileName = shared?.target ?? receipt.name;
  const title = catalogText(fileName).text;
  const live = confirmed && !retired && !unconfirmed;
  const [chosen,choose]=useState(receipt.tables[0]?.tableId??"");
  const [disconnectReview,setDisconnectReview]=useState(false);
  const [palette,setPalette]=useState(false);
  const [dataDocs,setDataDocs]=useState<DuckdbDataPage[]>([]);
  const [dataEditing,setDataEditing]=useState<Record<string,{atRisk:boolean;working:boolean}>>({});
  const updateDataEditing=useCallback((id:string,atRisk:boolean,working:boolean)=>{
    setDataEditing(current=>current[id]?.atRisk===atRisk && current[id]?.working===working
      ? current : {...current,[id]:{atRisk,working}});
  },[]);
  const dataWorking=dataDocs.some(doc=>dataEditing[doc.dataId]?.working);
  const dataAtRisk=dataDocs.some(doc=>doc.batch.changes.length || dataEditing[doc.dataId]?.atRisk);
  const [dataCloseReview,setDataCloseReview]=useState<DuckdbDataPage|null>(null);
  const [dataPending,setDataPending]=useState(false),[dataProblem,setDataProblem]=useState("");
  const dataGate=useRef(false),dataOpening=useRef<{id:string;tableId:string|null}|null>(null);
  const dataTabs=useRef(dataDocs);dataTabs.current=dataDocs;
  useLayoutEffect(()=>()=>{for(const doc of dataTabs.current) void duckdbDataCommand(receipt.sessionId,doc.dataId,{kind:"close"},workspace).catch(()=>{});},
    [receipt.sessionId,workspace]);
  const tableId=database?(receipt.tables.find(t=>t.tableId===chosen)?.tableId??receipt.tables[0]?.tableId??null):null;
  const queries=useDuckdbQueryTabs(receipt,tableId,live&&!closing,!!retired);
  useWindowWork(queries.docs.some(tab => tab.dirty || tab.busy) || dataAtRisk || dataWorking);
  const panel=queries.panel==="connection" && receiptDismissed ? "none" : queries.panel;
  const canOpen=live&&!receipt.writable&&!checking&&!closing&&!queries.opening&&!queries.closing&&(!database||!!tableId);
  useLayoutEffect(() => {
    mounted.current = true; heading.current?.focus({ preventScroll: true });
    const compact = window.matchMedia("(max-width:680px)");
    function resize() { setSide(!compact.matches); }
    compact.addEventListener("change", resize);
    return () => { mounted.current = false; checkGeneration.current++; compact.removeEventListener("change", resize); };
  }, []);

  const verify = useCallback(async (silent:boolean) => {
    if (working.current || retired || !mounted.current) return;
    const issued = ++checkGeneration.current;
    if(!silent)setChecking(true);
    try {
      let result: WorkbenchContext;
      try {
        result = await duckdbSource.status(receipt.sessionId);
        if ((result.state !== "duckdb" && result.state !== "duckdb_closed") || result.receipt.sessionId !== receipt.sessionId) {
          throw new Error("The source session changed.");
        }
      } catch {
        if (!mounted.current || issued !== checkGeneration.current) return;
        result = await duckdbSource.read(workspace);
      }
      if (!mounted.current || issued !== checkGeneration.current) return;
      if ((result.state === "duckdb" || result.state === "duckdb_closed") && result.receipt.sessionId === receipt.sessionId
          && (!sameSource(result.receipt, receipt, receipt.requestId) || !!result.receipt.writable !== !!receipt.writable)) { setUnconfirmed(true); return; }
      if(silent && result.state==="duckdb" && result.receipt.sessionId===receipt.sessionId) return;
      setUnconfirmed(false); accept(result);
    } catch { if (mounted.current && issued === checkGeneration.current) setUnconfirmed(true); }
    finally { if (mounted.current && issued === checkGeneration.current) setChecking(false); }
  }, [receipt, retired, accept]);
  const check=useCallback(()=>verify(false),[verify]);
  useEffect(()=>{
    if(!live)return;
    let timer=0;
    const revoke=observeDuckdbEditorErrors(receipt.sessionId,()=>{
      if(!timer)timer=window.setTimeout(()=>{timer=0;void verify(true);},0);
    });
    return ()=>{revoke();window.clearTimeout(timer);};
  },[live,receipt.sessionId,verify]);
  useEffect(() => {
    if (!live) return;
    function visible() { if (document.visibilityState === "visible") void check(); }
    window.addEventListener("focus", visible); document.addEventListener("visibilitychange", visible);
    const interval = window.setInterval(visible, 30_000);
    return () => {
      window.removeEventListener("focus", visible); document.removeEventListener("visibilitychange", visible);
      window.clearInterval(interval);
    };
  }, [check,live]);
  async function disconnect() {
    if (!live || working.current || dataWorking) return;
    working.current = true; checkGeneration.current++; setClosing(true); setMessage(""); setChecking(false);
    try {
      let next: WorkbenchContext;
      try { next = await duckdbSource.disconnect(receipt.sessionId); }
      catch { next = await duckdbSource.read(workspace); }
      if (!mounted.current) return;
      if (next.state === "duckdb" && next.receipt.sessionId === receipt.sessionId) setMessage("The source session is still open.");
      else accept(next);
    } catch { if (mounted.current) setUnconfirmed(true); }
    finally { working.current = false; if (mounted.current) setClosing(false); }
  }
  function focusReceipt() {
    setReceiptOpen(true);
    setReceiptDismissed(false);
    if (window.matchMedia("(max-width:680px)").matches) setSide(false);
    queries.show("connection");
    requestAnimationFrame(()=>heading.current?.focus());
  }
  function closeReceipt() {
    setReceiptOpen(false);setReceiptDismissed(true);
    if(panel!=="connection")return;
    const fallback=dataDocs.at(-1)?.dataId ?? queries.docs.at(-1)?.initial.editorId;
    if(fallback){queries.show(fallback);return;}
    queries.show("none");shared?.dismiss();
  }
  function visit(id:string) {
    if(window.matchMedia("(max-width:680px)").matches)setSide(false);
    if(id==="connection") focusReceipt();else queries.show(id);
  }
  function openDiagram() {
    if (!live && !diagramOpen) return;
    setDiagramOpen(true);
    visit("diagram");
  }
  function closeDiagram() {
    setDiagramOpen(false);
    if (panel !== "diagram") return;
    const next = queries.docs.at(-1)?.initial.editorId ?? (receiptOpen ? "connection" : "none");
    visit(next);
    if (next === "none") shared?.dismiss();
  }
  function newQuery() {
    if(!canOpen)return;
    if(window.matchMedia("(max-width:680px)").matches)setSide(false);
    void queries.open();
  }
  function relationName(id:string|null) {
    const relation=relations.find(table=>table.tableId===id);
    return relation ? catalogText(relation.schema).text+"."+catalogText(relation.name).text : title;
  }
  const relations=duckdbDataRelations(receipt);
  const [diagramFocus, setDiagramFocus] = useState<{ object: DiagramObjectRef; request: number }>();
  const diagramRequest = useRef(0);
  const revealExplorer = useRevealExplorerObject();
  const objectIdentity = (id: string | null) => {
    const relation = relations.find(table => table.tableId === id);
    return relation ? localObject("duckdb", receipt.sessionId, receipt.databaseName, relation.schema, relation.name)
      : !database ? localObject("duckdb", receipt.sessionId, receipt.databaseName, "", receipt.name, "file") : null;
  };
  const activeData = dataDocs.find(doc => doc.dataId === panel);
  useActiveExplorerObject(live && activeData ? objectIdentity(activeData.tableId) : null);
  const openRead=useSlowRead(cause=>{if(mounted.current)setDataProblem(sourceProblem(cause,receipt.kind).message);});
  async function browseData(id=tableId) {
    if(!live || closing || dataGate.current || (database && !relations.some(table=>table.tableId===id)))return;
    const found=dataDocs.find(doc=>doc.tableId===id);
    if(found){visit(found.dataId);return;}
    const key=dataOpening.current?.tableId===id ? dataOpening.current.id : crypto.randomUUID();
    dataOpening.current={id:key,tableId:id};
    setDataPending(true);setDataProblem("");dataGate.current=true;
    try {
      // The first page and a small table's count have no deadline; past 5 s the person can keep waiting or cancel.
      const opened=await openRead.run("Opening table data",token=>duckdbDataCommand(receipt.sessionId,key,{kind:"cancel",token},workspace),
        token=>duckdbDataCommand(receipt.sessionId,key,{kind:"open",tableId:id,token},workspace));
      const result=checkedDuckdbData(opened,receipt.sessionId,key,id);
      if(!mounted.current){await duckdbDataCommand(receipt.sessionId,key,{kind:"close"},workspace);return;}
      dataOpening.current=null;
      setDataDocs(old=>[...old,result]);visit(result.dataId);
    }catch(cause){
      if(mounted.current)setDataProblem(cause instanceof Error?cause.message:sourceProblem(cause,receipt.kind).message);
    }finally{
      dataGate.current=false;if(mounted.current)setDataPending(false);
    }
  }
  async function closeData(doc:DuckdbDataPage) {
    if(dataGate.current || dataEditing[doc.dataId]?.working)return;
    dataGate.current=true;setDataPending(true);setDataProblem("");
    try {
      if(!retired)await duckdbDataCommand(receipt.sessionId,doc.dataId,{kind:"close"},workspace);
      if(!mounted.current)return;
      setDataDocs(old=>old.filter(item=>item.dataId!==doc.dataId));
      setDataEditing(current=>Object.fromEntries(Object.entries(current).filter(([id])=>id!==doc.dataId)));
      if(panel===doc.dataId){
        const fallback=dataDocs.filter(item=>item.dataId!==doc.dataId).at(-1)?.dataId ?? queries.docs.at(-1)?.initial.editorId;
        if(fallback)visit(fallback);
        else if(receiptOpen)focusReceipt();
        else {queries.show("none");shared?.dismiss();}
      }
    }catch(cause){
      if(mounted.current)setDataProblem(sourceProblem(cause,receipt.kind).message);
    }finally{
      dataGate.current=false;if(mounted.current)setDataPending(false);
    }
  }
  const keys=useWorkbenchShortcuts({palette:()=>setPalette(open=>!open),side:()=>shared ? shared.toggleExplorer() : setSide(open=>!open)});
  const problem = retired && sourceProblem(retired,receipt.kind);
  const status = retired ? "Session ended" : live ? "Connected" : "Session unconfirmed";
  useExplorerAction(action => {
    if (action.kind === "query" && action.sessionId !== receipt.sessionId) return true;
    if (action.kind === "receipt") { focusReceipt(); return true; }
    if (action.kind === "diagram" && live) { openDiagram(); return true; }
    if (action.kind === "diagram-object" && live) {
      setDiagramFocus({ object: action.object, request: ++diagramRequest.current }); openDiagram(); return true;
    }
    if (action.kind === "query" && canOpen) { newQuery(); return true; }
    if (action.kind === "duck-data" && live) { void browseData(action.tableId); return true; }
    return false;
  });
  const localNav = useLocalNavigation(!shared, side, setSide, { label: title, newSql: canOpen ? newQuery : undefined, palette: () => setPalette(true), unavailable: "Open a read-only DuckDB database or Parquet source to use SQL." });
  return <div ref={localNav.root} className="workbench sqlite-shell duck-shell"
    data-guide={panel === "diagram" ? "diagram" : activeData ? "duckTable" : queries.docs.some(d => d.initial.editorId === panel) ? "duckSql" : database ? "duckdb" : "parquet"} data-side={side} data-shared-explorer={!!shared}>
    {localNav.rail}
    <header className="top-bar"><strong className="wordmark">DataStratum</strong><span className="divider"/>
      <span className="workspace-name"><Icon name="workspace"/>Local workspace</span><div className="header-actions">
      <CommandButton shortcut={keys.palette} expanded={palette} open={() => setPalette(true)}/>
      <button className="icon-button" aria-label="Toggle side panel" aria-keyshortcuts={shortcutAria(keys.side)} aria-pressed={shared?.explorerOpen ?? side} onClick={() => shared ? shared.toggleExplorer() : setSide(old => !old)}><Icon name="side"/></button></div></header>
    <aside className="side-panel" id="duck-explorer" hidden={!side} aria-label="Workspace navigation">{localNav.panel || <>
      <SideHeading name="Explorer"><button className="icon-button" aria-label="New connection" disabled><Icon name="plus"/></button></SideHeading>
      <h2 className="side-section">Connections</h2><div className="duck-tree"><Icon name={database ? "database" : "table"}/><b>{title}</b></div>
      <div className="branch-children"><button className="tree-item" aria-current={queries.panel==="connection"?"page":undefined} onClick={focusReceipt}><Icon name="plug"/>Connection</button>
        <button className="tree-item" aria-current={panel === "diagram" ? "page" : undefined} disabled={!live && !diagramOpen} onClick={openDiagram}><Icon name="schema"/>{database?"Database diagram":"File diagram"}</button>
        {receipt.kind==="parquet" ? <button className="tree-item" disabled={!live || dataPending} onClick={()=>void browseData(null)}><Icon name="table"/>Browse data</button>
          : relations.map(table=><button className="tree-item" key={table.tableId} disabled={!live || dataPending}
            onClick={()=>void browseData(table.tableId)}><Icon name="table"/>{relationName(table.tableId)}</button>)}
        <button className="tree-item" aria-label="New query from Explorer" disabled={!canOpen} onClick={newQuery}><Icon name="code"/>New query</button></div>
    </>}</aside>
    <main className="workspace-main" aria-label="DuckDB workspace">{localNav.notice}<DocumentTabs label="Documents" explorerObjects={new Map(dataDocs.flatMap(doc => {
      const object = objectIdentity(doc.tableId);
      return object ? [["duck-data-tab-" + doc.dataId, object]] : [];
    }))}>
      {receiptOpen && <span className="sqlite-query-tab"><button id="duck-tab" role="tab" aria-selected={panel==="connection"} tabIndex={panel==="connection"?0:-1} aria-controls="duck-document" className="editor-tab" onClick={focusReceipt}><Icon name="plug"/>Connection</button>
        <button className="icon-button" data-keep-workspace aria-label="Close connection details" onClick={closeReceipt}><Icon name="close"/></button></span>}
      {diagramOpen && <span className="sqlite-query-tab"><button id="duck-diagram-tab" role="tab" aria-selected={panel === "diagram"} tabIndex={panel === "diagram" ? 0 : -1} aria-controls="duck-diagram" className="editor-tab" onClick={openDiagram}
        onKeyDown={event => { if (event.key === "Delete") { event.preventDefault(); closeDiagram(); } }}><Icon name="schema"/>{database?"Database diagram":"File diagram"}</button>
        <button className="icon-button" data-keep-workspace aria-label={database?"Close database diagram":"Close file diagram"} onClick={closeDiagram}><Icon name="close"/></button></span>}
      {queries.docs.map(doc=><span key={doc.initial.editorId} className="sqlite-query-tab">
        <button className="editor-tab" role="tab" id={"duckdb-tab-"+doc.initial.editorId} data-sql-editor={doc.name} aria-label={doc.name} aria-controls={"duckdb-query-"+doc.initial.editorId}
          aria-selected={queries.panel===doc.initial.editorId} tabIndex={queries.panel===doc.initial.editorId?0:-1} onClick={()=>visit(doc.initial.editorId)}><Icon name="code"/>{doc.name}</button>
        <button className="icon-button" aria-label={"Close "+doc.name} disabled={!!queries.closing||closing} onClick={()=>queries.askClose(doc)}><Icon name="close"/></button></span>)}
      {dataDocs.map(doc=><span key={doc.dataId} className="sqlite-query-tab">
        <button className="editor-tab" role="tab" id={"duck-data-tab-"+doc.dataId} aria-controls={"duck-data-"+doc.dataId}
          aria-selected={panel===doc.dataId} tabIndex={panel===doc.dataId?0:-1} onClick={()=>visit(doc.dataId)}><Icon name="table"/>Table Data · {relationName(doc.tableId)}</button>
        <button className="icon-button" aria-label={"Close Table Data · "+relationName(doc.tableId)} disabled={dataPending||closing||dataEditing[doc.dataId]?.working}
          onClick={()=>{if(doc.batch.changes.length || dataEditing[doc.dataId]?.atRisk)setDataCloseReview(doc);else void closeData(doc);}}><Icon name="close"/></button>
      </span>)}
      {queries.docs.length>0 && <button className="sqlite-new-tab" aria-label="New query tab" disabled={!canOpen} onClick={newQuery}><Icon name="plus"/></button>}</DocumentTabs>
      {(queries.opening||queries.error) && <p className="sqlite-query-notice" role="status">{queries.error||"Opening query session…"}</p>}
      {openRead.slow ? <SlowReadNotice read={openRead.slow}/>
        : (dataPending||dataProblem) && <p className="sqlite-query-notice" role="status">{dataProblem||"Opening table data…"}</p>}
      {panel==="none" && (live ? <ConnectedHome connection={{
        name: title, database: receipt.databaseName, engine: "DuckDB", environment: "Local file",
        icon: database ? "database" : "file", browse: database && shared?.browse ? () => shared.browse?.(receipt.sessionId) : () => void browseData(),
        newSql: canOpen ? newQuery : undefined, transfer: shared ? () => shared.openMovement("copy", receipt.sessionId) : undefined,
      }}/> : <div className="window-workspace-empty"><Icon name="workspace"/><h2>Session unavailable</h2></div>)}
      <div hidden={panel!=="connection"} id="duck-document" className="sqlite-document" role="tabpanel" aria-labelledby={documentTabId("duck-tab")}>
        <section className="duck-receipt" aria-label="DuckDB connection receipt">
          <header className="duck-head"><span className="duck-badge"><Icon name={database ? "database" : "table"}/></span>
            <div><small>DuckDB · {sourceLabel[receipt.kind]}</small><h1 ref={heading} tabIndex={-1}>{title}</h1></div>
            {retired ? <button className="duck-button primary" onClick={reselect}>Choose file again</button> :
              live ? <button className="duck-button" disabled={closing || dataWorking} onClick={()=>queries.docs.length||queries.opening||dataAtRisk?setDisconnectReview(true):void disconnect()}>Disconnect</button> :
                <button className="duck-button" disabled={checking} onClick={check}>Check source session</button>}
          </header>
          {problem && <div className="sqlite-issue" role="alert"><strong>{problem.title}</strong><p>{problem.message}</p>{problem.nativeType && <code>{problem.nativeType}</code>}</div>}
          {message && <p className="duck-meta" role="status">{message}</p>}
          <div className="duck-band" role="group" aria-label={access}><b><i aria-hidden="true" data-live={live}/>{live ? database ? "User database" : "In-memory analytics" : status}</b><span>{access}</span></div>
          <dl className="duck-facts">
            <div><dt>Selected file</dt><dd className="duck-path">{catalogText(receipt.path).text}</dd></div>
            <div><dt>Database</dt><dd>{catalogText(receipt.databaseName).text} <span>· {database ? "Opened from file" : "Temporary workspace"}</span></dd></div>
            <div><dt>File access</dt><dd>{database ? receipt.writable?"Read and write · selected database":"Selected database only" : "Selected Parquet file only"}</dd></div>
            <div><dt>Session lifetime</dt><dd>{database ? "Disconnect closes the database connection." : "Disconnect discards the in-memory workspace."}</dd></div>
            <div><dt>Session</dt><dd className="duck-path">{receipt.sessionId} <span>· DuckDB {receipt.duckdbVersion}</span></dd></div>
          </dl>
          {receipt.writable && <p className="duck-meta">Open this file read-only to use the SQL editor. An open editor’s reader lock blocks reviewed writes.</p>}
          {receipt.dataTablesLimited && <p className="duck-meta">The Table Data catalog reached its metadata limit.</p>}
          {live && !closing && (panel==="connection" || !shared || receiptOpen || receiptDismissed) && <DuckdbPreview receipt={receipt} checking={checking} check={check} tableId={tableId}
            choose={id=>{queries.invalidate();choose(id);}} newQuery={newQuery} canOpen={!!canOpen} browseData={()=>void browseData()}/>}
        </section>
      </div>
      {diagramOpen && <div className="live-diagram-panel" id="duck-diagram" role="tabpanel" aria-labelledby={documentTabId("duck-diagram-tab")} hidden={panel !== "diagram"}>
        <Suspense fallback={<p role="status">Opening database diagram…</p>}><LiveDiagramWorkspace serverSearch visible={panel === "diagram"}
          focusObject={diagramFocus} layoutSource={database && receipt.path ? {filePath: receipt.path} : undefined}
          catalogKind={database ? "table" : "file"}
          revealObject={database && revealExplorer ? object => revealExplorer(localObject("duckdb", receipt.sessionId, receipt.databaseName, object.schema, object.name)) : undefined}
          openData={database ? object => {
            const relation = relations.find(table => table.schema === object.schema && table.name === object.name);
            if (relation) void browseData(relation.tableId); else setDataProblem("This table is unavailable in the data catalog.");
          } : undefined}
          available={live} load={page => liveDiagram({ engine: "duckdb", sessionId: receipt.sessionId }, page)}
          schemaSource={database && receipt.writable ? {engine:"duckdb",sessionId:receipt.sessionId} : undefined}/></Suspense>
      </div>}
      {queries.docs.map(doc=><Suspense key={doc.initial.editorId} fallback={queries.panel===doc.initial.editorId?<p role="status">Opening SQL editor…</p>:null}>
        <DuckdbSqlWorkspace initial={doc.initial} sourceName={fileName} available={live&&!closing} checking={checking} retired={!!retired}
          visible={queries.panel===doc.initial.editorId} closing={closing||queries.closing===doc.initial.editorId} name={doc.name} update={queries.update}
          openReceipt={focusReceipt} check={check}/></Suspense>)}
      {dataDocs.map(doc=>{
        const relation=relations.find(table=>table.tableId===doc.tableId);
        const object = objectIdentity(doc.tableId);
        return <DuckdbTableData revealInExplorer={revealExplorer && object ? () => revealExplorer(object) : undefined} key={doc.dataId} initial={doc} receipt={receipt} name={relation?.name ?? title} schema={relation?.schema}
          visible={panel===doc.dataId} available={live&&!closing} check={check} editState={updateDataEditing}
          update={next=>setDataDocs(old=>old.map(item=>item.dataId===next.dataId?next:item))}/>;
      })}
    </main>
    <footer className="status-bar" aria-label="Session status"><span className="status-field"><Icon name="plug"/>{status}</span>
      <span className="status-field session-status"><span className="session-id">{receipt.sessionId}</span> · DuckDB</span></footer>
    {palette && <CommandPalette dismiss={()=>setPalette(false)} commands={mergeCommands([
      ...(live || diagramOpen ? [{label:database?"Database diagram":"File diagram",run:openDiagram}] : []),
      ...(canOpen?[{label:"New query",run:newQuery}]:[]),{label:"Open connection receipt",run:focusReceipt},{label:"Toggle side panel",run:()=>setSide(old=>!old)},
    ], shared?.windowCommands)}/>}
    {queries.review && <CloseReview title="Close SQL editor?" body={"Closing "+queries.review.name+" discards its draft and retained results."}
      action="Close editor" dismiss={queries.dismiss} apply={()=>void queries.close(queries.review!)}/>}
    {dataCloseReview && <CloseReview title="Close Table Data?" body="Closing discards the cell editor input, staged changes and displayed verification in this tab."
      action="Close Table Data" dismiss={()=>setDataCloseReview(null)} apply={()=>{const doc=dataCloseReview;setDataCloseReview(null);void closeData(doc);}}/>}
    {disconnectReview && <CloseReview title="Disconnect this source?" body="Disconnecting ends this source session and discards its drafts, staged changes and retained results."
      action="Disconnect" dismiss={()=>setDisconnectReview(false)} apply={()=>{setDisconnectReview(false);void disconnect();}}/>}
  </div>;
}
