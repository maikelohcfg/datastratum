import {ShortcutPreferences,shortcutAria,shortcutText,useWorkbenchShortcuts} from "./workbench-shortcuts";
import { useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { SideHeading } from "./catalog";
import { DocumentTabs, useExplorerAction, useWorkspaceElements, WorkspacePresentation } from "./workspace-documents";
import { Icon, type IconName } from "./icons";
import { KeyInspector, KeyName, KeyState } from "./key-inspector";
import { byteCount, escapedKey } from "./key-bytes";
import { useKeyEdit } from "./key-edit";
import { EditConfirmation, KeyEditPane, receiptLabels } from "./key-edit-pane";
import { HashBrowser } from "./hash-browser";
import { useHashRead } from "./hash-read";
import { useKeyRead, type KeyRead } from "./key-read";
import { keyFamily, type Target } from "./native";
import { connectedKeyIdentity, keyAuthentication } from "./key-profile";
import { NewConnection, SavedProfiles, type ExplorerProfiles } from "./profiles";
import "./key-workbench.css";

const stops = {
  entry_limit: "The reply exceeded 256 key entries.", key_limit: "The next key exceeded the 4 KiB key limit.", byte_limit: "The next key exceeded the 128 KiB batch budget.",
};
function listState(read: KeyRead) {
  const { ended, scan } = read, error = scan.error, page = scan.page;
  if (ended) return { status: "Session ended", description: "Reconnect to start a fresh scan.", count: "Cursor discarded" + (read.endedCode ? " · " + read.endedCode : ""), icon: "plug" as IconName,
    title: "This key session ended", body: "The old cursor and key selections belonged to that session. Open a new session to scan from the beginning.", warning: true };
  if (scan.phase === "ready") return { status: "Ready to scan", description: "Current database", count: "Starts at cursor 0", icon: "scan" as IconName,
    title: "Scan this database", body: "Start a scan to request one batch of keys. COUNT 50 is a server hint." };
  if (scan.phase === "loading") return { status: "Scanning…", description: "Requesting batch " + scan.batch, count: "Waiting for the server", icon: "scan" as IconName,
    title: "Scanning database " + read.owner.database, body: "Waiting for the next server reply." };
  if (error) {
    const denied = error.kind === "denied", stale = error.kind === "stale";
    return { status: denied ? "Scan denied" : stale ? "Scan unavailable" : "Scan failed", description: "Discovery unavailable", count: error.code ?? "Restart to begin again",
      icon: "warning" as IconName, title: denied ? "SCAN permission denied" : stale ? "This scan is no longer current" : "Key scan failed",
      body: denied ? "The server denied SCAN for this account. No keys were returned by this request." : stale
        ? "Restart the scan to request a fresh batch on this session." : error.message, warning: true };
  }
  const end = page!.end, n = page!.keys.length, stopped = end !== "more" && end !== "complete";
  return { status: stopped ? "Scan stopped" : end === "more" ? "Cursor available" : "Scan complete", description: "Batch " + scan.batch + " · Server return order",
    count: n + (n === 1 ? " key entry " : " key entries ") + (stopped ? "retained" : "returned"), icon: (stopped ? "warning" : end === "more" ? "scan" : "check") as IconName,
    title: stopped ? "Scan stopped at a limit" : n ? "" : end === "more" ? "Empty batch" : "No keys returned",
    body: stopped ? stops[end] + " Earlier complete keys remain available. Restart to scan again from cursor 0." : end === "more"
      ? "The server returned a continuation. Scan next to continue this iteration." : "The server returned cursor 0 for this batch. The iteration is complete.", warning: stopped };
}

export default function KeyWorkbench({ target, adopt, profiles: list, checkCurrent, dismiss }: {
  target: Target; adopt: (next: Target) => void; profiles?: ExplorerProfiles; checkCurrent?: () => void; dismiss?: () => void;
}) {
  const shared = useContext(WorkspacePresentation);
  const workspaceElement = useWorkspaceElements();
  const read = useKeyRead(target, adopt), { owner, ended, scan, detail } = read;
  const authentication = keyAuthentication(owner.keyUsername);
  const editing = useKeyEdit(target,read), change = editing.view;
  const hash=useHashRead(target,read), [hashTab,setHashTab]=useState(false);
  const [keyDocument,setKeyDocument]=useState(true), [hashDocument,setHashDocument]=useState(false);
  const hasHash=hashDocument && !!hash.state, hashActive=hashTab && hasHash;
  const profiles = list && {...list,open:(id:string | null) => editing.beforeLeave(() => list.open(id),true)};
  const [side, setSide] = useState(() => !matchMedia("(max-width: 980px)").matches), [commands, setCommands] = useState(false);
  const [serverExpanded, setServerExpanded] = useState(true), [dbExpanded, setDbExpanded] = useState(true);
  const [focused, setFocused] = useState(0), [showDetail, setShowDetail] = useState(!!change);
  const options = useRef<HTMLDivElement>(null), region = useRef<HTMLElement>(null), masterFocus = useRef(false), detailFocus = useRef(false);
  const againFocus = useRef(false), afterReopen = useRef(false), returningToList = useRef(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const previousEdit = useRef(change?.phase);
  const state = listState(read), page = scan.page;
  const labels = useMemo(() => page?.keys.map(escapedKey) ?? [], [page]);
  const ready = !ended && scan.phase === "ready", advance = !!page && page.end === "more" && !ended;
  const restart = !ready && !ended && scan.phase !== "loading", inspectable = !ended && !!detail && !detail.reading;
  useLayoutEffect(() => { if (!target.environmentLaunched) heading.current?.focus({ preventScroll: true }); }, [target.sessionId, target.environmentLaunched]);
  useEffect(() => { if (ended && !owner.environmentLaunched) checkCurrent?.(); }, [ended, owner.environmentLaunched, checkCurrent]);
  function focusRow(index: number) {
    const row = options.current?.querySelectorAll<HTMLButtonElement>('[role="option"]')[index];
    (row ?? document.querySelector<HTMLElement>("#kb-next:enabled, #kb-restart:enabled, #kb-reopen:enabled"))?.focus();
  }
  useLayoutEffect(() => {
    if (ended) { setFocused(0); if (!change) setShowDetail(false); }
    if (scan.phase === "page" && masterFocus.current) {
      masterFocus.current = false;
      if (["kb-next", "kb-restart", "open-commands", ""].includes(document.activeElement?.id ?? "")) focusRow(0);
    }
    if (afterReopen.current && ready) { afterReopen.current = false; workspaceElement("kb-next")?.focus(); }
  }, [scan.phase, page, ended, ready, !!change]);
  useLayoutEffect(() => {
    if (change) setShowDetail(true);
    else if (previousEdit.current && showDetail) document.querySelector<HTMLButtonElement>("#kb-edit-string:enabled, #kb-inspect-again:enabled")?.focus({preventScroll:true});
    previousEdit.current = change?.phase;
  }, [change?.phase]);
  useLayoutEffect(() => {
    if (detailFocus.current && showDetail) { detailFocus.current = false; region.current?.focus({ preventScroll: true }); }
    if (againFocus.current && detail && !detail.reading) { againFocus.current = false; workspaceElement("kb-inspect-again")?.focus({ preventScroll: true }); }
  }, [detail, showDetail]);
  useLayoutEffect(() => {
    if (returningToList.current && !showDetail) { returningToList.current=false; focusRow(focused); }
  }, [showDetail,focused,side]);
  useEffect(() => {
    const m = matchMedia("(max-width: 980px)"), resize = () => setSide(!m.matches);
    m.addEventListener("change", resize);
    return () => m.removeEventListener("change", resize);
  }, []);
  const keys=useWorkbenchShortcuts({palette:()=>setCommands(open=>!open),side:()=>shared ? shared.toggleExplorer() : setSide(open=>!open)});
  function back() {
    returningToList.current = true;
    setShowDetail(false);
    if (matchMedia("(max-width: 980px)").matches) setSide(false);
    if (!showDetail) { returningToList.current=false; focusRow(focused); }
  }
  function askScan(next: boolean) {
    editing.beforeLeave(() => {
      masterFocus.current = true; detailFocus.current = false; againFocus.current = false;
      setFocused(0); setShowDetail(false); void read.request(next);
    });
  }
  function inspect(i: number, again = false) {
    if (!page?.keys[i] || ended) return;
    if (!again && change?.source.pageId === page.pageId && change.source.index === i) { setShowDetail(true); return; }
    editing.beforeLeave(() => {
      setFocused(i); setShowDetail(true);
      detailFocus.current = !again || matchMedia("(max-width: 820px)").matches; againFocus.current = again && !detailFocus.current;
      void read.inspect(i);
    });
  }
  function arrows(event: KeyboardEvent<HTMLDivElement>) {
    if (!labels.length) return;
    const index = event.key === "Home" ? 0 : event.key === "End" ? labels.length - 1 : event.key === "ArrowUp" ? Math.max(0, focused - 1)
      : event.key === "ArrowDown" ? Math.min(focused + 1, labels.length - 1) : null;
    if (index !== null) { event.preventDefault(); setFocused(index); focusRow(index); }
  }
  const selected=detail && page?.keys[detail.index], evidence=detail?.evidence;
  const browse=!ended && selected && evidence?.keyType.kind === "value" && evidence.keyType.value === "hash" && evidence.hashCaptureId
    ? () => { setHashDocument(true); setHashTab(true); void hash.open(evidence.hashCaptureId!,selected); } : undefined;
  function showTab(fields:boolean, focus=false) {
    if (!fields) setKeyDocument(true);
    setHashTab(fields);
    if (focus) workspaceElement(fields ? "hash-tab" : "key-tab")?.focus({preventScroll:true});
  }
  function closeKeys() {
    editing.beforeLeave(() => {
      if (!hasHash) { dismiss?.(); return; }
      setKeyDocument(false);
      showTab(true,shared?.active);
    },true);
  }
  function closeHash() {
    if (!keyDocument) { dismiss?.(); return; }
    setHashDocument(false);
    showTab(false,hashActive && (!shared || shared.active));
  }
  function tabKeys(e:KeyboardEvent<HTMLDivElement>) {
    if (!keyDocument || !hasHash || !["Home","End","ArrowLeft","ArrowRight"].includes(e.key)) return;
    e.preventDefault();showTab(e.key === "Home" ? false : e.key === "End" ? true : !hashActive,true);
  }
  const actions = [...(hashActive ? [
    ...(hash.state?.ended && hash.state.source ? [{label:"Reopen session",run:()=>{void hash.reopen();}}] : []),
    ...(hash.state?.source && !hash.state.ended && !["opening","scan"].includes(hash.state.phase)
      ? [{label:hash.state.phase === "ready" ? "Start field scan" : "Restart field scan",run:()=>{void hash.scan(false);}}] : []),
  ] : [
    ...(ready || advance ? [{ label: ready ? "Start scan" : "Scan next", run: () => askScan(advance) }] : []),
    ...(restart ? [{ label: "Restart scan", run: () => askScan(false) }] : []),
    ...(inspectable && detail && !change ? [{ label: "Inspect again", run: () => inspect(detail.index, true) }] : []),
    ...(change ? [{label:"View current change",run:() => setShowDetail(true)}] : []),
    ...editing.archives.map((a,i) => ({label:"View unknown outcome " + (i + 1) + " · " + escapedKey(a.source.key),
      run:() => { editing.recall(a.review!.reviewId); setShowDetail(true); }})),
    ...(browse ? [{label:"Browse fields",run:browse}] : []),
  ]),
    ...(profiles?.available ? [{ label: "New connection", run: () => profiles.open(null) },
      { label: "Open connection profile", run: () => profiles.open(owner.connectionId) }] : []),
  ];
  const shown=hashActive ? hash.state!.entry.target : owner, shownEnded=hashActive ? hash.state!.ended || ended : ended;
  const environment = shown.environment.charAt(0).toUpperCase() + shown.environment.slice(1);
  const badge = change?.busy === "apply" ? "Applying change" : change?.receipt ? receiptLabels[change.receipt.status] : change?.phase === "lost"
    ? "Session ended" : change?.review ? "1 staged edit" : change ? "Editing string" : null;
  const previousUnknown = editing.archives.at(-1);
  const announcement = badge ?? (detail?.reading ? "Inspecting key." : detail?.evidence ? "Key inspected. Type and expiry are available." : [state.status, state.count].join(". "));
  useExplorerAction(action => {
    if (action.kind !== "keys") return false;
    showTab(false);
    return true;
  });
  return <div className="workbench kb-shell" data-side={side} data-shared-explorer={!!shared}>
    <nav className="rail" aria-label="Workbench areas"><div className="brand" title="DataStratum"><span className="brand-mark" aria-hidden="true"><b/><b/><b/></span></div>
      <button className="rail-button" aria-pressed={shared?.explorerOpen ?? side} onClick={() => shared ? shared.toggleExplorer() : setSide(v => !v)}><Icon name="database"/>Explorer</button>
      <button className="rail-button" disabled><Icon name="code"/>Queries</button><button className="rail-button" disabled><Icon name="activity"/>Activity</button><ShortcutPreferences/></nav>
    <header className="top-bar"><span className="wordmark">DataStratum</span><span className="divider"/><span className="workspace-name"><Icon name="workspace"/>Local workspace</span>
      <div className="header-actions"><button id="open-commands" className="command-button" aria-haspopup="dialog" aria-label="Find a command" aria-keyshortcuts={shortcutAria(keys.palette)} onClick={() => setCommands(true)}>
        <Icon name="search"/><span>Find a command</span>{keys.palette && <kbd>{shortcutText(keys.palette)}</kbd>}</button>
        <div className="panel-toggles"><button className="icon-button" aria-label="Toggle side panel" aria-keyshortcuts={shortcutAria(keys.side)} aria-pressed={shared?.explorerOpen ?? side} aria-controls="kb-side" onClick={() => shared ? shared.toggleExplorer() : setSide(v => !v)}><Icon name="side"/></button></div></div></header>
    <aside id="kb-side" className="side-panel" hidden={!side} aria-label="Workspace navigation"><SideHeading name="Explorer">
      {profiles && <div className="side-actions"><NewConnection profiles={profiles}/></div>}</SideHeading><h2 className="side-section">Connections</h2>
      <ul className="catalog-tree"><li className="tree-connection"><button className="tree-line connection-line" aria-expanded={serverExpanded} onClick={() => setServerExpanded(v => !v)}>
        <Icon name="chevron" className="branch-arrow"/><span className="server-icon"><Icon name="collection"/></span>
        <span className="server-name"><strong title={owner.connectionName}>{owner.connectionName}</strong><small>{keyFamily(owner.engine)}</small></span>{!ended && <span className="connection-dot" title="Connected"/>}</button>
        <ul className="branch-children" hidden={!serverExpanded}><li><button className="tree-line" aria-expanded={dbExpanded} onClick={() => setDbExpanded(v => !v)}>
          <Icon name="chevron" className="branch-arrow"/><Icon name="database"/><span className="tree-label">Database {owner.database}</span></button>
          <ul className="branch-children" hidden={!dbExpanded}><li><button className="tree-item" aria-current="true" onClick={()=>{showTab(false);back();}}><Icon name="key"/><span>Keys</span></button></li></ul></li></ul></li></ul>
      {profiles && <SavedProfiles profiles={profiles} activeId={owner.connectionId}/>}</aside>
    <main className="workspace-main"><DocumentTabs label="Open documents" onKeyDown={tabKeys}>{keyDocument && <div className="table-doc-tab"><button className="editor-tab" id="key-tab" role="tab"
      tabIndex={hashActive ? -1 : 0} aria-selected={!hashActive} aria-controls="kb-work" onClick={()=>{if(hashActive) showTab(false); else back();}}><Icon name="key"/>Keys</button>
      {shared && dismiss && <button className="table-close-tab" data-keep-workspace={!change} aria-label="Close key browser" onClick={closeKeys}><Icon name="close"/></button>}</div>}
      {hasHash && <div className="table-doc-tab"><button className="editor-tab" id="hash-tab" role="tab" aria-selected={hashActive} tabIndex={hashActive ? 0 : -1} aria-controls="hash-work" onClick={()=>showTab(true)}><Icon name="table"/>Hash fields</button>
        <button className="table-close-tab" data-keep-workspace aria-label="Close hash fields" onClick={closeHash}><Icon name="close"/></button></div>}</DocumentTabs>
      <div className="target-bar" aria-label="Key browser target"><span className="target-tag">{!shownEnded && <span className="connection-dot"/>}{environment}</span>
        <strong className="target-connection" title={shown.connectionName}>{shown.connectionName}</strong><Icon name="database"/><span className="kb-db">DB {shown.database}</span>
        <span className="kb-engine">{shown.engine}</span></div>
      <section id="kb-work" role="tabpanel" aria-labelledby="key-tab" hidden={!keyDocument || hashActive}><header className="kb-heading"><div className="kb-heading-copy"><span className="kb-glyph"><Icon name="keys"/></span>
        <div><h1 id="key-workbench-title" ref={heading} tabIndex={-1}>Key browser</h1><p>Cursor scan <span>·</span> <code>COUNT 50</code> hint</p></div></div><div className="kb-heading-actions">
          {badge && <button className="ks-badge" data-warning={change?.phase === "lost" || !!change?.receipt && change.receipt.status !== "applied"} onClick={() => setShowDetail(true)}>{badge}</button>}
          {!badge && previousUnknown?.review && <button className="ks-badge" data-warning="true"
            onClick={() => { editing.recall(previousUnknown.review!.reviewId); setShowDetail(true); }}>Outcome unknown</button>}
          {!change && detail?.evidence?.editDenied && <span className="kb-read-only"><Icon name="shield"/>Read only</span>}{profiles?.available && <button className="kb-button" onClick={() => profiles.open(owner.connectionId)}>Connection profile</button>}</div></header>
        <div className="kb-body" data-view={showDetail && (change || !ended && detail) ? "detail" : "keys"}><section className="kb-master" aria-labelledby="master-title">
          <header className="kb-pane-heading"><div><h2 id="master-title">Returned keys</h2><p id="batch-label">{state.description}</p></div>
            <button id="kb-restart" className="kb-button" disabled={!restart} onClick={() => askScan(false)}><Icon name="refresh"/>Restart scan</button></header>
          {!!labels.length && <div className="kb-captions" aria-hidden="true"><span>Key <small>· escaped bytes</small></span><span>Bytes</span></div>}
          <div className="kb-list-scroll"><div id="key-list" ref={options} role="listbox" aria-label="Returned keys" aria-describedby="kb-keys-help" onKeyDown={arrows}>
            {page && labels.map((label, index) => <button role="option" className="kb-row" key={index} tabIndex={focused === index ? 0 : -1} aria-selected={change ? change.source.pageId === page.pageId && change.source.index === index : detail?.index === index}
              aria-label={label + ", " + byteCount(page.keys[index].length)} onFocus={() => setFocused(index)} onClick={() => inspect(index)}>
              <span><Icon name="key"/><code><KeyName label={label} empty={!page.keys[index].length}/></code></span><small>{page.keys[index].length}</small></button>)}</div>
            {state.title && <KeyState title={state.title} body={state.body} icon={state.icon} warning={state.warning}>{ready && !owner.environmentLaunched &&
              <dl className="kb-profile-facts"><dt>Server identity</dt><dd id="key-server-identity">{connectedKeyIdentity(owner.engine).text}</dd>
                <dt>{authentication.label}</dt><dd id="key-acl-user"><bdi>{authentication.value}</bdi></dd>
                <dt>Profile revision</dt><dd id="key-profile-revision">{owner.connectionRevision}</dd></dl>}{ended && <>
              <button className="kb-button" id="kb-reopen" disabled={read.opening || !!change?.busy} onClick={() => { afterReopen.current = true; void read.reopen(); }}>{read.opening ? "Opening session…" : "Open new session"}</button>
              {read.openError && <p role="status">{read.openError}</p>}</>}</KeyState>}</div>
          <footer className="kb-page"><div><strong><Icon name={state.icon}/><span id="cursor-label">{state.status}</span></strong><span id="page-count">{state.count}</span></div>
            <button id="kb-next" className="kb-button kb-primary" disabled={!ready && !advance} onClick={() => askScan(advance)}>{ready ? "Start scan" : "Scan next"}<Icon name="arrowRight"/></button></footer></section>
          {change ? <KeyEditPane edit={editing} back={back}/> : <KeyInspector read={read} edit={editing} browse={browse} back={back} region={region} again={() => { if (detail) inspect(detail.index, true); }}/>}</div></section>
      {hash.state && <HashBrowser hash={hash} active={hashActive}/>}</main>
    <footer className="status-bar"><span className="status-field"><Icon name="plug"/><strong>{shownEnded ? "Session ended" : "Connected"}</strong></span>
      <span className="status-host" title={shown.host + ":" + shown.port}>{shown.host}:{shown.port}</span><span className="status-engine">{shown.engine}</span>
      <span className="status-field session-status" title={shown.sessionId}><Icon name="session"/><span>{shownEnded ? "Ended session" : "Key session"}</span><span className="session-id" title={shown.sessionId}>{shown.sessionId}</span></span></footer>
    <span id="kb-keys-help" className="kb-sr">Use Up, Down, Home or End to choose a key. Press Enter to inspect the selected bytes. Escape returns to this list.</span>
    <span className="kb-sr" role="status" aria-live="polite" hidden={hashActive}>{announcement}</span>
    {commands && <KeyCommands actions={actions} close={() => setCommands(false)}/>}
    {editing.confirmation && <EditConfirmation edit={editing}/>}</div>;
}

function KeyCommands({ actions, close }: { actions: { label: string; run: () => void }[]; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const sheet = dialog.current!, previous = document.activeElement; sheet.showModal(); sheet.querySelector("button")?.focus();
    return () => { sheet.close(); if (previous instanceof HTMLElement && previous.isConnected && previous.getClientRects().length) previous.focus(); };
  }, []);
  return <dialog className="kb-commands" ref={dialog} aria-labelledby="kb-commands-title" onCancel={e => { e.preventDefault(); close(); }}>
    <h2 id="kb-commands-title">Key browser commands</h2><div>{actions.length ? actions.map(action => <button key={action.label} className="kb-button" onClick={() => {
      close(); action.run();
    }}>{action.label}</button>) : <p>No commands are available for this session.</p>}</div><button className="kb-button" onClick={close}>Close</button></dialog>;
}
