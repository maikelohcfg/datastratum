import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { TransferEndpoint, TransferStatus } from "../../../packages/contracts/src/index";
import { catalogText, displayPgIdentifier } from "./catalog-identifier";

export const number = (n: number) => n.toLocaleString();
export const label = (s: string) => catalogText(s).text;
// Values are already formatted with their SQL types by the native reader.
export const displayValue = (value: string) => value === "" ? "Empty string" :
  value.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, c => "\\u{" + c.codePointAt(0)!.toString(16) + "}");
function mysqlName(name: string) {
  const display = label(name);
  return display !== name || /^[a-zA-Z_][a-zA-Z0-9_]*$/.test(name) ? display : "`" + name.replaceAll("`", "``") + "`";
}
export function relation(e: TransferEndpoint, mysql: boolean) {
  const quote = mysql ? mysqlName : displayPgIdentifier;
  return [mysql ? e.database : e.schema, e.table].filter(Boolean).map(quote).join(".");
}
export function Route({source, destination}: {source: TransferEndpoint; destination?: TransferEndpoint}) {
  const origin = (e: TransferEndpoint, mysql: boolean) => <section className={mysql ? "xf-origin to" : "xf-origin"}>
    <div><small>{mysql ? "Destination · append" : "Source · read"}</small><strong><bdi>{label(e.name)}</bdi></strong></div>
    <code>{relation(e,mysql)}</code>
    <span>{mysql ? "MySQL" : "PostgreSQL"} {e.version} · <bdi>{label(e.database)}</bdi> · <bdi>{label(e.role)}</bdi> · r{e.revision}</span>
  </section>;
  return <div className="xf-route" aria-label="Transfer direction">{origin(source,false)}<span aria-hidden="true">→</span>
    {destination ? origin(destination,true) : <section className="xf-origin to"><small>Destination · append</small><strong>Choose a MySQL table</strong></section>}
  </div>;
}
export function Mapping({status, disabled, setUtc}: {status: TransferStatus; disabled: boolean; setUtc: (v:boolean) => void}) {
  const preferred = status.mappings.find(m => m.problem)?.column ?? "joined_at";
  const [column,setColumn] = useState(preferred);
  const selected = status.mappings.find(m => m.column === column) ?? status.mappings[0];
  const details = useRef<HTMLElement>(null);
  const choiceId = useId();
  function inspect(value: string) {
    setColumn(value);
    if (window.matchMedia("(max-width:820px)").matches) requestAnimationFrame(() => details.current?.scrollIntoView({block:"nearest"}));
  }
  const problems = status.mappings.filter(m => m.problem).length;
  if (!selected) return null;
  return <>
    <div className="xf-scope"><span><b>{number(status.rows)}</b> source rows</span><span>Up to <b>{number(status.chunkRows)}</b> rows per transaction</span>
      <span><b>{number(status.existingRows)}</b> existing destination rows</span></div>
    <div className="xf-section-heading"><h2>Column mapping</h2><small>{status.mappings.length} columns · {problems ? problems + " need review" : status.storeUtc ? "Mappings checked" : "UTC decision needed"}</small></div>
    <div className="xf-columns"><section className="xf-panel" aria-label="Column mapping">
      <div className="xf-map-head"><span>PostgreSQL column</span><span>MySQL column</span><span>Mapping</span></div>
      {status.mappings.map(m => <button key={m.column} className="xf-map-row" aria-label={"Inspect " + label(m.column) + " mapping"}
        aria-pressed={selected.column === m.column} onClick={() => inspect(m.column)}>
        <span><code>{label(m.column)}</code><small>{m.sourceType}</small></span>
        <span><code>{label(m.column)}</code><small>{m.destinationType}</small></span>
        <span className={m.problem ? "xf-warning-text" : ""}>{m.problem ?? (m.column === "joined_at" && !status.storeUtc ? "Choose timezone" : m.rule)}</span>
      </button>)}
    </section>
    <section ref={details} className="xf-panel xf-inspector" aria-label="Mapping details">
      <label className="xf-column-switch" htmlFor={choiceId}>Column<select id={choiceId} value={selected.column} onChange={e=>setColumn(e.target.value)}>
        {status.mappings.map(m=><option value={m.column} key={m.column}>{label(m.column)} → {label(m.column)}</option>)}</select></label>
      <header><h3><code>{label(selected.column)}</code></h3><small>Mapping details</small></header>
      <div className="xf-pad"><dl><dt>Source type</dt><dd><code>{selected.sourceType}</code></dd><dt>Destination type</dt><dd><code>{selected.destinationType}</code></dd></dl>
        {selected.column === "joined_at" && <label>Timestamp interpretation
          <select value={status.storeUtc ? "utc" : ""} disabled={disabled} onChange={e=>setUtc(e.target.value === "utc")}>
            <option value="">Choose interpretation…</option><option value="utc">Store UTC calendar values</option>
          </select></label>}
        <p>{selected.rule}</p>{selected.problem && <p className="xf-warning-text">{selected.problem}</p>}
        {selected.sample !== null && <div className="xf-sample"><small>Source sample</small><code>{displayValue(selected.sample)}</code></div>}
      </div>
    </section></div>
    <details className="xf-details"><summary>Source snapshot and destination checks</summary>
      <p>PostgreSQL reads the source in signed primary-key order from a repeatable-read snapshot. MySQL appends to the reviewed table in bounded transactions.</p>
      {status.manifest && <p>Source manifest SHA-256 <code>{status.manifest}</code></p>}
      {status.keyHash && <p>Ordered key SHA-256 <code>{status.keyHash}</code></p>}
    </details>
  </>;
}
type Decision = "start" | "resume";
export function TransferDialog({status,kind,dismiss,confirm}: {status: TransferStatus; kind: Decision; dismiss: () => void; confirm: () => void}) {
  const ref = useRef<HTMLDialogElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const titleId = useId();
  const [sent,setSent] = useState(false);
  const consumed = useRef(false);
  useLayoutEffect(() => {
    const previous = document.activeElement;
    const dialog = ref.current!;
    dialog.showModal(); cancel.current?.focus();
    return () => { dialog.close(); if (previous instanceof HTMLElement && previous.isConnected && !previous.closest("[hidden]")) previous.focus(); };
  }, []);
  useEffect(() => { const hide = () => { if (document.hidden) dismiss(); }; document.addEventListener("visibilitychange", hide); return () => document.removeEventListener("visibilitychange", hide); }, [dismiss]);
  const retry = kind === "resume" && status.phase === "retryable";
  const title = kind === "start" ? "Transfer " + number(status.rows) + " customers?" : retry ? "Insert the verified absent chunk?" : "Resume the transfer?";
  return <dialog className="xf-dialog" aria-labelledby={titleId} ref={ref} onCancel={e => { e.preventDefault(); dismiss(); }}>
    <h2 id={titleId}>{title}</h2>
    <dl>{([["Read from", status.source, false], ["Append to", status.destination, true]] as const).map(([heading,e,mysql])=><div key={heading}>
      <dt>{heading}</dt><dd><bdi>{label(e.name)}</bdi> · {mysql?"MySQL":"PostgreSQL"} · <code>{relation(e,mysql)}</code> · <bdi>{label(e.role)}</bdi> · r{e.revision}<small>{label(e.host)}:{e.port} · {label(e.database)}</small></dd>
    </div>)}
      <dt>Scope</dt><dd>{number(status.rows)} source rows · {status.mappings.length} mapped columns · {number(status.chunks)} chunks</dd>
      {kind === "resume" && <><dt>Verified checkpoint</dt><dd>{number(status.completedChunks)} completed chunks · {number(status.acknowledgedRows)} acknowledged rows · {number(status.observedRows)} independently observed rows</dd>
        {status.firstKey !== null && <><dt>Reviewed key range</dt><dd><code>{status.firstKey}–{status.lastKey}</code></dd></>}</>}
      <dt>Mapping decision</dt><dd>Exact decimals · timestamps stored as UTC in <code>DATETIME(6)</code></dd>
    </dl>
    <p>{retry ? "The fresh check found the reviewed keys absent. A duplicate during insertion rolls back that chunk." :
      "Each completed transaction stays committed if the transfer stops. A duplicate key rolls back its chunk."}</p>
    <footer><button ref={cancel} autoFocus className="xf-btn" onClick={dismiss}>Cancel</button>
      <button className="xf-btn primary" disabled={sent} onClick={() => { if (consumed.current) return; consumed.current = true; setSent(true); confirm(); }}>
        {kind === "start" ? "Start transfer to " + label(status.destination.name) : retry ? "Insert reviewed chunk" : "Resume transfer"}</button></footer>
  </dialog>;
}
