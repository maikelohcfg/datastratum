import { useCallback, useEffect, useRef, useState } from "react";
import type { CSSProperties } from "react";
import type { ObjectSummary } from "../../../packages/contracts/src/index";
import { CatalogExplorer, SideHeading, type CatalogRead } from "./catalog";
import { Icon, type IconName } from "./icons";
import { clamp, CommandPalette, navigateTabs, Splitter, useLayout, usePaneSize, type Command } from "./layout";
import { closedProfileMessage, type SessionContext, type Target } from "./native";
import { NewConnection, SavedProfiles, profileApi, type ExplorerProfiles } from "./profiles";

const areas = ["Explorer", "Queries", "Activity"] as const;
type Area = typeof areas[number];
const areaIcons: Record<Area, IconName> = { Explorer: "database", Queries: "code", Activity: "activity" };
const modifier = /Mac|iPhone|iPad/i.test(navigator.platform) ? "⌘" : "Ctrl";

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
      {target.connectionName !== target.environment && <span className="target-connection" title="Connection">{target.connectionName}</span>}
      <Icon name="database" /><strong className="target-database" title={target.database}>{target.database}</strong>
      <span className="target-slash" aria-hidden="true">/</span><span className="target-schema" title={target.schema}>{target.schema}</span>
    </section>
  );
}

function SessionStatus({ context }: { context: SessionContext }) {
  const target = context.state === "connected" ? context.target : null;
  return (
    <footer className="status-bar" aria-label="Session status">
      <span className="status-field" aria-live="polite"><Icon name="plug" /><strong>{connectionState(context)}</strong></span>
      {target && <>
        <span className="status-host" title="Server address">{target.host.includes(":") ? `[${target.host}]` : target.host}:{target.port}</span>
        <span className="status-engine" title="Database engine">{target.engine}</span>
      </>}
      <span className="status-field session-status"><Icon name="session" />
        {target ? <><span>Session</span><span className="session-id" title={target.sessionId}>{target.sessionId}</span></>
          : <span>{context.state === "disconnected" || context.state === "profile_closed" ? "No active session" : "Session unknown"}</span>}
      </span>
      {target && <span className="status-field status-transaction" title="Transaction state">
        <Icon name={target.transaction === "Idle" ? "check" : "activity"} /><span>Transaction</span><span>{target.transaction}</span>
      </span>}
    </footer>
  );
}

function EmptyWorkspace({ context }: { context: SessionContext }) {
  const detail = {
    connected: "Select an object in Explorer to inspect its metadata.",
    disconnected: "Database objects appear here when a session is connected.",
    profile_closed: context.state === "profile_closed" ? closedProfileMessage(context.changed) : "",
    loading: "Reading the current session…",
    unavailable: "The workbench could not read its session.",
  }[context.state];
  return (
    <div className="empty-workspace">
      <span className="empty-icon"><Icon name="workspace" /></span>
      <h2>No object open</h2><p>{detail}</p>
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

export function Workbench({ context, refresh, checkCurrent, profiles }: {
  context: SessionContext; refresh: () => void; checkCurrent: () => void; profiles: ExplorerProfiles;
}) {
  const target = context.state === "connected" ? context.target : null;
  const [layout, setLayout] = useLayout();
  const [area, setArea] = useState<Area>("Explorer");
  const [objectTabs, setObjectTabs] = useState<ObjectSummary[]>([]);
  const [activeName, setActiveName] = useState<string | null>(null);
  const [output, setOutput] = useState<"Results" | "Messages">("Results");
  const [latest, setLatest] = useState<CatalogRead | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [disconnectError, setDisconnectError] = useState<string | null>(null);
  const disconnectPending = useRef(false);
  const dock = useRef<HTMLDivElement>(null);
  const { width, height } = usePaneSize(dock);
  const sideMax = Math.min(400, Math.floor(width * 0.4));
  const sideMin = Math.min(sideMax, 180);
  const defaultSideWidth = width > 1100 ? 250 : width > 850 ? 220 : 190;
  const sideWidth = clamp(layout.sideWidth ?? defaultSideWidth, sideMin, sideMax);
  const resultsMax = Math.max(0, height - 110);
  const resultsMin = Math.min(198, resultsMax);
  const resultsHeight = clamp(layout.resultsHeight ?? height * 0.49, resultsMin, resultsMax);
  const activeIndex = objectTabs.findIndex(object => object.name === activeName);
  const activeObject = objectTabs[activeIndex];
  const activeTabId = activeObject ? `object-tab-${activeIndex}` : "workspace-tab";
  const resultsVisible = !activeObject && layout.resultsOpen;
  const explorerVisible = area === "Explorer" && layout.sideOpen;

  const showArea = useCallback((nextArea: Area) => {
    setArea(nextArea);
    setLayout(previous => previous.sideOpen ? previous : { ...previous, sideOpen: true });
  }, [setLayout]);
  const toggleSide = useCallback(() => {
    const focus = document.activeElement;
    if (document.getElementById("side-panel")?.contains(focus)
      || (focus?.getAttribute("aria-controls") === "side-panel" && focus.getAttribute("role") === "separator")) {
      document.getElementById("toggle-side")?.focus();
    }
    setLayout(previous => ({ ...previous, sideOpen: !previous.sideOpen }));
  }, [setLayout]);
  const toggleResults = useCallback(() => {
    if (activeObject) return;
    if (document.getElementById("results-panel")?.contains(document.activeElement)) document.getElementById("toggle-results")?.focus();
    setLayout(previous => ({ ...previous, resultsOpen: !previous.resultsOpen }));
  }, [activeObject, setLayout]);

  useEffect(() => {
    function shortcut(event: globalThis.KeyboardEvent) {
      if (document.querySelector(".profile-sheet[open]")) return;
      if ((!event.metaKey && !event.ctrlKey) || event.altKey || event.shiftKey || event.isComposing || event.repeat) return;
      const key = event.key.toLowerCase();
      if (key === "k") { event.preventDefault(); setPaletteOpen(open => !open); }
      else if (key === "b" && !paletteOpen) { event.preventDefault(); toggleSide(); }
      else if (key === "j" && !paletteOpen && !activeObject) { event.preventDefault(); toggleResults(); }
    }
    window.addEventListener("keydown", shortcut);
    return () => window.removeEventListener("keydown", shortcut);
  }, [paletteOpen, toggleSide, toggleResults, activeObject]);

  function inspect(object: ObjectSummary) {
    setObjectTabs(previous => previous.some(tab => tab.name === object.name) ? previous : [...previous, object]);
    setActiveName(object.name);
  }
  function closeObject(name: string) {
    const index = objectTabs.findIndex(object => object.name === name);
    const next = objectTabs.filter(object => object.name !== name);
    const nextIndex = Math.min(index, next.length - 1);
    setObjectTabs(next);
    if (activeName === name) {
      setActiveName(next[nextIndex]?.name ?? null);
      requestAnimationFrame(() => document.getElementById(nextIndex < 0 ? "workspace-tab" : `object-tab-${nextIndex}`)?.focus());
    }
  }
  async function disconnectCurrent() {
    if (!target || disconnectPending.current) return;
    disconnectPending.current = true;
    try {
      await profileApi.disconnect(target.connectionId, target.sessionId);
    } catch (reason) {
      setDisconnectError(typeof reason === "string" ? reason : "Couldn’t disconnect the current session.");
      showArea("Explorer");
    } finally {
      await Promise.all([checkCurrent(), profiles.reload()]);
      disconnectPending.current = false;
    }
  }
  const commands: Command[] = [
    { label: "Show Explorer", run: () => showArea("Explorer") },
    { label: "Show saved queries", run: () => showArea("Queries") },
    { label: "Show activity", run: () => showArea("Activity") },
    { label: "Show workspace", run: () => setActiveName(null) },
    ...(profiles.available ? [{ label: "New connection", run: () => profiles.open(null) }] : []),
    ...(target ? [{ label: "Disconnect current session", run: () => void disconnectCurrent() }] : []),
    { label: "Toggle side panel", shortcut: modifier + " B", run: toggleSide },
    ...(!activeObject ? [{ label: "Toggle results panel", shortcut: modifier + " J", run: toggleResults }] : []),
    ...objectTabs.map(object => ({ label: `Inspect ${target?.schema}.${object.name}`, run: () => setActiveName(object.name) })),
  ];

  return (
    <div className="workbench" style={{ "--side-width": (layout.sideOpen ? sideWidth : 0) + "px" } as CSSProperties}>
      <nav className="rail" aria-label="Workbench areas">
        <div className="brand" title="DataStratum"><span className="brand-mark" aria-hidden="true"><b /><b /><b /></span></div>
        {areas.map(name => <button className="rail-button" key={name} aria-controls="side-panel"
          aria-pressed={area === name && layout.sideOpen} onClick={() => showArea(name)}><Icon name={areaIcons[name]} />{name}</button>)}
      </nav>
      <header className="top-bar">
        <strong className="wordmark">DataStratum</strong><span className="divider" />
        <span className="workspace-name"><Icon name="workspace" />Local workspace</span>
        <div className="header-actions">
          <button id="open-commands" className="command-button" aria-haspopup="dialog" aria-expanded={paletteOpen}
            aria-label="Find a command" aria-keyshortcuts="Control+K Meta+K" onClick={() => setPaletteOpen(true)}>
            <Icon name="search" /><span>Find a command</span><kbd>{modifier} K</kbd></button>
          <div className="panel-toggles" role="group" aria-label="Panel visibility">
            <button id="toggle-side" className="icon-button" aria-label="Toggle side panel" aria-controls="side-panel"
              aria-keyshortcuts="Control+B Meta+B" title={`Toggle side panel (${modifier} B)`} aria-pressed={layout.sideOpen} onClick={toggleSide}><Icon name="side" /></button>
            <button id="toggle-results" className="icon-button" aria-label="Toggle results panel" aria-controls="results-panel"
              aria-keyshortcuts="Control+J Meta+J" title={`Toggle results panel (${modifier} J)`} aria-pressed={resultsVisible}
              disabled={!!activeObject} onClick={toggleResults}><Icon name="bottom" /></button>
          </div>
        </div>
      </header>
      <aside id="side-panel" className="side-panel" aria-label="Workspace navigation" hidden={!layout.sideOpen}>
        {target && <CatalogExplorer target={target} visible={explorerVisible} selected={activeName} inspect={inspect}
          onRead={setLatest} checkCurrent={checkCurrent} profiles={profiles} />}
        {!target && area === "Explorer" && <>
          <SideHeading name="Explorer"><NewConnection profiles={profiles} /></SideHeading><h2 className="side-section">Connections</h2>
          <div className="side-note" role="status"><Icon name="plug" /><span>{context.state === "disconnected" || context.state === "profile_closed" ? "No active connections."
            : context.state === "loading" ? "Checking connection…" : "Couldn’t read the current session."}
            {context.state === "unavailable" && context.sqlstate && <small className="error-code">SQLSTATE {context.sqlstate}</small>}</span></div>
          {context.state === "unavailable" && <button className="text-action side-retry" onClick={refresh}>Try again</button>}
        </>}
        {area === "Explorer" && <SavedProfiles profiles={profiles} activeId={target?.connectionId} />}
        {area === "Explorer" && disconnectError && <p className="side-note" role="status">{disconnectError}</p>}
        {area === "Queries" && <><SideHeading name="Queries" /><h2 className="side-section">Saved queries</h2>
          <p className="side-note"><Icon name="code" />No saved queries to display.</p></>}
        {area === "Activity" && <><SideHeading name="Activity" /><h2 className="side-section">Current session</h2>
          {latest ? <div className="side-note"><Icon name="check" /><span title={latest.operation}>Read schema {latest.schema}
            <small>{latest.count} {latest.count === 1 ? "object" : "objects"} on the last page</small></span></div>
            : <p className="side-note"><Icon name="activity" />No session activity to display.</p>}</>}
      </aside>
      {layout.sideOpen && <Splitter side value={sideWidth} min={sideMin} max={sideMax}
        onResize={sideWidth => setLayout(previous => ({ ...previous, sideWidth }))} />}
      <main className="workspace-main" aria-label="Workbench">
        <div className="editor-tabs" role="tablist" aria-label="Workspace tabs" onKeyDown={navigateTabs}>
          <button role="tab" className="editor-tab" id="workspace-tab" aria-selected={!activeObject}
            tabIndex={activeObject ? -1 : 0} aria-controls="workspace-panel" onClick={() => setActiveName(null)}>
            <Icon name="workspace" />Workspace</button>
          {objectTabs.map((object, index) => <button key={object.name} role="tab" className="editor-tab" id={`object-tab-${index}`}
            aria-selected={activeName === object.name} tabIndex={activeName === object.name ? 0 : -1}
            title={`${target?.schema}.${object.name}`} aria-controls="workspace-panel" onClick={() => setActiveName(object.name)}
            onKeyDown={event => { if (event.key === "Delete") { event.preventDefault(); closeObject(object.name); } }}>
            <Icon name="table" /><span>{target?.schema}.{object.name}</span></button>)}
        </div>
        <TargetBar context={context} />
        <div className="workspace-dock" id="workspace-panel" ref={dock} role="tabpanel" aria-labelledby={activeTabId} tabIndex={0}>
          {activeObject && target ? <ObjectDetails object={activeObject} target={target} close={() => closeObject(activeObject.name)} />
            : <EmptyWorkspace context={context} />}
          <section id="results-panel" className="results-panel" aria-label="Output" hidden={!resultsVisible}
            style={{ height: resultsHeight + "px" }}>
            {resultsVisible && <Splitter side={false} value={resultsHeight} min={resultsMin} max={resultsMax}
              onResize={resultsHeight => setLayout(previous => ({ ...previous, resultsHeight }))} />}
            <div className="output-tabs" role="tablist" aria-label="Output panels" onKeyDown={navigateTabs}>
              {(["Results", "Messages"] as const).map(name => <button key={name} id={`tab-${name}`} role="tab" className="output-tab"
                aria-controls="output-pane" aria-selected={output === name} tabIndex={output === name ? 0 : -1} onClick={() => setOutput(name)}>
                <Icon name={name === "Results" ? "table" : "message"} />{name}</button>)}
            </div>
            <div className="empty-output" id="output-pane" role="tabpanel" aria-labelledby={`tab-${output}`} tabIndex={0}>
              {output === "Results" ? "No query results." : "No execution messages."}
            </div>
          </section>
        </div>
      </main>
      <SessionStatus context={context} />
      {paletteOpen && <CommandPalette commands={commands} dismiss={() => setPaletteOpen(false)} />}
    </div>
  );
}
