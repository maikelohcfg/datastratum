import {useState} from "react";
import type {SqliteTableSnapshot, TableEditRequest, Value} from "../../../packages/contracts/src/index";
import {catalogText} from "./catalog-identifier";
import {gridValueKind} from "./grid-edit-controls";
import {GridInsertForm} from "./grid-insert-form";
import {sqliteEditKind} from "./local-grid-query";
import {RowChangePreview} from "./row-change-preview";
import {cellText, rowIdentity, sameCell} from "./sqlite-table-native";
import {TableDialog} from "./table-forms";
import {actionNames, textLabel} from "./table-values";

export function sqliteSelectionKey(s: SqliteTableSnapshot, row: (Value | null)[]): string | null {
  return s.keyColumns.length && s.keyColumns.every(i => row[i] && row[i]?.kind !== "null")
    ? JSON.stringify(s.keyColumns.map(i => row[i]))
    : null;
}

export function SqliteInsertDialog({snapshot, busy, problem, close, save, engine="SQLite", schema="main"}: {
  snapshot: Pick<SqliteTableSnapshot,"dataId"|"objectName"|"columns">; busy: boolean; problem: string;
  close: () => void; save: (change: TableEditRequest) => void; engine?: "SQLite" | "DuckDB"; schema?: string;
}) {
  const [changeId] = useState(() => crypto.randomUUID());
  const columns = snapshot.columns.flatMap((column, number) => {
    if (!column.insertable) return [];
    const kind = engine === "SQLite" ? sqliteEditKind(column.declaredType, null) : gridValueKind(column.declaredType);
    return [{
      ...column, number, name: catalogText(column.name).text, nativeType: column.declaredType || "TEXT",
      kind, maxLength: 8192, emptyText: kind === "long_text" || !column.declaredType || column.declaredType === "BLOB",
    }];
  });
  return <GridInsertForm columns={columns} subtitle={catalogText(schema).text + "." + catalogText(snapshot.objectName).text}
    close={close} busy={busy} problem={problem} save={fields => save({kind: "insert", changeId, fields, defaultValues: fields.length === 0})}/>;
}

export function SqliteBatchDialog({snapshot:s, fileName, busy, close, apply, verify, discard, engine="SQLite", schema="main"}: {
  snapshot: Pick<SqliteTableSnapshot,"objectName"|"columns"|"keyColumns"|"batch"|"batchReview"|"batchReceipt"|"batchVerification">;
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
      <p>{engine} will save these changes together. Check the rows before applying.</p>
      {review.statements.map((statement, index) => {
        const item = s.batch.changes.find(entry => entry.id === statement.changeId);
        return <details key={statement.changeId} open={index === 0} className="td-review-row disclosure">
          <summary>{item ? actionNames[item.action] + " row" : "Change " + (index + 1)}
            {item?.original && <> · <bdi>{rowIdentity(s, item.original)}</bdi></>}</summary>
          {item && <RowChangePreview columns={s.columns} change={item} display={cellText}/>}
          <button type="button" className="text-action" disabled={busy} onClick={()=>discard(statement.changeId)}>
            {item?.action==="delete"?"Undo deletion":"Remove change"}</button>
          {item?.original && <details className="disclosure"><summary>Original row</summary><dl className="mt-pairs">
            {item.original.map((value, c) => <div key={c}><dt>{catalogText(s.columns[c].name).text}</dt><dd>{cellText(value, true)}</dd></div>)}</dl></details>}
          <details className="td-statement disclosure"><summary>SQL and parameters</summary>
            <pre tabIndex={0} className="td-code" aria-label={"Parameterized " + engine + " statement"}>{statement.sql}</pre>
            {!!statement.parameters.length && <div className="td-scroll"><table>
              <thead><tr><th>Parameter</th><th>Storage class</th><th>Value</th></tr></thead><tbody>
              {statement.parameters.map((binding, i) => <tr key={i}><th scope="row">{i + 1} · {binding.label}</th>
                <td>{binding.nativeType}</td><td className="td-exact">{textLabel(binding.value, true)}</td></tr>)}</tbody></table></div>}
          </details>
        </details>;
      })}
    </>}
  </TableDialog>;
}
