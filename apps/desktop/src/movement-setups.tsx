import { useLayoutEffect, useRef, useState } from "react";
import type {
  MovementEndpoint, MovementEndpointId, MovementSetupEndpoint, MovementSetupSummary,
} from "../../../packages/contracts/src/index";
import { endpointKey } from "./use-movement-catalog";
import "./movement-setups.css";

const routeName = (endpoint: MovementSetupEndpoint) => `${endpoint.name} · ${endpoint.database} · ${endpoint.environment}`;

function endpointChoices(endpoints: MovementEndpoint[], saved: MovementSetupEndpoint, destination = false) {
  return endpoints.filter(endpoint => endpoint.engine === saved.engine && endpoint.database === saved.database
    && (!destination || !endpoint.writeBlocker));
}

function currentConnection(candidates: MovementEndpoint[], saved: MovementSetupEndpoint, choice: string | null) {
  if (choice !== null) return candidates.find(endpoint => endpointKey(endpoint) === choice);
  const matches = candidates.filter(endpoint => endpoint.name === saved.name && endpoint.environment === saved.environment);
  return matches.length === 1 ? matches[0] : undefined;
}

function SetupConnection({ title, saved, endpoints, value, choose, disabled }: {
  title: string; saved: MovementSetupEndpoint; endpoints: MovementEndpoint[]; value: string;
  choose: (key: string) => void; disabled: boolean;
}) {
  return <label>{title}
    <small>Saved as {routeName(saved)}</small>
    <select aria-label={title} value={value} disabled={disabled || !endpoints.length} onChange={event => choose(event.currentTarget.value)}>
      <option value="">{endpoints.length ? "Choose an open connection" : "Open the saved connection or file"}</option>
      {endpoints.map(endpoint => <option key={endpointKey(endpoint)} value={endpointKey(endpoint)}>{routeName(endpoint)}</option>)}
    </select>
  </label>;
}

function SetupActions({ setup, endpoints, disabled, load, remove }: {
  setup: MovementSetupSummary; endpoints: MovementEndpoint[]; disabled: boolean;
  load: (id: string, source: MovementEndpointId, destination: MovementEndpointId) => void;
  remove: (setup: MovementSetupSummary) => void;
}) {
  const sources = endpointChoices(endpoints, setup.source);
  const destinations = endpointChoices(endpoints, setup.destination, true);
  const [source, chooseSource] = useState<string | null>(null);
  const [destination, chooseDestination] = useState<string | null>(null);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const selectedSource = currentConnection(sources, setup.source, source);
  const selectedDestination = currentConnection(destinations, setup.destination, destination);
  return <>
    <p>Choose the original open connections for this setup. Loading checks the saved mappings before you review the transfer.</p>
    <div className="movement-pair-controls">
      <SetupConnection title="Setup source connection" saved={setup.source} endpoints={sources} disabled={disabled}
        value={selectedSource ? endpointKey(selectedSource) : ""} choose={chooseSource}/>
      <SetupConnection title="Setup destination connection" saved={setup.destination} endpoints={destinations} disabled={disabled}
        value={selectedDestination ? endpointKey(selectedDestination) : ""} choose={chooseDestination}/>
    </div>
    <div className="xf-buttons">
      <button type="button" className="xf-btn" disabled={disabled || !selectedSource || !selectedDestination} onClick={() => {
        if (selectedSource && selectedDestination) load(setup.id, selectedSource.id, selectedDestination.id);
      }}>Load setup</button>
      <button type="button" className="xf-btn" disabled={disabled} aria-expanded={confirmRemove}
        onClick={() => setConfirmRemove(value => !value)}>Remove setup…</button>
    </div>
    {confirmRemove && <div className="movement-setup-remove" role="group" aria-label="Confirm setup removal">
      <p>Remove “{setup.name}” from saved transfer setups?</p>
      <div className="xf-buttons">
        <button type="button" className="xf-btn" disabled={disabled} onClick={() => setConfirmRemove(false)}>Keep setup</button>
        <button type="button" className="xf-btn" disabled={disabled} onClick={() => remove(setup)}>Remove saved setup</button>
      </div>
    </div>}
  </>;
}

export function SavedMovementSetups({ setups, endpoints, disabled, load, remove }: {
  setups: MovementSetupSummary[]; endpoints: MovementEndpoint[]; disabled: boolean;
  load: (id: string, source: MovementEndpointId, destination: MovementEndpointId) => void;
  remove: (setup: MovementSetupSummary) => void;
}) {
  const [id, setId] = useState("");
  const setup = setups.find(item => item.id === id);
  if (!setups.length) return null;
  return <section className="xf-panel movement-setups" aria-label="Saved transfer setups">
    <header><h3>Saved transfer setups</h3></header>
    <div className="xf-pad movement-setup-fields">
      <label>Saved setup
        <select value={setup?.id ?? ""} disabled={disabled} onChange={event => setId(event.currentTarget.value)}>
          <option value="">Choose a setup</option>
          {setups.map(item => <option key={item.id} value={item.id}>{item.name} · {item.tableCount} {item.tableCount === 1 ? "table" : "tables"}</option>)}
        </select>
      </label>
      {setup && <SetupActions key={setup.id} setup={setup} endpoints={endpoints} disabled={disabled} load={load} remove={remove}/>}
    </div>
  </section>;
}

export function SaveMovementSetup({ disabled, save, replacing }: {
  disabled: boolean; save: (name: string, replacing?: MovementSetupSummary) => Promise<boolean>;
  replacing?: MovementSetupSummary | null;
}) {
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const disclosure = useRef<HTMLButtonElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const restoreFocus = useRef(false);
  useLayoutEffect(() => {
    if (open && !disabled) input.current?.focus();
    if (!open && !disabled && restoreFocus.current) {
      restoreFocus.current = false;
      disclosure.current?.focus();
    }
  }, [open, disabled]);
  function close() {
    restoreFocus.current = true;
    setOpen(false);
  }
  if (!open) return <button type="button" className="xf-btn" ref={disclosure} disabled={disabled} onClick={() => {
    setName(replacing?.name ?? ""); setOpen(true);
  }}>{replacing ? "Update saved setup…" : "Save transfer setup…"}</button>;
  return <form className="movement-save-setup" onSubmit={event => {
    event.preventDefault();
    if (disabled || !name.trim()) return;
    void save(name, replacing ?? undefined).then(saved => { if (saved) close(); });
  }}>
    <label>Setup name<input ref={input} value={name} maxLength={120} disabled={disabled} onChange={event => setName(event.currentTarget.value)}/></label>
    <button type="submit" className="xf-btn" disabled={disabled || !name.trim()}>{replacing ? "Save changes" : "Save setup"}</button>
    <button type="button" className="xf-btn" disabled={disabled} onClick={close}>Cancel</button>
  </form>;
}
