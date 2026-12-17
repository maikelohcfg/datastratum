import type { MysqlTableSnapshot, Value } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { TableDialog } from "./table-forms";
import { dataValue } from "./mysql-table-native";
import type { Position } from "./mysql-table-grid";

export type Sheet = { kind:"inspect"; position:Position } | { kind:"review"|"outcome" };
type Props = {
  sheet:Sheet; snapshot:MysqlTableSnapshot; target:Target; busy:boolean; error:string; close:()=>void;
  apply:()=>void; rebase:()=>void; discard:()=>void; verify:()=>void; archive:()=>void;
};

export function rowTitle(s: MysqlTableSnapshot, row: (Value|null)[], idx?: number) {
  const keys = s.keyColumns ?? (s.keyColumn===null ? [] : [s.keyColumn]);
  return !keys.length ? (idx === undefined ? "Captured row" : "Sample row " + (idx+1)) :
    keys.map(key => s.columns[key].name + " = " + dataValue(row[key],true)).join(", ");
}

const verified = {
  proposed:"The current field matches the proposed value.",
  original:"The current field matches the original value.",
  different:"The current field differs from the original and proposed values.",
  missing:"The row was absent on the fresh session.",
  unavailable:"Verification unavailable.",
};

export function MysqlTableSheet(p: Props) {
  const {sheet,snapshot:s,target,busy,close} = p;
  const draft = s.draft, receipt = s.receipt;
  const targetSummary = <div className="mt-scope">
    <strong>{target.environment} · {target.connectionName} · {target.engine}</strong>
    <span>{target.database} / {s.objectName} · {target.mysqlUsername} · Revision {s.source.connectionRevision} · Data session {s.dataId}</span></div>;
  const done = <button className="mc-button" disabled={busy} onClick={close}>Done</button>;
  const warning = p.error && <p className="mt-problem" role="alert">{p.error}</p>;
  if (sheet.kind==="inspect") {
    const {row:r,column:c} = sheet.position;
    const row = s.rows[r];
    const field = s.columns[c];
    if (!row || !field) return null;
    const value = row[c], original = dataValue(value,true);
    const subtitle = field.name + " · " + rowTitle(s,row,r);
    return <TableDialog title="Inspect value" subtitle={subtitle} close={close} className="mt-sheet" footer={done}>
        {targetSummary}<dl className="mt-pairs"><div><dt>Value</dt><dd>{original}</dd></div><div><dt>Native type</dt><dd>{field.nativeType}</dd></div>
        {value && (value.kind==="bytes" || value.kind==="native_binary") && <div><dt>Byte length</dt><dd>{value.value.length}</dd></div>}</dl>
      </TableDialog>;
  }
  if (!draft) return null;
  const col = draft.column, field = s.columns[col];
  const title = field.name + " · " + rowTitle(s,draft.row);
  const values = <dl className="mt-pairs"><div><dt>Original</dt><dd>{dataValue(draft.row[col],true)}</dd></div>
    <div className="mt-proposed"><dt>Proposed</dt><dd>{dataValue(draft.proposed,true)}</dd></div></dl>;
  if (sheet.kind==="review") return <TableDialog title="Review staged change" close={close} className="mt-sheet" footer={<>
    <button className="mc-button" disabled={busy} onClick={close}>Back to data</button>
    <button className="mc-button primary" disabled={busy || !draft.reviewId || !!receipt && receipt.reviewId===draft.reviewId} onClick={p.apply}>Save 1 change</button></>}>
    {targetSummary}<h3>{title}</h3>{values}
    <p>Save checks the primary key and original value of this field before updating it.</p>
    <details className="disclosure"><summary>Comparison and bound values</summary><pre>{draft.sql}</pre>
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
        {conflict && receipt.observed && current?.[col] != null && <button className="mc-button primary" disabled={busy} onClick={p.rebase}>Use current value as base</button>}</>}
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
