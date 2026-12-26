import { useContext, useState, type ReactNode } from "react";
import type { ProfileEngine, ProfileSummary } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { DescribedChoice } from "./described-choice";
import { ExplorerActionMenu, type ExplorerMenuItem } from "./explorer-action-menu";
import { Icon, type IconName } from "./icons";
import { engineLabels, environmentLabels, profileEngine, savedLabel, type ExplorerProfiles } from "./profiles";
import { WorkspacePresentation } from "./workspace-documents";
import "./workbench-navigation.css";

export type LocalFileKind = "sqlite" | "database" | "parquet";
export type HomeSample = { open: () => void; opening: boolean; disabled?: boolean };

export type HomeConnection = {
  name: string;
  database: string;
  engine: string;
  environment?: string;
  icon?: IconName;
  browse?: () => void;
  newSql?: () => void;
  transfer?: () => void;
};

export function ConnectedHome({ connection, results, connections }: { connection: HomeConnection; connections?: () => void; results?: (node: HTMLDivElement | null) => void }) {
  const { name, database, engine, environment, icon = "database", browse, newSql, transfer } = connection;
  const shared = useContext(WorkspacePresentation);
  const all = connections ?? shared?.allConnections;
  return <section className="workbench-home" aria-label="Connected Home">
    <div className="home-inner">
      {all && <button className="text-action home-back" onClick={all}><Icon name="arrowLeft"/>All connections</button>}
      <span className="home-symbol"><Icon name={icon}/></span>
      <h2>Connected to {catalogText(icon === "keys" && database ? "Database " + database : database || name).text}</h2>
      <p className="home-target">{[name === database ? "" : name, engine, environment].filter(Boolean).map(value => catalogText(value!).text).join(" · ")}</p>
      {results && <div className="home-results" ref={results}/>}
      <div className="home-actions">
        {browse && <button className="sql-button sql-primary" aria-label={icon === "keys" ? "Browse keys in database " + database : undefined} onClick={browse}><Icon name={icon}/>{icon === "collection" ? "Browse collections" : icon === "keys" ? "Browse keys" : icon === "file" ? "Browse data" : !database ? "Choose database in Explorer" : "Browse tables"}</button>}
        {newSql && <button className="sql-button" onClick={newSql}><Icon name="code"/>New SQL</button>}
        {transfer && <button className="sql-button" onClick={transfer}><Icon name="activity"/>Transfer data…</button>}
      </div>
    </div>
  </section>;
}

export function ProfilesHome({ profiles, create, setup, openWorkspace, sample, openFile, connected, busy, failure, open, actions, fallback }: {
  profiles: ExplorerProfiles;
  create?: () => void;
  setup?: (engine: ProfileEngine) => void;
  openWorkspace?: () => void;
  sample?: HomeSample;
  openFile?: (kind: LocalFileKind) => void;
  connected?: (profile: ProfileSummary) => boolean;
  busy?: (profile: ProfileSummary) => boolean;
  failure?: (profile: ProfileSummary) => string | undefined;
  open?: (profile: ProfileSummary) => void;
  actions?: (profile: ProfileSummary) => ExplorerMenuItem[];
  fallback?: ReactNode;
}) {
  const { list, loading, failed } = profiles;
  const saved = list.length > 0;
  const [search, setSearch] = useState("");
  const searchable = list.length > 6 || !!profiles.after;
  const query = searchable ? search.trim().toLowerCase() : "";
  const matches = query ? list.filter(({ fields }) => [fields.name, engineLabels[profileEngine(fields)],
    environmentLabels[fields.environment]].some(text => text.toLowerCase().includes(query))) : list;
  const first = !saved && !loading && !failed && setup;
  const sampleBusy = !!sample && (sample.opening || !!sample.disabled);
  return <section className="workbench-home" aria-label="Home">
    <div className="home-inner">
      {!first && <span className="home-symbol"><Icon name="workspace"/></span>}
      <h2>{saved ? "Connect to a database" : loading || failed || !profiles.available ? "Local workspace" : "Set up your first connection"}</h2>
      {loading && !saved && <p role="status">Loading saved connections…</p>}
      {first ? <>
        <p>Choose a server type to enter its address, or open a local file.</p>
        <div className="home-engines" role="group" aria-label="Connect to a server">
          {(Object.keys(engineLabels) as ProfileEngine[]).map(engine => <button type="button" key={engine}
            disabled={sample?.opening} aria-label={"Set up " + engineLabels[engine]} onClick={() => setup(engine)}>
            <Icon name={engine === "mongodb" ? "collection" : engine === "redis" || engine === "valkey" ? "keys" : "database"}/>
            {engineLabels[engine]}
          </button>)}
        </div>
      </> : !saved && !loading && !failed && (fallback ?? <p>Add a database to browse its objects and work with its data.</p>)}
      {failed && <p role="status">Couldn’t load saved connections. <button className="text-action" disabled={loading} onClick={() => void profiles.reload()}>Reload profiles</button></p>}
      {saved && searchable && <div className="home-search">
        <input type="search" aria-label="Find a saved connection" placeholder="Find by name, engine or environment…"
          value={search} maxLength={128} onChange={event => setSearch(event.target.value)}/>
        {query && <small role="status">{matches.length ? matches.length + " of " + list.length + " loaded connections" : "No matching connections loaded"}</small>}
      </div>}
      {saved && <ul className="home-profiles" aria-label="Saved connections">{matches.map(profile => {
        const engine = profileEngine(profile.fields);
        const name = savedLabel(profile, list);
        const current = connected?.(profile) ?? false;
        const pending = busy?.(profile) ?? false;
        const message = failure?.(profile);
        const label = pending ? "Connecting…" : current ? "Open" : message ? "Retry" : open ? "Connect" : "Edit profile";
        const entry = <button className="home-profile" disabled={pending}
          aria-label={label + " " + name} title={name}
          aria-describedby={message ? "home-error-" + profile.id : undefined}
          onClick={() => open ? open(profile) : profiles.open(profile.id)}>
          <Icon name={profile.fields.key ? "keys" : profile.fields.mongo ? "collection" : "database"}/>
          <span><strong>{name}</strong><small>{engineLabels[engine]} · {environmentLabels[profile.fields.environment]} · {current ? "Connected" : "Disconnected"}</small></span>
          <span className="home-profile-action">{label}</span>
        </button>;
        return <li key={profile.id}>
          <div className="home-profile-line">{actions ? <ExplorerActionMenu anchor={entry} label={"Actions for " + profile.fields.name} items={actions(profile)}/> : entry}</div>
          {message && <p className="home-profile-error" id={"home-error-" + profile.id} role="status">{message} <button className="text-action" onClick={() => profiles.open(profile.id)}>Edit profile</button></p>}
        </li>;
      })}</ul>}
      {(sample || openFile) && <>
        {saved && <h3 className="home-kicker">Open something else</h3>}
        <div className="home-choices">
          {sample && <DescribedChoice className="home-choice" disabled={sampleBusy} onClick={sample.open} icon={<Icon name="database"/>}
            description="Explore customers and orders on this device. Changes reset when you disconnect.">
            {sample.opening ? "Opening sample…" : "Try a sample database"}
          </DescribedChoice>}
          {openFile && <div className="home-file">
            <div><Icon name="folder"/><div><strong>Open a file</strong><small>Start with read-only access.</small></div></div>
            <div className="home-formats" role="group" aria-label="Open a local file">
              {(["sqlite", "database", "parquet"] as const).map(kind =>
                <button key={kind} className="sql-button" disabled={sample?.opening} onClick={() => openFile(kind)}>
                  {{ sqlite: "SQLite file", database: "DuckDB file", parquet: "Parquet file" }[kind]}
                </button>)}
            </div>
          </div>}
        </div>
        {sample?.disabled && !sample.opening && <p role="status">Disconnect an unused connection to open another one.</p>}
        {sample?.opening && <p role="status">Opening a temporary database…</p>}
      </>}
      <div className="home-actions">
        {create && !first && <button className={"sql-button" + (saved ? "" : " sql-primary")} onClick={create}><Icon name="plus"/>{saved ? "Add another connection" : "Create a connection"}</button>}
        {openWorkspace && <button className="sql-button" onClick={openWorkspace}><Icon name="folder"/>Open workspace…</button>}
        {profiles.after && <button className="sql-button" disabled={loading} onClick={profiles.more}>Load more profiles</button>}
      </div>
    </div>
  </section>;
}
