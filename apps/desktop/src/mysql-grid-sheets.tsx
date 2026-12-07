import { useState } from "react";
import type { MysqlGridChange, MysqlGridFieldEdit, MysqlTableResolution, MysqlTableSnapshot } from "../../../packages/contracts/src/index";
import { GridValueInput } from "./grid-edit-controls";
import { dataValue, mysqlGridKind, typedTableInput } from "./mysql-table-native";
import { rowTitle } from "./mysql-table-sheets";
import type { Target } from "./native";
import { TableDialog } from "./table-forms";

export function MysqlGridInsert({snapshot, busy, problem, close, stage}: {
  snapshot: MysqlTableSnapshot; busy: boolean; problem: string; close: () => void;
  stage: (fields: MysqlGridFieldEdit[]) => void;
}) {
  const [values, setValues] = useState<Record<number, { mode: "omit" | "value" | "null"; text: string }>>({});
  const [validation, setValidation] = useState("");
  const fields = snapshot.columns.map((field, column) => ({ field, column })).filter(({ field }) => field.insertable);
  function handleInsert() {
    const proposed: MysqlGridFieldEdit[] = [];
    for (const { field, column } of fields) {
      const value = values[column];
      if (!value || value.mode === "omit") {
        if (field.nullable || field.hasDefault) continue;
        setValidation("Enter a value for " + field.name + ".");
        return;
      }
      const typed = typedTableInput(field, value.text, value.mode === "null");
      if (!typed) {
        setValidation("Enter a valid " + field.nativeType + " value for " + field.name + ".");
        return;
      }
      proposed.push({ column, value: typed });
    }
    stage(proposed);
  }
  return <TableDialog title="Insert row" subtitle={snapshot.objectName} close={close} className="mt-sheet" footer={<>
    <button className="mc-button" disabled={busy} onClick={close}>Cancel</button>
    <button className="mc-button primary" disabled={busy} onClick={handleInsert}>Stage insert</button>
  </>}>
    <div className="td-fields">{fields.map(({ field, column }) => {
      const value = values[column] ?? { mode: "omit", text: "" };
      return <div className="td-field" key={column}>
        <strong>{field.name} <small>{field.nativeType}</small></strong>
        <select aria-label={"Input mode for " + field.name} value={value.mode} disabled={busy}
          onChange={event => {
            const mode = event.target.value as typeof value.mode;
            setValues({ ...values, [column]: { ...value, mode } });
            setValidation("");
          }}>
          <option value="omit">{field.hasDefault ? "Use database default" : "Omit field"}</option>
          <option value="value">Value</option>
          {field.nullable && <option value="null">SQL NULL</option>}
        </select>
        {value.mode === "value" && <GridValueInput label={field.name + " value"} nativeType={field.nativeType}
          kind={mysqlGridKind(field)} options={field.options} value={value.text} disabled={busy}
          onChange={text => { setValues({ ...values, [column]: { ...value, text } }); setValidation(""); }}/>}
      </div>;
    })}</div>
    {(validation || problem) && <p role="alert" className="mt-problem">{validation || problem}</p>}
  </TableDialog>;
}

const observationLabel = {
  proposed: "Matches the proposal",
  original: "Matches the original",
  different: "Current values differ",
  missing: "Row absent",
  unavailable: "Row identity unavailable",
};

function ChangeValues({snapshot, change, current}: {
  snapshot: MysqlTableSnapshot; change: MysqlGridChange; current?: MysqlTableSnapshot["rows"][number];
}) {
  const rows = (change.action === "delete" || current) && change.original
    ? snapshot.columns.map((_, column) => ({
      column, value: change.fields.find(field => field.column === column)?.value,
    })) : change.fields;
  return <div className="mt-compare"><table aria-label="Compared row values">
    <thead><tr><th>Field</th>{change.original && <th>Original</th>}{current && <th>Current</th>}
      <th>Proposed</th></tr></thead>
    <tbody>{rows.map(({ column, value }) => <tr key={column}><th>{snapshot.columns[column].name}</th>
      {change.original && <td>{dataValue(change.original[column], true)}</td>}
      {current && <td>{dataValue(current[column], true)}</td>}
      <td>{change.action === "delete" ? "Delete" : value === undefined ? "Keep current value" : dataValue(value, true)}</td></tr>)}</tbody>
  </table></div>;
}

export function MysqlGridReview({snapshot, target, outcome, busy, problem, close, apply, resolve, verify}: {
  snapshot: MysqlTableSnapshot; target: Target; outcome: boolean; busy: boolean; problem: string;
  close: () => void; apply: () => void; resolve: (action: MysqlTableResolution) => void; verify: () => void;
}) {
  const batch = snapshot.batch, receipt = snapshot.receipt;
  if (!batch || outcome && !receipt) return null;
  const unknown = outcome && receipt?.state === "outcome_unknown", conflict = outcome && receipt?.state === "conflict";
  const conflicted = conflict ? batch.changes.find(change => change.id === receipt?.changeId) : undefined;
  return <TableDialog title={unknown ? "Commit outcome unknown" : conflict ? "Row conflict" : outcome ? "Changes rolled back" : "Review staged changes"}
    close={close} className="mt-sheet" footer={<>
      <button className="mc-button" disabled={busy} onClick={close}>Back to data</button>
      {!outcome && <button className="mc-button primary" disabled={busy || !batch.reviewId} onClick={apply}>
        Save {batch.changes.length} {batch.changes.length === 1 ? "row" : "rows"}</button>}
      {unknown && <>
        {receipt?.observed && <button className="mc-button" disabled={busy} onClick={() => resolve("archive")}>Archive checked changes</button>}
        <button className="mc-button primary" disabled={busy} onClick={verify}>Verify on fresh session</button>
      </>}
      {conflict && <>
        <button className="mc-button" disabled={busy} onClick={() => resolve("discard_conflict")}>Keep current row</button>
        {receipt?.current && <button className="mc-button primary" disabled={busy} onClick={() => resolve("rebase")}>Use current row as base</button>}
      </>}
      {outcome && !unknown && !conflict && <button className="mc-button primary" disabled={busy} onClick={() => resolve("resume")}>
        Resume editing</button>}
    </>}>
    <div className="mt-scope"><strong>{target.environment} · {target.connectionName} · {target.engine}</strong>
      <span>{target.database} / {snapshot.objectName} · {target.mysqlUsername} · Revision {snapshot.source.connectionRevision} · Data session {snapshot.dataId}</span>
    </div>
    {outcome && receipt && <p>{receipt.message}</p>}
    {outcome && receipt?.code != null && <code>{receipt.code} {receipt.sqlstate && "SQLSTATE " + receipt.sqlstate}</code>}
    {conflict && receipt?.observed && !receipt.current && <p>The captured row is absent.</p>}
    {conflict && <p>Resolve the conflict, then review or save the staged rows again.</p>}
    {(conflicted ? [conflicted] : batch.changes).map(change => {
      const observed = receipt?.observations?.find(item => item.changeId === change.id);
      return <section key={change.id} className="mt-grid-review">
        <h3>{change.action === "insert" ? "Insert row" : (change.action === "delete" ? "Delete " : "Update ") + rowTitle(snapshot, change.original ?? [])}</h3>
        {!!observed && <p>{observationLabel[observed.state]}</p>}
        {!change.fields.length && change.action === "insert" ? <p>Use database defaults.</p>
          : <ChangeValues snapshot={snapshot} change={change} current={(conflicted ? receipt?.current : observed?.current) ?? undefined}/>}
        {!outcome && change.sql && <details><summary>Statement and bound values</summary><pre>{change.sql}</pre>
          <ol className="mt-bindings">{change.bindings.map((binding, index) => <li key={index}>{dataValue(binding,true)}</li>)}</ol>
        </details>}
      </section>;
    })}
    {!outcome && <p>Updates and deletions check their captured values before any changes commit. All rows are saved in one transaction.</p>}
    {problem && <p role="alert" className="mt-problem">{problem}</p>}
  </TableDialog>;
}
