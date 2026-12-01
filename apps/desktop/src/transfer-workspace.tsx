import { useEffect, useId, useState } from "react";
import type { TableDataInfo, TransferStatus } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { useCustomerTransfer } from "./use-customer-transfer";
import { label, Mapping, Route, TransferDialog } from "./transfer-review";
import { phaseNames, Results, titleFor } from "./transfer-results";
import "./schema-snapshot.css";
import "./transfer.css";

export default function TransferWorkspace({target,table,active,available}: {target:Target; table:TableDataInfo; active:boolean; available:boolean}) {
  const t = useCustomerTransfer(target,table,active,available);
  const [decision,setDecision] = useState<{receipt:TransferStatus; action:"start"|"resume"} | null>(null);
  const [showDestination,setShowDestination] = useState(false);
  const formId = useId();
  const s = t.status;
  const earlierSource = !!s && s.source.revision !== target.connectionRevision;
  const mapping = s?.phase === "mapping" || s?.phase === "ready" || (s?.phase === "blocked" && t.preparedId === s.id && !!s.mappings.length);
  const disabled = !available || !active || !!t.busy;
  useEffect(() => { if (!active || !available) setDecision(null); }, [active,available]);
  function chooseDestination() {
    return <section className="xf-panel"><header><h3>Destination table</h3></header><div className="xf-pad xf-destination">
      <label htmlFor={formId+"profile"}>Saved MySQL connection</label>
      <select id={formId+"profile"} value={t.profileId} disabled={!available || t.unconfirmed} onChange={e => t.chooseProfile(e.target.value)}>
        <option value="">Choose a connection…</option>{t.entry?.destinations.map(d=><option key={d.profileId} value={d.profileId}>
          {label(d.name)} · {label(d.database)} · r{d.revision}</option>)}</select>
      {t.entry && !t.entry.destinations.length && <p>No saved MySQL destinations are available. Open a MySQL connection profile in Explorer, then refresh the choices.</p>}
      {t.destination && <><label htmlFor={formId+"table"}>Existing MySQL table</label><select id={formId+"table"} value={t.tableName}
        disabled={disabled || !t.tables.length} onChange={e=>t.chooseTable(e.target.value)}>
        <option value="">Choose a table…</option>{t.tables.map(name=><option value={name} key={name}>{label(t.destination!.database)}.{label(name)}</option>)}</select>
        {t.after && <button className="xf-btn" disabled={disabled} onClick={()=>void t.loadTables(t.destination!,t.after)}>More tables</button>}
        {!t.busy && !t.error && !t.after && !t.tables.length && <p>No accessible destination tables were found.</p>}
        <p>Append rows in primary-key order. Existing destination rows stay in place.</p></>}
      <div className="xf-buttons">{t.tableName && <button className="xf-btn primary" disabled={disabled || t.unconfirmed} onClick={()=>{ setShowDestination(false); void t.prepare(false); }}>Check mappings</button>}
        {!t.destination && <button className="xf-btn" disabled={disabled} onClick={()=>void t.refresh()}>Refresh connections</button>}</div>
    </div></section>;
  }
  const source = s?.source ?? t.entry?.source;
  const destination = s?.destination ?? (t.destination && { ...t.destination, table:t.tableName });
  return <section className="xf-workspace" aria-label="PostgreSQL to MySQL transfer">
    <div className="xf-scroll"><div className="xf-content">
      <div className="xf-crumb"><bdi>{label(target.connectionName)}</bdi> / <bdi>{label(table.schema)}</bdi> / <bdi>{label(table.name)}</bdi></div>
      <div className="xf-title"><h1>{s ? titleFor(s) : "Transfer data"}</h1>
        {s?.phase === "ready" && <button className="xf-btn primary" disabled={disabled || earlierSource || !s.storeUtc || t.unconfirmed} onClick={()=>setDecision({receipt:s,action:"start"})}>Review transfer…</button>}
        {s?.phase === "running" && <button className="xf-btn" disabled={disabled || t.unconfirmed} onClick={()=>void t.action("stop")}>Stop after current chunk</button>}
      </div>
      {source && <Route source={source} destination={destination}/>}
      {earlierSource && <p className="xf-attribution">Earlier source revision · This receipt used revision {s!.source.revision}. The open profile is at revision {target.connectionRevision}.</p>}
      {!available && <section role="status" className="xf-notice warn"><h2>Source session unavailable</h2><p>Reconnect the saved PostgreSQL profile and reopen this table to inspect its transfer receipts.</p></section>}
      {t.error && <section className="xf-notice warn" role="alert"><h2>{t.unconfirmed?"Decision not confirmed":"Transfer unavailable"}</h2><p>{t.error}</p>
        <button className="xf-btn" disabled={disabled} onClick={()=>{ if (s) void t.action("status"); else if (t.destination) void t.loadTables(t.destination,null); else void t.refresh(); }}>{s?"Read transfer receipt":"Try again"}</button></section>}
      {available && !s && t.entry && <>{chooseDestination()}{t.entry.receipts.length > 0 && <section className="xf-panel xf-receipts"><header><h3>Saved transfer receipts</h3></header>
        {t.entry.receipts.map(r=><button key={r.id} disabled={disabled} onClick={()=>void t.reopen(r.id)}><span>{label(r.destination)}</span><span>{phaseNames[r.phase]}</span><code>{r.id}</code></button>)}</section>}</>}
      {s && mapping && <>{s.phase === "blocked" && <div role="status" className="xf-notice warn"><h2>Transfer blocked</h2><p>{s.message}</p></div>}
        <Mapping key={s.destination.profileId + "." + s.destination.table} status={s} disabled={disabled || t.unconfirmed} setUtc={v=>void t.prepare(v)}/>
        <details className="xf-details" open={showDestination} onToggle={e=>setShowDestination(e.currentTarget.open)}><summary>Change destination</summary>{chooseDestination()}</details></>}
      {s && !mapping && <Results key={s.id+":"+s.phase} s={s} busy={disabled || t.unconfirmed} earlierSource={earlierSource} verify={()=>void t.action("verify")}
        resume={()=>setDecision({receipt:s,action:"resume"})} reset={()=>{setShowDestination(false);t.reset();}}/>}
      {t.busy && <p className="xf-working" role="status">{t.busy}…</p>}
    </div></div>
    <footer className="xf-foot"><span>PostgreSQL → MySQL</span><span>{s ? phaseNames[s.phase] : "Select destination"}</span></footer>
    {active && available && decision?.receipt === s && decision && s && <TransferDialog status={s} kind={decision.action} dismiss={()=>setDecision(null)} confirm={()=>{
      setDecision(null); void t.action(decision.action,decision.receipt);
    }}/>}
  </section>;
}
