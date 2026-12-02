import {useLayoutEffect,useRef} from "react";
import type {CustomerCompareError,TableDataInfo,TransferEndpoint} from "../../../packages/contracts/src/index";
import type {Target} from "./native";
import {catalogText} from "./catalog-identifier";
import {useCustomerComparison} from "./use-customer-comparison";
import {ComparisonResults, MappingTable, SnapshotNote} from "./customer-comparison-results";
import "./schema-snapshot.css";
import "./customer-comparison.css";

const display=(v:string)=>catalogText(v).text;
function Origin({value,mysql,selectable}:{value:TransferEndpoint|null;mysql?:boolean;selectable?:boolean}) {
  return <div className="cc-origin"><small>{mysql?"Target · MySQL":"Source · PostgreSQL"} {value?.version && display(value.version)}</small>
    <strong>{value?display(value.name):selectable?"Select a MySQL target":"No target selected"}</strong>{value&&<>
      <code>{mysql?display(value.database)+".customers":display(value.database)+" · "+display(value.schema)+"."+display(value.table)}</code>
      <span>Revision {value.revision} · {display(value.role)}</span></>}</div>;
}
const engine={postgresql:"PostgreSQL",mysql:"MySQL",desktop:"Desktop"};
function ErrorDetail({error}:{error:CustomerCompareError}) {
  return <p>{display(error.message)}{(error.nativeCode!==null || error.sqlstate) && <>
    {" · "}{engine[error.engine]} {error.nativeCode}{error.sqlstate && " · SQLSTATE "+display(error.sqlstate)}</>}</p>;
}
export default function CustomerComparisonWorkspace({target,table,active,available}:{target:Target;table:TableDataInfo;active:boolean;available:boolean}) {
  const flow=useCustomerComparison(target,table,active,available);
  const s=flow.status, e=flow.entry, dest=e?.targets.find(t=>t.profileId===flow.choice)??null;
  const copiedSource:TransferEndpoint={profileId:target.connectionId,revision:target.connectionRevision,name:target.connectionName,
    host:target.host,port:target.port,database:target.database,schema:table.schema,table:table.name,role:table.role,
    version:target.engine.replace(/^PostgreSQL\s*/,"") || null};
  const step=!available?"unavailable":s?.phase??(flow.error?"error":flow.run?"reading":"setup");
  const title=useRef<HTMLHeadingElement>(null), previous=useRef(step);
  useLayoutEffect(()=>{
    if(active && previous.current!==step && ["running","completed","cancelled","incomplete"].includes(step)) title.current?.focus();
    previous.current=step;
  },[active,step]);
  const restart=<button className="snap-button snap-primary" disabled={!active || flow.pending} onClick={flow.restart}>Review new comparison…</button>;
  return <section className="snap-workspace" aria-label="PostgreSQL and MySQL customer comparison"><div className="snap-scroll"><div className="snap-surface customer-compare">
    <div className="snap-crumb"><bdi>{display(target.connectionName)}</bdi><span>/</span><bdi>{display(target.database)}</bdi><span>/</span>
      <bdi>{display(table.schema)}.{display(table.name)}</bdi></div>
    <div className="snap-title"><h1 ref={title} tabIndex={-1}>Customer data comparison</h1>
      {s?.phase==="completed" && <button className="snap-button" onClick={flow.restart}>New comparison…</button>}</div>
    <div className="cc-origins" aria-label="Compared tables"><Origin value={s?.source??flow.run?.source??e?.source??copiedSource}/><Origin mysql selectable={step==="setup"} value={s?.target??flow.run?.target??dest}/></div>
    {!available?<div className="cc-note warning" role="status"><strong>Source table unavailable</strong><p>Open the original saved PostgreSQL connection and finish any staged Table Data changes before starting a new comparison.</p></div>:
      flow.error?<div className="cc-board"><header className="cc-lead"><h2>Comparison unavailable</h2>
        <p role="alert">{display(flow.error)}</p></header><div className="cc-actions">
          <button className="snap-button" onClick={flow.reload} disabled={flow.pending}>{flow.run?"Read comparison status":"Refresh connections"}</button>
          {flow.run && restart}</div></div>:
      s?.phase==="completed"?<ComparisonResults key={s.runId} s={s}/>:
      s?.phase==="running"?<section className="cc-board"><div className="cc-progress"><h2>Reading customer keys</h2>
        <p>{s.sourceAt && s.targetAt?"Both snapshots are pinned. Reading ordered batches from each engine.":"Opening independent read-only snapshots."}</p>
        <progress aria-label="Comparison in progress"/><p>{BigInt(s.sourceRows).toLocaleString()} source rows read · {BigInt(s.targetRows).toLocaleString()} target rows read</p>
        {s.sourceAt && <p>Source snapshot · {display(s.sourceAt)}</p>}{s.targetAt && <p>Target snapshot · {display(s.targetAt)}</p>}</div>
        <div className="cc-note"><strong>In progress</strong><p>Final totals appear after both key streams reach their end.</p></div>
        <div className="cc-actions"><button className="snap-button" disabled={flow.pending} onClick={flow.cancel}>Cancel comparison</button></div></section>:
      s?.phase==="cancelled" || s?.phase==="incomplete"?<section className="cc-board"><header className="cc-lead"><h2>{s.phase==="cancelled"?"Comparison cancelled":"Comparison incomplete"}</h2>
        <p>{s.phase==="cancelled"?"The partial scan has no final classification. Start a new comparison to read two fresh snapshots.":"The two readers could not complete a stable comparison. Start a new observation to read both snapshots again."}</p></header>
        {s.error && <div className="cc-note warning" role="status"><strong>{engine[s.error.engine]} observation</strong><ErrorDetail error={s.error}/></div>}
        <div className="cc-actions">{restart}</div></section>:
      !flow.run && e?<section className="cc-board"><header className="cc-lead"><h2>Review comparison</h2><p>Both connections read the existing customer tables. The signed primary key identifies each row.</p></header>
        <div className="cc-pick"><label>Target connection <select disabled={flow.pending} value={flow.choice} onChange={ev=>flow.select(ev.target.value)}>
          <option value="">Choose a saved target</option>{e.targets.map(t=><option key={t.profileId} value={t.profileId}>{display(t.name)} · {display(t.database)} · r{t.revision}</option>)}</select></label></div>
        {!e.targets.length && <p className="cc-mapping-note">No saved MySQL target is available. Save a MySQL profile, then refresh the connections.</p>}
        {dest && <><MappingTable/><label className="cc-check"><input type="checkbox" checked={flow.utc} onChange={ev=>flow.setUtc(ev.target.checked)} disabled={flow.pending}/>
          Interpret target DATETIME(6) values as UTC. MySQL stores these values without a time zone.</label></>}
        <SnapshotNote/><div className="cc-actions">{!e.targets.length && <button className="snap-button" disabled={flow.pending} onClick={flow.reload}>Refresh connections</button>}
          <button className="snap-button snap-primary" disabled={!active || !dest || !flow.utc || flow.pending} onClick={flow.start}>Start comparison</button></div></section>:null}
    {flow.busy && flow.busy!=="Reading comparison status" && <p className="side-note" role="status">{flow.busy}…</p>}
  </div></div></section>;
}
