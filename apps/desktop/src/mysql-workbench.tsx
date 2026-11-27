import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { SideHeading } from "./catalog";
import { Icon } from "./icons";
import { CommandPalette, navigateTabs } from "./layout";
import { MysqlCatalog } from "./mysql-catalog";
import { useMysqlCatalog, type SourceStatus } from "./mysql-catalog-data";
import { admittedMysqlIdentity, mysqlFamily } from "./mysql-profile";
import { signalReady, type Target } from "./native";
import { engineLabels, environmentLabels, NewConnection, SavedProfiles, type ExplorerProfiles } from "./profiles";

export default function MysqlWorkbench({ target, profiles, status, checkCurrent, onBrowse }: {
  target: Target; profiles: ExplorerProfiles; status:SourceStatus; checkCurrent:()=>void; onBrowse:()=>void;
}) {
  const [side, setSide] = useState(() => !window.matchMedia("(max-width: 960px)").matches);
  const [palette, setPalette] = useState(false);
  const [branch, setBranch] = useState(true);
  const [opened, setOpened] = useState(false);
  const [panel, setPanel] = useState<"connection" | "catalog">("connection");
  const heading = useRef<HTMLHeadingElement>(null);
  const engine = mysqlFamily(target.engine);
  const identity = target.mysqlIdentity;
  const confirmed = !!engine && !target.environmentLaunched && !!target.mysqlUsername && admittedMysqlIdentity(identity, engine, target.database)
    && target.engine === engineLabels[engine] + " " + identity?.version;
  const catalog = useMysqlCatalog(target,confirmed ? status : "unconfirmed",checkCurrent);
  const active = confirmed && catalog.status === "active";
  const environment = environmentLabels[target.environment.toLowerCase() as keyof typeof environmentLabels] ?? target.environment;
  const endpoint = (target.host.includes(":") && !target.host.startsWith("[") ? "[" + target.host + "]" : target.host) + ":" + target.port;
  useLayoutEffect(() => { heading.current?.focus({ preventScroll:true }); }, [target.sessionId]);
  useEffect(() => { if (active) signalReady(target.sessionId, "database-connection"); }, [active, target.sessionId]);
  useEffect(() => {
    const narrow = window.matchMedia("(max-width: 960px)");
    const resize = () => setSide(!narrow.matches);
    const shortcut = (event: KeyboardEvent) => {
      if (document.querySelector("dialog[open]") || !(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey) return;
      if (event.key.toLowerCase() === "b") { event.preventDefault(); setSide(value => !value); }
      if (event.key.toLowerCase() === "k") { event.preventDefault(); setPalette(true); }
    };
    narrow.addEventListener("change", resize); window.addEventListener("keydown", shortcut);
    return () => { narrow.removeEventListener("change", resize); window.removeEventListener("keydown", shortcut); };
  }, []);
  const open = () => profiles.open(target.connectionId);
  function showPanel(next: "catalog" | "connection") {
    const firstRead = next === "catalog" && !opened;
    if (firstRead) {
      if (!active) return;
      onBrowse(); setOpened(true); catalog.refresh();
    }
    if (window.matchMedia("(max-width:960px)").matches) setSide(false);
    setPanel(next);
    requestAnimationFrame(() => { if (!document.querySelector("dialog[open]")) document.getElementById(firstRead ? "objects-heading" : "tab-" + next)?.focus({preventScroll:true}); });
  }
  return <div className="workbench mysql-shell" data-side={side}>
    <nav className="rail" aria-label="Workbench areas"><div className="brand" title="DataStratum"><span className="brand-mark" aria-hidden="true"><b/><b/><b/></span></div>
      <button className="rail-button" aria-controls="mysql-side" aria-pressed={side} onClick={() => setSide(value => !value)}><Icon name="database"/>Explorer</button>
      <button className="rail-button" disabled><Icon name="code"/>Queries</button><button className="rail-button" disabled><Icon name="activity"/>Activity</button>
    </nav>
    <header className="top-bar"><strong className="wordmark">DataStratum</strong><span className="divider"/>
      <span className="workspace-name"><Icon name="workspace"/>Local workspace</span>
      <div className="header-actions"><button id="open-commands" className="command-button" aria-label="Find a command" aria-haspopup="dialog" onClick={() => setPalette(true)}>
        <Icon name="search"/><span>Find a command</span><kbd>{/Mac/.test(navigator.platform) ? "⌘ K" : "Ctrl K"}</kbd></button>
        <button className="icon-button" aria-label="Toggle side panel" aria-controls="mysql-side" aria-pressed={side} onClick={() => setSide(value => !value)}><Icon name="side"/></button></div>
    </header>
    <aside id="mysql-side" className="side-panel" aria-label="Workspace navigation" hidden={!side}>
      <SideHeading name="Explorer"><NewConnection profiles={profiles}/></SideHeading><h2 className="side-section">Connections</h2>
      <button className="tree-line connection-line" aria-controls="mysql-tree" aria-expanded={branch} onClick={() => setBranch(value => !value)}>
        <Icon name="chevron" className="branch-arrow"/><span className="server-icon"><Icon name="database"/></span>
        <span className="server-name"><strong>{target.connectionName}</strong><small>{engine && engineLabels[engine]}</small></span>
        {active && <span className="connection-dot" title="Connected"/>}</button>
      <div className="branch-children mc-tree" id="mysql-tree" hidden={!branch}>
        <button className="tree-item" aria-current={panel === "connection"} onClick={() => showPanel("connection")}><Icon name="plug"/>Connection</button>
        <button className="tree-item" aria-current={panel === "catalog"} disabled={!active && !opened} onClick={() => showPanel("catalog")}><Icon name="schema"/>Database catalog</button>
      </div>
      <SavedProfiles profiles={profiles} activeId={active ? target.connectionId : undefined}/>
    </aside>
    <main className="workspace-main" aria-label="Database workspace">
      <div className="editor-tabs" role="tablist" aria-label="Open documents" onKeyDown={navigateTabs}>
        <button className="editor-tab" id="tab-connection" role="tab" aria-selected={panel === "connection"} aria-controls="mysql-connection" tabIndex={panel === "connection" ? 0 : -1}
          onClick={() => showPanel("connection")}><Icon name="plug"/>Connection</button>
        {opened && <button className="editor-tab" id="tab-catalog" role="tab" aria-selected={panel === "catalog"} aria-controls="mysql-catalog" tabIndex={panel === "catalog" ? 0 : -1}
          onClick={() => showPanel("catalog")}><Icon name="schema"/>Database catalog</button>}</div>
      <section id="mysql-connection" className="mysql-space" role="tabpanel" aria-labelledby="tab-connection" hidden={panel !== "connection"}>
      <section className="mysql-receipt" aria-labelledby="workspace-title">
        <header className="mysql-receipt-head"><span className="mysql-glyph"><Icon name="database"/></span><div>
          <div className="eyebrow">{engine && engineLabels[engine]}</div><h1 id="workspace-title" ref={heading} tabIndex={-1}>Database connection</h1></div>
          <button className="mysql-profile-action" onClick={open}>Connection profile</button></header>
        <div className="mysql-receipt-target"><span className="profile-target-tag" data-environment={target.environment.toLowerCase()}>{environment}</span>
          <strong><bdi>{target.connectionName}</bdi></strong><span>/</span><code><bdi>{target.database}</bdi></code></div>
        <div className="mysql-receipt-facts"><strong>{active ? "Session open" : catalog.status === "revised" ? "Saved profile changed" : catalog.status === "closed" ? "Session closed" : "Session not confirmed"}</strong>
          {active && engine && identity?.family ? <dl aria-label="Connected session details">
            <dt>Configured family</dt><dd id="workspace-configured">{engineLabels[engine]}</dd>
            <dt>Server reported</dt><dd id="workspace-identity"><bdi>{engineLabels[identity.family] + " " + identity.version}</bdi></dd>
            <dt>Database user</dt><dd id="workspace-user"><bdi>{target.mysqlUsername}</bdi></dd>
            <dt>Verified TLS hostname</dt><dd id="workspace-tls"><bdi>{target.host}</bdi></dd>
            <dt>Profile revision</dt><dd id="workspace-revision">{target.connectionRevision}</dd>
          </dl> : <dl><dt>Saved profile</dt><dd><bdi>{target.connectionName}</bdi></dd><dt>Database</dt><dd><bdi>{target.database}</bdi></dd>
            <dt>Previous revision</dt><dd>{target.connectionRevision}</dd></dl>}</div>
        <footer className="mysql-receipt-foot"><Icon name="plug"/><span>{active ? "Connected" : catalog.status === "unconfirmed" ? "Unconfirmed" : "Disconnected"}</span>
          {active && <><span>·</span><code><bdi>{endpoint}</bdi></code></>}<button id="mysql-browse" className="mc-button primary" disabled={!active}
            onClick={() => showPanel("catalog")}>Browse objects<Icon name="chevron"/></button></footer>
      </section></section>
      {opened && <MysqlCatalog target={target} environment={environment} catalog={catalog} visible={panel === "catalog"} openProfile={open} checkCurrent={checkCurrent}/>}
    </main>
    <footer className="status-bar" aria-label="Session status"><span className="status-field"><Icon name="plug"/><strong>{active ? "Connected" : catalog.status === "unconfirmed" ? "Unconfirmed" : "Disconnected"}</strong></span>
      <span>{engine && engineLabels[engine]}</span><span className="mc-revision">{active ? "Profile revision " : "Previous revision "}{target.connectionRevision}</span></footer>
    {palette && <CommandPalette dismiss={() => setPalette(false)} commands={[
      { label: "Connection profile", run: open }, { label: "New connection", run: () => profiles.open(null) },
      { label: "Database connection", run: () => showPanel("connection") }, ...(active ? [{label:"Browse objects",run:() => showPanel("catalog")}] : []),
      { label: "Toggle side panel", run: () => setSide(value => !value) },
    ]}/>}
  </div>;
}
