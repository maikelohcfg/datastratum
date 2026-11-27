import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { SideHeading } from "./catalog";
import { Icon } from "./icons";
import { CommandPalette } from "./layout";
import { admittedMysqlIdentity, mysqlFamily } from "./mysql-profile";
import { signalReady, type Target } from "./native";
import { engineLabels, environmentLabels, NewConnection, SavedProfiles, type ExplorerProfiles } from "./profiles";

export default function MysqlWorkbench({ target, profiles }: { target: Target; profiles: ExplorerProfiles }) {
  const [side, setSide] = useState(() => !window.matchMedia("(max-width: 740px)").matches);
  const [palette, setPalette] = useState(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const engine = mysqlFamily(target.engine);
  const identity = target.mysqlIdentity;
  const confirmed = !!engine && !target.environmentLaunched && !!target.mysqlUsername && admittedMysqlIdentity(identity, engine, target.database)
    && target.engine === engineLabels[engine] + " " + identity?.version;
  const environment = environmentLabels[target.environment.toLowerCase() as keyof typeof environmentLabels] ?? target.environment;
  const endpoint = (target.host.includes(":") && !target.host.startsWith("[") ? "[" + target.host + "]" : target.host) + ":" + target.port;
  useLayoutEffect(() => { heading.current?.focus({ preventScroll:true }); }, [target.sessionId]);
  useEffect(() => { if (confirmed) signalReady(target.sessionId, "database-connection"); }, [confirmed, target.sessionId]);
  useEffect(() => {
    const narrow = window.matchMedia("(max-width: 740px)");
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
      <button className="tree-line connection-line" onClick={open}><span className="server-icon"><Icon name="database"/></span>
        <span className="server-name"><strong>{target.connectionName}</strong><small>{engine && engineLabels[engine]}</small></span>
        {confirmed && <span className="connection-dot" title="Connected"/>}</button>
      <SavedProfiles profiles={profiles} activeId={target.connectionId}/>
    </aside>
    <main className="workspace-main mysql-space" aria-labelledby="workspace-title">
      <section className="mysql-receipt" aria-labelledby="workspace-title">
        <header className="mysql-receipt-head"><span className="mysql-glyph"><Icon name="database"/></span><div>
          <div className="eyebrow">{engine && engineLabels[engine]}</div><h1 id="workspace-title" ref={heading} tabIndex={-1}>Database connection</h1></div>
          <button className="mysql-profile-action" onClick={open}>Connection profile</button></header>
        <div className="mysql-receipt-target"><span className="profile-target-tag" data-environment={target.environment.toLowerCase()}>{environment}</span>
          <strong><bdi>{target.connectionName}</bdi></strong><span>/</span><code><bdi>{target.database}</bdi></code></div>
        <div className="mysql-receipt-facts"><strong>{confirmed ? "Session open" : "Session not confirmed"}</strong>
          {confirmed && engine && identity?.family ? <dl aria-label="Connected session details">
            <dt>Configured family</dt><dd id="workspace-configured">{engineLabels[engine]}</dd>
            <dt>Server reported</dt><dd id="workspace-identity"><bdi>{engineLabels[identity.family] + " " + identity.version}</bdi></dd>
            <dt>Database user</dt><dd id="workspace-user"><bdi>{target.mysqlUsername}</bdi></dd>
            <dt>Verified TLS hostname</dt><dd id="workspace-tls"><bdi>{target.host}</bdi></dd>
            <dt>Profile revision</dt><dd id="workspace-revision">{target.connectionRevision}</dd>
          </dl> : <p role="status">Reopen the saved profile to check its current session.</p>}</div>
        <footer className="mysql-receipt-foot"><Icon name="plug"/><span>{confirmed ? "Connected" : "Unconfirmed"}</span><code><bdi>{endpoint}</bdi></code></footer>
      </section>
    </main>
    <footer className="status-bar" aria-label="Session status"><span className="status-field"><Icon name="plug"/><strong>{confirmed ? "Connected" : "Unconfirmed"}</strong></span>
      <span className="status-host">{engine && engineLabels[engine]} · {target.database} · revision {target.connectionRevision}</span></footer>
    {palette && <CommandPalette dismiss={() => setPalette(false)} commands={[
      { label: "Connection profile", run: open }, { label: "New connection", run: () => profiles.open(null) },
      { label: "Toggle side panel", run: () => setSide(value => !value) },
    ]}/>}
  </div>;
}
