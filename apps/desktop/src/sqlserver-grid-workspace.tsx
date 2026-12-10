import { useDocumentTabId } from "./workspace-documents";
import { useEffect, useRef, useState } from "react";
import type {
  SqlServerGridDirection, SqlServerGridOpened, SqlServerGridReceipt, SqlServerGridVerification,
  TableChangeReview, TableDataRow, TableEditRequest, TableQuery, TableStagedChange,
} from "../../../packages/contracts/src/index";
import { SQL_SERVER_GRID_EDIT_LIMIT } from "../../../packages/contracts/src/sqlserver";
import { catalogText } from "./catalog-identifier";
import { GridValueInput, gridEditKey, gridValueKind, useGridSelection, type GridEditDirection } from "./grid-edit-controls";
import { BestEffortPaging, useGridQuery } from "./grid-query-form";
import { nextGridCell, useGridColumnOrder } from "./grid-column-order";
import { Icon } from "./icons";
import { formatGridValue, gridProblem, normalizeGridValue, parseGridValue, sqlServerGrid } from "./sqlserver-grid-native";
import { nativeError } from "./sqlserver-native";
import { RowForm, TableDialog, type EditFormState } from "./table-forms";
import { TableColumnChooser } from "./table-column-chooser";
import { TableRowGrid, type Position } from "./table-row-grid";
import { actionNames, changeSummary, identityLabel, initialTableQuery, textLabel, valueLabel } from "./table-values";
import "./mysql-table.css";
import "./sqlserver-grid.css";

type Panel = "insert" | "edit" | "delete" | "inspect" | "review" | "columns";
const text = (value: string) => catalogText(value).text;

export default function SqlServerGridWorkspace({ opened, visible, side, closeRequested, keep, remove, newQuery, revealInExplorer, transport }: {
  opened: SqlServerGridOpened; visible: boolean; side: boolean; closeRequested: boolean;
  keep: () => void; remove: () => void; newQuery: () => void; revealInExplorer?: () => void;
  transport: string;
}) {
  const documentTabId = useDocumentTabId();
  const { identity, columnOptions, columnLimit } = opened, sessionId = opened.table.tabId;
  const [{table, valueTypes}, setProjection] = useState({table:opened.table,valueTypes:opened.valueTypes});
  const [page, setPage] = useState(opened.page), [query, setQuery] = useState(initialTableQuery);
  const [cell, select] = useState<Position>({ row: 0, column: 0 });
  const [panel, setPanel] = useState<Panel | null>(null), [form, setForm] = useState<EditFormState | null>(null);
  const [changes, setChanges] = useState<TableStagedChange[]>([]), [review, setReview] = useState<TableChangeReview | null>(null);
  const [receipt, setReceipt] = useState<SqlServerGridReceipt | null>(null), [verification, setVerification] = useState<SqlServerGridVerification | null>(null);
  const [uncertain, setUncertain] = useState<string | null>(null), [retired, setRetired] = useState(false);
  const [refreshNeeded, setRefreshNeeded] = useState(false), [busy, setBusy] = useState(false), [issue, setIssue] = useState("");
  const [inline, setInline] = useState<{ point: Position; text: string; sqlNull: boolean } | null>(null);
  const gate = useRef(false), live = useRef(true), root = useRef<HTMLElement>(null), refreshedReview = useRef("");
  const selected = useGridSelection();
  const [contextDelete, setContextDelete] = useState<string | null>(null);
  const columnsOrder = useGridColumnOrder(JSON.stringify(["sqlserver", table.connectionId, identity.database,
    table.schema, table.name]), table.columns.map(field => field.name), !visible || !!inline);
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

  async function turn(direction: SqlServerGridDirection, changed: TableQuery | null = null, columns?: string[]) {
    if (locked || changes.length || inline || direction === "next" && !page.hasNext || direction === "previous" && !page.hasPrevious) return;
    await request(() => sqlServerGrid.page(sessionId, page.version, direction, changed, columns), result => {
      if (columns) {
        if (result.table?.tabId !== sessionId || result.table.connectionId !== table.connectionId ||
            !result.valueTypes || result.valueTypes.length !== result.table.columns.length ||
            result.rows.some(row => row.values.length !== result.table?.columns.length)) {
          throw new Error("The returned column selection did not match the current table.");
        }
        setProjection({table:result.table,valueTypes:result.valueTypes});
      }
      setPage(result); selected.clear(); select({ row: 0, column: columns ? 0 : position.column }); setRefreshNeeded(false);
      if (changed) setQuery(changed);
      setPanel(null);
    }, () => { if (changed && !columns) setPanel(null); });
  }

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
    if (!visible || busy || closeRequested || !refreshNeeded || receipt?.state !== "committed" || refreshedReview.current === receipt.reviewId) return;
    refreshedReview.current = receipt.reviewId;
    void turn("first");
  }, [visible, busy, closeRequested, refreshNeeded, receipt]);

  function fieldType(number: number) {
    return valueTypes[table.columns.findIndex(field => field.number === number)];
  }

  function fieldKind(field: (typeof table.columns)[number]) {
    const type = fieldType(field.number);
    return type === "timestamp" ? "text" : gridValueKind(field.nativeType.endsWith("(max)") ? field.nativeType : type);
  }

  function stage(change: TableStagedChange) {
    if (!editable) return false;
    const current = changes.findIndex(existing => existing.id === change.id);
    if (current < 0 && changes.length >= SQL_SERVER_GRID_EDIT_LIMIT) {
      setIssue(`Review or discard the current batch before staging more than ${SQL_SERVER_GRID_EDIT_LIMIT} changes.`);
      return false;
    }
    setChanges(current < 0 ? [...changes, change] : changes.map((existing, i) => i === current ? change : existing));
    setIssue("");
    return true;
  }

  async function stageForm(request: TableEditRequest) {
    if (request.kind === "delete" || !form) return;
    const fields = request.fields.map(field => ({ ...field, value: field.value === null ? null : normalizeGridValue(fieldType(field.column), field.value) }));
    const invalid = fields.find(field => field.value !== null && parseGridValue(fieldType(field.column), field.value) === null);
    if (invalid) { setIssue("Enter a valid value for " + table.columns.find(field => field.number === invalid.column)?.name + "."); return; }
    const change: TableStagedChange = { id: form.id, original: form.original, action: request.kind, fields,
      defaultValues: request.kind === "insert" && request.defaultValues };
    if (stage(change)) closePanel();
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
    const candidate = page.rows[point.row];
    return editable && table.canUpdate && table.columns[point.column]?.updatable && candidate?.hasEditIdentity && staged.get(candidate.rowId)?.action !== "delete";
  }

  function editCell(point: Position) {
    if (!canEdit(point)) return;
    const item = page.rows[point.row], column = table.columns[point.column];
    const change = staged.get(item.rowId)?.fields.find(field => field.column === column.number);
    const value = change ? change.value : formatGridValue(item.values[point.column]);
    select(point); setInline({ point, text: value ?? "", sqlNull: value === null });
    requestAnimationFrame(() => {
      const input = [...(root.current?.querySelectorAll<HTMLElement>(".mt-inline-editor input, .mt-inline-editor textarea, .mt-inline-editor select") ?? [])]
        .find(node => node.getClientRects().length);
      input?.focus();
      if (input instanceof HTMLInputElement || input instanceof HTMLTextAreaElement) input.select();
    });
  }

  function finishInline(point: Position) {
    setInline(null); select(point);
    requestAnimationFrame(() => [...(root.current?.querySelectorAll<HTMLElement>('[role="gridcell"][tabindex="0"], .mt-field[aria-pressed="true"]') ?? [])]
      .find(node => node.getClientRects().length)?.focus());
  }

  function stageCell(direction?: GridEditDirection) {
    if (!inline) return;
    const { point, text, sqlNull } = inline, item = page.rows[point.row], column = table.columns[point.column];
    const value = sqlNull ? null : normalizeGridValue(valueTypes[point.column], text);
    if (value !== null && parseGridValue(valueTypes[point.column], value) === null) {
      setIssue("Enter a valid " + column.nativeType + " value."); return;
    }
    const previous = staged.get(item.rowId)?.fields ?? [];
    const fields = previous.filter(field => field.column !== column.number);
    if (value !== formatGridValue(item.values[point.column])) fields.push({ column: column.number, value });
    if (fields.length && !stage({ id: item.rowId, action: "update", original: item.values, fields, defaultValues: false })) return;
    if (!fields.length) setChanges(changes.filter(change => change.id !== item.rowId));
    finishInline(nextGridCell(columnsOrder.order, page.rows.length, point, direction));
  }

  async function reviewChanges() {
    if (!editable || !changes.length || inline) return;
    const ops: TableEditRequest[] = changes.map(change => change.action === "insert"
      ? { kind: "insert", changeId: change.id, fields: change.fields, defaultValues: change.defaultValues }
      : change.action === "update" ? { kind: "update", rowId: change.id, fields: change.fields } : { kind: "delete", rowId: change.id });
    await request(() => sqlServerGrid.review(sessionId, page.version, ops), next => {
      if (next.tabId !== sessionId || next.version !== page.version || next.statements.length !== ops.length) {
        setIssue("The returned review does not match this page and batch."); return;
      }
      setReview(next); setPanel("review");
    });
  }

  function settled(next: SqlServerGridReceipt, id: string) {
    if (next.reviewId !== id) { setUncertain(id); return; }
    setUncertain(null); setReceipt(next); setReview(null); setPanel(null); setVerification(null);
    if (next.connectionRetired) setRetired(true);
    setRefreshNeeded(true);
    if (next.state === "committed") { setChanges([]); selected.clear(); }
  }

  async function apply() {
    if (!visible || !review || panel !== "review" || !editable || gate.current) return;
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
    columns: table.columns.map((field, index) => ({ ...field, name: text(field.name), kind: fieldKind(field),
      contains: ["char", "varchar", "nchar", "nvarchar"].includes(valueTypes[index]), between: field.comparable })),
    keyColumns: table.keyColumns, query, active: visible && !closeRequested,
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
      <header className="mt-heading"><div><small>Table Data</small><h1>{target}</h1></div><span><Icon name="shield"/>{retired ? "Session unavailable" : transport}</span></header>
      <div className="mt-tools">
        <button className="sql-button" disabled={locked || !!changes.length || !!inline} onClick={() => void turn("refresh")}><Icon name="refresh"/>Refresh rows</button>
        {!!columnOptions?.length && <button className="sql-button" disabled={locked || !!changes.length || !!inline}
          onClick={() => {setIssue("");setPanel("columns");}}><Icon name="columns"/>
          {columnOptions.length > table.columns.length ? "Columns ("+table.columns.length+" of "+columnOptions.length+")" : "Columns"}</button>}
        <button className="sql-button" disabled={locked || !!changes.length || !!inline} onClick={() => gridQuery.open("filter")}><Icon name="sliders"/>Filter{query.filters.length ? ` (${query.filters.length})` : ""}</button>
        <button className="sql-button" disabled={locked || !!changes.length || !!inline || !table.columns.some(column => column.comparable)} onClick={() => gridQuery.open("sort")}><Icon name="fold"/>Sort{query.order.length ? ` (${query.order.length})` : ""}</button>
        <button className="sql-button" disabled={!current || busy} onClick={() => setPanel("inspect")}><Icon name="search"/>Inspect cell</button>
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
      <TableRowGrid columns={table.columns.map(field => ({ name: text(field.name), number: field.number, key: table.keyColumns.includes(field.number),
        declaration: field.nativeType + (field.identity ? " · identity" : field.generated && field.nativeType !== "rowversion" ? " · generated" : "") }))}
        rowKeys={page.rows.map(item => item.rowId)} position={position} select={select}
        rowName={r => table.keyColumns.length ? identityLabel(table, page.rows[r].values) : String(r + 1)}
        label={(r, c) => `${table.columns[c].name} · ${valueLabel(page.rows[r].values[c])}`}
        display={(r, c) => {
          const item = page.rows[r], change = staged.get(item.rowId), value = item.values[c], field = change?.fields.find(f => f.column === table.columns[c].number);
          const before = <bdi className={value.kind === "null" ? "mt-null" : undefined}>{valueLabel(value)}</bdi>;
          return change?.action === "delete" ? <del>{before}</del> : field ? <><del>{before}</del><ins><bdi>{textLabel(field.value)}</bdi></ins></> : before;
        }} canEdit={table.canUpdate ? canEdit : undefined} edit={editCell} inspect={p => { select(p); setPanel("inspect"); }} page={direction => void turn(direction)}
        interactions={{order: columnsOrder, query: gridQuery, revision: page.version, active: visible && !locked && !inline && !closeRequested,
          copy: ({row, column}) => {
            const item = page.rows[row];
            const edit = staged.get(item.rowId)?.fields.find(field => field.column === table.columns[column].number);
            return edit ? edit.value ?? "SQL NULL" : formatGridValue(item.values[column]) ?? "SQL NULL";
          },
          cellActions: ({row, column}) => gridQuery.filterCell(table.columns[column].number, page.rows[row].values[column]),
          rowActions: index => {
            const item = page.rows[index];
            if (!table.canDelete || !editable || !selectable.includes(item)) return [];
            return [{label: "Stage row deletion…", run: () => { setContextDelete(item.rowId); setPanel("delete"); }}];
          } }}
        selection={table.canDelete ? { keys: selected.selected, rowKey: r => editable && selectable.includes(page.rows[r]) ? page.rows[r].rowId : null,
          toggle: (key, range) => selected.toggle(key, pageKeys, range), togglePage: () => selected.togglePage(pageKeys) } : undefined}
        inlineEditor={(r, c) => inline?.point.row === r && inline.point.column === c ? <form className="mt-inline-editor"
          onSubmit={event => { event.preventDefault(); stageCell(); }} onKeyDown={event => gridEditKey(event, { cancel: () => finishInline(inline.point), accept: stageCell })}>
          <GridValueInput label={"Edit " + table.columns[c].name} nativeType={table.columns[c].nativeType} kind={fieldKind(table.columns[c])}
            value={inline.text} disabled={inline.sqlNull} maxLength={16384} onChange={text => setInline({ ...inline, text })}/>
          {table.columns[c].nullable && <label><input type="checkbox" checked={inline.sqlNull} onChange={event => setInline({ ...inline, sqlNull: event.target.checked })}/>SQL NULL</label>}
          <button className="sql-button" type="submit">Stage</button><button className="text-action" type="button" onClick={() => finishInline(inline.point)}>Cancel edit</button>
        </form> : null}/>
      <footer className="mt-pager"><span>{page.rows.length} rows shown{page.limited ? " · Browse limit reached" : ""}{!table.keyColumns.length && <> · <BestEffortPaging/></>}</span>
        <button className="sql-button prev" disabled={locked || refreshNeeded || !!changes.length || !!inline || !page.hasPrevious} onClick={() => void turn("previous")}>Previous page</button>
        <button className="sql-button" disabled={locked || refreshNeeded || !!changes.length || !!inline || !page.hasNext} onClick={() => void turn("next")}>Next page</button>
      </footer>
      {!!changes.length && <section className="mt-stage tds-grid-stage" aria-label="Staged changes"><header><Icon name="stack"/><h2>Staged changes</h2><span>{changes.length}</span>
        <button className="sql-button" disabled={busy || !!uncertain} onClick={() => { setChanges([]); setInline(null); }}>Discard staged changes</button>
        <button className="sql-button sql-primary" disabled={!editable || !!inline} onClick={() => void reviewChanges()}>Review changes</button></header>
        {changes.map(change => <div key={change.id} className="mt-draft">
          <div><strong>{actionNames[change.action]} · {identityLabel(table, change.original, change.fields)}</strong><small>{changeSummary(table, change)}</small></div>
          <div className="mt-actions">
            {change.action !== "delete" && <button className="text-action" disabled={!editable || !!inline}
              onClick={() => rowForm(change.action as "insert" | "update", undefined, change)}>Edit change</button>}
            <button className="text-action" disabled={busy || !!uncertain} onClick={() => setChanges(changes.filter(item => item.id !== change.id))}>Remove change</button>
          </div>
        </div>)}
      </section>}
    </section>
    <footer className="status-bar"><span>SQL Server · {text(identity.edition)}</span><span>{text(identity.databaseUser)}</span><span>SPID {identity.spid}</span></footer>
    {visible && !closeRequested && panel === "columns" && <TableColumnChooser options={columnOptions}
      current={table.columns.map(field => field.name)} required={table.columns.filter(field => table.keyColumns.includes(field.number)).map(field => field.name)}
      limit={columnLimit} busy={busy} problem={issue} close={closePanel} apply={chooseColumns}/>}
    {gridQuery.dialog}
    {visible && !closeRequested && form && (panel === "insert" || panel === "edit") && <RowForm table={table} form={form} busy={busy} problem={issue}
      save={stageForm} close={closePanel} formatValue={formatGridValue} valueKind={fieldKind}/>}
    {visible && !closeRequested && panel === "delete" && <TableDialog compact title="Stage deletion" close={closePanel}
      footer={<><button onClick={closePanel}>Cancel</button><button className="td-primary" onClick={deletes}>Stage deletion</button></>}>
      <p>Stage deletion of {rowsToDelete.length} {rowsToDelete.length === 1 ? "row" : "rows"} from {target}.</p>
      {issue && <p role="alert">{issue}</p>}
    </TableDialog>}
    {visible && !closeRequested && panel === "inspect" && current && <TableDialog compact title={"Inspect " + column.name} subtitle={column.nativeType} close={closePanel}
      footer={<button onClick={closePanel}>Close</button>}><pre className="td-code" tabIndex={0}>{valueLabel(current, true)}</pre></TableDialog>}
    {visible && !closeRequested && panel === "review" && review && <TableDialog title="Review staged changes"
      subtitle={`${review.statements.length} ${review.statements.length === 1 ? "operation" : "operations"} in one SQL Server transaction`} close={closePanel}
      footer={<><button disabled={busy} onClick={closePanel}>Back to data</button><button className="td-primary" disabled={busy} onClick={() => void apply()}>
        {busy ? "Applying…" : `Apply ${review.statements.length} ${review.statements.length === 1 ? "change" : "changes"}`}</button></>}>
      <p><bdi>{identity.database}.{target}</bdi> · <bdi>{identity.databaseUser}</bdi> · SPID {identity.spid}</p>
      {review.statements.map((statement, i) => {
        const change = staged.get(statement.changeId);
        return <details key={statement.changeId} open={i === 0}>
          <summary>{change && `${actionNames[change.action]} · ${identityLabel(table, change.original, change.fields)}`}</summary>
          {change && <p>{changeSummary(table, change)}</p>}
          <pre className="td-code" tabIndex={0}>{statement.sql}</pre>
          {!!statement.parameters.length && <dl className="mt-pairs">{statement.parameters.map((parameter, index) => <div key={index}>
            <dt>@P{index + 1}</dt><dd><bdi>{parameter.label}</bdi> · {parameter.nativeType} · <bdi>{textLabel(parameter.value, true)}</bdi></dd>
          </div>)}</dl>}
        </details>;
      })}
    </TableDialog>}
    {visible && closeRequested && (risk || busy) && <TableDialog title="Close Table Data?" compact close={keep}
      footer={<><button autoFocus onClick={keep}>Keep tab</button><button disabled={busy} onClick={() => void closeTab()}>Close Table Data</button></>}>
      <p>{busy ? "Wait for the current request to finish." : uncertain || receipt?.state === "commit_unknown"
        ? "Closing discards this tab’s batch details. Verify the outcome from a fresh session before retrying."
        : "Closing discards the staged changes in this tab."}</p>
    </TableDialog>}
  </div>;
}
