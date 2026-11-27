import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { DuckdbSourceError, DuckdbSourceReceipt, WorkbenchContext } from "../../../packages/contracts/src/index";
import { SideHeading } from "./catalog";
import { catalogText } from "./catalog-identifier";
import { DuckdbPreview } from "./duckdb-preview";
import { duckdbSource, sameSource, sourceLabel, sourceProblem } from "./duckdb-source-native";
import { Icon } from "./icons";
import "./duckdb-source.css";

export default function DuckdbWorkbench({ receipt, confirmed, retired, accept, reselect }: {
  receipt: DuckdbSourceReceipt; confirmed: boolean; retired: DuckdbSourceError | null;
  accept: (next: WorkbenchContext) => void; reselect: () => void;
}) {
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
  useLayoutEffect(() => {
    mounted.current = true; heading.current?.focus({ preventScroll: true });
    const compact = window.matchMedia("(max-width:680px)");
    function resize() { setSide(!compact.matches); }
    compact.addEventListener("change", resize);
    return () => { mounted.current = false; checkGeneration.current++; compact.removeEventListener("change", resize); };
  }, []);

  const check = useCallback(async () => {
    if (working.current || retired || !mounted.current) return;
    const issued = ++checkGeneration.current;
    setChecking(true);
    try {
      let result: WorkbenchContext;
      try {
        result = await duckdbSource.status(receipt.sessionId);
        if ((result.state !== "duckdb" && result.state !== "duckdb_closed") || result.receipt.sessionId !== receipt.sessionId) {
          throw new Error("The source session changed.");
        }
      } catch {
        if (!mounted.current || issued !== checkGeneration.current) return;
        result = await duckdbSource.read();
      }
      if (!mounted.current || issued !== checkGeneration.current) return;
      if ((result.state === "duckdb" || result.state === "duckdb_closed") && result.receipt.sessionId === receipt.sessionId
          && !sameSource(result.receipt, receipt, receipt.requestId)) { setUnconfirmed(true); return; }
      setUnconfirmed(false); accept(result);
    } catch { if (mounted.current && issued === checkGeneration.current) setUnconfirmed(true); }
    finally { if (mounted.current && issued === checkGeneration.current) setChecking(false); }
  }, [receipt, retired, accept]);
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
      catch { next = await duckdbSource.read(); }
      if (!mounted.current) return;
      if (next.state === "duckdb" && next.receipt.sessionId === receipt.sessionId) setMessage("The source session is still open.");
      else accept(next);
    } catch { if (mounted.current) setUnconfirmed(true); }
    finally { working.current = false; if (mounted.current) setClosing(false); }
  }
  function focusReceipt() {
    if (window.matchMedia("(max-width:680px)").matches) setSide(false);
    heading.current?.focus();
  }
  const problem = retired && sourceProblem(retired,receipt.kind);
  const status = retired ? "Session ended" : live ? "Connected" : "Session unconfirmed";
  return <div className="workbench sqlite-shell duck-shell" data-side={side}>
    <nav className="rail" aria-label="Workbench areas"><div className="brand" title="DataStratum"><span className="brand-mark" aria-hidden="true"><b/><b/><b/></span></div>
      <button className="rail-button" aria-controls="duck-explorer" aria-pressed={side} onClick={() => setSide(old => !old)}><Icon name="database"/>Explorer</button>
      <button className="rail-button" disabled><Icon name="code"/>Queries</button><button className="rail-button" disabled><Icon name="activity"/>Activity</button>
    </nav>
    <header className="top-bar"><strong className="wordmark">DataStratum</strong><span className="divider"/>
      <span className="workspace-name"><Icon name="workspace"/>Local workspace</span><div className="header-actions">
      <button className="icon-button" aria-label="Toggle side panel" aria-pressed={side} onClick={() => setSide(old => !old)}><Icon name="side"/></button></div></header>
    <aside className="side-panel" id="duck-explorer" hidden={!side} aria-label="Workspace navigation">
      <SideHeading name="Explorer"><button className="icon-button" aria-label="New connection" disabled><Icon name="plus"/></button></SideHeading>
      <h2 className="side-section">Connections</h2><div className="duck-tree"><Icon name={database ? "database" : "table"}/><b>{title}</b></div>
      <div className="branch-children"><button className="tree-item" aria-current="page" onClick={focusReceipt}><Icon name="plug"/>Connection</button></div>
    </aside>
    <main className="workspace-main" aria-label="DuckDB workspace"><div className="editor-tabs" role="tablist" aria-label="Documents">
      <button id="duck-tab" role="tab" aria-selected="true" aria-controls="duck-document" className="editor-tab" onClick={focusReceipt}><Icon name="plug"/>Connection</button></div>
      <div id="duck-document" className="sqlite-document" role="tabpanel" aria-labelledby="duck-tab">
        <section className="duck-receipt" aria-label="DuckDB connection receipt">
          <header className="duck-head"><span className="duck-badge"><Icon name={database ? "database" : "table"}/></span>
            <div><small>DuckDB · {sourceLabel[receipt.kind]}</small><h1 ref={heading} tabIndex={-1}>{title}</h1></div>
            {retired ? <button className="duck-button primary" onClick={reselect}>Choose file again</button> :
              live ? <button className="duck-button" disabled={closing} onClick={disconnect}>Disconnect</button> :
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
          {live && !closing && <DuckdbPreview receipt={receipt} checking={checking} check={check}/>}
        </section>
      </div>
    </main>
    <footer className="status-bar" aria-label="Session status"><span className="status-field"><Icon name="plug"/>{status}</span>
      <span className="status-field session-status"><span className="session-id">{receipt.sessionId}</span> · DuckDB</span></footer>
  </div>;
}
