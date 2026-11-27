import { useState } from "react";
import type { MysqlTableSnapshot, Value } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { TableDialog } from "./table-forms";
import { dataValue, normalizedDecimal } from "./mysql-table-native";
import type { Position } from "./mysql-table-grid";

export type Sheet = { kind:"inspect"; position:Position } | { kind:"edit"; position:Position; staged:boolean } | { kind:"review"|"outcome" };
type Props = {
  sheet:Sheet; snapshot:MysqlTableSnapshot; target:Target; busy:boolean; error:string; close:()=>void;
  stage:(decimal:string)=>void; apply:()=>void; rebase:()=>void; discard:()=>void; verify:()=>void; archive:()=>void;
};

export function rowTitle(s: MysqlTableSnapshot, row: (Value|null)[], idx?: number) {
  return s.keyColumn===null ? (idx === undefined ? "Captured row" : "Sample row " + (idx+1)) :
    s.columns[s.keyColumn].name + " = " + dataValue(row[s.keyColumn],true);
}

const verified = {
  proposed:"Current row matches the proposed values.",
  original:"Current row matches the original values.",
  different:"The current row differs from the original and proposed rows.",
  missing:"The row was absent on the fresh session.",
  unavailable:"Verification unavailable.",
};

export function MysqlTableSheet(p: Props) {
  const {sheet,snapshot:s,target,busy,close} = p;
  const draft = s.draft, receipt = s.receipt;
  const [raw,setRaw] = useState(() => {
    if (sheet.kind!=="edit") return "";
    return sheet.staged && draft ? draft.decimal : dataValue(s.rows[sheet.position.row][sheet.position.column],true);
  });
  const targetSummary = <div className="mt-scope">
    <strong>{target.environment} · {target.connectionName} · {target.engine}</strong>
    <span>{target.database} / {s.objectName} · {target.mysqlUsername} · Revision {s.source.connectionRevision} · Data session {s.dataId}</span></div>;
  const done = <button className="mc-button" disabled={busy} onClick={close}>Done</button>;
  const warning = p.error && <p className="mt-problem" role="alert">{p.error}</p>;
  if (sheet.kind==="inspect" || sheet.kind==="edit") {
    const {row:r,column:c} = sheet.position, staged = sheet.kind==="edit" && sheet.staged && draft;
    const row = staged ? draft.row : s.rows[r];
    const field = s.columns[c];
    if (!row || !field) return null;
    const value = row[c], original = dataValue(value,true);
    const subtitle = field.name + " · " + rowTitle(s,row,r);
    if (sheet.kind==="inspect") {
      return <TableDialog title="Inspect value" subtitle={subtitle} close={close} className="mt-sheet" footer={done}>
        {targetSummary}<dl className="mt-pairs"><div><dt>Value</dt><dd>{original}</dd></div><div><dt>Native type</dt><dd>{field.nativeType}</dd></div>
        {value && (value.kind==="bytes" || value.kind==="native_binary") && <div><dt>Byte length</dt><dd>{value.value.length}</dd></div>}</dl>
      </TableDialog>;
    }
    const decimal = normalizedDecimal(raw), changed = !!decimal && decimal!==normalizedDecimal(original);
    return <TableDialog title="Edit decimal value" subtitle={subtitle} close={close} className="mt-sheet"
      footer={<><button className="mc-button" onClick={close} disabled={busy}>Cancel</button>
        <button className="mc-button primary" disabled={!changed || busy} onClick={()=>{if(decimal)p.stage(decimal);}}>Stage change</button></>}>
      {targetSummary}<dl className="mt-pairs"><div><dt>Original</dt><dd>{original}</dd></div></dl>
      <label className="mt-input">Proposed value<input autoFocus type="text" spellCheck={false} autoComplete="off"
        value={raw} disabled={busy} onChange={e=>setRaw(e.target.value)} aria-describedby="mt-decimal-rule"/></label>
      <small id="mt-decimal-rule">{!decimal ? "Enter a decimal with up to 20 integer digits and 18 fractional digits." :
        !changed ? "Change the value to stage an edit." : "DECIMAL(38,18) · Staging keeps the change local."}</small>{warning}
    </TableDialog>;
  }
  if (!draft) return null;
  const col = draft.column, field = s.columns[col];
  const title = field.name + " · " + rowTitle(s,draft.row);
  const values = <dl className="mt-pairs"><div><dt>Original</dt><dd>{dataValue(draft.row[col],true)}</dd></div>
    <div className="mt-proposed"><dt>Proposed</dt><dd>{draft.decimal}</dd></div></dl>;
  if (sheet.kind==="review") return <TableDialog title="Review staged change" close={close} className="mt-sheet" footer={<>
    <button className="mc-button" disabled={busy} onClick={close}>Back to data</button>
    <button className="mc-button primary" disabled={busy || !draft.reviewId || !!receipt && receipt.reviewId===draft.reviewId} onClick={p.apply}>Apply 1 change</button></>}>
    {targetSummary}<h3>{title}</h3>{values}
    <p>All {draft.row.length} captured values, including the primary key, must still match when the update runs.</p>
    <details><summary>Comparison and bound values</summary><pre>{draft.sql}</pre>
      <ol className="mt-bindings">{draft.bindings.map((binding,i)=><li key={i}>{dataValue(binding,true)}</li>)}</ol></details>{warning}
  </TableDialog>;
  if (!receipt) return null;
  const unknown = receipt.state==="outcome_unknown";
  const conflict = receipt.state==="conflict";
  const current = receipt.current;
  const heading = unknown ? "Commit outcome unknown" : conflict ? "Row conflict" : receipt.state==="denied" ? "Update denied" : "Change failed";
  const hasObservation = receipt.verification && receipt.verification!=="unavailable";
  return <TableDialog title={heading} close={close} className="mt-sheet" footer={<>
    <button className="mc-button" disabled={busy} onClick={close}>Back to data</button>
    {unknown ? <>
      {hasObservation && <button className="mc-button" disabled={busy} onClick={p.archive}>Archive checked change</button>}
      <button className="mc-button primary" disabled={busy} onClick={p.verify}>Verify on fresh session</button></> :
      <><button className="mc-button" disabled={busy} onClick={p.discard}>{conflict ? "Keep database values" : "Discard draft"}</button>
        {conflict && receipt.observed && current && <button className="mc-button primary" disabled={busy} onClick={p.rebase}>Use current row as base</button>}</>}
    </>}>
    {targetSummary}<h3>{title}</h3>{values}<p>{receipt.message}</p>
    {(receipt.code!==null || receipt.sqlstate) && <code>{[receipt.code,receipt.sqlstate && "SQLSTATE "+receipt.sqlstate].filter(x=>x!=null).join(" · ")}</code>}
    {unknown && <p>The original Data session is retired. A fresh read checks the row’s current values. The original commit outcome stays unknown.</p>}
    {receipt.verification && <section className="mt-observation" aria-label="Fresh verification">
      <strong>{verified[receipt.verification]}</strong>{receipt.verificationSession && <small>Read session {receipt.verificationSession}</small>}</section>}
    {receipt.observed && !current && conflict && <p>The row no longer exists.</p>}
    {current && <div className="mt-compare"><table aria-label="Original and current row"><thead><tr><th>Field</th><th>Original</th><th>Current</th></tr></thead>
      <tbody>{s.columns.map((f,i)=><tr key={f.name}><th>{f.name}</th><td>{dataValue(draft.row[i],true)}</td><td>{dataValue(current[i],true)}</td></tr>)}</tbody></table></div>}{warning}
  </TableDialog>;
}
