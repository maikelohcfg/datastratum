import type { MovementEndpoint, MovementObjects } from "../../../packages/contracts/src/index";
import type { ObjectKind } from "./data-movement-tables";
import { useFileLabel } from "./file-labels";
import { movementEngineLabels as engine, movementObjectKind } from "./movement-endpoint-picker";
import { endpointKey, objectKey, objectName } from "./use-movement-catalog";

export function useEndpointName() {
  const fileLabel = useFileLabel();
  return (value: MovementEndpoint) => {
    const label = fileLabel(value.id.workspaceId, value.id.sessionId, value.name);
    return [label, value.database, engine[value.engine]].join(" · ");
  };
}
export const environmentName = (value: MovementEndpoint) => value.environment.charAt(0).toUpperCase() + value.environment.slice(1);
export const production = (value: MovementEndpoint) => value.environment.toLowerCase() === "production";

export const objectKind: (engine: MovementEndpoint["engine"] | undefined) => ObjectKind = movementObjectKind;

export function EndpointSelect({ label, endpoints, value, set, destination, kind, disabled }: {
  label: string; endpoints: MovementEndpoint[]; value: string; set: (key: string) => void;
  destination?: boolean; kind?: ObjectKind; disabled: boolean;
}) {
  const selected = endpoints.find(endpoint => endpointKey(endpoint) === value);
  const endpointName = useEndpointName();
  const productionEndpoints = endpoints.filter(production);
  const options = (items: MovementEndpoint[]) => items.map(endpoint => {
    const blocker = destination && (endpoint.writeBlocker || (kind && objectKind(endpoint.engine) !== kind ? "Different data model" : ""));
    const name = endpointName(endpoint);
    const ambiguous = items.some(candidate => candidate !== endpoint && endpointName(candidate) === name);
    return <option key={endpointKey(endpoint)} value={endpointKey(endpoint)} disabled={!!blocker}>
      {name}{ambiguous ? ` · ${environmentName(endpoint)}` : ""}{blocker ? ` — ${blocker}` : ""}
    </option>;
  });
  return <label>{label}
    <select aria-label={label} value={selected ? value : ""} onChange={event => set(event.currentTarget.value)} disabled={disabled || !endpoints.length}>
      <option value="">{endpoints.length ? "Choose a connection" : "No open connections"}</option>
      {options(endpoints.filter(endpoint => !production(endpoint)))}
      {productionEndpoints.length > 0 && <optgroup label="Production">{options(productionEndpoints)}</optgroup>}
    </select>
    {selected && <small className="movement-environment" data-production={production(selected)}>{environmentName(selected)}{destination && production(selected) && " · Writes go to production"}</small>}
  </label>;
}

export function ObjectSelect({ label, page, value, choose, more, disabled }: {
  label: string; page: MovementObjects; value: string; choose: (value: string) => void; more: () => void; disabled: boolean;
}) {
  return <div className="movement-object">
    <label>{label}
      <select value={value} onChange={event => choose(event.currentTarget.value)} disabled={disabled}>
        <option value="">Choose an object</option>
        {page.objects.map(object => <option key={objectKey(object)} value={objectKey(object)}>{objectName(object)}</option>)}
      </select>
    </label>
    {page.nextAfter && <button className="xf-btn" type="button" onClick={more} disabled={disabled}>More objects</button>}
  </div>;
}
