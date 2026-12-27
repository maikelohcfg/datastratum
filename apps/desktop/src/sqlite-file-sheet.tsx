import { HelpButton } from "./context-help";
import { useContext, useEffect, useLayoutEffect, useRef, useState } from "react";
import { WorkspaceKey } from "./native";
import { Icon } from "./icons";
import { useFilePickerFocus } from "./file-picker-focus";
import { sqliteApi, fileProblem, type FileAccess, type FileIntent, type FileSelection, type FileReceipt } from "./sqlite-file-native";
import "./sqlite-file.css";

export function SqliteFileSheet({ close, back, opened, occupied }: {
  close: () => void; back: () => void; opened: (receipt: FileReceipt) => void; occupied: boolean;
}) {
  const workspace = useContext(WorkspaceKey);
  const [intent, setIntent] = useState<FileIntent>("open");
  const [access, setAccess] = useState<FileAccess>("read_only");
  const [selection, setSelection] = useState<FileSelection | null>(null);
  const [issue, setIssue] = useState<ReturnType<typeof fileProblem> | null>(null);
  const [pending, setPending] = useState(false);
  const [announcement, setAnnouncement] = useState("");
  const working = useRef(false);
  const live = useRef(true);
  const lease = useRef<FileSelection | null>(null);
  const { picker, restoreFocus } = useFilePickerFocus(pending);
  const creating = intent === "create";

  function release() {
    const previous = lease.current;
    lease.current = null;
    if (previous) void sqliteApi.discard(previous.selectionId, workspace).catch(() => {});
  }
  useLayoutEffect(() => { picker.current?.focus(); }, []);
  useEffect(() => {
    live.current = true;
    return () => { live.current = false; release(); };
  }, []);

  function changeIntent(next: FileIntent) {
    if (working.current || next === intent) return;
    release(); setSelection(null); setIssue(null); setAnnouncement("");
    setAccess("read_only"); setIntent(next);
  }
  async function pick() {
    if (working.current) return;
    working.current = true; setPending(true); setAnnouncement("");
    try {
      const next = await sqliteApi.pick(intent, workspace);
      if (!next) { if (live.current) setAnnouncement("File selection cancelled."); return; }
      if (!live.current) { void sqliteApi.discard(next.selectionId, workspace).catch(() => {}); return; }
      // Access may be chosen before the first pick. Changing files needs a new decision.
      if (lease.current && !creating && access === "read_write") {
        setAccess("read_only");
        setAnnouncement("File changed. Access reset to read only.");
      }
      release(); lease.current = next; setSelection(next); setIssue(null);
    } catch (error) {
      if (live.current) { release(); setAccess("read_only"); setSelection(null); setIssue(fileProblem(error, false)); }
    } finally {
      working.current = false;
      if (live.current) { restoreFocus(); setPending(false); }
    }
  }
  async function submit() {
    if (!selection || occupied || working.current || issue) return;
    working.current = true; setPending(true); setAnnouncement("");
    try {
      const receipt = await sqliteApi.open(selection, creating ? "read_write" : access, workspace);
      lease.current = null;
      if (live.current) opened(receipt);
    } catch (error) {
      if (live.current) setIssue(fileProblem(error, creating));
    } finally {
      working.current = false;
      if (live.current) setPending(false);
    }
  }
  return <>
    <header className="sheet-head"><div className="title-icon"><Icon name="database"/></div>
      <div><small>SQLite · Local file</small><h1 id="sheet-title">{creating ? "Create database file" : "Open database file"}</h1></div>
      <HelpButton/><button id="close-profile" className="icon-button" disabled={pending} aria-label="Close dialog" onClick={close}><Icon name="close"/></button>
    </header>
    <div className="sqlite-sheet-body">
      <div className="sqlite-intent" role="group" aria-label="File operation">
        <button disabled={pending} aria-pressed={!creating} onClick={() => changeIntent("open")}>Open existing</button>
        <button disabled={pending} aria-pressed={creating} onClick={() => changeIntent("create")}>Create new</button>
      </div>
      <strong className="sqlite-label">{creating ? "New file location" : "Database file"}</strong>
      <div className="sqlite-selection">
        <span className="sqlite-file-icon"><Icon name="folder"/></span>
        <div>{selection ? <><strong>{selection.name}</strong><div className="sqlite-path">{selection.path}</div></>
          : <span>{creating ? "Choose a new filename" : "Choose a SQLite database"}</span>}</div>
        <button id="sqlite-pick" ref={picker} className="btn small" disabled={pending || issue?.uncertain} onClick={pick}>
          {selection ? "Choose another…" : creating ? "Choose location…" : "Choose file…"}</button>
      </div>
      {creating ? <p className="sqlite-note">Creating opens a new, empty SQLite database with read and write access.</p> :
        <fieldset className="sqlite-access" disabled={pending}><legend>Access for this session</legend>
          <div>{(["read_only", "read_write"] as const).map(mode => {
            const label = mode === "read_only" ? "Read only" : "Read and write";
            return <label key={mode}><input type="radio" name="sqlite-access" aria-label={label} checked={access === mode}
              onChange={() => { setAccess(mode); setAnnouncement(""); if (mode === "read_only" && issue?.allowReadOnly) setIssue(null); }}/>
              <b>{label}</b><small>{mode === "read_only" ? "Inspect the database." : "Allow database changes."}</small>
            </label>;
          })}</div>
        </fieldset>}
      {occupied && <p className="sqlite-note">Disconnect the current session before opening a database file.</p>}
      {issue && <div className="sqlite-issue" data-guide="fileHelp" role="alert"><strong>{issue.title}</strong><p>{issue.message}</p>
        {issue.code && <code>{issue.code}</code>}
        {issue.uncertain && <button className="text-action" onClick={() => changeIntent("open")}>Inspect with Open existing</button>}
      </div>}
      <span className="sqlite-announcement" role="status">{announcement}</span>
    </div>
    <footer className="sheet-foot"><button className="sqlite-back" disabled={pending} onClick={back}>‹ Engines</button>
      <button className="btn" disabled={pending} onClick={close}>Cancel</button>
      <button className="btn primary" disabled={!selection || pending || !!issue || occupied} onClick={submit}>{creating ? "Create database" : "Open database"}</button>
    </footer>
  </>;
}
