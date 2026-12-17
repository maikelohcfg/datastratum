import {DurationPicker} from "./ai-access-duration";
import type {Replacement} from "./ai-access-replacement";
import {PolicyControls,previousPolicy,presetPolicy,grantedCapabilities,type Policy} from "./ai-permissions-editor";
import { useId, useState } from "react";
import type { McpAccessOptions, McpSetMode, McpSetScope, McpSetSelection } from "../../../packages/contracts/src/index";
import { accessCapabilities, type AccessCapability } from "./ai-access-native";
import { SqlAccessOptions, starterCaps } from "./ai-access-options";
import { AccessWarnings } from "./ai-access-review";
import { catalogText } from "./catalog-identifier";
import { validCaps } from "./mcp-sql-native";

export const databaseModes = {
  selected: "Selected",
  current: "All current user databases",
  future: "All current and future user databases",
} satisfies Record<McpSetMode, string>;

function PermissionChoice({label, available, value, fallback, change}: {
  label:string; available:AccessCapability[]; value?:Policy; fallback?:Policy; change:(value?:Policy)=>void;
}) {
  if (!fallback && value) return <PolicyControls label={label} available={available} value={value} change={change}/>;
  return <>
    <label className="mcp-check"><input type="checkbox" checked={!!value} aria-label={label + " · Override default"}
      onChange={e=>change(e.target.checked ? fallback : undefined)}/>Override default</label>
    {value && <PolicyControls label={label} available={available} value={value} change={change}/>}
  </>;
}

export function DatabaseSelection({ persistent=false,replacement, scope, disabled, prepare, loading, problem, clearProblem, enableProduction }: {
  persistent?:boolean;replacement?:Extract<Replacement,{kind:"set"}>;
  scope: McpSetScope; disabled: boolean; prepare: (selection: McpSetSelection) => void; loading: boolean;
  problem: string; clearProblem: () => void; enableProduction: () => void;
}) {
  const { server, databases, remaining } = scope;
  const group = useId();
  const productionOff = server.environment.toLowerCase() === "production" && server.capabilities.includes("sql") && !server.productionEnabled;
  const available = accessCapabilities.filter(key => server.capabilities.includes(key) && !(key === "sql" && productionOff));
  const [mode, setMode] = useState<McpSetMode>("selected");
  const [chosen, setChosen] = useState(()=>new Set(replacement?.members.filter(g=>!replacement.set.excluded.includes(g.scope.database) && databases.some(db=>db.name===g.scope.database && !db.shared)).map(g=>g.scope.database)));
  const [showSystem, setShowSystem] = useState(databases.some(db=>db.system && chosen.has(db.name)));
  const [search, setSearch] = useState("");
  const [defaults, setDefaults] = useState(()=>replacement ? previousPolicy(replacement.set.defaults,available) : presetPolicy("explore",available));
  const [overrides, setOverrides] = useState(()=>new Map<string,Policy>(replacement?.members.filter(g=>chosen.has(g.scope.database)).map(g=>[g.scope.database,previousPolicy(g.options,available)])));
  const [minutes, setMinutes] = useState(replacement?.set.defaults.minutes ?? 15);
  const [caps, setCaps] = useState(replacement?.set.defaults.caps ?? starterCaps);
  const [automatic, setAutomatic] = useState(false);
  const manual = mode === "selected";
  const future = mode === "future";
  const [previous, setPrevious] = useState(databases);
  const [removed, setRemoved] = useState<string[]>([]);
  // Reconcile before rendering a refreshed inventory, even when a search
  // hides the affected databases or the user changes scope afterwards.
  if (previous !== databases) {
    const inventory = new Map(databases.map(db => [db.name, db]));
    const lost = previous.filter(db => {
      const next = inventory.get(db.name);
      return (chosen.has(db.name) || overrides.has(db.name) || (!manual && !db.system && !db.shared))
        && (!next || next.shared || next.system !== db.system);
    }).map(db => db.name);
    const excluded = new Set(lost);
    setPrevious(databases);
    setRemoved(lost);
    if (lost.length) {
      setChosen(new Set([...chosen].filter(name => !excluded.has(name))));
      setOverrides(new Map([...overrides].filter(([name]) => !excluded.has(name))));
    }
  }
  const included = databases.filter(db => manual ? chosen.has(db.name) : !db.system);
  const names = new Set(included.map(db => db.name));
  const visible = databases.filter(db => (!db.system || manual && showSystem)
    && db.name.toLocaleLowerCase().includes(search.toLocaleLowerCase()));
  const systemCount = databases.filter(db => db.system).length;
  const overlap = included.some(db => db.shared);
  const invalid = !grantedCapabilities(defaults.permissions).length || included.some(db => !grantedCapabilities((overrides.get(db.name) ?? defaults).permissions).length);
  const sql = grantedCapabilities(defaults.permissions).includes("sql") || included.some(db => grantedCapabilities((overrides.get(db.name) ?? defaults).permissions).includes("sql"));
  const futureOnly = future && !included.length;
  const ready = !disabled && (!!included.length || futureOnly && !sql && remaining > 0) && !invalid && !overlap && included.length <= remaining && (!sql || validCaps(caps));
  const options = ({ permissions }: Policy): McpAccessOptions => ({
    permissions, capabilities:grantedCapabilities(permissions), objects: null, minutes, caps: sql ? caps : starterCaps, automaticRelease: grantedCapabilities(permissions).includes("sql") && automatic,
  });

  function submit() {
    if (!ready) return;
    prepare({ mode, databases: manual ? [...names] : [], defaults: options(defaults),
      overrides: [...overrides].filter(([name]) => names.has(name)).map(([database, choice]) => ({ database, options: options(choice) })) });
  }

  return <section className="mcp-card" aria-label="Databases to share" onChange={clearProblem}>
    <header><h2>Databases to share</h2>
      <p><bdi>{catalogText(server.connectionName).text}</bdi> · {catalogText(server.environment).text} · Revision {server.connectionRevision}</p>
      <AccessWarnings warnings={server.warnings}/>
      {replacement && <p>Review starts with eligible previously shared databases selected. Future access and automatic SQL result release require a new choice.</p>}
      {!!removed.length && <div className="mcp-notice" role="alert">
        <p>These databases disappeared, changed classification or are already shared. Check the updated scope. Previous selections and overrides for them were cleared.</p>
        <ul className="ai-server-removed" tabIndex={0}>{removed.map(name =>
          <li key={name}><bdi dir="ltr">{catalogText(name).text}</bdi></li>)}</ul>
        <button type="button" onClick={() => setRemoved([])}>Dismiss</button>
      </div>}
    </header>
    <fieldset className="mcp-section ai-server-modes" disabled={disabled}><legend>Scope</legend>
      {(Object.keys(databaseModes) as McpSetMode[]).map(key => <label key={key} className="mcp-check">
        <input type="radio" name={group} checked={mode === key} onChange={() => {
          setMode(key);
          if (key === "future") setAutomatic(false);
        }}/>{databaseModes[key]}</label>)}
      <p>{manual ? "Choose individual databases. System databases are hidden by default."
        : future ? "Newly visible user databases can receive the default access while this grant is active. System databases stay excluded."
        : "Share the user databases listed now. New databases and system databases stay excluded."}</p>
    </fieldset>
    <fieldset className="mcp-section" disabled={disabled}><legend>Permissions</legend>
      <div className="ai-server-defaults">
        <div><span>Default access</span><PermissionChoice label="Default access" available={available} value={defaults}
          change={value => { if (value) {setDefaults(value); if(value.preset!=="custom") setAutomatic(!future && server.environment.toLowerCase()!=="production" && ["analyze","develop"].includes(value.preset));} }}/></div>
        <DurationPicker value={minutes} change={setMinutes} persistent={persistent}/>
      </div>
      <p>Change access for individual databases below. Metadata covers all eligible objects. To limit it to specific objects, choose One database.</p>
      {productionOff && <>
        <p>Production SQL access requires an explicit opt-in for this connection revision. Enabling it reloads this list and clears your selection.</p>
        <button type="button" onClick={enableProduction}>Enable production SQL access</button>
      </>}
    </fieldset>
    <fieldset className="mcp-section" disabled={disabled}><legend>Databases</legend>
      <div className="ai-server-picker">
        <label>Search databases<input type="text" value={search} onChange={event => setSearch(event.currentTarget.value)}/></label>
        {search && <button type="button" onClick={() => setSearch("")}>Clear search</button>}
        {manual && systemCount > 0 && <label className="mcp-check">
          <input type="checkbox" checked={showSystem} disabled={included.some(db => db.system)}
            onChange={event => setShowSystem(event.currentTarget.checked)}/>Show system databases ({systemCount})</label>}
      </div>
      <p role="status">{included.length} selected · {visible.length} shown · {remaining} shares available</p>
      <div className="ai-server-list" role="group" aria-label="Available databases" tabIndex={0}>
        {visible.map(db => {
          const display = catalogText(db.name);
          const checked = names.has(db.name);
          return <div key={db.name} className="ai-server-row" data-selected={checked}>
            <label className="mcp-check"><input type="checkbox" aria-label={display.label} checked={checked}
              disabled={!manual || db.shared || (!checked && included.length >= remaining)}
              onChange={() => {
                const updated = new Set(chosen);
                if (checked) {
                  updated.delete(db.name);
                  const reduced = new Map(overrides);
                  reduced.delete(db.name);
                  setOverrides(reduced);
                } else updated.add(db.name);
                setChosen(updated);
              }}/>
              <span><bdi dir="ltr">{display.text}</bdi>{db.system && <small>System</small>}{db.shared && <small>Already shared</small>}</span>
            </label>
            {checked && !db.shared && <div><PermissionChoice label={"Access for " + display.label} available={available} fallback={defaults}
              value={overrides.get(db.name)} change={value => {
                const updated = new Map(overrides);
                if (value) updated.set(db.name, value); else updated.delete(db.name);
                setOverrides(updated);
              }}/></div>}
          </div>;
        })}
        {!visible.length && <p>{search ? "No matching databases. Search does not change the selection." : "No eligible databases are visible."}</p>}
      </div>
      {futureOnly && <p role="status">{sql
        ? "SQL access requires a current user database to verify this login. Choose a default without SQL to share future databases."
        : "No databases will be shared now. Eligible user databases that appear before expiry can receive the default access."}</p>}
      {overlap && <p role="alert">Some databases are already shared. Choose Selected and pick unshared databases, or revoke the existing access first.</p>}
      {included.length > remaining && <p role="alert">This selection exceeds the available shares. Choose fewer databases or revoke existing shares.</p>}
      {(manual || futureOnly) && included.length === remaining && <p>The session limit has been reached. Deselect a database or revoke an existing share to add another.</p>}
      {invalid && <p role="alert">Choose permissions for the default and every selected database.</p>}
    </fieldset>
    {sql && <SqlAccessOptions engine={server.engine} disabled={disabled} caps={caps} setCaps={setCaps}
      automatic={automatic} setAutomatic={setAutomatic}/>}
    {sql && <div className="mcp-section">
      <p>These limits and the release choice apply to every database with SQL access, including overrides.</p>
    </div>}
    {problem && <div className="mcp-section"><p role="alert" className="mcp-notice">{problem}</p>
      <p>No access was granted. Adjust the selection or refresh the database list and review again.</p></div>}
    <div className="mcp-actions"><button type="button" className="mcp-primary" disabled={!ready} onClick={submit}>
      {loading ? "Preparing review…" : "Review access"}</button></div>
  </section>;
}
