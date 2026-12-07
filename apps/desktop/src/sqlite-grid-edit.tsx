import {useRef, useState} from "react";
import type {SqliteTableField, SqliteTableSnapshot, TableEditRequest, Value} from "../../../packages/contracts/src/index";
import {catalogText} from "./catalog-identifier";
import {GridValueInput, gridEditKey, gridValueKind, type GridEditDirection} from "./grid-edit-controls";
import {sqliteEditKind} from "./local-grid-query";
import {cellText, sameCell} from "./sqlite-table-native";
import {TableDialog} from "./table-forms";
import {postgresInput, textLabel} from "./table-values";

export function sqliteSelectionKey(s: SqliteTableSnapshot, row: (Value | null)[]): string | null {
  return s.keyColumns.length && s.keyColumns.every(i => row[i] && row[i]?.kind !== "null")
    ? JSON.stringify(s.keyColumns.map(i => row[i]))
    : null;
}

export function SqliteInlineEditor({column, original, staged, busy, cancel, stage, unchanged, engine="SQLite"}: {
  column: SqliteTableField; original: Value; staged?: string | null; busy: boolean;
  cancel: () => void; stage: (value: string | null, movement: GridEditDirection) => void;
  unchanged: (movement:GridEditDirection)=>void;
  engine?: "SQLite" | "DuckDB";
}) {
  const inputKind = engine==="SQLite"?sqliteEditKind(column.declaredType, original):gridValueKind(column.declaredType);
  const initialText = staged === undefined ? postgresInput(original) ?? "" : staged ?? "";
  const startingText=inputKind==="boolean" && ["0","1"].includes(initialText)?String(initialText==="1"):initialText;
  const startingNull=staged===undefined?original.kind==="null":staged===null;
  const [text, setText] = useState(startingText);
  const [isNull, setNull] = useState(startingNull);
  const input=useRef<HTMLInputElement|HTMLTextAreaElement|HTMLSelectElement|null>(null),nullInput=useRef<HTMLInputElement|null>(null);
  function toggleNull(value:boolean) {
    setNull(value);
    requestAnimationFrame(()=>(value?nullInput.current:input.current)?.focus());
  }
  function accept(direction:GridEditDirection) {
    if(busy)return;
    if(isNull===startingNull && (isNull || text===startingText))unchanged(direction);
    else stage(isNull?null:text,direction);
  }
  return <div className="mt-inline-editor grid-inline-editor" onKeyDown={e => {
    if(column.nullable && !busy && e.altKey && !e.ctrlKey && !e.metaKey && e.key.toLowerCase()==="n"){
      e.preventDefault();e.stopPropagation();toggleNull(!isNull);return;
    }
    gridEditKey(e,{cancel,accept});
  }}>
    <GridValueInput autoFocus label={"Edit " + catalogText(column.name).text} nativeType={column.declaredType}
      kind={inputKind} value={text} onChange={setText} disabled={busy || isNull} maxLength={8192} inputRef={input}/>
    {column.nullable && <label title="Alt+N toggles SQL NULL">
      <input type="checkbox" ref={nullInput} aria-keyshortcuts="Alt+N" autoFocus={isNull} checked={isNull} disabled={busy}
        onChange={e=>toggleNull(e.target.checked)}/>NULL</label>}
    <button onClick={() => accept("down")} disabled={busy} aria-label="Stage cell edit">✓</button>
  </div>;
}

export function SqliteInsertDialog({snapshot, busy, problem, close, save, engine="SQLite", schema="main"}: {
  snapshot: Pick<SqliteTableSnapshot,"dataId"|"objectName"|"columns">; busy: boolean; problem: string;
  close: () => void; save: (change: TableEditRequest) => void; engine?: "SQLite" | "DuckDB"; schema?: string;
}) {
  const [values, setValues] = useState<Record<number, {mode: string; text: string}>>({});
  const [message, setMessage] = useState("");
  const changeId = useRef(crypto.randomUUID());
  const fields = snapshot.columns.flatMap((column, i) => column.insertable ? [{...column, i}] : []);
  const formId = "sqlite-insert-" + snapshot.dataId;
  return <TableDialog compact title="Insert row" subtitle={catalogText(schema).text+"."+catalogText(snapshot.objectName).text} close={close}
    footer={<><button onClick={close} disabled={busy}>Cancel</button><button className="td-primary" type="submit" form={formId} disabled={busy}>Stage insert</button></>}>
    <form id={formId} onSubmit={event => {
      event.preventDefault();
      const missing = fields.find(col => !col.nullable && !col.hasDefault && (values[col.i]?.mode ?? "omit") === "omit");
      if (missing) { setMessage("Enter a value for " + missing.name + "."); return; }
      const input = fields.flatMap(col => {
        const value = values[col.i];
        return value && value.mode !== "omit" ? [{column: col.i, value: value.mode === "null" ? null : value.text}] : [];
      });
      save({kind: "insert", changeId: changeId.current, fields: input, defaultValues: input.length === 0});
    }}>
      <div className="td-fields">{fields.map(col => {
        const name = catalogText(col.name).text;
        const current = values[col.i] ?? {mode: "omit", text: ""};
        function update(mode: string, text: string) {
          setMessage("");
          setValues(values => ({...values, [col.i]: {mode, text}}));
        }
        return <div className="td-field" key={col.i}>
          <strong>{name} <small>{col.declaredType}</small></strong>
          <select aria-label={"Input mode for " + name} disabled={busy} value={current.mode}
            onChange={event => update(event.target.value, current.text)}>
            <option value="omit">{col.hasDefault ? "Use database default" : "Omit field"}</option>
            <option value="value">Value</option>{col.nullable && <option value="null">SQL NULL</option>}
          </select>
          {current.mode === "value" && <GridValueInput label={name + " value"} nativeType={col.declaredType}
            kind={engine==="SQLite"?sqliteEditKind(col.declaredType, null):gridValueKind(col.declaredType)} maxLength={8192} disabled={busy} value={current.text}
            onChange={value => update("value", value)}/>}
        </div>;
      })}</div>
      {(message || problem) && <p role="alert" className="td-form-error">{message || problem}</p>}
    </form>
  </TableDialog>;
}

export function SqliteBatchDialog({snapshot:s, fileName, busy, close, apply, verify, discard, engine="SQLite", schema="main"}: {
  snapshot: Pick<SqliteTableSnapshot,"objectName"|"columns"|"batch"|"batchReview"|"batchReceipt"|"batchVerification">;
  fileName: string; busy: boolean; close: () => void; apply: () => void; engine?: "SQLite" | "DuckDB"; schema?: string;
  verify: () => void; discard: (changeId: string | null) => void;
}) {
  const review = s.batchReview, receipt = s.batchReceipt;
  const conflict = receipt?.state === "conflict", unknown = receipt?.state === "commit_unknown";
  const change = s.batch.changes.find(c => c.id === receipt?.changeId);
  return <TableDialog title={conflict ? "Compare conflicting row" : unknown ? "Unconfirmed transaction" : "Review staged changes"}
    subtitle={catalogText(fileName).text+" · "+catalogText(schema).text+"."+catalogText(s.objectName).text} close={close}
    footer={<>
      <button onClick={close} disabled={busy}>Back to data</button>
      {conflict && <button onClick={() => discard(change?.id ?? null)} disabled={busy}>Discard conflicting change</button>}
      {unknown && <button onClick={verify} disabled={busy}>Verify in fresh session</button>}
      {review && !conflict && !unknown && <button className="td-primary" onClick={apply} disabled={busy}>
        Apply {s.batch.changes.length} {s.batch.changes.length === 1 ? "change" : "changes"}
      </button>}
    </>}>
    {receipt?.message && <p role="status">{receipt.message}{receipt.sqlstate &&
      (engine==="SQLite"?" · SQLite code ":" · ")+receipt.sqlstate}</p>}
    {conflict && change && <div className="td-scroll"><table>
      <thead><tr><th>Column</th><th>Captured</th><th>Current</th><th>Proposed</th></tr></thead>
      <tbody>{s.columns.map((column, i) => {
        const field = change.fields.find(f => f.column === i);
        const original = change.original?.[i], current = receipt?.currentRow?.[i];
        return <tr key={i} data-changed={!!original && !!current && !sameCell(original, current)}>
          <th scope="row">{catalogText(column.name).text}</th>
          <td>{original ? cellText(original, true) : "Missing row"}</td>
          <td>{current ? cellText(current, true) : "Missing row"}</td>
          <td>{field ? textLabel(field.value, true) : change.action === "delete" ? "Delete row" : "No change"}</td>
        </tr>;
      })}</tbody>
    </table></div>}
    {unknown && s.batchVerification && <div><p>Fresh read session · {s.batchVerification.sessionId}</p>
      {s.batchVerification.observations.map((row, i) => <details key={row.changeId}>
        <summary>Change {i + 1} · {row.checked ? (row.current ? "Row found" : "Row missing") : "Key unavailable"}</summary>
        {row.current && <dl>{row.current.map((value, c) => <div key={c}><dt>{s.columns[c].name}</dt><dd>{cellText(value, true)}</dd></div>)}</dl>}
      </details>)}
      <p>The original commit outcome remains unknown.</p></div>}
    {review && !unknown && !conflict && <>
      <p>One {engine} transaction · one affected row per operation</p>
      {review.statements.map((statement, index) => <details key={statement.changeId} open={index === 0}>
        <summary>Change {index + 1} · {s.batch.changes[index]?.action}</summary>
        {s.batch.changes[index]?.original && <details><summary>Captured row</summary><dl>
          {s.batch.changes[index].original?.map((value, c) => <div key={c}><dt>{s.columns[c].name}</dt><dd>{cellText(value, true)}</dd></div>)}</dl></details>}
        <pre className="td-code" aria-label={"Parameterized " + engine + " statement"}>{statement.sql}</pre>
        {!!statement.parameters.length && <div className="td-scroll"><table>
          <thead><tr><th>Parameter</th><th>Storage class</th><th>Value</th></tr></thead><tbody>
          {statement.parameters.map((binding, i) => <tr key={i}><th scope="row">{i + 1} · {binding.label}</th>
            <td>{binding.nativeType}</td><td className="td-exact">{textLabel(binding.value, true)}</td></tr>)}</tbody></table></div>}
      </details>)}
    </>}
  </TableDialog>;
}
