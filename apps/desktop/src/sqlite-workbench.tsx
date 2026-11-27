import { useEffect, useRef, useState } from "react";
import type { SqliteFileError, WorkbenchContext } from "../../../packages/contracts/src/index";
import { SideHeading } from "./catalog";
import { Icon } from "./icons";
import { NewConnection, SavedProfiles, type ExplorerProfiles } from "./profiles";
import { sqliteApi, type FileReceipt } from "./sqlite-file-native";
import "./sqlite-file.css";

export function SqliteWorkbench({ receipt, retired, confirmed, profiles, accept, checkCurrent, reselect }: {
  receipt: FileReceipt; retired: SqliteFileError | null; confirmed: boolean; profiles: ExplorerProfiles;
  accept: (value: WorkbenchContext) => void; checkCurrent: () => void; reselect: () => void;
}) {
  const [side, setSide] = useState(() => !window.matchMedia("(max-width:680px)").matches);
  const [pending, setPending] = useState(false);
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
  async function disconnect() {
    if (!confirmed || busy.current) return;
    busy.current = true; setPending(true); setError("");
    try {
      let result: WorkbenchContext;
      try { result = await sqliteApi.disconnect(receipt.sessionId); }
      catch { result = await sqliteApi.read(); }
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
  const title = retired ? "Session closed" : !confirmed ? "File session unconfirmed" : receipt.created ? "New database open" : "Session open";
  const status = retired ? "Disconnected" : confirmed ? "Connected · SQLite" : "Session unconfirmed";
  const bytes = /^\d+$/.test(receipt.sizeBytes) ? BigInt(receipt.sizeBytes).toLocaleString() + " bytes" : "Unavailable";
  return <div className="workbench sqlite-shell" data-side={side}>
    <nav className="rail" aria-label="Workbench areas">
      <div className="brand" title="DataStratum"><span className="brand-mark" aria-hidden="true"><b/><b/><b/></span></div>
      <button className="rail-button" aria-controls="sqlite-explorer" aria-pressed={side} onClick={() => setSide(value => !value)}><Icon name="database"/>Explorer</button>
      <button className="rail-button" disabled><Icon name="code"/>Queries</button><button className="rail-button" disabled><Icon name="activity"/>Activity</button>
    </nav>
    <header className="top-bar"><strong className="wordmark">DataStratum</strong><span className="divider"/>
      <span className="workspace-name"><Icon name="workspace"/>Local workspace</span></header>
    <aside className="side-panel" id="sqlite-explorer" hidden={!side} aria-label="Workspace navigation">
      <SideHeading name="Explorer"><NewConnection profiles={profiles}/></SideHeading><h2 className="side-section">Connections</h2>
      <div className="tree-line connection-line"><Icon name="database"/><div className="server-name">
        <strong title={receipt.name}>{receipt.name}</strong><small>SQLite · {retired ? "Closed" : confirmed ? access : "Unconfirmed"}</small></div></div>
      <SavedProfiles profiles={profiles}/>
    </aside>
    <main className="workspace-main" aria-label="SQLite workspace">
      <div className="editor-tabs" role="tablist" aria-label="Open documents"><button role="tab" aria-selected="true"
        className="editor-tab" id="sqlite-connection-tab" aria-controls="sqlite-connection"><Icon name="plug"/>Connection</button></div>
      <div className="sqlite-document" role="tabpanel" id="sqlite-connection" aria-labelledby="sqlite-connection-tab"><section className="sqlite-receipt" aria-label="SQLite connection receipt">
        <header><span className="title-icon"><Icon name="database"/></span><div><small>SQLite · Local file</small>
          <h1 ref={heading} tabIndex={-1}>{receipt.name}</h1></div></header>
        <h2>{title}</h2>
        {retired ? <p role="alert">{retired.message}</p> : <p>{!confirmed ? "Check the current session to confirm this file is still open."
          : receipt.created ? "The new database is ready." : "The selected file opened with " + (receipt.access === "read_only" ? "read-only" : "read and write") + " access."}</p>}
        <dl className="sqlite-facts">{[["File location", receipt.path], ["Access", access], ["SQLite runtime", receipt.sqliteVersion],
          ["File size at open", bytes], ["Session", receipt.sessionId]].map(([label, value]) =>
          <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>
        {retired ? <button className="primary" onClick={reselect}>Choose file again</button> : confirmed ?
          <button disabled={pending} onClick={disconnect}>Disconnect</button> : <button onClick={checkCurrent}>Check file session</button>}
        {error && <p role="status">{error}</p>}
      </section></div>
    </main>
    <footer className="status-bar" aria-label="Session status"><span className="status-field"><Icon name="plug"/>{status}</span>
      <span className="status-field session-status">{retired ? "Session closed" : <><span className="session-id" title={receipt.sessionId}>{receipt.sessionId}</span> · {access}</>}</span></footer>
  </div>;
}
