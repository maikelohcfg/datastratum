import { useDocumentTabId } from "./workspace-documents";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type {
  SqlServerGridDirection, SqlServerGridOpened, SqlServerGridPage, SqlServerGridReceipt, SqlServerGridVerification,
  TableChangeReview, TableDataRow, TableEditRequest, TableQuery, TableStagedChange, Value,
} from "../../../packages/contracts/src/index";
import { SQL_SERVER_GRID_EDIT_LIMIT } from "../../../packages/contracts/src/sqlserver";
import { catalogText } from "./catalog-identifier";
import { gridValueKind, useGridSelection } from "./grid-edit-controls";
import { BestEffortPaging, useGridQuery } from "./grid-query-form";
import { readTablePageSize, rememberTablePageSize, useGridColumnOrder } from "./grid-column-order";
import { Icon } from "./icons";
import { formatGridValue, gridProblem, matchesGridBinding, normalizeGridValue, parseGridValue, sqlServerGrid } from "./sqlserver-grid-native";
import { nativeError } from "./sqlserver-native";
import { useOnScreen, type Target } from "./native";
import { useWindowWork } from "./window-work";
import { RowForm, TableDialog, type EditFormState } from "./table-forms";
import { TableColumnChooser } from "./table-column-chooser";
import { TableRowGrid, type Position } from "./table-row-grid";
import { actionNames, changeSummary, identityLabel, initialTableQuery, textLabel, valueLabel } from "./table-values";
import { TableCellEditor, TableDataPager, type SlowRead } from "./table-data-controls";
import "./mysql-table.css";
import "./sqlserver-grid.css";

type Panel = "insert" | "edit" | "delete" | "inspect" | "review" | "columns";
const text = (value: string) => catalogText(value).text;

/** A page read or count that runs longer than this offers Keep waiting and Cancel. */
export const SQLSERVER_READ_BUDGET_MS = 5000;

function countMatchesPage(count: string, page: SqlServerGridPage) {
  const total = BigInt(count);
  // A page read from the end has no position until the count places it.
  if (page.fromEnd) return page.hasNext ? total > BigInt(page.rows.length) : total >= BigInt(page.rows.length);
  if (page.rowStart === null) return total >= BigInt(page.rows.length);
  const end = BigInt(page.rowStart + page.rows.length);
  return page.hasNext ? total > end : page.limited ? total >= end : total === end;
}

export default function SqlServerGridWorkspace({ opened, visible, side, closeRequested, keep, remove, newQuery, revealInExplorer, transport, environment, standalone, connection }: {
  opened: SqlServerGridOpened; visible: boolean; side: boolean; closeRequested: boolean;
  keep: () => void; remove: () => void; newQuery: () => void; revealInExplorer?: () => void;
  transport: string; environment?: string; standalone:boolean; connection?: Pick<Target, "connectionName" | "environment">;
}) {
  const documentTabId = useDocumentTabId();
  const { identity, columnOptions, columnLimit } = opened, sessionId = opened.table.tabId;
  const [{table, valueTypes}, setProjection] = useState({table:opened.table,valueTypes:opened.valueTypes});
  const [page, setPage] = useState(opened.page), [query, setQuery] = useState(initialTableQuery);
  const [total, setTotal] = useState<string | null>(null), [counting, setCounting] = useState<string | null>(null);
  const [navigationIssue, setNavigationIssue] = useState("");
  const [reading, setReading] = useState<{ token: string; startedAt: number; label: string } | null>(null);
  const [slowAfter, setSlowAfter] = useState(SQLSERVER_READ_BUDGET_MS), [clock, setClock] = useState(() => Date.now());
  const cancelledRead = useRef<string | null>(null), readingToken = useRef<string | null>(null);
  useEffect(() => {
    if (!reading) return;
    setSlowAfter(SQLSERVER_READ_BUDGET_MS); setClock(Date.now());
    const timer = setInterval(() => setClock(Date.now()), 500);
    return () => clearInterval(timer);
  }, [reading]);
  // A read still running when the tab closes is stopped on the server.
  useEffect(() => () => { if (readingToken.current) void sqlServerGrid.cancelCount(sessionId, readingToken.current).catch(() => {}); }, [sessionId]);
  // The final page read from the end is placed once a count is known.
  const placed = page.fromEnd && !page.hasNext && total !== null ? Number(BigInt(total) - BigInt(page.rows.length)) : null;
  const rowStart = placed ?? page.rowStart;
  const pageNumber = rowStart === null ? null : Math.floor(rowStart / query.limit) + 1;
  const [cell, select] = useState<Position>({ row: 0, column: 0 });
  const [panel, setPanel] = useState<Panel | null>(null), [form, setForm] = useState<EditFormState | null>(null);
  const [changes, setChanges] = useState<TableStagedChange[]>([]), [review, setReview] = useState<TableChangeReview | null>(null);
  const [receipt, setReceipt] = useState<SqlServerGridReceipt | null>(null), [verification, setVerification] = useState<SqlServerGridVerification | null>(null);
  const [uncertain, setUncertain] = useState<string | null>(null), [retired, setRetired] = useState(false);
  const [refreshNeeded, setRefreshNeeded] = useState(false), [busy, setBusy] = useState(false), [issue, setIssue] = useState("");
  const [inline, setInline] = useState<{ point: Position; text: string; sqlNull: boolean; rowId:string; version:number } | null>(null);
  const gate = useRef(false), live = useRef(true), root = useRef<HTMLElement>(null), refreshedReview = useRef("");
  const onScreen=useOnScreen();
  const shown=visible && (standalone || onScreen);
  const active=useRef(false), presentation=useRef(0);
  active.current=shown && !closeRequested && !retired;
  const protectedTarget=environment?.toLowerCase()==="production";
  useLayoutEffect(()=>{presentation.current++;},[shown,closeRequested]);
  const selected = useGridSelection();
  const [contextDelete, setContextDelete] = useState<string | null>(null);
  const gridSource=JSON.stringify(["sqlserver",table.connectionId,identity.database,table.schema,table.name]), restoredPageSize=useRef(false);
  const columnsOrder = useGridColumnOrder(gridSource, table.columns.map(field => field.name), !shown || !!inline,
    table.columns.flatMap((field,index)=>table.keyColumns.includes(field.number)?[index]:[]));
  const position = { row: Math.min(cell.row, Math.max(0, page.rows.length - 1)), column: Math.min(cell.column, table.columns.length - 1) };
  const row = page.rows[position.row], column = table.columns[position.column], current = row?.values[position.column];
  const locked = busy || retired || !!uncertain;
  const editable = !locked && !refreshNeeded;
  const staged = new Map(changes.map(change => [change.id, change]));
  const selectable = page.rows.filter(item => item.hasEditIdentity && staged.get(item.rowId)?.action !== "delete");
  const pageKeys = selectable.map(row => row.rowId);
  const rowsToDelete = selectable.filter(candidate => panel === "delete" && contextDelete ? candidate.rowId === contextDelete
    : selected.selected.size ? selected.selected.has(candidate.rowId) : candidate.rowId === row?.rowId);
  const target = text(table.schema) + "." + text(table.name);
  const risk = !!changes.length || !!inline || !!uncertain || receipt?.state === "commit_unknown" || panel === "insert" || panel === "edit" || panel === "review";
  useWindowWork(risk || busy);
  // Name the server and environment so a grid is never mistaken for another target.
  const serverLabel = connection && <>
    <span className="target-tag" data-environment={connection.environment.toLowerCase()}>{connection.environment}</span>{" "}
    <bdi>{text(connection.connectionName)}</bdi> / </>;
  useEffect(() => { live.current = true; return () => { live.current = false; }; }, []);

  async function request<T>(operation: () => Promise<T>, success: (result: T) => void, failed?: (error: unknown) => void) {
    if (gate.current) return;
    gate.current = true;
    setBusy(true); setIssue("");
    try { const result = await operation(); if (live.current) success(result); }
    catch (error) {
      if (live.current) {
        if (nativeError(error)?.connectionRetired) setRetired(true);
        setIssue(gridProblem(error, "The SQL Server data session did not return a receipt."));
        failed?.(error);
      }
    } finally { gate.current = false; if (live.current) setBusy(false); }
  }

  function closePanel() {
    if (busy) return;
    setPanel(null); setForm(null); setReview(null);
  }

  async function turn(direction: SqlServerGridDirection, changed: TableQuery | null = null, columns?: string[], preserveSelection=false, offset?: number,
    keyValues?: Value[]) {
    if (gate.current || locked || changes.length || inline || direction === "next" && !page.hasNext || direction === "previous" && !page.hasPrevious) return;
    setNavigationIssue("");
    const requestId = crypto.randomUUID();
    readingToken.current = requestId; cancelledRead.current = null;
    setReading({ token: requestId, startedAt: Date.now(), label: "Reading rows" });
    const keyOf=(data:TableDataRow)=>JSON.stringify(table.keyColumns.map(number=>
      data.values[table.columns.findIndex(field=>field.number===number)]));
    const key=preserveSelection && row && table.keyColumns.length ? keyOf(row) : null;
    await request(() => sqlServerGrid.page(sessionId, page.version, direction, changed, columns, offset, keyValues, requestId), result => {
      if (cancelledRead.current === requestId && result.version === page.version) {
        setNavigationIssue("The read was cancelled. The previous page is still shown.");
        return;
      }
      if (!Number.isSafeInteger(result.version) || result.version<=page.version || !Array.isArray(result.rows) ||
          typeof result.fromEnd !== "boolean" || result.estimate != null && !/^\d+$/.test(result.estimate) ||
          result.rowStart !== null && (!Number.isSafeInteger(result.rowStart) || result.rowStart < 0) ||
          result.seekLimit !== null && (!Number.isSafeInteger(result.seekLimit) || result.seekLimit < 0) ||
          result.rows.length>1000 || result.rows.some(row=>row.values.length!==(result.table?.columns.length??table.columns.length))) {
        throw new Error("The returned SQL Server page was incomplete or outdated.");
      }
      if (columns) {
        if (result.table?.tabId !== sessionId || result.table.connectionId !== table.connectionId ||
            result.table.connectionRevision !== table.connectionRevision || !result.valueTypes || result.valueTypes.length !== result.table.columns.length ||
            result.rows.some(row => row.values.length !== result.table?.columns.length)) {
          throw new Error("The returned column selection did not match the current table.");
        }
        setProjection({table:result.table,valueTypes:result.valueTypes});
      }
      setPage(result); selected.clear();
      if (changed || columns || direction === "refresh" || total !== null && !countMatchesPage(total, result)) setTotal(null);
      const selectedRow=key ? result.rows.findIndex(candidate=>keyOf(candidate)===key) : -1;
      select({row:Math.max(0,selectedRow),column:columns?0:position.column});setRefreshNeeded(false);
      if(changed){setQuery(changed);if(preserveSelection)rememberTablePageSize(gridSource,changed.limit);}
      setPanel(null);
    }, error => {
      if (changed && !columns) setPanel(null);
      if (!changed && !columns && direction !== "refresh") {
        setIssue("");
        setNavigationIssue(gridProblem(error, "Could not open that page."));
      }
    });
    if (readingToken.current === requestId) {
      readingToken.current = null;
      if (live.current) setReading(null);
    }
  }

  function cancelRead(token: string) {
    cancelledRead.current = token;
    void sqlServerGrid.cancelCount(sessionId, token)
      .catch(error => { if (live.current) setNavigationIssue(gridProblem(error, "Could not cancel the read.")); });
  }

  const keyTypes = table.keyColumns.map(number => valueTypes[table.columns.findIndex(field => field.number === number)]);
  function goToKey(source: string) {
    // One key column takes the whole text; a composite key is entered comma-separated.
    // Parts keep their spaces, which matter in text keys; a part that only parses
    // without its surrounding spaces, such as " 5" for a number, is read trimmed.
    const parts = keyTypes.length === 1 ? [source] : source.split(",");
    const values = parts.length === keyTypes.length
      ? parts.map((part, index) => parseGridValue(keyTypes[index], part) ?? parseGridValue(keyTypes[index], part.trim())) : [];
    if (!values.length || values.some(value => value === null)) {
      setNavigationIssue(keyTypes.length > 1 ? "Enter one value per key column, separated by commas." : "Enter a value of the key column's type.");
      return;
    }
    void turn("key", null, undefined, false, undefined, values as Value[]);
  }
  const slow: SlowRead | null = reading && clock - reading.startedAt >= slowAfter ? { startedAt: reading.startedAt, label: reading.label,
    keepWaiting: () => setSlowAfter(Date.now() - reading.startedAt + SQLSERVER_READ_BUDGET_MS), cancel: () => cancelRead(reading.token) } : null;

  async function countRows() {
    if (gate.current || locked || refreshNeeded || !!changes.length || !!inline) return;
    setNavigationIssue("");
    const requestId = crypto.randomUUID();
    setCounting(requestId);
    await request(() => sqlServerGrid.count(sessionId, page.version, requestId), count => {
      if (count === null) {
        setNavigationIssue("Count cancelled.");
      } else if (!/^\d{1,19}$/.test(count)) {
        throw new Error("SQL Server returned an invalid count.");
      } else if (countMatchesPage(count, page)) {
        setTotal(count);
      } else {
        setNavigationIssue("Matching rows have changed. Refresh rows to continue.");
      }
    });
    if (live.current) setCounting(null);
  }

  async function cancelCount(requestId: string) {
    try {
      await sqlServerGrid.cancelCount(sessionId, requestId);
    } catch (error) {
      if (live.current) setNavigationIssue(gridProblem(error, "Could not cancel the row count."));
    }
  }

  function resizePage(limit:number){
    void turn("first",{...query,limit},undefined,true);
  }
  useEffect(()=>{
    if(!shown || closeRequested || locked || changes.length || inline || gate.current || restoredPageSize.current)return;
    restoredPageSize.current=true;
    const limit=readTablePageSize(gridSource);
    if(limit!==query.limit)resizePage(limit);
  });
  function chooseColumns(columns: string[]) {
    const names = new Set(columns);
    const visible = new Set(table.columns.filter(field => names.has(field.name)).map(field => field.number));
    void turn("first", {
      ...query,
      filters: query.filters.filter(filter => visible.has(filter.column)),
      order: query.order.filter(sort => visible.has(sort.column)),
    }, columns);
  }

  useEffect(() => {
    if (!shown || busy || closeRequested || !refreshNeeded || receipt?.state !== "committed" || refreshedReview.current === receipt.reviewId) return;
    refreshedReview.current = receipt.reviewId;
    void turn("refresh",null,undefined,true);
  }, [shown, busy, closeRequested, refreshNeeded, receipt]);

  function fieldType(number: number) {
    return valueTypes[table.columns.findIndex(field => field.number === number)];
  }

  function fieldKind(field: (typeof table.columns)[number]) {
    const type = fieldType(field.number);
    return type === "timestamp" ? "text" : gridValueKind(field.nativeType.endsWith("(max)") ? field.nativeType : type);
  }

  function stage(change: TableStagedChange) {
    if (!editable) return null;
    const current = changes.findIndex(existing => existing.id === change.id);
    if (current < 0 && changes.length >= SQL_SERVER_GRID_EDIT_LIMIT) {
      setIssue(`Review or discard the current batch before staging more than ${SQL_SERVER_GRID_EDIT_LIMIT} changes.`);
      return null;
    }
    const staged = current < 0 ? [...changes, change] : changes.map((existing, i) => i === current ? change : existing);
    setChanges(staged);
    setIssue("");
    return staged;
  }

  async function stageForm(request: TableEditRequest) {
    if (request.kind === "delete" || !form) return;
    const fields = request.fields.map(field => ({ ...field, value: field.value === null ? null : normalizeGridValue(fieldType(field.column), field.value) }));
    const invalid = fields.find(field => field.value !== null && parseGridValue(fieldType(field.column), field.value) === null);
    if (invalid) { setIssue("Enter a valid value for " + table.columns.find(field => field.number === invalid.column)?.name + "."); return; }
    const change: TableStagedChange = { id: form.id, original: form.original, action: request.kind, fields,
      defaultValues: request.kind === "insert" && request.defaultValues };
    const batch = stage(change);
    if (!batch) return;
    closePanel();
    if (request.kind === "insert") await reviewChanges(batch);
  }

  function rowForm(kind: "insert" | "update", item?: TableDataRow, draft?: TableStagedChange) {
    setIssue("");
    setForm({ kind, id: draft?.id ?? item?.rowId ?? crypto.randomUUID(), original: draft?.original ?? item?.values ?? null, staged: draft });
    setPanel(kind === "insert" ? "insert" : "edit");
  }

  function deletes() {
    const targets = new Set(rowsToDelete.map(row => row.rowId));
    const batch = [...changes.filter(change => !targets.has(change.id)),
      ...rowsToDelete.map(item => ({ id: item.rowId, action: "delete" as const, fields: [], original: item.values, defaultValues: false }))];
    if (batch.length > SQL_SERVER_GRID_EDIT_LIMIT) { setIssue(`A batch supports ${SQL_SERVER_GRID_EDIT_LIMIT} changes.`); return; }
    setChanges(batch); selected.clear(); closePanel();
  }

  function canEdit(point: Position) {
    const candidate=page.rows[point.row];
    return editable && !changes.length && table.canUpdate &&
      table.columns[point.column]?.updatable && candidate?.hasEditIdentity;
  }

  function editCell(point: Position) {
    if(inline || !canEdit(point))return;
    const item=page.rows[point.row],value=formatGridValue(item.values[point.column]);
    setIssue("");select(point);
    setInline({point,text:value??"",sqlNull:value===null,rowId:item.rowId,version:page.version});
  }

  function finishInline(point: Position) {
    setInline(null); select(point);
    requestAnimationFrame(() => [...(root.current?.querySelectorAll<HTMLElement>('[role="gridcell"][tabindex="0"], .mt-field[aria-pressed="true"]') ?? [])]
      .find(node => node.getClientRects().length)?.focus());
  }

  const editingColumn=inline && table.columns[inline.point.column];
  const editedRow=inline && page.rows[inline.point.row];
  const proposed=inline && !inline.sqlNull ? normalizeGridValue(valueTypes[inline.point.column],inline.text) : null;
  const canSave=!!inline && !!editingColumn && !!editedRow && !panel && active.current && canEdit(inline.point) &&
    inline.version===page.version && inline.rowId===editedRow.rowId &&
    proposed!==formatGridValue(editedRow.values[inline.point.column]) &&
    (proposed===null ? editingColumn.nullable : new TextEncoder().encode(proposed).length<=16384 &&
      !!parseGridValue(valueTypes[inline.point.column],proposed));

  function saveCell() {
    if(!canSave || !inline || !editingColumn || !editedRow || !document.hasFocus() || gate.current)return;
    const {point,rowId,version}=inline;
    const fields=[{column:editingColumn.number,value:proposed}];
    const openedPresentation=presentation.current;
    let submittedId:string|undefined;
    void request(async()=>{
      const next=await sqlServerGrid.review(sessionId,version,[{kind:"update",rowId,fields}]);
      const statement=next.statements[0],binding=statement?.parameters[0];
      if(!next.id || next.tabId!==sessionId || next.version!==version || next.statements.length!==1 ||
        statement?.changeId!==rowId || binding?.label!==editingColumn.name ||
        !matchesGridBinding(valueTypes[point.column],editingColumn.nativeType,proposed,binding.value))
        throw new Error("The reviewed change did not match this cell.");
      if(!live.current || !active.current || !document.hasFocus() || document.visibilityState!=="visible" || presentation.current!==openedPresentation)return null;
      if(protectedTarget){
        setChanges([{id:rowId,action:"update",original:editedRow.values,fields,defaultValues:false}]);
        setReview(next);setPanel("review");setInline(null);
        return null;
      }
      submittedId=next.id;
      setChanges([{id:rowId,action:"update",original:editedRow.values,fields,defaultValues:false}]);
      setInline(null);
      return await sqlServerGrid.apply(sessionId,next.id);
    },result=>{
      if(!result || !submittedId)return;
      if(active.current)finishInline(point);
      settled(result,submittedId);
    },()=>{
      if(submittedId)setUncertain(submittedId);
    });
  }

  async function reviewChanges(batch = changes) {
    if (!editable || !batch.length || inline) return;
    const opened = presentation.current;
    const ops: TableEditRequest[] = batch.map(change => change.action === "insert"
      ? { kind: "insert", changeId: change.id, fields: change.fields, defaultValues: change.defaultValues }
      : change.action === "update" ? { kind: "update", rowId: change.id, fields: change.fields } : { kind: "delete", rowId: change.id });
    await request(() => sqlServerGrid.review(sessionId, page.version, ops), next => {
      if (next.tabId !== sessionId || next.version !== page.version || !next.id ||
          next.statements.length !== batch.length || next.statements.some((statement, index) => statement.changeId !== batch[index].id)) {
        setIssue("The returned review does not match this page and batch."); return;
      }
      if (active.current && opened === presentation.current) { setReview(next); setPanel("review"); }
    });
  }

  function settled(next: SqlServerGridReceipt, id: string) {
    if (next.reviewId !== id) { setUncertain(id); return; }
    setUncertain(null); setReceipt(next); setReview(null); setPanel(null); setVerification(null);
    if (next.connectionRetired) setRetired(true);
    setRefreshNeeded(true); setTotal(null);
    if (next.state === "committed") { setChanges([]); selected.clear(); }
  }

  async function apply() {
    if (!active.current || !review || panel !== "review" || !editable || gate.current) return;
    const id = review.id;
    await request(() => sqlServerGrid.apply(sessionId, id), next => settled(next, id), () => {
      setUncertain(id); setPanel(null);
    });
  }

  async function check() {
    if (!uncertain) return;
    const id = uncertain;
    await request(() => sqlServerGrid.receipt(sessionId, id), next => {
      if (next) settled(next, id);
      else setIssue("No apply receipt is available. Inspect the reviewed target on a fresh SQL Server session before making further changes.");
    });
  }

  async function closeTab() {
    if (gate.current) return;
    await request(() => sqlServerGrid.close(sessionId), remove, keep);
  }
  useEffect(() => {
    if (visible && closeRequested && !risk && !busy && !gate.current) void closeTab();
  }, [visible, closeRequested, risk, busy]);

  const gridQuery = useGridQuery({
    columns: table.columns.map((field, index) => ({ ...field, name: text(field.name), kind: fieldKind(field), dateTimeSeparator: "T" as const,
      contains: ["char", "varchar", "nchar", "nvarchar"].includes(valueTypes[index]), between: field.comparable })),
    keyColumns: table.keyColumns, query, active: shown && !closeRequested,
    disabled: locked || !!changes.length || !!inline,
    formatValue: value => formatGridValue(value) ?? "",
    parseValue: (field, value) => parseGridValue(fieldType(field.number), value),
    submit: next => { void turn("first", next); },
  });
  const stateMessage = receipt?.state === "committed" ? `SQL Server committed ${receipt.affectedRows} ${receipt.affectedRows === 1 ? "change" : "changes"}.`
    : receipt?.state === "conflict" ? "A captured row changed or disappeared. SQL Server rolled back the batch."
    : receipt?.state === "commit_unknown" ? "SQL Server commit outcome unknown. Verify from a fresh session before making further changes."
    : receipt ? "The batch did not commit." : "";

  return <div className="tds-document" hidden={!visible}>
    <aside className="side-panel" hidden={!side} aria-label="Table Data Explorer">
      <div className="side-heading"><h1>Explorer</h1></div>
      <div className="tds-source"><Icon name="database"/><div><strong>{text(identity.database)}</strong><small>SQL Server · SPID {identity.spid}</small></div></div>
      <div className="tds-nav"><span className="tree-item active"><Icon name={table.kind === "view" ? "view" : "table"}/>{target}</span></div>
    </aside>
    <section ref={root} className="tds-pane mt-workspace tds-grid-workspace" role="tabpanel" aria-labelledby={documentTabId("tds-tab-" + sessionId)}>
      <header className="mt-heading"><div><small>{serverLabel}<bdi>{text(identity.database)}</bdi> · Table Data</small><h1>{target}</h1></div><span><Icon name="shield"/>{retired ? "Session unavailable" : transport}</span></header>
      <div className="mt-tools">
        <button className="sql-button" disabled={locked || !!changes.length || !!inline} onClick={() => void turn("refresh")}><Icon name="refresh"/>Refresh rows</button>
        {columnOptions?.length>table.columns.length && <button className="sql-button" disabled={locked || !!changes.length || !!inline}
          onClick={() => {setIssue("");setPanel("columns");}}><Icon name="columns"/>
          {columnOptions.length > table.columns.length ? "Columns ("+table.columns.length+" of "+columnOptions.length+")" : "Columns"}</button>}
        <button className="sql-button" disabled={locked || !!changes.length || !!inline} onClick={() => gridQuery.open("filter")}><Icon name="sliders"/>Filter{query.filters.length ? ` (${query.filters.length})` : ""}</button>
        <button className="sql-button" disabled={locked || !!changes.length || !!inline || !table.columns.some(column => column.comparable)} onClick={() => gridQuery.open("sort")}><Icon name="fold"/>Sort{query.order.length ? ` (${query.order.length})` : ""}</button>
        <button className="sql-button" disabled={!current || busy || !!inline} onClick={() => setPanel("inspect")}><Icon name="search"/>Inspect cell</button>
        {table.canInsert && <button className="sql-button" disabled={!editable || !!inline} onClick={() => rowForm("insert")}><Icon name="plus"/>Insert row</button>}
        {table.canUpdate && <button className="sql-button" disabled={!editable || !row?.hasEditIdentity || staged.get(row?.rowId)?.action === "delete" || !!inline}
          onClick={() => rowForm("update", row, staged.get(row.rowId))}><Icon name="edit"/>Edit row</button>}
        {table.canDelete && <button className="sql-button" disabled={!editable || !rowsToDelete.length || !!inline} onClick={() => { setContextDelete(null); setPanel("delete"); }}><Icon name="trash"/>Delete {rowsToDelete.length > 1 ? `${rowsToDelete.length} rows` : "row"}</button>}
        {revealInExplorer && <button className="sql-button" onClick={revealInExplorer}><Icon name="search"/>Reveal in Explorer</button>}
      </div>
      {table.readOnlyReason && <p className="tds-grid-reason">{table.readOnlyReason}</p>}
      {(issue || stateMessage) && <div className="mt-notice" role="status">{issue || stateMessage}
        {receipt?.error && ` ${gridProblem(receipt.error, "Native error.")}`}
        {receipt?.journalError && " The local journal could not confirm the receipt."}
        {uncertain && <button className="sql-button" disabled={busy} onClick={() => void check()}>Check apply receipt</button>}
        {receipt?.canVerify && <button className="sql-button" disabled={busy} onClick={() => void request(() => sqlServerGrid.verify(sessionId, receipt.reviewId), setVerification)}>Verify on fresh session</button>}
        {retired && <button className="sql-button" onClick={newQuery}>Open fresh query</button>}
      </div>}
      {verification && <p className="tds-grid-reason" role="status">Fresh session observations · SPID {verification.spid} · {verification.matching} matching · {verification.missing} missing · {verification.differing} differing</p>}
      {gridQuery.chips}
      {shown && !closeRequested && inline && editingColumn && editedRow && <TableCellEditor
        field={text(editingColumn.name)} rowLabel={identityLabel(table,editedRow.values)} nativeType={editingColumn.nativeType}
        kind={fieldKind(editingColumn)} value={inline.text} onChange={text=>setInline({...inline,text,sqlNull:false})}
        isNull={inline.sqlNull} onNullChange={editingColumn.nullable ? sqlNull=>setInline({...inline,sqlNull}):undefined}
        canSave={canSave} busy={busy} error={issue} saveLabel={protectedTarget?"Review cell change":undefined}
        onSave={saveCell} onCancel={()=>{if(!gate.current)finishInline(inline.point);}}/>}
      <TableRowGrid columns={table.columns.map(field => ({ name: text(field.name), number: field.number, key: table.keyColumns.includes(field.number),
        declaration: field.nativeType + (field.identity ? " · identity" : field.generated && field.nativeType !== "rowversion" ? " · generated" : "") }))}
        rowKeys={page.rows.map(item => item.rowId)} position={position} select={select} editing={inline?.point}
        rowName={r => table.keyColumns.length ? identityLabel(table, page.rows[r].values) : String((page.rowStart ?? 0) + r + 1)}
        label={(r, c) => {
          const item = page.rows[r], change = staged.get(item.rowId), field = change?.fields.find(f => f.column === table.columns[c].number);
          return `${table.columns[c].name} · ${valueLabel(item.values[c])}` +
            (change?.action === "delete" ? ", staged for deletion" : field ? ", staged " + textLabel(field.value) : "");
        }}
        display={(r, c) => {
          const item = page.rows[r], change = staged.get(item.rowId), value = item.values[c], field = change?.fields.find(f => f.column === table.columns[c].number);
          const before = <bdi className={value.kind === "null" ? "mt-null" : undefined}>{valueLabel(value)}</bdi>;
          return change?.action === "delete" ? <del>{before}</del> : field ? <><del>{before}</del><ins><bdi>{textLabel(field.value)}</bdi></ins></> : before;
        }} canEdit={table.canUpdate ? canEdit : undefined} edit={editCell} inspect={p => { if(!inline){select(p);setPanel("inspect");} }} page={direction => void turn(direction)}
        interactions={{order: columnsOrder, query: gridQuery, revision: page.version, active: shown && !locked && !inline && !closeRequested,
          copy: ({row, column}) => {
            const item = page.rows[row];
            const edit = staged.get(item.rowId)?.fields.find(field => field.column === table.columns[column].number);
            return edit ? edit.value ?? "SQL NULL" : formatGridValue(item.values[column]) ?? "SQL NULL";
          },
          cellActions: ({row, column}) => gridQuery.filterCell(table.columns[column].number, page.rows[row].values[column]),
          rowActions: index => {
            const item = page.rows[index];
            if (!table.canDelete || !editable || inline || !selectable.includes(item)) return [];
            return [{label: "Stage row deletion…", run: () => { setContextDelete(item.rowId); setPanel("delete"); }}];
          } }}
        selection={table.canDelete ? { keys: selected.selected, rowKey: r => editable && selectable.includes(page.rows[r]) ? page.rows[r].rowId : null,
          toggle: (key, range) => selected.toggle(key, pageKeys, range), togglePage: () => selected.togglePage(pageKeys) } : undefined}
        />
      <TableDataPager page={pageNumber} rowCount={page.rows.length} pageSize={query.limit}
        disabled={locked || refreshNeeded || !!changes.length || !!inline} canPrevious={page.hasPrevious} canNext={page.hasNext}
        rowStart={rowStart} total={total} count={countRows} counting={counting !== null}
        last={table.keyColumns.length ? () => void turn("last") : undefined} fromEnd={page.fromEnd && placed === null}
        estimate={page.estimate ?? null} slow={slow}
        goToKey={table.keyColumns.length ? { label: table.columns.filter(field => table.keyColumns.includes(field.number)).map(field => text(field.name)).join(", "), go: goToKey } : undefined}
        cancelCount={counting ? () => void cancelCount(counting) : undefined} navigationProblem={navigationIssue}
        first={() => void turn("first")} seek={page.seekLimit !== null ? offset => void turn("seek", null, undefined, false, offset) : undefined}
        seekLimit={page.seekLimit ?? undefined}
        previous={()=>void turn("previous")} next={()=>void turn("next")} onPageSize={resizePage}>
        {page.limited && <span>Browse limit reached</span>}{!table.keyColumns.length && <BestEffortPaging/>}
      </TableDataPager>
      {!!changes.length && <div className="mt-tools" aria-label="Change actions">
        <button className="sql-button sql-primary" disabled={!editable || !!inline} onClick={()=>void reviewChanges()}>Review changes</button>
        <button className="text-action" disabled={busy || !!uncertain || !!inline} onClick={()=>setChanges([])}>
          Discard {changes.length===1?"change":"changes"}</button>
      </div>}

    </section>
    <footer className="status-bar"><span>SQL Server · {text(identity.edition)}</span><span>{text(identity.databaseUser)}</span><span>SPID {identity.spid}</span></footer>
    {shown && !closeRequested && panel === "columns" && <TableColumnChooser options={columnOptions}
      current={table.columns.map(field => field.name)} required={table.columns.filter(field => table.keyColumns.includes(field.number)).map(field => field.name)}
      limit={columnLimit} busy={busy} problem={issue} close={closePanel} apply={chooseColumns}/>}
    {gridQuery.dialog}
    {shown && !closeRequested && form && (panel === "insert" || panel === "edit") && <RowForm table={table} form={form} busy={busy} problem={issue}
      save={stageForm} close={closePanel} formatValue={formatGridValue} valueKind={fieldKind}/>}
    {shown && !closeRequested && panel === "delete" && <TableDialog compact title="Stage deletion" close={closePanel}
      footer={<><button onClick={closePanel}>Cancel</button><button className="td-primary" onClick={deletes}>Stage deletion</button></>}>
      <p>Stage deletion of {rowsToDelete.length} {rowsToDelete.length === 1 ? "row" : "rows"} from {target}.</p>
      {issue && <p role="alert">{issue}</p>}
    </TableDialog>}
    {shown && !closeRequested && panel === "inspect" && current && <TableDialog compact title={"Inspect " + column.name} subtitle={column.nativeType} close={closePanel}
      footer={<button onClick={closePanel}>Close</button>}><pre className="td-code" tabIndex={0}>{valueLabel(current, true)}</pre></TableDialog>}
    {shown && !closeRequested && panel === "review" && review && <TableDialog title="Review staged changes"
      subtitle={`${review.statements.length} ${review.statements.length === 1 ? "operation" : "operations"} in one SQL Server transaction`} close={closePanel}
      footer={<><button disabled={busy} onClick={closePanel}>Back to data</button><button className="td-primary" disabled={busy} onClick={() => void apply()}>
        {busy ? "Applying…" : `Apply ${review.statements.length} ${review.statements.length === 1 ? "change" : "changes"}`}</button></>}>
      <p><bdi>{identity.database}.{target}</bdi> · <bdi>{identity.databaseUser}</bdi> · SPID {identity.spid}</p>
      {review.statements.map((statement, i) => {
        const change = staged.get(statement.changeId);
        return <details key={statement.changeId} open={i === 0}>
          <summary>{change && `${actionNames[change.action]} · ${identityLabel(table, change.original, change.fields)}`}</summary>
          {change && <><p>{changeSummary(table, change)}</p>
            <button className="text-action" disabled={busy} onClick={()=>{setChanges(changes.filter(item=>item.id!==change.id));closePanel();}}>
              {change.action==="delete"?"Undo deletion":"Remove change"}</button></>}
          <pre className="td-code" tabIndex={0}>{statement.sql}</pre>
          {!!statement.parameters.length && <dl className="mt-pairs">{statement.parameters.map((parameter, index) => <div key={index}>
            <dt>@P{index + 1}</dt><dd><bdi>{parameter.label}</bdi> · {parameter.nativeType} · <bdi>{textLabel(parameter.value, true)}</bdi></dd>
          </div>)}</dl>}
        </details>;
      })}
    </TableDialog>}
    {shown && closeRequested && (risk || busy) && <TableDialog title="Close Table Data?" compact close={keep}
      footer={<><button autoFocus onClick={keep}>Keep tab</button><button disabled={busy} onClick={() => void closeTab()}>Close Table Data</button></>}>
      <p>{busy ? "Wait for the current request to finish." : uncertain || receipt?.state === "commit_unknown"
        ? "Closing discards this tab’s batch details. Verify the outcome from a fresh session before retrying."
        : "Closing discards the cell editor input and staged changes in this tab."}</p>
    </TableDialog>}
  </div>;
}
