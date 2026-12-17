import { useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type {
  MongoDocumentSummary, MongoGridCell, MongoGridChange, MongoGridReceipt,
  MongoGridReview, MongoGridSort, MongoGridValue,
} from "../../../packages/contracts/src/index";
import { GridMore, isMenuKey, useGridActions, type GridAction } from "./grid-actions";
import { useGridColumnOrder } from "./grid-column-order";
import { Icon } from "./icons";
import { GridValueInput, gridEditKey, useGridSelection, type GridEditDirection, type GridValueKind } from "./grid-edit-controls";
import { GridDialog, PageCheckbox, useGridDraftGuard, useNativeGridReview, type GridDraftGuard } from "./nosql-grid-controls";
import { scalarType } from "./mongo-filter";
import { readError } from "./mongo-read";

const tags: Record<string, string> = {
  Int32: "$numberInt", Int64: "$numberLong", Double: "$numberDouble",
  Decimal128: "$numberDecimal", ObjectId: "$oid",
};
const scalarKinds = ["String", "Boolean", "Int32", "Int64", "Double", "Decimal128", "Date", "ObjectId", "Binary", "Null"];
const maxSelection = 24;
const editKind = (type: string): GridValueKind => type === "Boolean" ? "boolean" : ["Int32", "Int64", "Date"].includes(type)
  ? "integer" : ["Double", "Decimal128"].includes(type) ? "decimal" : type === "Binary" ? "json" : "text";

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

function draftError(entered: string, type: string) {
  try { if (scalarType(entered) === type) return ""; }
  catch (error) {
    if (type === "Date") return "Enter UTC milliseconds as a signed 64-bit integer.";
    if (type === "Int32" || type === "Int64") return "Enter a valid " + type + " integer.";
    if (error instanceof Error) return error.message;
  }
  return "Enter a valid " + type + " value.";
}

type Mutations = ReturnType<typeof useMongoGrid>;
export function useMongoGrid(sessionId: string) {
  return useNativeGridReview<MongoGridReview, MongoGridReceipt>("mongo", sessionId, reason =>
    reason instanceof Error ? reason.message : readError(reason).message);
}

export function MongoGridRows({ docs, before, busy, visible, writable, pageId, layoutSource, rowButton, inspect, stage,
  findIdentity, filterField, sort, setSort, appliedField, draftGuard, appliedUpdate }: {
  docs: MongoDocumentSummary[]; before: number; busy: boolean; visible: boolean; writable: boolean;
  pageId: string; layoutSource: string; appliedField?: string; sort: MongoGridSort | null;
  setSort: (sort: MongoGridSort | null) => void;
  filterField: (field: string, valueEjson?: string) => void;
  rowButton: (doc: MongoDocumentSummary, index: number) => ReactNode;
  inspect: (row: number) => void;
  stage: (change: MongoGridChange) => Promise<boolean>;
  findIdentity: (identity: string) => void;
  draftGuard: GridDraftGuard;
  appliedUpdate?: { index: number; reviewId: string };
}) {
  const [editing, setEditing] = useState<{ row: number; cell: MongoGridCell; text: string; initial: string } | null>(null);
  const [draft, setDraft] = useState<Record<number, Record<string, string>>>({});
  const [error, setError] = useState("");
  const errorId = useId();
  const editInput = useRef<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement>(null);
  const editCell = useRef<HTMLSpanElement>(null), restoreCell = useRef<HTMLSpanElement | null>(null);
  const hasDraft = Object.values(draft).some(edits => Object.keys(edits).length > 0);
  const unfinished = !!editing && editing.text !== editing.initial;
  const { confirmation } = useGridDraftGuard(unfinished || hasDraft, () => {
    setEditing(null); setDraft({}); setError("");
  }, draftGuard);
  useLayoutEffect(() => {
    if (!editing && restoreCell.current) {
      restoreCell.current.querySelector<HTMLButtonElement>("button")?.focus();
      restoreCell.current = null;
    }
  }, [editing]);
  useLayoutEffect(() => {
    if (!appliedUpdate) return;
    setDraft(previous => { const next = { ...previous }; delete next[appliedUpdate.index]; return next; });
  }, [appliedUpdate?.reviewId]);
  const selection = useGridSelection();
  const rows = docs.map((_, i) => String(i));
  const fields = [...new Set(docs.flatMap(doc => doc.cells.map(cell => cell.field)))].filter(field => field !== "_id").slice(0, 12);
  const columnsOrder = useGridColumnOrder(layoutSource, fields, !visible || busy || !!editing);
  const columns = columnsOrder.order.map(index => fields[index]);
  const menu = useGridActions<{kind: "column"; field: string} | {kind: "row"; row: number}
    | {kind: "cell"; row: number; field: string}>(visible && !busy && !editing, pageId);
  const selected = rows.filter(key => selection.selected.has(key));
  const applicable = selected.length > 0 && selected.length <= maxSelection;
  const label = (index: number) => "Document " + (before + index + 1);
  const draftValue = (row: number, name: string) => draft[row] && Object.hasOwn(draft[row], name) ? draft[row][name] : undefined;
  function start(row: number, cell: MongoGridCell) {
    if (busy || !writable || cell.editableEjson == null) return;
    if (unfinished) { editInput.current?.focus(); return; }
    openEditor(row, cell);
  }
  function openEditor(row: number, cell: MongoGridCell) {
    restoreCell.current = null;
    setError("");
    const text = decode(draftValue(row, cell.field) ?? cell.editableEjson!, cell.nativeType);
    setEditing({ row, cell, text, initial: text });
  }
  function cancel() {
    restoreCell.current = editCell.current;
    setError("");
    setEditing(null);
  }
  function accept(direction?: GridEditDirection) {
    if (!editing || busy || !writable) return false;
    const { row, cell, text } = editing;
    const entered = encode(text, cell.nativeType);
    const issue = draftError(entered, cell.nativeType);
    if (issue) { setError(issue); return false; }
    const edits = { ...draft[row], [cell.field]: entered };
    if (entered === cell.editableEjson) delete edits[cell.field];
    setDraft({ ...draft, [row]: edits });
    if (direction === "down") {
      const nextRow = docs.findIndex((doc, index) => index > row && doc.cells.some(field => field.field === cell.field && field.editableEjson != null));
      if (nextRow !== -1) { openEditor(nextRow, docs[nextRow].cells.find(field => field.field === cell.field)!); return true; }
    } else if (direction) {
      const col = columns.indexOf(cell.field);
      const candidates = direction === "forward" ? columns.slice(col + 1) : columns.slice(0, col).reverse();
      const next = candidates.map(name => docs[row].cells.find(field => field.field === name)).find(field => field?.editableEjson != null);
      if (next) { openEditor(row, next); return true; }
    }
    cancel();
    return true;
  }
  function save(index: number) {
    const fields = Object.entries(draft[index] ?? {}).map(([field, valueEjson]) => ({ field, valueEjson }));
    if (writable && !busy && !editing && fields.length) void stage({ kind: "update", index, fields });
  }
  function remove(indices: number[]) {
    if (writable && !busy) void stage({ kind: "delete", indices });
  }
  function actions(target: Parameters<typeof menu.open>[1]): GridAction[] {
    if (target.kind === "column") {
      const field = target.field, index = fields.indexOf(field);
      const sortable = !!field && !field.startsWith("$") && !field.includes(".");
      return [
        { label: "Filter this field…", run: () => filterField(field) },
        ...(sortable ? [
          { label: "Sort ascending", run: () => setSort({ field, descending: false }) },
          { label: "Sort descending", run: () => setSort({ field, descending: true }) },
          ...(sort?.field === field ? [{ label: "Remove field sort", run: () => setSort(null) }] : []),
        ] : []),
        ...(index >= 0 ? columnsOrder.actions(index) : []),
      ];
    }
    const row = target.row, doc = docs[row];
    if (target.kind === "row") return [
      { label: "Inspect document", run: () => inspect(row) },
      { label: selection.selected.has(String(row)) ? "Deselect document" : "Select document",
        run: () => selection.toggle(String(row), rows) },
      ...(doc.identity ? [{ label: "Find exact _id", run: () => findIdentity(doc.identity!) }] : []),
      ...(writable ? [{ label: "Review document deletion", run: () => remove([row]) }] : []),
    ];
    const cell = doc.cells.find(item => item.field === target.field);
    if (!cell) return [{ label: "Inspect document", run: () => inspect(row) }];
    const exact = draftValue(row, target.field) ?? cell.editableEjson;
    return [
      { label: "Inspect document", run: () => inspect(row) },
      ...(writable && cell.editableEjson != null ? [{ label: "Edit field", run: () => start(row, cell) }] : []),
      { label: exact == null ? "Copy displayed value" : "Copy canonical value", run: () => void menu.copy(exact ?? cell.display) },
      { label: cell.editableEjson == null ? "Filter this field…" : "Filter by this value…",
        run: () => filterField(target.field, cell.editableEjson ?? undefined) },
    ];
  }

  function heading(field: string, index?: number) {
    const sorted = sort?.field === field;
    return <span key={field} role="columnheader" aria-sort={sorted ? (sort.descending ? "descending" : "ascending") : undefined}
      className={(index === undefined ? "mongo-data-identity" : "mongo-data-cell") + " grid-column-heading grid-column-content"}
      {...(index !== undefined ? columnsOrder.header(index) : {})}
      onContextMenu={event => menu.open(event, { kind: "column", field })}
      onKeyDown={event => {
        if (isMenuKey(event)) menu.open(event, { kind: "column", field });
        else if (index !== undefined) columnsOrder.keydown(event, index);
      }}>
      <bdi>{field}</bdi>
      {(appliedField === field || sorted) && <span className="grid-column-state">
        {appliedField === field && <span role="img" aria-label="Filter active"><Icon name="sliders"/></span>}
        {sorted && <span role="img" aria-label="Sort priority 1" className="grid-column-sort">{sort.descending ? "↓" : "↑"}1</span>}
      </span>}
      <GridMore label={"Column actions for " + field} disabled={busy || !!editing} open={event => menu.open(event, { kind: "column", field })}/>
    </span>;
  }
  return <>
    <div className="nosql-grid-tools">
      <PageCheckbox label="Select documents on this page" checked={selected.length === rows.length} mixed={selected.length > 0 && selected.length < rows.length}
        disabled={busy} change={() => selection.togglePage(rows)}/>
      <button className="mg-button" disabled={busy || !writable || !applicable || !!editing} onClick={() => remove(selected.map(Number))}>Delete selected</button>
      {hasDraft && <button type="button" className="mg-button" disabled={busy || !!editing} onClick={() => setDraft({})}>Discard document edits</button>}
      <small>{selected.length > maxSelection ? "Select up to 24 documents per review." : selected.length ? selected.length + " selected" : "F2 or double-click a cell to edit."}</small>
    </div>
    {error && <p id={errorId} role="alert" className="nosql-mutation-status">{error}</p>}
    <div className="mongo-data-grid" data-grid-column-host role="grid" aria-label="Document fields">
      <div className="nosql-record-row mongo-data-title" role="row"><span className="nosql-row-checkbox" aria-hidden="true"> </span>
        {heading("_id")}
        {columnsOrder.order.map(index => heading(fields[index], index))}</div>
      {docs.map((doc, row) => {
        const changed = Object.keys(draft[row] ?? {}).length > 0;
        return <div key={row} className="nosql-record-row" role="row" data-selected={selection.selected.has(String(row))}
          onContextMenu={event => menu.open(event, { kind: "row", row })}
          onKeyDown={event => { if (isMenuKey(event)) menu.open(event, { kind: "row", row }); }}>
          <span className="nosql-row-checkbox grid-row-actions"><PageCheckbox label={"Select " + label(row)} checked={selection.selected.has(String(row))}
            disabled={busy} change={extend => selection.toggle(String(row), rows, extend)}/>
            <GridMore label={"Actions for " + label(row)} disabled={busy || !!editing}
              open={event => menu.open(event, { kind: "row", row })}/></span>
          {rowButton(doc, row)}
          {columns.map(field => {
            const cell = doc.cells.find(cell => cell.field === field), dirty = draftValue(row, field);
            const active = editing?.row === row && editing.cell.field === field;
            return <span key={field} ref={active ? editCell : undefined} className="mongo-data-cell grid-cell-actions" role="gridcell" data-dirty={dirty != null}
              onContextMenu={event => { if (!active) menu.open(event, { kind: "cell", row, field }); }}>
              {cell && (active ? <div className="nosql-cell-editor" onKeyDown={event => gridEditKey(event, { cancel, accept })}>
                <GridValueInput label={field + " " + cell.nativeType} nativeType={cell.nativeType} kind={editKind(cell.nativeType)}
                  value={editing.text} onChange={text => { setError(""); setEditing({ ...editing, text }); }} autoFocus maxLength={8192}
                  disabled={busy || !writable} inputRef={editInput} invalid={!!error} describedBy={error ? errorId : undefined}/>
                <div><button type="button" className="mg-button" disabled={busy || !writable} onClick={() => accept()}>Stage</button>
                  <button type="button" className="mg-button" onClick={cancel}>Cancel edit</button></div>
              </div> : <button type="button" title={cell.nativeType + " · " + (dirty ?? cell.display)}
                aria-label={label(row) + " " + field + " " + (dirty ?? cell.display)}
                onDoubleClick={() => start(row, cell)}
                onKeyDown={event => {
                  if (isMenuKey(event)) menu.open(event, { kind: "cell", row, field });
                  else if (event.key === "F2") { event.preventDefault(); start(row, cell); }
                }}>
                {dirty ?? cell.display}</button>)}
              {cell && !active && <GridMore label={"Cell actions for " + field + ", document " + (before + row + 1)}
                className="grid-cell-more" tabIndex={-1} disabled={busy || !!editing}
                open={event => menu.open(event, { kind: "cell", row, field })}/>}
            </span>;
          })}
          {changed && <button className="mg-button" disabled={busy || !writable || !!editing} onClick={() => save(row)}>Save {label(row)}</button>}
        </div>;
      })}
    </div>
    {menu.render(actions, target => target.kind === "column" ? "Column actions for " + target.field
      : target.kind === "row" ? "Actions for " + label(target.row) : "Field actions for " + target.field)}
    {confirmation}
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
