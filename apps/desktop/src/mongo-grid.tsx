import type { DocumentRecovery } from "./grid-recovery";
import { fieldLabel } from "./mongo-scalar";
import { createPortal } from "react-dom";
import { GridHeaderName, TableGridTools } from "./table-grid-tools";
import { useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import type {
  MongoDocumentSummary, MongoGridCell, MongoGridChange, MongoGridReceipt,
  MongoGridReview, MongoGridSort, MongoGridValue,
} from "../../../packages/contracts/src/index";
import { GridMore, isMenuKey, useGridActions, type GridAction } from "./grid-actions";
import { useGridColumnOrder } from "./grid-column-order";
import { Icon } from "./icons";
import { GridValueInput, gridEditKey, useGridSelection, type GridEditDirection, type GridValueKind } from "./grid-edit-controls";
import { confirmWrite, GridDialog, PageCheckbox, VerificationNotice, useGridDraftGuard, useNativeGridReview, type GridDraftGuard } from "./nosql-grid-controls";
import { decode, draftError, encode, scalarKinds } from "./mongo-scalar";
import { readError } from "./mongo-read";

const maxSelection = 24;
const maxPreviewColumns = 48;
const editKind = (type: string): GridValueKind => type === "Boolean" ? "boolean" : ["Int32", "Int64"].includes(type)
  ? "integer" : ["Double", "Decimal128"].includes(type) ? "decimal" : type === "Binary" ? "json" : type === "String" ? "long_text" : "text";

// A textarea normalizes CR to LF. Keep such values in quoted JSON for the
// whole edit, including reopening a draft after its line endings have changed.
function quotedString(cell: MongoGridCell) {
  return cell.nativeType === "String" && /[\r\0]/.test(JSON.parse(cell.editableEjson!));
}

function inputValue(cell: MongoGridCell, raw: string) {
  return quotedString(cell) ? raw : decode(raw, cell.nativeType);
}

function fieldValue(cell: MongoGridCell, text: string) {
  return quotedString(cell) ? text : encode(text, cell.nativeType);
}

// Keep typing local to the active input. The grid needs the current text at
// commit time and a notification when the draft becomes dirty or clean.
function InlineValue({ cell, input, buffer, changed, disabled, errorId }: {
  cell: MongoGridCell; input: RefObject<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement | null>;
  buffer: RefObject<string>; changed: (value: string) => void; disabled: boolean; errorId?: string;
}) {
  const [text, setText] = useState(() => buffer.current);
  return <GridValueInput label={cell.field + " " + cell.nativeType} nativeType={cell.nativeType} kind={editKind(cell.nativeType)}
    value={text} onChange={value => { buffer.current = value; setText(value); changed(value); }}
    autoFocus maxLength={8192} disabled={disabled} inputRef={input} invalid={!!errorId} describedBy={errorId}/>;
}

type Mutations = ReturnType<typeof useMongoGrid>;
export function useMongoGrid(sessionId: string, recovery: DocumentRecovery, collection: string) {
  return useNativeGridReview<MongoGridReview, MongoGridReceipt>("mongo", sessionId, reason =>
    reason instanceof Error ? reason.message : readError(reason).message, recovery, collection, review => ({
      reviewId: review.reviewId, results: review.items.map(item => ({ identity: item.identity, status: "unknown", code: null })),
    }));
}

export type MongoFieldSearch = { term: string; exact?: boolean };

export function MongoGridRows({ docs, before, busy, visible, writable, pageId, layoutSource, rowButton, inspect, stage,
  findIdentity, filterField, sort, setSort, appliedField, draftGuard, appliedUpdate, current, selectCell, form, setForm, setInline, showGrid, extra }: {
  extra?: InspectedFields;
  showGrid: () => void;
  current: number; selectCell: (index: number, focus?: () => void) => void;
  form: DocumentForm | null; setForm: (form: DocumentForm | null) => void; setInline: (editing: boolean) => void;
  docs: MongoDocumentSummary[]; before: number; busy: boolean; visible: boolean; writable: boolean;
  pageId: string; layoutSource: string; appliedField?: string; sort: MongoGridSort | null;
  setSort: (sort: MongoGridSort | null) => void;
  filterField: (field: string, valueEjson?: string) => void;
  rowButton: (doc: MongoDocumentSummary, index: number) => ReactNode;
  inspect: (row: number, search?: MongoFieldSearch) => void;
  stage: (change: MongoGridChange) => Promise<boolean>;
  findIdentity: (identity: string) => void;
  draftGuard: GridDraftGuard;
  appliedUpdate?: { index: number; reviewId: string };
}) {
  const [editing, setEditing] = useState<{ row: number; cell: MongoGridCell; initial: string; dirty: boolean } | null>(null);
  const buffer = useRef("");
  const [draft, setDraft] = useState<Record<number, Record<string, string>>>({});
  useLayoutEffect(() => { setInline(!!editing); }, [!!editing, setInline]);
  const [error, setError] = useState("");
  const errorId = useId();
  const editInput = useRef<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement>(null);
  const stageButton = useRef<HTMLButtonElement>(null);
  const editCell = useRef<HTMLSpanElement>(null), restoreCell = useRef<HTMLSpanElement | null>(null);
  const hasDraft = Object.values(draft).some(edits => Object.keys(edits).length > 0);
  const unfinished = !!editing?.dirty;
  const { confirmation } = useGridDraftGuard(unfinished || hasDraft || !!form, () => {
    setEditing(null); setDraft({}); setForm(null); setError("");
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
  // A sparse page can contain hundreds of unrelated fields. Limit mounted cells
  // independently of the native byte budget and keep every document inspectable.
  const { loaded, fields, byField } = useMemo(() => {
    const byField = docs.map(doc => new Map(doc.cells.map(cell => [cell.field, cell])));
    const loaded = [...new Set(byField.flatMap(cells => [...cells.keys()]))].filter(field => field !== "_id");
    return { loaded, fields:loaded.slice(0, maxPreviewColumns), byField };
  }, [docs]);
  const columnsOrder = useGridColumnOrder(layoutSource, fields, !visible || busy || !!editing, []);
  const clip = useRef<HTMLDivElement>(null);
  const [jump, setJump] = useState<number | null>(null);
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    const element = clip.current!;
    const observer = new ResizeObserver(() => setWidth(element.clientWidth));
    observer.observe(element);
    return () => observer.disconnect();
  }, []);
  const identityWidth = width && width < 540 ? 122 : 166;
  const freeze = columnsOrder.pinnedWidth + identityWidth + 150 <= width;
  function columnStyle(index: number) {
    const left = freeze ? columnsOrder.left(index) : undefined;
    return { width: columnsOrder.width(index), ...(left === undefined ? {} :
      { position: "sticky" as const, left: left + identityWidth, zIndex: 1, backgroundColor: "var(--paper)" }) };
  }
  useLayoutEffect(() => {
    if (jump === null || !clip.current || !columnsOrder.order.includes(jump)) return;
    const root = clip.current;
    const cell = root.querySelector<HTMLElement>('[data-cell="' + current + '-' + jump + '"]');
    const target = cell?.querySelector<HTMLButtonElement>("button") ?? root.querySelector<HTMLButtonElement>('[data-grid-column="' + jump + '"] button');
    target?.focus({preventScroll:true});
    target?.scrollIntoView({block:"nearest",inline:"center"});
    setJump(null);
  }, [jump, columnsOrder.order, current]);
  const columns = columnsOrder.order.map(index => fields[index]);
  const [focusedCell, setFocusedCell] = useState<{ row: number; field: string }>();
  const focusedField = focusedCell?.row === current ? focusedCell.field : undefined;
  const currentFields = docs[current].cells.map(cell => cell.field);
  const tabStop = focusedField && columns.includes(focusedField) && currentFields.includes(focusedField)
    ? focusedField : columns.find(name => currentFields.includes(name));
  function navigate(event: KeyboardEvent<HTMLButtonElement>, row: number, index: number) {
    if (event.metaKey || event.altKey || event.ctrlKey || busy || editing) return;
    if (event.key === "Enter") { event.preventDefault(); inspect(row); return; }
    const order = columnsOrder.order;
    let r = row, c = order.indexOf(index), dx = 0, dy = 0;
    switch (event.key) {
      case "ArrowUp": dy = -1; break;
      case "ArrowDown": dy = 1; break;
      case "ArrowLeft": dx = -1; break;
      case "ArrowRight": dx = 1; break;
      case "Home": c = -1; dx = 1; break;
      case "End": c = order.length; dx = -1; break;
      default: return;
    }
    event.preventDefault();
    // Sparse documents may be missing the cell in the next row or column.
    for (r += dy, c += dx; r >= 0 && r < docs.length && c >= 0 && c < order.length; r += dy, c += dx) {
      if (!byField[r].has(fields[order[c]])) continue;
      const next = clip.current?.querySelector<HTMLButtonElement>('[data-cell="' + r + '-' + order[c] + '"] > button');
      if (!next) continue;
      selectCell(r, () => {
        next.focus({preventScroll:true});
        next.scrollIntoView({block:"nearest", inline:"nearest"});
      });
      return;
    }
  }
  const menu = useGridActions<{kind: "column"; field: string} | {kind: "row"; row: number}
    | {kind: "cell"; row: number; field: string}>(visible && !busy && !editing, pageId);
  const selected = rows.filter(key => selection.selected.has(key));
  const applicable = selected.length > 0 && selected.length <= maxSelection;
  const label = (index: number) => "Document " + (before + index + 1);
  const draftValue = (row: number, name: string) => draft[row] && Object.hasOwn(draft[row], name) ? draft[row][name] : undefined;
  function start(row: number, cell: MongoGridCell) {
    if (busy || !writable || !editableCell(cell)) return;
    if (unfinished) { editInput.current?.focus(); return; }
    openEditor(row, cell);
  }
  function openEditor(row: number, cell: MongoGridCell) {
    selectCell(row);
    restoreCell.current = null;
    setError("");
    const text = inputValue(cell, draftValue(row, cell.field) ?? cell.editableEjson!);
    buffer.current = text;
    setEditing({ row, cell, initial:text, dirty:false });
  }
  function cancel() {
    restoreCell.current = editCell.current;
    setError("");
    setEditing(null);
  }
  function accept(direction?: GridEditDirection, reviewNow = false) {
    if (!editing || busy || !writable) return false;
    const { row, cell } = editing;
    const entered = fieldValue(cell, buffer.current);
    const issue = draftError(entered, cell.nativeType);
    if (issue) { setError(issue); return false; }
    const edits = { ...draft[row], [cell.field]: entered };
    if (entered === cell.editableEjson) delete edits[cell.field];
    if (Object.keys(edits).length > maxSelection) {
      setError("Review up to 24 changed fields at a time."); return false;
    }
    if (reviewNow && !Object.keys(edits).length) {
      setError("Change a value before reviewing."); return false;
    }
    setDraft({ ...draft, [row]: edits });
    if (reviewNow) review(row, edits);
    if (direction === "down") {
      const nextRow = docs.findIndex((doc, index) => index > row && doc.cells.some(field => field.field === cell.field && editableCell(field)));
      if (nextRow !== -1) { openEditor(nextRow, docs[nextRow].cells.find(field => field.field === cell.field)!); return true; }
    } else if (direction) {
      const col = columns.indexOf(cell.field);
      const candidates = direction === "forward" ? columns.slice(col + 1) : columns.slice(0, col).reverse();
      const next = candidates.map(name => docs[row].cells.find(field => field.field === name)).find(field => field && editableCell(field));
      if (next) { openEditor(row, next); return true; }
    }
    cancel();
    return true;
  }
  function review(index: number, changes: Record<string, string>) {
    const fields = Object.entries(changes).map(([field, valueEjson]) => ({ field, valueEjson }));
    if (writable && !busy && fields.length && fields.length <= maxSelection) void stage({ kind: "update", index, fields });
  }
  function save(index: number) {
    if (!editing) review(index, draft[index] ?? {});
  }
  const canEditDocument = (row: number) => docs[row].cells.some(editableCell)
    || (extra?.row === row ? !!extra.cells.length || extra.fieldCount > 100 : docs[row].cells.length >= 12);
  function editDocument(row: number) {
    if (!writable || busy || editing) return;
    selectCell(row, () => setForm({ row, field: current === row ? focusedField : undefined, extra: extra?.row === row ? extra : undefined }));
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
      ...(writable && canEditDocument(row) ? [{ label: "Edit document…", run: () => editDocument(row) }] : []),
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
      ...(writable && editableCell(cell) ? [{ label: "Edit field", run: () => start(row, cell) }] : []),
      { label: exact == null ? "Copy displayed value" : "Copy canonical value", run: () => void menu.copy(exact ?? cell.display) },
      { label: cell.editableEjson == null ? "Filter this field…" : "Filter by this value…",
        run: () => filterField(target.field, cell.editableEjson ?? undefined) },
    ];
  }

  function heading(field: string, index?: number) {
    const sorted = sort?.field === field;
    return <span key={field} role="columnheader" aria-sort={sorted ? (sort.descending ? "descending" : "ascending") : undefined}
      className={(index === undefined ? "mongo-data-identity" : "mongo-data-cell") + " grid-column-heading grid-column-content"}
      style={index === undefined ? {width: identityWidth} : columnStyle(index)}
      {...(index !== undefined ? columnsOrder.header(index) : {})}
      onContextMenu={event => menu.open(event, { kind: "column", field })}
      onKeyDown={event => {
        if (isMenuKey(event)) menu.open(event, { kind: "column", field });
        else if (index !== undefined) columnsOrder.keydown(event, index);
      }}>
      <GridHeaderName name={field} width={index === undefined ? identityWidth : columnsOrder.width(index)}/>
      {(appliedField === field || sorted) && <span className="grid-column-state">
        {appliedField === field && <span role="img" aria-label="Filter active"><Icon name="sliders"/></span>}
        {sorted && <span role="img" aria-label="Sort priority 1" className="grid-column-sort">{sort.descending ? "↓" : "↑"}1</span>}
      </span>}
      <GridMore label={"Column actions for " + field} disabled={busy || !!editing} open={event => menu.open(event, { kind: "column", field })}/>
      {index !== undefined && <span {...columnsOrder.resizeHandle(index)}/>}
    </span>;
  }
  const staged = rows.map(Number).filter(i => Object.keys(draft[i] ?? {}).length);
  return <>
    <div className="mg-grid-actions">
      <button className="mg-button" disabled={busy || !!editing} onClick={() => inspect(current)}><Icon name="file"/>Inspect document</button>
      <button className="mg-button" disabled={busy || !!editing || !writable || !canEditDocument(current)}
        onClick={() => editDocument(current)}><Icon name="edit"/>Edit document…</button>
      <button className="mg-button nosql-delete" disabled={busy || !writable || !applicable || !!editing} onClick={() => remove(selected.map(Number))}>
        <Icon name="trash"/>Delete selected{selected.length > 0 && " (" + selected.length + ")"}</button>
      <TableGridTools columns={fields} layout={columnsOrder} active={visible} jump={column => {
        const field = fields[column];
        if (byField[current].has(field)) setJump(column);
        else inspect(current, { term:field, exact:true });
      }} findInDocument={{ limit:maxPreviewColumns, find:term => inspect(current, { term }) }}/>
    </div>
    {selected.length > maxSelection && <small role="status">Select up to 24 documents per review.</small>}
    {loaded.length > fields.length && <small role="status">Showing the first {fields.length} of {loaded.length} preview columns. Inspect a document to see all its fields.</small>}
    {hasDraft && <div className="mg-grid-drafts"><strong>{staged.length} with staged edits</strong>
      {staged.map(row => <button key={row} className="mg-button mg-primary" disabled={busy || !writable || !!editing}
        onClick={() => save(row)}>Save {label(row)}</button>)}
      <button type="button" className="mg-button" disabled={busy || !!editing} onClick={() => setDraft({})}>Discard document edits</button>
    </div>}
    {error && <p id={errorId} role="alert" className="nosql-mutation-status">{error}</p>}
    <div className="mg-list-scroll" ref={clip} style={{scrollPaddingInlineStart: identityWidth + (freeze ? columnsOrder.pinnedWidth : 56)}}>
    <div className="mongo-data-grid" data-grid-column-host role="grid" aria-label="Document fields" data-compact={columnsOrder.compact}>
      <div className="nosql-record-row mongo-data-title" role="row"><span className="nosql-row-checkbox">
        <PageCheckbox label="Select documents on this page" checked={selected.length === rows.length} mixed={selected.length > 0 && selected.length < rows.length}
          disabled={busy} change={() => selection.togglePage(rows)}/></span>
        {heading("_id")}
        {columnsOrder.order.map(index => heading(fields[index], index))}</div>
      {docs.map((doc, row) => {
        return <div key={row} className="nosql-record-row" role="row" data-current={current === row} data-selected={selection.selected.has(String(row))}
          onContextMenu={event => menu.open(event, { kind: "row", row })}
          onKeyDown={event => { if (isMenuKey(event)) menu.open(event, { kind: "row", row }); }}>
          <span className="nosql-row-checkbox grid-row-actions"><PageCheckbox label={"Select " + label(row)} checked={selection.selected.has(String(row))}
            disabled={busy} change={extend => selection.toggle(String(row), rows, extend)}/>
            <GridMore label={"Actions for " + label(row)} disabled={busy || !!editing}
              open={event => menu.open(event, { kind: "row", row })}/></span>
          <div className="mg-fixed-id" style={{width: identityWidth}}>{rowButton(doc, row)}
            {writable && canEditDocument(row) && <button className="mg-row-edit" type="button"
              aria-label={"Edit " + label(row)} title="Edit document" tabIndex={current === row ? 0 : -1}
              disabled={busy || !!editing} onClick={() => editDocument(row)}><Icon name="edit"/></button>}
          </div>
          {columnsOrder.order.map(index => {
            const field = fields[index];
            const cell = byField[row].get(field), dirty = draftValue(row, field);
            const active = editing?.row === row && editing.cell.field === field;
            return <span key={field} data-cell={row + "-" + index} style={columnStyle(index)} ref={active ? editCell : undefined} className="mongo-data-cell grid-cell-actions" role="gridcell" data-dirty={dirty != null}
              onContextMenu={event => { if (!active) menu.open(event, { kind: "cell", row, field }); }}>
              {cell && (active ? <div className="nosql-cell-editor" onKeyDown={event => {
                if (reviewShortcut(event, () => accept(undefined, true))) return;
                gridEditKey(event, { cancel, accept, stageButton: stageButton.current });
              }}>
                {quotedString(cell) && <small>Quoted JSON string</small>}
                <InlineValue cell={cell} input={editInput} buffer={buffer} disabled={busy || !writable}
                  errorId={error ? errorId : undefined} changed={value => {
                    if (error) setError("");
                    const dirty = value !== editing.initial;
                    if (dirty !== editing.dirty) setEditing({ ...editing, dirty });
                  }}/>
                <div><button ref={stageButton} type="button" className="mg-button" disabled={busy || !writable} onClick={() => accept()}>Stage</button>
                  <button type="button" className="mg-button mg-primary" aria-keyshortcuts="Control+Enter Meta+Enter"
                    disabled={busy || !writable} onClick={() => accept(undefined, true)}>Review…</button>
                  <button type="button" className="mg-button" onClick={cancel}>Cancel edit</button></div>
              </div> : <button type="button" title={cell.nativeType + " · " + (dirty ?? cell.display)}
                aria-label={label(row) + " " + field + " " + (dirty ?? cell.display)}
                tabIndex={current === row && tabStop === field ? 0 : -1} onFocus={() => setFocusedCell({ row, field })}
                onClick={() => selectCell(row, () => setFocusedCell({ row, field }))} onDoubleClick={() => start(row, cell)}
                onKeyDown={event => {
                  if (isMenuKey(event)) menu.open(event, { kind: "cell", row, field });
                  else if (event.key === "F2") { event.preventDefault(); start(row, cell); }
                  else navigate(event, row, index);
                }}>
                <span>{dirty ?? cell.display}</span></button>)}
              {!cell && <button type="button" className="mg-not-loaded" tabIndex={-1} disabled={busy || !!editing}
                aria-label={"Check " + fieldLabel(field) + " in " + label(row)}
                title="Outside the grid preview. Check this field in the document."
                onClick={() => inspect(row, { term:field, exact:true })}>—</button>}
              {cell && !active && <GridMore label={"Cell actions for " + field + ", document " + (before + row + 1)}
                className="grid-cell-more" tabIndex={-1} disabled={busy || !!editing}
                open={event => menu.open(event, { kind: "cell", row, field })}/>}
            </span>;
          })}
        </div>;
      })}
    </div>
    </div>
    {form && createPortal(<DocumentEditor doc={docs[form.row]} form={form} inspected={extra} existing={draft[form.row] ?? {}}
      busy={busy} writable={writable} close={() => setForm(null)} stage={(edits, reviewNow) => {
        setDraft({ ...draft, [form.row]: edits });
        setForm(null);
        showGrid();
        if (reviewNow) review(form.row, edits);
      }}/>, document.body)}
    {menu.render(actions, target => target.kind === "column" ? "Column actions for " + target.field
      : target.kind === "row" ? "Actions for " + label(target.row) : "Field actions for " + target.field)}
    {confirmation}
  </>;
}

export type InspectedFields = {
  row: number; cells: MongoGridCell[]; fieldCount: number; offset: number;
  show?: (offset: number) => void; unavailable?: boolean;
  pageFor?: (term: string) => number | undefined;
};
export type DocumentForm = { row: number; field?: string; extra?: InspectedFields };

export function editableCell(cell: MongoGridCell) {
  return cell.field !== "_id" && cell.editableEjson != null && cell.nativeType !== "Null" && scalarKinds.includes(cell.nativeType);
}

function reviewShortcut(event: KeyboardEvent, review: () => void) {
  if (event.key !== "Enter" || !(event.ctrlKey || event.metaKey) || event.nativeEvent.isComposing || event.defaultPrevented) return false;
  event.preventDefault(); event.stopPropagation();
  if (!event.repeat) review();
  return true;
}

function DocumentEditor({ doc, form, inspected, existing, busy, writable, close, stage }: {
  doc: MongoDocumentSummary; form: DocumentForm; inspected?: InspectedFields; existing: Record<string, string>; busy: boolean; writable: boolean;
  close: () => void; stage: (edits: Record<string, string>, reviewNow: boolean) => void;
}) {
  // Editing another row can outrun its inspection. Accept a single verified descriptor
  // page for this row, retaining any text already typed in the grid preview fields.
  const [extra, setExtra] = useState(form.extra);
  const [offset, setOffset] = useState(form.extra?.offset);
  const [search, setSearch] = useState("");
  const [saved, setSaved] = useState(existing);
  const [typed, setTyped] = useState<Record<string, string>>({});
  useLayoutEffect(() => {
    if (!extra && inspected?.row === form.row && (offset === undefined || inspected.offset === offset)) setExtra(inspected);
  }, [inspected, extra, form.row, offset]);
  const fields = [...doc.cells.filter(editableCell), ...extra?.cells ?? []];
  const initial = Object.fromEntries(fields.map(cell => [cell.field,
    inputValue(cell, Object.hasOwn(saved, cell.field) ? saved[cell.field] : cell.editableEjson!)]));
  const input = { ...initial, ...typed };
  const values = fields.map(cell => {
    const value = fieldValue(cell, input[cell.field]);
    return {cell, value, issue: draftError(value, cell.nativeType)};
  });
  const changes = values.filter(({cell, value}) => value !== cell.editableEjson && input[cell.field] !== inputValue(cell, cell.editableEjson!));
  const retained = Object.entries(saved).filter(([name]) => !Object.hasOwn(initial, name));
  const total = changes.length + retained.length;
  const invalid = total > maxSelection || changes.some(v => v.issue);
  const visible = values.filter(({cell}) => cell.field.toLowerCase().includes(search.toLowerCase()));
  const focus = fields.find(cell => cell.field === form.field)?.field ?? fields[0]?.field;
  const first = useRef<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement>(null);
  useLayoutEffect(() => { first.current?.focus(); }, []);
  const edits = () => Object.fromEntries([...retained, ...changes.map(({cell, value}) => [cell.field, value])]);
  const elsewhere = visible.length ? undefined : extra?.pageFor?.(search);
  function showFields(next: number, keepSearch = false) {
    if (busy || !writable || invalid || !extra?.show || next < 0 || next >= extra.fieldCount) return;
    // Changes on other field pages stay local to this dialog until Stage or Review.
    setSaved(edits()); setTyped({}); if (!keepSearch) setSearch(""); setExtra(undefined); setOffset(next);
    extra.show(next);
  }
  function prepare(reviewNow: boolean) {
    if (busy || !writable || invalid || !total && (reviewNow || !Object.keys(existing).length)) return;
    stage(edits(), reviewNow);
  }
  return <GridDialog guide="editDocument" title="Edit document" target={"_id " + (doc.identity ?? doc.id)} busy={busy} close={close} footer={<>
    <button className="mg-button" disabled={busy} onClick={close}>Cancel</button>
    <button className="mg-button" disabled={busy || !writable || invalid || (!total && !Object.keys(existing).length)}
      onClick={() => prepare(false)}>
      {total ? "Stage changes (" + total + ")" : Object.keys(existing).length ? "Clear staged fields" : "Stage changes (0)"}</button>
    <button className="mg-button mg-primary" disabled={busy || !writable || invalid || !total}
      aria-keyshortcuts="Control+Enter Meta+Enter" onClick={() => prepare(true)}>Review changes…</button>
  </>}>
    <p>Ctrl or ⌘ + Enter reviews changed fields. The document ID is read only.</p>
    {!extra && <p role="status">Loading additional fields…</p>}
    {extra?.unavailable && <p role="status">Only the grid preview is available. Inspect the document to check other fields.</p>}
    {extra && extra.fieldCount > 100 && <div className="mg-form-pages">
      <small>Grid preview and fields {extra.offset + 1}–{Math.min(extra.offset + 100, extra.fieldCount)} of {extra.fieldCount}</small>
      <button className="mg-button" disabled={busy || invalid || !writable || !extra.offset} onClick={() => showFields(extra.offset - 100)}>Previous fields</button>
      <button className="mg-button" disabled={busy || invalid || !writable || extra.offset + 100 >= extra.fieldCount}
        onClick={() => showFields(extra.offset + 100)}>Next fields</button>
    </div>}
    {!!retained.length && <p>{retained.length} staged {retained.length === 1 ? "field" : "fields"} from other pages will be kept.</p>}
    {total > maxSelection && <p role="alert">Review up to 24 changed fields at a time.</p>}
    <label className="mg-form-search">Find an editable field
      <input type="search" value={search} onChange={event => setSearch(event.target.value)} placeholder={fields.length + " editable fields"}
        onKeyDown={event => {
          if (elsewhere !== undefined && event.key === "Enter" && !event.nativeEvent.isComposing && !event.repeat
            && !event.ctrlKey && !event.metaKey && !event.altKey) {
            event.preventDefault(); showFields(elsewhere, true);
          }
        }}/>
    </label>
    {!visible.length && extra && <p role="status">{elsewhere === undefined
      ? extra.fieldCount > 100 ? "No matching editable fields on this page." : "No matching editable fields."
      : <button className="mg-button" disabled={busy || invalid || !writable} onClick={() => showFields(elsewhere, true)}>
        Find on field page {elsewhere / 100 + 1}
      </button>}</p>}
    {invalid && search && <p role="alert">Check the changed values or clear the search to see all errors.</p>}
    {visible.map(({cell, issue}) => <label key={cell.field} className="mg-form-field" onKeyDown={event => reviewShortcut(event, () => prepare(true))}>
      <span><bdi>{fieldLabel(cell.field)}</bdi> <small>{cell.nativeType}{cell.nativeType === "Date" && " · UTC date, time ending in Z or milliseconds"}{quotedString(cell) && " · Quoted JSON"}</small></span>
      <GridValueInput label={fieldLabel(cell.field) + " " + cell.nativeType} nativeType={cell.nativeType}
        kind={editKind(cell.nativeType)} value={input[cell.field]}
        onChange={value => setTyped({ ...typed, [cell.field]: value })} disabled={busy || !writable} invalid={!!issue}
        inputRef={focus === cell.field ? first : undefined} maxLength={8192}/>
      {issue && <small role="alert">{issue}</small>}
    </label>)}
  </GridDialog>;
}

type Field = { name: string; type: string; text: string };
const newField = (): Field => ({ name: "", type: "String", text: "" });
export function MongoInsert({ close, stage, busy, error }: {
  close: () => void; stage: (fields: MongoGridValue[]) => Promise<boolean>; busy: boolean; error: string;
}) {
  const [fields, setFields] = useState<Field[]>([newField()]);
  const errors = fields.map(({ name, type, text }, index) => {
    if (!name) return text || type !== "String" ? "Enter a field name." : "";
    if (fields.some((field, i) => field.name === name && i < index)) return "This name is already in use. Choose another.";
    if (/^\$|[.\p{Cc}\u061c\u200e\u200f\u2028-\u202e\u2066-\u206f]/u.test(name)
      || new TextEncoder().encode(name).length > 255) return "Use up to 255 bytes, without dots, control characters or a leading $.";
    return draftError(encode(text, type), type);
  });
  const issue = errors.some(Boolean);
  const next = useRef<number | null>(null);
  const add = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    if (next.current === null) return;
    const inputs = add.current?.parentElement?.querySelectorAll<HTMLInputElement>(".mongo-insert-row > input:first-child");
    (inputs?.[next.current] ?? add.current)?.focus();
    next.current = null;
  }, [fields]);
  const update = (i: number, next: Field) => setFields(fields.map((field, index) => i === index ? next : field));
  async function submit() {
    const values = fields.filter(field => field.name).map(field => ({ field: field.name, valueEjson: encode(field.text, field.type) }));
    if (await stage(values)) close();
  }
  return <GridDialog guide="documentChanges" title="Insert document" busy={busy} close={close} footer={<>
    <button type="button" className="mg-button" disabled={busy} onClick={close}>Cancel</button>
    <button type="button" className="mg-button mg-primary" disabled={busy || issue} onClick={() => void submit()}>Review insert</button>
  </>}>
    <p>Leave out _id to generate an ObjectId. For dates, use YYYY-MM-DD, an ISO time ending in Z or UTC milliseconds.</p>
    {!fields.some(field => field.name) && !issue && <p role="status">With no fields, the document will contain only _id.</p>}
    {fields.map((field, i) => <div className="mongo-insert-row" key={i}>
      <input aria-label={"Field name " + (i + 1)} value={field.name} disabled={busy}
        aria-describedby={errors[i] ? "mongo-field-problem-" + i : undefined}
        placeholder="Field name" onChange={event => update(i, { ...field, name: event.target.value })}/>
      <select aria-label={"BSON type " + (i + 1)} value={field.type} disabled={busy}
        onChange={event => update(i, { ...field, type: event.target.value, text: event.target.value === "Boolean" && !field.text ? "false" : field.text })}>
        {scalarKinds.map(kind => <option key={kind}>{kind}</option>)}
      </select>
      {field.type === "Null" ? <code>null</code> : <GridValueInput label={"Value " + (i + 1)} nativeType={field.type} kind={editKind(field.type)}
        value={field.text} onChange={text => update(i, { ...field, text })} disabled={busy}
        placeholder={field.type === "Binary" ? "Extended JSON" : field.type === "String" ? "Empty string" : field.type === "Date" ? "YYYY-MM-DD" : field.type}
        describedBy={errors[i] ? "mongo-field-problem-" + i : undefined}/>}
      <button type="button" className="mg-button" aria-label={"Remove field " + (i + 1)} disabled={busy}
        onClick={() => { next.current = Math.min(i, fields.length - 2); setFields(fields.filter((_, index) => index !== i)); }}>Remove</button>
      {errors[i] && <small role="status" id={"mongo-field-problem-" + i}>{errors[i]}</small>}
    </div>)}
    <button type="button" className="mg-button" ref={add} disabled={busy || fields.length >= 24}
      onClick={() => { next.current = fields.length; setFields([...fields, newField()]); }}>Add field</button>
    {error && <p role="alert">{error}</p>}
  </GridDialog>;
}

export function MongoMutationReview({ grid, refresh }: { grid: Mutations; refresh: () => void }) {
  const { review, receipt, busy, error, observations } = grid;
  if (!review) return null;
  const deleting = review.items[0]?.kind === "delete";
  const selection = review.items.length + (review.items.length === 1 ? " document" : " documents");
  const uncertain = receipt?.results.some(item => item.status === "unknown");
  const close = () => {
    void grid.dismiss();
    if (receipt) refresh();
  };
  return <GridDialog guide={uncertain ? "recovery" : "documentChanges"} title={receipt ? "Document write receipt" : deleting ? "Review document deletion" : "Review document change"}
    target={[review.target.environment, review.target.connectionName, review.target.database + " / " + review.collection].filter(Boolean).join(" · ")}
    busy={busy} close={close} footer={<>
      <button className="mg-button" disabled={busy} onClick={close}>{receipt ? "Close and refresh" : "Cancel review"}</button>
      {uncertain && !observations.length && <button className="mg-button mg-primary" disabled={busy} onClick={() => void grid.verify()}>{grid.missing ? "Check for receipt" : "Verify current documents"}</button>}
      {!receipt && <button className={deleting ? "mg-button nosql-confirm-delete" : "mg-button mg-primary"} disabled={busy} {...confirmWrite(grid.apply)}>
        {deleting ? "Delete " + selection : "Apply change"}</button>}
    </>}>
    {!receipt && deleting && <p>Delete {selection} from <bdi>{review.collection}</bdi>? This cannot be undone. MongoDB checks each document against the captured BSON and reports each deletion separately.</p>}
    {uncertain && <VerificationNotice observations={observations} error={error} missing={grid.missing ? review.reviewId : undefined}/>}
    <ol className="nosql-review-items">{review.items.map((item, index) => <li key={index}>
      <code>{item.identity}</code>
      {item.differences.length > 0 && <ul>{item.differences.map(edit => <li key={edit.field}><code><bdi>{fieldLabel(edit.field)}</bdi></code> <code>{edit.original ?? "Absent"} → {edit.proposed}</code></li>)}</ul>}
      {receipt && <p>{receipt.results[index]?.status === "unknown" ? "Outcome unknown" : receipt.results[index]?.status ?? "Not attempted"}{receipt.results[index]?.code != null && " · MongoDB code " + receipt.results[index]?.code}</p>}
    </li>)}</ol>
    {!uncertain && error && <p role="status">{error}</p>}
  </GridDialog>;
}
