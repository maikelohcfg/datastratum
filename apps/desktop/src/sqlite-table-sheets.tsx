import {useState} from "react";
import type {SqliteTableSnapshot, Value} from "../../../packages/contracts/src/index";
import {catalogText} from "./catalog-identifier";
import {sqliteDiagnostic} from "./sqlite-editor-native";
import {rowIdentity} from "./sqlite-table-grid";
import {cellText, integerValue, sameCell, storage} from "./sqlite-table-native";
import {TableDialog} from "./table-forms";
import type {Position} from "./table-row-grid";

export type TableSheet={kind:"inspect"|"edit";position:Position} | {kind:"review"|"outcome"};
type Props={s:SqliteTableSnapshot;fileName:string;sheet:TableSheet;busy:boolean;canVerify:boolean;close:()=>void;stage:(integer:string)=>void;
  apply:()=>void;rebase:()=>void;discard:()=>void;verify:()=>void;closeTab:()=>void};
const observations={
  proposed:"Current row matches the proposed values",original:"Current row matches the original values",
  different:"Current row differs",missing:"No row at this key",unavailable:"Verification unavailable",
};
function Pairs({items}:{items:[string,string][]}) {
  return <dl className="mt-pairs">{items.map(([label,text])=><div key={label} className={label.startsWith("Proposed")?"mt-proposed":undefined}><dt>{label}</dt><dd>{text}</dd></div>)}</dl>;
}
function typed(value:Value){
  if(value.kind==="native_binary")return "TEXT · invalid UTF-8 · "+cellText(value,true);
  if(value.kind==="text" && value.value==="Empty text")return 'TEXT · "Empty text"';
  return storage(value)+" · "+cellText(value,true);
}
export function SqliteTableSheet({s,fileName,sheet,busy,canVerify,close,stage,apply,rebase,discard,verify,closeTab}:Props) {
  const d=s.draft,r=s.receipt;
  const [raw,setRaw]=useState(()=>sheet.kind==="edit" ? (d?.integer ?? cellText(s.rows[sheet.position.row].values[sheet.position.column],true)) : "");
  const scope=<div className="mt-scope"><strong>{catalogText(fileName).text} / main.{catalogText(s.objectName).text}</strong>
    <span>{s.access==="read_only"?"Read only":"Read and write"} · File {s.sessionId} / Data {s.dataId} · Schema {s.schemaVersion}</span></div>;
  const action=(label:string,run:()=>void,primary=false,disabled=false)=><button className={"sc-button"+(primary?" primary":"")}
    disabled={busy||disabled} onClick={run}>{label}</button>;
  if(sheet.kind==="inspect" || sheet.kind==="edit"){
    const {row,column}=sheet.position,fields=s.rows[row]?.values;
    if(!fields)return null;
    const value=fields[column],original=cellText(value,true),field=s.columns[column],subtitle=catalogText(field.name).text+" · "+rowIdentity(s,fields,row);
    if(sheet.kind==="inspect"){
      const info:[string,string][]=[["Value",original],["Storage class",storage(value)],["Declared type",field.declaredType?catalogText(field.declaredType).text:"Undeclared"]];
      if(value?.kind==="text")info.push(["UTF-8 bytes",String(new TextEncoder().encode(value.value).length)]);
      if(value?.kind==="bytes" || value?.kind==="native_binary") info.push(["Bytes",value.value.length+" · hexadecimal"+(value.kind==="native_binary"?" · invalid UTF-8 TEXT":"")]);
      return <TableDialog title="Inspect value" subtitle={subtitle} close={close} className="mt-sheet st-sheet" footer={action("Done",close,true)}>{scope}<Pairs items={info}/></TableDialog>;
    }
    const valid=integerValue(raw), canStage=valid!==null && valid!==original;
    return <TableDialog title="Edit integer" subtitle={subtitle} close={close} className="mt-sheet st-sheet"
      footer={<>{action("Cancel",close)}{action("Stage change",()=>{if(canStage)stage(valid);},true,!canStage)}</>}>
      {scope}<Pairs items={[["Stored INTEGER",original]]}/>
      <label className="mt-input">Proposed integer<input autoFocus autoComplete="off" spellCheck={false} disabled={busy}
        aria-describedby="st-integer-hint" value={raw} onFocus={e=>e.currentTarget.select()} onChange={e=>setRaw(e.target.value)}
        onKeyDown={e=>{if(e.key==="Enter" && !e.nativeEvent.isComposing && canStage){e.preventDefault();stage(valid);}}}/></label>
      <small id="st-integer-hint">{valid===null?"Enter a signed 64-bit integer in decimal.":valid===original?"Change the value to stage an edit.":"Staging keeps the change in this Data tab."}</small>
    </TableDialog>;
  }
  if(!d)return null;
  const subtitle=catalogText(s.columns[d.column].name).text+" · "+rowIdentity(s,d.row);
  const before=cellText(d.row[d.column],true),desired=d.integer;
  if(sheet.kind==="review")return <TableDialog title="Review staged change" subtitle={subtitle} close={close} className="mt-sheet st-sheet"
    footer={<>{action("Back to data",close)}{action("Apply and commit",apply,true,!d.reviewId || d.reviewId===r?.reviewId)}</>}>
    {scope}<Pairs items={[["Stored INTEGER",before],["Proposed INTEGER",desired]]}/>
    <p>The transaction checks all {d.row.length} captured columns before updating this row.</p>
    <details><summary>Transaction and bound values</summary><p>BEGIN IMMEDIATE takes the write lock. The key, storage classes and captured values must still match.</p>
      <pre>{d.sql}</pre><ol className="mt-bindings">{d.bindings.map((v,i)=><li key={i}>?{i+1} · {typed(v)}</li>)}</ol>
      <p>One row must change. SQLite reads the proposed full row again before COMMIT.</p></details></TableDialog>;
  if(!r)return null;
  const unknown=r.state==="outcome_unknown",seen=r.verification,current=r.current,observed=!!seen && seen!=="unavailable";
  const eligible=current?.[d.column]?.kind==="int64" && cellText(current[d.column],true)!==desired;
  const title=unknown?(seen?"Fresh-session verification":"Commit outcome unknown"):current?"Row changed":"Row missing";
  const pairs:[string,string][]=[["Captured integer",before],["Proposed integer",desired]];
  if(!unknown || observed)pairs.push([unknown?"Observed value":"Current value",current?typed(current[d.column]):"Row absent"]);
  return <TableDialog title={title} subtitle={subtitle} close={close} className="mt-sheet st-sheet" footer={<>
    {action("Back to data",close)}{unknown ? observed || !canVerify ? action("Close Data tab",closeTab,true)
      :action(seen?"Retry read":"Verify on fresh session",verify,true)
      :<>{action("Discard change",discard)}{eligible&&action("Use current row as base",rebase,true)}</>}</>}>
    {scope}{unknown && <strong className="st-proof">Original COMMIT · Outcome unknown</strong>}
    <p>{r.message}</p>{r.code!=null && <code>{sqliteDiagnostic(r.code)}</code>}
    {unknown && !seen && <p>A fresh read-only connection checks this key in the same file.</p>}
    {seen && <section className="mt-observation"><strong>{observations[seen]}</strong>
      {r.verificationSession && <small>Fresh read-only connection · {r.verificationSession}</small>}</section>}
    <Pairs items={pairs}/>
    {current && <div className="mt-compare"><table aria-label="Captured and current row"><thead><tr><th>Field</th><th>Captured</th><th>{unknown?"Observed":"Current"}</th></tr></thead>
      <tbody>{current.map((v,i)=><tr key={i} data-changed={!sameCell(v,d.row[i])}><th>{catalogText(s.columns[i].name).text}</th><td>{typed(d.row[i])}</td><td>{typed(v)}</td></tr>)}</tbody></table></div>}
    {observed && <p>This read records the current row. Another writer could have produced the same values.</p>}
  </TableDialog>;
}
