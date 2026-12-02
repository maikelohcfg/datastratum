import { useEffect, useState } from "react";
import type { McpClient, McpClientsState, McpScope } from "../../../packages/contracts/src/index";
import { catalogText, displayPgIdentifier } from "./catalog-identifier";
import type { CatalogRead } from "./catalog";
import type { Target } from "./native";
import { mcpNative } from "./mcp-clients-native";

export type TableChoice = { schema: string; name: string };
export type CatalogProps = { target: Target | null; preferred: TableChoice | null; catalog: CatalogRead | null };
export type Run = (action: () => Promise<McpClientsState>, onSuccess?: (view: McpClientsState) => void) => Promise<void>;
export const text = (s: string) => catalogText(s).text;
export const objectName = (schema: string, table: string) => displayPgIdentifier(schema) + "." + displayPgIdentifier(table);

function ColumnsForm({ scope, client, busy, reconnect, run }: { scope: McpScope; client: McpClient; busy: boolean; reconnect: boolean; run: Run }) {
  const [columns, setColumns] = useState<string[]>([]);
  const [minutes, setMinutes] = useState(15);
  const [allowed, setAllowed] = useState(false);
  const [resume, setResume] = useState(reconnect && !!client.clientKeyFingerprint);
  function toggle(name: string) {
    const next = new Set(columns);
    if (next.has(name)) next.delete(name); else if (next.size < 3) next.add(name);
    setColumns(scope.columns.map(c => c.name).filter(n => next.has(n)));
    setAllowed(false);
  }
  return <form onSubmit={e => {
    e.preventDefault();
    if (!busy && allowed && columns.length > 0 && columns.length <= 3) {
      setAllowed(false);
      void run(() => mcpNative.grant(client.id, scope.id, columns, minutes, resume, true));
    }
  }}>
    <div className="mcp-section mcp-facts"><div><small>Connection</small><strong>{text(scope.connectionName)}</strong>
      <p>PostgreSQL · {text(scope.database)} · Revision {scope.connectionRevision}</p></div>
      <div><small>Object and database role</small><strong><code>{objectName(scope.schema,scope.table)}</code></strong><p>{text(scope.role)}</p></div></div>
    <fieldset className="mcp-section" disabled={busy}><legend>Columns for describe_object</legend>
      <div className="mcp-checks">{scope.columns.map(c => <label key={c.name} className="mcp-check">
        <input type="checkbox" checked={columns.includes(c.name)} disabled={columns.length >= 3 && !columns.includes(c.name)}
          onChange={() => toggle(c.name)} /><code>{text(c.name)}</code></label>)}</div>
      <p>Select up to three column definitions. Each call is limited to 4 KiB, five seconds and zero data rows.</p></fieldset>
    <div className="mcp-section"><label>Grant expires after<select disabled={busy} value={minutes} onChange={e => {setMinutes(Number(e.target.value)); setAllowed(false);}}>
      <option value={15}>15 minutes</option><option value={60}>1 hour</option></select></label>
      {client.clientKeyFingerprint ? <label className="mcp-check"><input type="checkbox" disabled={busy} checked={resume}
        onChange={e => {setResume(e.target.checked); setAllowed(false);}}/>Allow reconnect with the verified client key until grant expiry</label> :
        <p>Reconnect · Current bridge session only</p>}</div>
    <div className="mcp-section"><div className="mcp-disclosure"><h3>External disclosure</h3>
      <p>This client can forward the selected column names, native types and nullability to its own provider. The recipient may retain delivered metadata.</p></div>
      <label className="mcp-check"><input type="checkbox" disabled={busy || columns.length === 0} checked={allowed} onChange={e => setAllowed(e.target.checked)}/>
        Allow this client to receive the selected metadata.</label></div>
    <div className="mcp-actions"><button className="mcp-primary" type="submit" disabled={busy || !allowed || !columns.length}>Grant metadata access</button></div>
  </form>;
}

function ReviewTable({ target, choice, client, busy, reconnect, run }: { target: Target; choice: TableChoice; client: McpClient; busy: boolean; reconnect: boolean; run: Run }) {
  const [scope, setScope] = useState<McpScope | null>(null);
  const [error, setError] = useState(false);
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    let current = true;
    setError(false); setScope(null);
    mcpNative.scope(client.id, target, choice.schema, choice.name).then(result => { if (current) setScope(result); },
      () => { if (current) setError(true); });
    return () => { current = false; };
  }, [client.id, target, choice.schema, choice.name, retry]);
  if (!scope) return <div className="mcp-section"><p role="status">{error ? "The native role could not review this table. Check the connection and table access." : "Reading role-visible columns…"}</p>
    {error && <button onClick={() => setRetry(r => r+1)}>Reload columns</button>}</div>;
  return <ColumnsForm key={scope.id} scope={scope} client={client} busy={busy} reconnect={reconnect} run={run} />;
}

export function GrantReview({ target, preferred, catalog, client, busy, reconnect, run }: CatalogProps & { client: McpClient; busy: boolean; reconnect: boolean; run: Run }) {
  const id = (o: TableChoice) => JSON.stringify([o.schema, o.name]);
  const options: TableChoice[] = preferred ? [preferred] : [];
  if (target && catalog?.sessionId === target.sessionId && catalog.revision === target.connectionRevision) {
    for (const o of catalog.objects) {
      if (o.kind === "BASE TABLE" && !options.some(item => item.schema === catalog.schema && item.name === o.name)) options.push({schema: catalog.schema, name: o.name});
    }
  }
  const [selected, setSelected] = useState(() => preferred ? id(preferred) : "");
  const choice = options.find(o => id(o) === selected) ?? (selected === "" && options.length === 1 ? options[0] : undefined);
  return <><header><h2>Review metadata grant</h2><p>Choose which PostgreSQL metadata this external client can receive.</p></header>
    {!target || target.environmentLaunched ? <div className="mcp-section"><p>Open a saved PostgreSQL connection to review its tables.</p></div> :
      <><div className="mcp-section"><label>PostgreSQL table<select disabled={busy || options.length === 0} value={choice ? id(choice) : ""} onChange={e => setSelected(e.target.value)}>
        <option value="">Choose a table</option>{options.map(o => <option key={id(o)} value={id(o)}>{objectName(o.schema,o.name)}</option>)}</select></label>
        {!options.length && <p>Browse a page of base tables in Explorer to choose a table.</p>}</div>
        {choice && <ReviewTable key={JSON.stringify([target.sessionId,target.connectionRevision,id(choice)])} target={target} choice={choice} client={client} busy={busy} reconnect={reconnect} run={run}/>}</>}
  </>;
}
