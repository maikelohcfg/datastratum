import {ShortcutPreferences,shortcutAria,shortcutText,useWorkbenchShortcuts} from "./workbench-shortcuts";
import { lazy, Suspense, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import { WorkspaceKey } from "./native";
import type { DuckdbSourceError, DuckdbSourceReceipt, WorkbenchContext } from "../../../packages/contracts/src/index";
import { SideHeading } from "./catalog";
import { catalogText } from "./catalog-identifier";
import {observeDuckdbEditorErrors} from "./duckdb-editor-native";
import { DuckdbPreview } from "./duckdb-preview";
import { duckdbSource, sameSource, sourceLabel, sourceProblem } from "./duckdb-source-native";
import { Icon } from "./icons";
import {CommandPalette} from "./layout";
import {DocumentTabs,useExplorerAction,WorkspacePresentation} from "./workspace-documents";
import {CloseReview} from "./workbench";
import {useDuckdbQueryTabs} from "./use-duckdb-query-tabs";
import "./sqlite-query-shell.css";
const DuckdbSqlWorkspace=lazy(()=>import("./duckdb-sql-workspace"));
import "./duckdb-source.css";

export default function DuckdbWorkbench({ receipt, confirmed, retired, accept, reselect }: {
  receipt: DuckdbSourceReceipt; confirmed: boolean; retired: DuckdbSourceError | null;
  accept: (next: WorkbenchContext) => void; reselect: () => void;
}) {
  const workspace = useContext(WorkspaceKey);
  const shared = useContext(WorkspacePresentation);
  const [receiptOpen, setReceiptOpen] = useState(!shared);
  const [receiptDismissed, setReceiptDismissed] = useState(false);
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
  const access = database ? "Read-only database" : "Read-only source file";
  const title = catalogText(receipt.name).text;
  const live = confirmed && !retired && !unconfirmed;
  const [chosen,choose]=useState(receipt.tables[0]?.tableId??"");
  const [disconnectReview,setDisconnectReview]=useState(false);
  const [palette,setPalette]=useState(false);
  const tableId=database?(receipt.tables.find(t=>t.tableId===chosen)?.tableId??receipt.tables[0]?.tableId??null):null;
  const queries=useDuckdbQueryTabs(receipt,tableId,live&&!closing,!!retired);
  const panel=queries.panel==="connection" && receiptDismissed ? "none" : queries.panel;
  const canOpen=live&&!checking&&!closing&&!queries.opening&&!queries.closing&&(!database||!!tableId);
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
          && !sameSource(result.receipt, receipt, receipt.requestId)) { setUnconfirmed(true); return; }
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
    if (!live || working.current) return;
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
    const fallback=queries.docs.at(-1)?.initial.editorId;
    if(fallback){queries.show(fallback);return;}
    queries.show("none");shared?.dismiss();
  }
  function visit(id:string) {
    if(window.matchMedia("(max-width:680px)").matches)setSide(false);
    if(id==="connection") focusReceipt();else queries.show(id);
  }
  function newQuery() {
    if(!canOpen)return;
    if(window.matchMedia("(max-width:680px)").matches)setSide(false);
    void queries.open();
  }
  const keys=useWorkbenchShortcuts({palette:()=>setPalette(open=>!open),side:()=>shared ? shared.toggleExplorer() : setSide(open=>!open)});
  const problem = retired && sourceProblem(retired,receipt.kind);
  const status = retired ? "Session ended" : live ? "Connected" : "Session unconfirmed";
  useExplorerAction(action => {
    if (action.kind === "receipt") { focusReceipt(); return true; }
    if (action.kind === "query" && canOpen) { newQuery(); return true; }
    return false;
  });
  return <div className="workbench sqlite-shell duck-shell" data-side={side} data-shared-explorer={!!shared}>
    <nav className="rail" aria-label="Workbench areas"><div className="brand" title="DataStratum"><span className="brand-mark" aria-hidden="true"><b/><b/><b/></span></div>
      <button className="rail-button" aria-controls="duck-explorer" aria-pressed={shared?.explorerOpen ?? side} onClick={() => shared ? shared.toggleExplorer() : setSide(old => !old)}><Icon name="database"/>Explorer</button>
      <button className="rail-button" disabled={!canOpen&&!queries.docs.length} onClick={()=>queries.docs.length?visit(queries.docs.at(-1)!.initial.editorId):newQuery()}><Icon name="code"/>Queries</button><button className="rail-button" disabled><Icon name="activity"/>Activity</button>
    <ShortcutPreferences/></nav>
    <header className="top-bar"><strong className="wordmark">DataStratum</strong><span className="divider"/>
      <span className="workspace-name"><Icon name="workspace"/>Local workspace</span><div className="header-actions">
      <button id="open-commands" className="command-button" aria-label="Find a command" aria-keyshortcuts={shortcutAria(keys.palette)} onClick={()=>setPalette(true)}><Icon name="search"/><span>Find a command</span>{keys.palette && <kbd>{shortcutText(keys.palette)}</kbd>}</button>
      <button className="icon-button" aria-label="Toggle side panel" aria-keyshortcuts={shortcutAria(keys.side)} aria-pressed={shared?.explorerOpen ?? side} onClick={() => shared ? shared.toggleExplorer() : setSide(old => !old)}><Icon name="side"/></button></div></header>
    <aside className="side-panel" id="duck-explorer" hidden={!side} aria-label="Workspace navigation">
      <SideHeading name="Explorer"><button className="icon-button" aria-label="New connection" disabled><Icon name="plus"/></button></SideHeading>
      <h2 className="side-section">Connections</h2><div className="duck-tree"><Icon name={database ? "database" : "table"}/><b>{title}</b></div>
      <div className="branch-children"><button className="tree-item" aria-current={queries.panel==="connection"?"page":undefined} onClick={focusReceipt}><Icon name="plug"/>Connection</button>
        <button className="tree-item" aria-label="New query from Explorer" disabled={!canOpen} onClick={newQuery}><Icon name="code"/>New query</button></div>
    </aside>
    <main className="workspace-main" aria-label="DuckDB workspace"><DocumentTabs label="Documents">
      {receiptOpen && <span className="sqlite-query-tab"><button id="duck-tab" role="tab" aria-selected={panel==="connection"} tabIndex={panel==="connection"?0:-1} aria-controls="duck-document" className="editor-tab" onClick={focusReceipt}><Icon name="plug"/>Connection</button>
        <button className="icon-button" data-keep-workspace aria-label="Close connection details" onClick={closeReceipt}><Icon name="close"/></button></span>}
      {queries.docs.map(doc=><span key={doc.initial.editorId} className="sqlite-query-tab">
        <button className="editor-tab" role="tab" id={"duckdb-tab-"+doc.initial.editorId} aria-controls={"duckdb-query-"+doc.initial.editorId}
          aria-selected={queries.panel===doc.initial.editorId} tabIndex={queries.panel===doc.initial.editorId?0:-1} onClick={()=>visit(doc.initial.editorId)}><Icon name="code"/>{doc.name}</button>
        <button className="icon-button" aria-label={"Close "+doc.name} disabled={!!queries.closing||closing} onClick={()=>queries.askClose(doc)}><Icon name="close"/></button></span>)}
      {queries.docs.length>0 && <button className="sqlite-new-tab" aria-label="New query tab" disabled={!canOpen} onClick={newQuery}><Icon name="plus"/></button>}</DocumentTabs>
      {(queries.opening||queries.error) && <p className="sqlite-query-notice" role="status">{queries.error||"Opening query session…"}</p>}
      {panel==="none" && <div className="window-workspace-empty"><Icon name="workspace"/><h2>No document selected</h2><p>Open work from Explorer.</p></div>}
      <div hidden={panel!=="connection"} id="duck-document" className="sqlite-document" role="tabpanel" aria-labelledby="duck-tab">
        <section className="duck-receipt" aria-label="DuckDB connection receipt">
          <header className="duck-head"><span className="duck-badge"><Icon name={database ? "database" : "table"}/></span>
            <div><small>DuckDB · {sourceLabel[receipt.kind]}</small><h1 ref={heading} tabIndex={-1}>{title}</h1></div>
            {retired ? <button className="duck-button primary" onClick={reselect}>Choose file again</button> :
              live ? <button className="duck-button" disabled={closing} onClick={()=>queries.docs.length||queries.opening?setDisconnectReview(true):void disconnect()}>Disconnect</button> :
                <button className="duck-button" disabled={checking} onClick={check}>Check source session</button>}
          </header>
          {problem && <div className="sqlite-issue" role="alert"><strong>{problem.title}</strong><p>{problem.message}</p>{problem.nativeType && <code>{problem.nativeType}</code>}</div>}
          {message && <p className="duck-meta" role="status">{message}</p>}
          <div className="duck-band" role="group" aria-label={access}><b><i aria-hidden="true" data-live={live}/>{live ? database ? "User database" : "In-memory analytics" : status}</b><span>{access}</span></div>
          <dl className="duck-facts">
            <div><dt>Selected file</dt><dd className="duck-path">{catalogText(receipt.path).text}</dd></div>
            <div><dt>Database</dt><dd>{catalogText(receipt.databaseName).text} <span>· {database ? "Opened from file" : "Temporary workspace"}</span></dd></div>
            <div><dt>File access</dt><dd>{database ? "Selected database only" : "Selected Parquet file only"}</dd></div>
            <div><dt>Session lifetime</dt><dd>{database ? "Disconnect closes the database connection." : "Disconnect discards the in-memory workspace."}</dd></div>
            <div><dt>Session</dt><dd className="duck-path">{receipt.sessionId} <span>· DuckDB {receipt.duckdbVersion}</span></dd></div>
          </dl>
          {live && !closing && (!shared || receiptOpen || receiptDismissed) && <DuckdbPreview receipt={receipt} checking={checking} check={check} tableId={tableId}
            choose={id=>{queries.invalidate();choose(id);}} newQuery={newQuery} canOpen={!!canOpen}/>}
        </section>
      </div>
      {queries.docs.map(doc=><Suspense key={doc.initial.editorId} fallback={queries.panel===doc.initial.editorId?<p role="status">Opening SQL editor…</p>:null}>
        <DuckdbSqlWorkspace initial={doc.initial} sourceName={title} available={live&&!closing} checking={checking} retired={!!retired}
          visible={queries.panel===doc.initial.editorId} closing={closing||queries.closing===doc.initial.editorId} name={doc.name} update={queries.update}
          openReceipt={focusReceipt} check={check}/></Suspense>)}
    </main>
    <footer className="status-bar" aria-label="Session status"><span className="status-field"><Icon name="plug"/>{status}</span>
      <span className="status-field session-status"><span className="session-id">{receipt.sessionId}</span> · DuckDB</span></footer>
    {palette && <CommandPalette dismiss={()=>setPalette(false)} commands={[
      ...(canOpen?[{label:"New query",run:newQuery}]:[]),{label:"Open connection receipt",run:focusReceipt},{label:"Toggle side panel",run:()=>setSide(old=>!old)},
    ]}/>}
    {queries.review && <CloseReview title="Close SQL editor?" body={"Closing "+queries.review.name+" discards its draft and retained results."}
      action="Close editor" dismiss={queries.dismiss} apply={()=>void queries.close(queries.review!)}/>}
    {disconnectReview && <CloseReview title="Disconnect this source?" body="Disconnecting ends this source session and discards its editor drafts and retained results."
      action="Disconnect" dismiss={()=>setDisconnectReview(false)} apply={()=>{setDisconnectReview(false);void disconnect();}}/>}
  </div>;
}
