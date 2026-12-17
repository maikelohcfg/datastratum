import { useId } from "react";
import type {McpAccessOptions, McpPermission, McpPermissions} from "../../../packages/contracts/src/index";
import "./ai-permissions.css";

export type PermissionPreset = "explore" | "analyze" | "develop" | "custom";
const decisions: Record<McpPermission,string> = { block:"Block", ask:"Ask first", allow:"Allow" };
const presets: Record<PermissionPreset,string> = { explore:"Explore", analyze:"Analyze", develop:"Develop", custom:"Custom" };

export function PermissionEditor({ label, preset, selectPreset, operations, change, disabled }: {
  label: string;
  preset: PermissionPreset;
  selectPreset: (preset: PermissionPreset) => void;
  operations: readonly { key: string; label: string; decision: McpPermission; description?: string }[];
  change: (operation: string, decision: McpPermission) => void;
  disabled?: boolean;
}) {
  const id = useId();
  return <fieldset className="ai-permissions" disabled={disabled}>
    <legend>{label}</legend>
    <div className="ai-preset-row">{(Object.keys(presets) as PermissionPreset[]).map(key =>
      <label key={key}><input type="radio" name={id} checked={key === preset} onChange={() => selectPreset(key)}/>
        {presets[key]}</label>)}</div>
    <p>{{
      explore:"Explore shares schema and statistics.",
      analyze:"Analyze adds supported read-only queries, query plans and monitoring.",
      develop:"Develop adds supported workbench navigation and unsent change drafts.",
      custom:"Custom uses the operation choices shown below.",
    }[preset]}</p>
    <p>Choose what this assistant may request. Ask first requires a separate decision before the operation proceeds.</p>
    <div className="ai-permission-operations">{operations.map(op =>
      <label key={op.key}><span><strong>{op.label}</strong>{op.description && <small>{op.description}</small>}</span>
        <select aria-label={label + " · " + op.label} value={op.decision} onChange={e => change(op.key,e.currentTarget.value as McpPermission)}>
          {(Object.keys(decisions) as McpPermission[]).map(key => <option key={key} value={key}>{decisions[key]}</option>)}
        </select>
      </label>)}</div>
  </fieldset>;
}

export const operationLabels = {
  schema:"Schema and statistics", sql:"Run read-only SQL", explain:"Explain a query plan",
  monitoring:"Inspect server activity", navigate:"Open workbench documents", propose:"Open a proposed change as a draft",
};
type Operation = keyof typeof operationLabels;
type Permissions = McpPermissions;
export type Policy = { preset:PermissionPreset; permissions:Permissions };
const operations = Object.keys(operationLabels) as Operation[];
const capability = (key:Operation) => key==="explain" ? "sql" : key;
export const grantedCapabilities = (policy:Permissions) =>
  [...new Set(operations.filter(key=>policy[key]!=="block").map(capability))];
export function presetPolicy(preset:PermissionPreset, available:readonly string[]): Policy {
  const permissions:Permissions = {schema:"block",sql:"block",explain:"block",monitoring:"block",navigate:"block",propose:"block"};
  for(const key of operations) {
    if (!available.includes(capability(key))) continue;
    if (preset==="develop" || preset==="analyze" && key!=="navigate" && key!=="propose" || preset==="explore" && key==="schema")
      permissions[key]="allow";
  }
  return {preset,permissions};
}
export function PolicyControls({label,available,value,change,disabled}: {
  label:string;available:readonly string[];value:Policy;change:(policy:Policy)=>void;disabled?:boolean;
}) {
  return <PermissionEditor label={label} preset={value.preset} disabled={disabled}
    operations={operations.filter(key=>available.includes(capability(key))).map(key=>({
      key,label:operationLabels[key],decision:value.permissions[key],
      description:key==="navigate" ? "Allow opens supported views or unsent editors using the current connection. New credentials require a separate decision." :
        key==="propose" ? "Allow opens an unsent draft. Running database changes requires a separate decision." : undefined,
    }))}
    selectPreset={preset=>change(preset==="custom" ? {...value,preset} : presetPolicy(preset,available))}
    change={(key,decision)=>change({preset:"custom", permissions:{...value.permissions,[key]:decision}})}/>;
}
export function PolicySummary({permissions}: {permissions?:Permissions|null}) {
  if (!permissions) return null;
  return <dl className="ai-policy-summary">{operations.filter(key=>permissions[key]!=="block").map(key=>
    <div key={key}><dt>{operationLabels[key]}</dt><dd>{decisions[permissions[key]]}</dd></div>)}</dl>;
}


export function previousPolicy(options:McpAccessOptions, available:readonly string[]): Policy {
  const policy=presetPolicy("custom",available);
  for(const key of operations) {
    const cap=capability(key);
    if(!available.includes(cap) || !options.capabilities.includes(cap))continue;
    policy.permissions[key]=options.permissions?.[key] ?? (key==="navigate" || key==="propose" ? "ask" : "allow");
  }
  return policy;
}
