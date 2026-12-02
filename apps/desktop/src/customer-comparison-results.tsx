import {useId,useLayoutEffect,useRef,useState} from "react";
import type {CustomerCompareExample,CustomerCompareStatus} from "../../../packages/contracts/src/index";
import {compareFields,fieldValue} from "./customer-comparison-native";

type Kind=CustomerCompareExample["kind"];
const names:Record<Kind,string>={source_only:"Source only",target_only:"Target only",changed:"Changed"};
const format=(value:string|bigint)=>BigInt(value).toLocaleString();
const diffCount=(s:NonNullable<CustomerCompareStatus["result"]>)=>BigInt(s.changed)+BigInt(s.sourceOnly)+BigInt(s.targetOnly);
function Stamp({value}:{value:string}) {
  // Keep precision and calendar date when the two reads span midnight.
  return <time dateTime={value}>{value.replace("T"," ").replace(/(?:Z|\+00:00)$/," UTC")}</time>;
}
export function MappingTable() {
  return <table className="cc-table" aria-label="Customer comparison mapping"><thead><tr>
    <th>Column</th><th>PostgreSQL</th><th>MySQL</th><th>Comparison</th></tr></thead>
    <tbody>{compareFields.map(f=><tr key={f.key}><td><code>{f.name}</code></td><td>{f.pg}</td><td>{f.mysql}</td><td>{f.rule}</td></tr>)}</tbody></table>;
}
export function SnapshotNote({rowSecurity}:{rowSecurity?:boolean|null}) {
  return <div className="cc-note"><strong>Independent read snapshots</strong>
    <p>PostgreSQL and MySQL each pin a read-only, repeatable-read view. Changes between their start times can affect the comparison.</p>
    {rowSecurity===true && <p>PostgreSQL row security was active. The source counts include the rows this read returned under the selected role. Policies that use volatile functions can return different rows on a later read.</p>}</div>;
}
function Value({value}:{value:string|null|undefined}) {
  if(value===undefined) return <span aria-label="Row absent">—</span>;
  if(value===null) return <span className="cc-nil null">NULL</span>;
  if(value==="") return <span className="cc-nil">Empty string</span>;
  const visible=value.replace(/[\\\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu,c=>c==="\\"?"\\\\":"\\u{"+c.codePointAt(0)!.toString(16)+"}");
  return <code dir="auto">{visible}</code>;
}
function changedFields(row:CustomerCompareExample) {
  return compareFields.filter(f=>fieldValue(row,"source",f.key)!==fieldValue(row,"target",f.key));
}
function Differences({s}:{s:CustomerCompareStatus}) {
  const r=s.result!;
  const [filter,setFilter]=useState<Kind|"all">("all");
  const [query,setQuery]=useState("");
  const [offset,setOffset]=useState(0);
  const [selected,setSelected]=useState<string|null>(()=>(r.examples.slice(0,4).find(e=>e.kind==="changed")??r.examples[0])?.key??null);
  const [equal,setEqual]=useState(false);
  const title=useRef<HTMLHeadingElement>(null), search=useRef<HTMLInputElement>(null);
  const focusDetails=useRef(false);
  useLayoutEffect(()=>{
    if(focusDetails.current) title.current?.focus();
    focusDetails.current=false;
  },[selected]);
  const filtered=r.examples.filter(e=>(filter==="all" || filter===e.kind) && e.key.includes(query));
  const rows=filtered.slice(offset,offset+4), row=rows.find(e=>e.key===selected);
  function reset() {setOffset(0);setSelected(null);setEqual(false);}
  function page(to:number) {setOffset(to);setSelected(null);setEqual(false);search.current?.focus();}
  function pick(key:string) {
    if(key===selected) title.current?.focus();
    else focusDetails.current=true;
    setSelected(key);setEqual(false);
  }
  return <>{r.examplesLimited && <div className="cc-note warning" role="status"><strong>Example limit reached</strong>
    <p>{format(BigInt(r.examples.length))} of {format(diffCount(r))} differences have retained field evidence. The totals include every compared key. Filters search the retained examples.</p></div>}
    <div className="cc-split"><div><header className="cc-lead"><h2>Differences by key</h2>
      <p>Keys are ordered by signed integer value. Select a key to inspect the row.</p></header>
      <div className="cc-tools"><label>Show <select aria-label="Difference filter" value={filter} onChange={e=>{setFilter(e.target.value as Kind|"all");reset();}}>
        <option value="all">All differences</option>{(["changed","source_only","target_only"] as const).map(k=><option value={k} key={k}>{names[k]}</option>)}</select></label>
        <label>Find <input ref={search} type="search" placeholder="Key" value={query} onChange={e=>{setQuery(e.target.value);reset();}}/></label></div>
      <table className="cc-table cc-keys" aria-label="Retained differences"><thead><tr><th>Customer id</th><th>Result</th><th>Difference</th></tr></thead>
        <tbody>{rows.map(e=><tr key={e.key} aria-current={selected===e.key}><td><button onClick={()=>pick(e.key)}>{e.key}</button></td>
          <td><span className={"cc-badge "+e.kind}>{names[e.kind]}</span></td><td>{e.kind==="changed"?changedFields(e).map(f=>f.name).join(", "):e.kind==="target_only"?"Missing on source":"Missing on target"}</td></tr>)}</tbody></table>
      {!rows.length && <p className="cc-empty">{diffCount(r)===0n?"All mapped values match.":"No retained keys match this filter."}</p>}
      <div className="cc-pager"><button disabled={offset===0} onClick={()=>page(offset-4)}>Previous</button>
        <span>{rows.length?(offset+1)+"–"+(offset+rows.length)+" of "+filtered.length:"0 keys"}</span>
        <button disabled={offset+4>=filtered.length} onClick={()=>page(offset+4)}>Next</button></div></div>
      <aside className="cc-detail" aria-label="Row details">{row ? <>
        <small>Row details · {names[row.kind]}</small><h2 tabIndex={-1} ref={title}>id {row.key}</h2>
        {row.kind==="changed"?<label><input type="checkbox" checked={equal} onChange={e=>setEqual(e.target.checked)}/>Include equal fields</label>:
          <p>The {row.kind==="target_only"?"source":"target"} snapshot contains no row for this key.</p>}
        <table className="cc-table" aria-label="Field values"><thead><tr><th>Field</th><th>Source</th><th>Target</th></tr></thead><tbody>
          {(row.kind==="changed" && !equal?changedFields(row):compareFields).map(f=><tr key={f.key}><td><code>{f.name}</code><small>{f.rule}</small></td>
            <td><Value value={fieldValue(row,"source",f.key)}/></td><td><Value value={fieldValue(row,"target",f.key)}/></td></tr>)}</tbody></table></>:
        <><h2>Row details</h2><p>Select a retained key to inspect its fields.</p></>}</aside></div>
    </>;
}
export function ComparisonResults({s}:{s:CustomerCompareStatus}) {
  const [mapping,setMapping]=useState(false);
  const id=useId();
  const r=s.result!;
  function tab(show:boolean) {setMapping(show);document.getElementById(id+(show?"-map":"-diff"))?.focus();}
  return <><div className="cc-totals" aria-label="Complete comparison totals">
    {[[r.sourceOnly,"Source only"],[r.changed,"Changed"],[r.targetOnly,"Target only"],[r.equal,"Equal"]].map(([n,label])=><div key={label}><strong>{format(n)}</strong>{label}</div>)}
    <small>{s.sourceRows===s.targetRows?format(s.sourceRows)+" rows per side":format(s.sourceRows)+" source rows · "+format(s.targetRows)+" target rows"} · {format(diffCount(r)+BigInt(r.equal))} distinct keys</small></div>
    <section className="cc-board"><div className="cc-views" role="tablist" aria-label="Comparison views" onKeyDown={e=>{
      if(["ArrowLeft","ArrowRight","Home","End"].includes(e.key)) {e.preventDefault();tab(e.key==="Home"?false:e.key==="End"?true:!mapping);}
    }}>{[[false,"Differences"],[true,"Mapping & snapshots"]].map(([m,label])=>{
      const isMap=m===true;return <button key={String(label)} role="tab" id={id+(isMap?"-map":"-diff")} aria-selected={isMap===mapping}
        aria-controls={id+(isMap?"-mapping":"-differences")} tabIndex={isMap===mapping?0:-1} onClick={()=>tab(isMap)}>{String(label)}</button>;
    })}</div>
    <div hidden={mapping} role="tabpanel" id={id+"-differences"} aria-labelledby={id+"-diff"}><Differences s={s}/></div>
    <div hidden={!mapping} role="tabpanel" id={id+"-mapping"} aria-labelledby={id+"-map"}>
      <header className="cc-lead"><h2>Mapping and snapshot scope</h2><p>Six mapped values are compared for each shared signed BIGINT primary key.</p></header>
      <MappingTable/><SnapshotNote rowSecurity={s.rowSecurityActive}/>
      <p className="cc-mapping-note">Text is compared in UTF-8, including case and whitespace. The target DATETIME(6) is interpreted as UTC. SQL NULL and an empty string remain distinct.</p></div>
    <p className="cc-timing"><strong>Independent snapshots</strong> · Source <Stamp value={s.sourceAt!}/> · Target <Stamp value={s.targetAt!}/></p>
    {s.rowSecurityActive && !mapping && <p className="cc-timing">PostgreSQL row security was active. The source counts describe this read under the selected role.</p>}
    </section></>;
}
