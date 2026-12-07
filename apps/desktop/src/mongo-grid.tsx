import { useState, type ReactNode } from "react";
import type {
  MongoDocumentSummary, MongoGridCell, MongoGridChange, MongoGridReceipt,
  MongoGridReview, MongoGridValue,
} from "../../../packages/contracts/src/index";
import { GridValueInput, gridEditKey, useGridSelection, type GridEditDirection, type GridValueKind } from "./grid-edit-controls";
import { GridDialog, PageCheckbox, useNativeGridReview } from "./nosql-grid-controls";
import { readError } from "./mongo-read";

const tags: Record<string, string> = {
  Int32: "$numberInt", Int64: "$numberLong", Double: "$numberDouble",
  Decimal128: "$numberDecimal", ObjectId: "$oid",
};
const scalarKinds = ["String", "Boolean", "Int32", "Int64", "Double", "Decimal128", "Date", "ObjectId", "Binary", "Null"];
const maxSelection = 24;
const editKind = (type: string): GridValueKind => type === "Boolean" ? "boolean" : ["Int32", "Int64"].includes(type)
  ? "integer" : ["Double", "Decimal128", "Date"].includes(type) ? "decimal" : type === "Binary" ? "json" : "text";

function decode(text: string, type: string) {
  if (type === "Date") return String(JSON.parse(text).$date.$numberLong);
  if (tags[type]) return String(JSON.parse(text)[tags[type]]);
  if (type === "String") return String(JSON.parse(text));
  return text;
}

function encode(value: string, type: string) {
  if (type === "Date") return JSON.stringify({ $date: { $numberLong: value } });
  if (tags[type]) return JSON.stringify({ [tags[type]]: value });
  if (type === "String") return JSON.stringify(value);
  if (type === "Null") return "null";
  return value;
}

type Mutations = ReturnType<typeof useMongoGrid>;
export function useMongoGrid(sessionId: string) {
  return useNativeGridReview<MongoGridReview, MongoGridReceipt>("mongo", sessionId, reason =>
    reason instanceof Error ? reason.message : readError(reason).message);
}

export function MongoGridRows({ docs, before, busy, rowButton, stage, findIdentity }: {
  docs: MongoDocumentSummary[]; before: number; busy: boolean;
  rowButton: (doc: MongoDocumentSummary, index: number) => ReactNode;
  stage: (change: MongoGridChange) => Promise<boolean>;
  findIdentity: (identity: string) => void;
}) {
  const [editing, setEditing] = useState<{ row: number; cell: MongoGridCell; text: string } | null>(null);
  const [draft, setDraft] = useState<Record<number, Record<string, string>>>({});
  const [menu, setMenu] = useState<number | null>(null);
  const [error, setError] = useState("");
  const selection = useGridSelection();
  const rows = docs.map((_, i) => String(i));
  const columns = [...new Set(docs.flatMap(doc => doc.cells.map(cell => cell.field)))].slice(0, 12);
  const selected = rows.filter(key => selection.selected.has(key));
  const applicable = selected.length > 0 && selected.length <= maxSelection;
  const label = (index: number) => "Document " + (before + index + 1);
  function start(row: number, cell: MongoGridCell) {
    if (busy || cell.editableEjson == null) return;
    setError("");
    setEditing({ row, cell, text: decode(draft[row]?.[cell.field] ?? cell.editableEjson, cell.nativeType) });
  }
  function accept(direction: GridEditDirection) {
    if (!editing) return;
    const { row, cell, text } = editing;
    const entered = encode(text, cell.nativeType);
    // Native parsing enforces the exact representation and numeric bounds.
    try { JSON.parse(entered); }
    catch { setError("Enter a valid BSON value."); return; }
    const edits = { ...draft[row] };
    if (entered === cell.editableEjson) delete edits[cell.field];
    else edits[cell.field] = entered;
    setDraft({ ...draft, [row]: edits });
    setEditing(null);
    const col = columns.indexOf(cell.field);
    const nextRow = direction === "down" ? row + 1 : row;
    const nextCol = col + (direction === "forward" ? 1 : direction === "backward" ? -1 : 0);
    const next = docs[nextRow]?.cells.find(field => field.field === columns[nextCol]);
    if (next) start(nextRow, next);
  }
  function save(index: number) {
    const fields = Object.entries(draft[index] ?? {}).map(([field, valueEjson]) => ({ field, valueEjson }));
    if (fields.length) void stage({ kind: "update", index, fields });
  }
  function remove(indices: number[]) {
    setMenu(null);
    void stage({ kind: "delete", indices });
  }
  return <>
    <div className="nosql-grid-tools">
      <PageCheckbox label="Select documents on this page" checked={selected.length === rows.length} mixed={selected.length > 0 && selected.length < rows.length}
        disabled={busy} change={() => selection.togglePage(rows)}/>
      <button className="mg-button" disabled={busy || !applicable} onClick={() => remove(selected.map(Number))}>Delete selected</button>
      <small>{selected.length > maxSelection ? "Select up to 24 documents per review." : selected.length ? selected.length + " selected" : "F2 or double-click a cell to edit."}</small>
    </div>
    {error && <p role="alert" className="nosql-mutation-status">{error}</p>}
    <div className="mongo-data-grid" role="grid" aria-label="Document fields">
      <div className="nosql-record-row mongo-data-title" role="row"><span className="nosql-row-checkbox" aria-hidden="true"> </span>
        <span className="mongo-data-identity" role="columnheader">_id</span>
        {columns.map(field => <span key={field} className="mongo-data-cell" role="columnheader">{field}</span>)}</div>
      {docs.map((doc, row) => {
        const changed = Object.keys(draft[row] ?? {}).length > 0;
        return <div key={row} className="nosql-record-row" role="row" data-selected={selection.selected.has(String(row))}
          onContextMenu={event => { if (!busy) { event.preventDefault(); setMenu(row); } }}>
          <span className="nosql-row-checkbox"><PageCheckbox label={"Select " + label(row)} checked={selection.selected.has(String(row))}
            disabled={busy} change={extend => selection.toggle(String(row), rows, extend)}/></span>
          {rowButton(doc, row)}
          {columns.map(field => {
            const cell = doc.cells.find(cell => cell.field === field), dirty = draft[row]?.[field];
            const active = editing?.row === row && editing.cell.field === field;
            return <span key={field} className="mongo-data-cell" role="gridcell" data-dirty={dirty != null}>
              {cell && (active ? <span onKeyDown={event => gridEditKey(event, { cancel: () => setEditing(null), accept })}>
                <GridValueInput label={field + " " + cell.nativeType} nativeType={cell.nativeType} kind={editKind(cell.nativeType)}
                  value={editing.text} onChange={text => setEditing({ ...editing, text })} autoFocus maxLength={8192}/>
              </span> : <button type="button" title={cell.nativeType + " · " + (dirty ?? cell.display)}
                aria-label={label(row) + " " + field + " " + (dirty ?? cell.display)}
                onDoubleClick={() => start(row, cell)}
                onKeyDown={event => { if (event.key === "F2") { event.preventDefault(); start(row, cell); } }}>
                {dirty ?? cell.display}</button>)}
            </span>;
          })}
          {changed && <button className="mg-button" disabled={busy || editing?.row === row} onClick={() => save(row)}>Save {label(row)}</button>}
        </div>;
      })}
    </div>
    {menu !== null && <GridDialog title={"Actions for " + label(menu)} target={docs[menu].identity ?? docs[menu].id} close={() => setMenu(null)}
      footer={<><button className="mg-button" onClick={() => setMenu(null)}>Cancel</button><button className="mg-button" onClick={() => remove([menu])}>Review delete</button></>}>
      <button className="mg-button" onClick={() => { setMenu(null); selection.toggle(String(menu), rows); }}>{selection.selected.has(String(menu)) ? "Deselect document" : "Select document"}</button>
      {docs[menu].identity && <button className="mg-button" onClick={() => {
        setMenu(null); findIdentity(docs[menu].identity!);
      }}>Find exact _id</button>}
    </GridDialog>}
  </>;
}

type Field = { name: string; type: string; text: string };
const newField = (): Field => ({ name: "", type: "String", text: "" });
export function MongoInsert({ close, stage, busy, error }: {
  close: () => void; stage: (fields: MongoGridValue[]) => Promise<boolean>; busy: boolean; error: string;
}) {
  const [fields, setFields] = useState<Field[]>([newField()]);
  const issue = fields.some(field => field.name.length === 0 && field.text.length > 0)
    || new Set(fields.filter(field => field.name).map(field => field.name)).size !== fields.filter(field => field.name).length;
  const update = (i: number, next: Field) => setFields(fields.map((field, index) => i === index ? next : field));
  async function submit() {
    const values = fields.filter(field => field.name).map(field => ({ field: field.name, valueEjson: encode(field.text, field.type) }));
    if (await stage(values)) close();
  }
  return <GridDialog title="Insert document" busy={busy} close={close} footer={<>
    <button type="button" className="mg-button" disabled={busy} onClick={close}>Cancel</button>
    <button type="button" className="mg-button mg-primary" disabled={busy || issue} onClick={() => void submit()}>Review insert</button>
  </>}>
    <p>MongoDB uses a generated ObjectId when you leave out _id. Date values use UTC milliseconds.</p>
    {fields.map((field, i) => <div className="mongo-insert-row" key={i}>
      <input aria-label={"Field name " + (i + 1)} value={field.name} maxLength={255} disabled={busy}
        placeholder="Field name" onChange={event => update(i, { ...field, name: event.target.value })}/>
      <select aria-label={"BSON type " + (i + 1)} value={field.type} disabled={busy}
        onChange={event => update(i, { ...field, type: event.target.value, text: event.target.value === "Boolean" ? "false" : "" })}>
        {scalarKinds.map(kind => <option key={kind}>{kind}</option>)}
      </select>
      {field.type === "Null" ? <code>null</code> : <GridValueInput label={"Value " + (i + 1)} nativeType={field.type} kind={editKind(field.type)}
        value={field.text} onChange={text => update(i, { ...field, text })} disabled={busy} maxLength={8192}/>}
      <button type="button" className="mg-button" aria-label={"Remove field " + (i + 1)} disabled={busy}
        onClick={() => setFields(fields.filter((_, index) => index !== i))}>Remove</button>
    </div>)}
    <button type="button" className="mg-button" disabled={busy || fields.length >= 24} onClick={() => setFields([...fields, newField()])}>Add field</button>
    {error && <p role="alert">{error}</p>}
  </GridDialog>;
}

export function MongoMutationReview({ grid, refresh }: { grid: Mutations; refresh: () => void }) {
  const { review, receipt, busy, error, observations } = grid;
  if (!review) return null;
  const deleting = review.items[0]?.kind === "delete";
  const uncertain = receipt?.results.some(item => item.status === "unknown");
  const close = () => {
    void grid.dismiss(!!uncertain && !observations.length);
    if (receipt) refresh();
  };
  return <GridDialog title={receipt ? "Document write receipt" : deleting ? "Review document deletion" : "Review document change"}
    target={review.target.connectionName + " · " + review.target.database + " / " + review.collection}
    busy={busy} close={close} footer={<>
      <button className="mg-button" disabled={busy} onClick={close}>{receipt ? "Close and refresh" : "Cancel review"}</button>
      {uncertain && !observations.length && <button className="mg-button" disabled={busy} onClick={() => void grid.verify()}>Verify current documents</button>}
      {!receipt && <button className="mg-button mg-primary" disabled={busy} onClick={() => void grid.apply()}>{deleting ? "Delete documents" : "Apply change"}</button>}
    </>}>
    {!receipt && deleting && <p>MongoDB checks each selected document against the captured BSON and reports each deletion separately.</p>}
    <ol>{review.items.map((item, index) => <li key={index}>
      <code>{item.identity}</code>
      {item.differences.length > 0 && <ul>{item.differences.map(edit => <li key={edit.field}>{edit.field} <code>{edit.original ?? "Absent"} → {edit.proposed}</code></li>)}</ul>}
      {receipt && <p>{receipt.results[index]?.status === "unknown" ? "Outcome unknown" : receipt.results[index]?.status ?? "Not attempted"}{receipt.results[index]?.code != null && " · MongoDB code " + receipt.results[index]?.code}</p>}
    </li>)}</ol>
    {observations.map(text => <p key={text}>{text}</p>)}
    {error && <p role="status">{error}</p>}
  </GridDialog>;
}
