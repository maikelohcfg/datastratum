import { HelpButton } from "./context-help";
import { useContext, useLayoutEffect, useRef, useState } from "react";
import { WorkspaceKey } from "./native";
import type { DuckdbSourceChoice } from "../../../packages/contracts/src/index";
import { duckdbSource, sourceLabel, sourceProblem, type DuckdbSourceKind, type DuckdbSourceReceipt } from "./duckdb-source-native";
import { Icon } from "./icons";
import { catalogText } from "./catalog-identifier";
import { useFilePickerFocus } from "./file-picker-focus";
import "./duckdb-source.css";

type SourceIssue = ReturnType<typeof sourceProblem> & { allowReadOnly?: boolean };

export function DuckdbSourceSheet({ startKind, occupied, opened, close, back }: {
  startKind: DuckdbSourceKind; occupied: boolean; opened: (receipt: DuckdbSourceReceipt) => void; close: () => void; back: () => void;
}) {
  const workspace = useContext(WorkspaceKey);
  const [kind, setKind] = useState(startKind);
  const [writable, setWritable] = useState(false);
  const [selection, setSelection] = useState<DuckdbSourceChoice | null>(null);
  const [issue, setIssue] = useState<SourceIssue | null>(null);
  const [message, setMessage] = useState("");
  const [pending, setPending] = useState(false);
  const working = useRef(false);
  const mounted = useRef(false);
  const lease = useRef<DuckdbSourceChoice | null>(null);
  const { picker, restoreFocus } = useFilePickerFocus(pending);
  const openButton = useRef<HTMLButtonElement>(null);
  function release() {
    const previous = lease.current;
    lease.current = null;
    if (previous) void duckdbSource.release(previous.selectionId, workspace).catch(() => {});
  }
  useLayoutEffect(() => {
    mounted.current = true;
    document.getElementById("duck-source-" + startKind)?.focus();
    return () => { mounted.current = false; release(); };
  }, [startKind]);
  function chooseKind(value: DuckdbSourceKind) {
    if (working.current || value === kind) return;
    release();
    setKind(value); setSelection(null); setWritable(false); setIssue(null); setMessage("");
  }
  function changeAccess(next: boolean) {
    if (working.current || next === writable) return;
    setWritable(next); setMessage("");
    // The host retains the picker grant for a lock or a rejected writer.
    // Switching access cannot restore a replaced or otherwise retired file.
    if (issue?.kind === "busy" || (!next && issue?.allowReadOnly)) setIssue(null);
  }
  async function selectFile() {
    if (working.current) return;
    working.current = true; setPending(true); setMessage("");
    let picked = false;
    try {
      const next = await duckdbSource.pick(kind, workspace);
      if (!mounted.current) {
        if (next) await duckdbSource.release(next.selectionId, workspace);
        return;
      }
      if (!next) { setMessage("File selection cancelled."); return; }
      // The previous write choice belongs to the previous picker grant.
      if (writable) setMessage("File changed. Access reset to read only.");
      setWritable(false);
      release(); lease.current = next; picked = true;
      setSelection(next); setIssue(null);
    } catch (reason) {
      if (mounted.current) { release(); setWritable(false); setSelection(null); setIssue(sourceProblem(reason, kind)); }
    } finally {
      working.current = false;
      if (mounted.current) {
        restoreFocus(picked && !occupied ? openButton.current : picker.current);
        setPending(false);
      }
    }
  }
  async function open() {
    if (!selection || occupied || working.current || issue && issue.kind !== "busy") return;
    working.current = true; setPending(true); setIssue(null); setMessage("");
    const writeRequested = selection.canWrite && writable;
    try {
      const receipt = await duckdbSource.open(selection, crypto.randomUUID(), workspace, writeRequested);
      lease.current = null;
      if (mounted.current) opened(receipt);
      else await duckdbSource.disconnect(receipt.sessionId);
    } catch (reason) {
      if (mounted.current) {
        const problem = sourceProblem(reason, kind);
        // Unavailable can also mean journal startup failed after the host consumed the selection.
        const allowReadOnly = writeRequested && (problem.kind === "permission" || problem.kind === "protected");
        setIssue({ ...problem, allowReadOnly });
      }
    } finally {
      working.current = false;
      if (mounted.current) setPending(false);
    }
  }
  return <>
    <header className="sheet-head" data-guide={issue ? "fileHelp" : kind === "parquet" ? "parquet" : "duckdb"}><span className="title-icon"><Icon name="database"/></span>
      <div><small>DuckDB</small><h1 id="sheet-title">Open local source</h1></div>
      <HelpButton/><button id="close-profile" className="icon-button" disabled={pending} aria-label="Close dialog" onClick={close}><Icon name="close"/></button>
    </header>
    <div className="sqlite-sheet-body">
      <fieldset className="duck-source-options" disabled={pending}><legend>Source</legend>
        {(["database","parquet"] as const).map(value => <label key={value}><input id={"duck-source-" + value} aria-label={sourceLabel[value]}
          type="radio" name="duck-source" checked={kind === value} onChange={() => chooseKind(value)}/>
          <span><strong>{sourceLabel[value]}</strong><small>{value === "database" ? "Open an existing local database."
            : "Read one selected file in a temporary DuckDB workspace."}</small></span></label>)}
      </fieldset>
      <strong className="sqlite-label">{kind === "database" ? "Database file" : "Parquet file"}</strong>
      <div className="sqlite-selection"><span className="sqlite-file-icon"><Icon name="folder"/></span>
        <div>{selection ? <><strong>{catalogText(selection.name).text}</strong><div className="sqlite-path">{catalogText(selection.path).text}</div></> : "No file selected"}</div>
        <button className="btn small" ref={picker} disabled={pending} onClick={selectFile}>{selection ? "Choose another…" : "Choose file…"}</button>
      </div>
      {selection?.canWrite && <fieldset className="duck-source-options" disabled={pending}><legend>File access</legend>
        <label><input type="radio" name="duck-access" aria-label="Read only" checked={!writable} onChange={()=>changeAccess(false)}/> Read only</label>
        <label><input type="radio" name="duck-access" aria-label="Read and write" checked={writable} onChange={()=>changeAccess(true)}/>
          <span>Read and write<small>Use a private directory. DuckDB can recover updates from the database’s adjacent write-ahead log when it opens.</small></span></label>
      </fieldset>}
      {issue && <div className="sqlite-issue" role="alert"><strong>{issue.title}</strong><p>{issue.message}</p>{issue.nativeType && <code>{issue.nativeType}</code>}
        {selection && issue.kind === "unavailable" && <p>Choose the file again before retrying.</p>}
        {issue.kind === "permission" && issue.allowReadOnly &&
          <p>To try browsing, select <strong>Read only</strong>, then <strong>Open database</strong>. On macOS, writing requires a folder, database and log accessible only to your account.</p>}
      </div>}
      {occupied && <p className="duck-form-note">Disconnect the current session before opening a local source.</p>}
      <p className="duck-form-note" role="status">{message}</p>
    </div>
    <footer className="sheet-foot"><button className="sqlite-back" disabled={pending} onClick={back}>‹ Engines</button>
      <button className="btn" disabled={pending} onClick={close}>Cancel</button>
      <button className="btn primary" ref={openButton} disabled={!selection || pending || occupied || !!issue && issue.kind !== "busy"} onClick={open}>
        {kind === "database" ? "Open database" : "Open Parquet"}</button></footer>
  </>;
}
