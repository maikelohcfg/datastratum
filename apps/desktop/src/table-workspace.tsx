import { useEffect, useRef, useState } from "react";
import type {
  TableDataInfo,
  TableEditRequest,
  TableFieldEdit,
  TableForeignKeyInfo,
  TableQuery,
  TableStagedChange,
} from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { proposalCell, type ProposalCell } from "./mcp-change-native";
import { Icon } from "./icons";
import type { ExportSource } from "./export-formats";
import { useTableController } from "./table-controller";
import { BestEffortPaging, useGridQuery } from "./grid-query-form";
import { connectedGridSource, nextGridCell, useGridColumnOrder } from "./grid-column-order";
import { GridValueInput, gridEditKey, gridValueKind, useGridSelection, type GridEditDirection } from "./grid-edit-controls";
import { RowForm, TableDialog, type EditFormState } from "./table-forms";
import { TableGrid, type CellIndex } from "./table-grid";
import { ConflictDialog, ReviewDialog, VerificationDialog } from "./table-review";
import { actionNames, changeSummary, identityLabel, postgresInput, tableError, valueLabel } from "./table-values";
import "./table-workspace.css";

type Props = {
  target: Target;
  table: TableDataInfo;
  initialQuery?: TableQuery;
  importRefresh?: string;
  active: boolean;
  onFollow: (rowId: string, fk: number) => Promise<void>;
  onBack?: () => void;
  onReopen?: () => void;
  onExport: (source: ExportSource) => void;
  onBuilder: () => void;
  onDesigner: () => void;
  onAi: () => void;
  onProposal: (cell:ProposalCell) => void;
  onImport: () => void;
  onTransfer: () => void;
  onCompare: () => void;
  onRisk: (dirty: boolean) => void;
  onSessionState?: (state: string) => void;
  revealInExplorer?: () => void;
};
type Panel = "row" | "delete" | "review" | "conflict" | "verify" | "inspect" | "foreign" | null;

export function TableWorkspace(props: Props) {
  return (
    <TableDocument
      key={props.target.sessionId + ":" + props.target.connectionRevision + ":" + props.table.tabId}
      {...props}
    />
  );
}

function TableDocument({
  target,
  table,
  initialQuery,
  importRefresh,
  active,
  onFollow,
  onBack,
  onReopen,
  onExport,
  onDesigner,
  onAi,
  onProposal,
  onBuilder,
  onImport,
  onTransfer,
  onCompare,
  onRisk,
  onSessionState,
  revealInExplorer,
}: Props) {
  const controller = useTableController(table, target, initialQuery);
  const { draft, page, watch, review, problem, reading, working, pending, lost, conflict, locked } = controller;
  const changes = draft?.changes ?? [];
  const rowCount = page?.rows.length;
  const pageSummary = reading
    ? "Reading…"
    : rowCount === undefined
      ? "No page loaded"
      : `${rowCount} ${rowCount === 1 ? "row" : "rows"} shown`;
  const [panel, setPanel] = useState<Panel>(null),
    [view, setView] = useState<"Data" | "Structure">("Data");
  const [cell, setCell] = useState<CellIndex>({ row: 0, col: 0 }),
    [form, setForm] = useState<EditFormState | null>(null);
  const [foreign, setForeign] = useState<{ row: string; keys: TableForeignKeyInfo[] } | null>(null),
    [following, setFollowing] = useState(false);
  const [localNote, setLocalNote] = useState("");
  const [inline, setInline] = useState<{ point: CellIndex; text: string; sqlNull: boolean } | null>(null);
  const [focusCell, setFocusCell] = useState<CellIndex | null>(null);
  const [deleteRow, setDeleteRow] = useState<string | null>(null);
  const beforeDelete = useRef(new Map<string, TableFieldEdit[]>());
  const selectedRows = useGridSelection();
  const activeNow = useRef(active);
  activeNow.current = active;
  const followGate = useRef(false),
    restoreGrid = useRef(false),
    root = useRef<HTMLElement>(null);
  const gridPageFocus = useRef(false);
  useEffect(() => {
    setInline(null);
    selectedRows.clear();
    setCell(old => (old.row === 0 ? old : { row: 0, col: old.col }));
    if (gridPageFocus.current) {
      gridPageFocus.current = false;
      const frame = requestAnimationFrame(() =>
        root.current?.querySelector<HTMLElement>('[role=gridcell][tabindex="0"]')?.focus({ preventScroll: true })
      );
      return () => cancelAnimationFrame(frame);
    }
  }, [page]);
  const selection = {
    row: Math.min(cell.row, Math.max(0, (page?.rows.length ?? 1) - 1)),
    col: Math.min(cell.col, Math.max(0, table.columns.length - 1)),
  };
  const row = page?.rows[selection.row],
    column = table.columns[selection.col],
    value = row?.values[selection.col];
  const selectedProposal=proposalCell(target,table,row,selection.col);
  const staged = changes.find(c => c.id === row?.rowId);
  const selectableIds = page?.rows.filter(item => item.hasEditIdentity).map(item => item.rowId) ?? [];
  const selectedIds = selectableIds.filter(id => selectedRows.selected.has(id));
  const deleteIds = (panel === "delete" && deleteRow ? selectableIds.filter(id => id === deleteRow)
    : selectedIds.length ? selectedIds : row?.hasEditIdentity ? [row.rowId] : [])
    .filter(id => changes.find(change => change.id === id)?.action !== "delete");
  const receipt = watch?.receipt;
  const savedCount = receipt?.affectedRows.reduce((total, count) => total + BigInt(count), 0n) ?? 0n;
  useEffect(() => {
    if (receipt?.state === "committed" || controller.archived) beforeDelete.current.clear();
  }, [receipt?.state, controller.archived]);
  const busy = working || reading || following;
  const columnsOrder = useGridColumnOrder(connectedGridSource(target, table.schema, table.name),
    table.columns.map(column => column.name), !active || !!inline);
  const readOnly = !!table.readOnlyReason || !table.keyColumns.length;
  const canStage =
    !!draft && !controller.draftRisk && !readOnly && !locked && !conflict && !busy && !controller.pageProblem;
  const risk =
    !controller.archived &&
    (!!changes.length ||
      controller.draftRisk ||
      pending ||
      lost ||
      working ||
      !!inline ||
      panel === "row" ||
      panel === "delete" ||
      panel === "review");
  const sessionState = pending
    ? watch?.missing
      ? "Outcome unknown"
      : "Applying"
    : receipt?.state === "commit_unknown"
      ? "Outcome unknown"
      : lost || controller.availability === "closed"
        ? "Session lost"
        : controller.availability === "unconfirmed"
          ? "Session status unknown"
          : controller.availability === "checking"
            ? "Checking session"
            : reading
              ? "Reading"
              : "Idle";
  const refreshedImport = useRef<string | undefined>(undefined);
  useEffect(() => {
    if (active && importRefresh && refreshedImport.current !== importRefresh && !busy && !locked && !risk && !panel && !conflict) {
      refreshedImport.current = importRefresh;
      controller.first();
    }
  }, [active, importRefresh, busy, locked, risk, panel, conflict, controller]);
  const callbacks = useRef({ onRisk, onSessionState });
  callbacks.current = { onRisk, onSessionState };
  useEffect(() => {
    callbacks.current.onRisk(risk);
  }, [risk, table.tabId]);
  useEffect(() => {
    callbacks.current.onSessionState?.(sessionState);
  }, [sessionState, table.tabId]);
  useEffect(() => {
    if (active && restoreGrid.current) {
      restoreGrid.current = false;
      const frame = requestAnimationFrame(() =>
        root.current?.querySelector<HTMLElement>('[role=gridcell][tabindex="0"]')?.focus({ preventScroll: true })
      );
      return () => cancelAnimationFrame(frame);
    }
  }, [active]);
  function close() {
    if (working) return;
    if (panel === "review") controller.clearReview();
    setPanel(null);
    setForm(null);
  }
  function edit(existing?: TableStagedChange) {
    if (!canStage || (!existing && !row?.hasEditIdentity)) return;
    const d = existing ?? staged;
    if (
      d?.action === "delete" ||
      ((d?.action ?? "update") === "update" && !table.canUpdate) ||
      (d?.action === "insert" && !table.canInsert)
    )
      return;
    setForm({
      kind: d?.action === "insert" ? "insert" : "update",
      id: d?.id ?? row!.rowId,
      original: d ? d.original : (row?.values ?? null),
      staged: d,
    });
    setPanel("row");
  }
  function insert() {
    if (canStage && table.canInsert) {
      setForm({ kind: "insert", id: crypto.randomUUID(), original: null });
      setPanel("row");
    }
  }
  function remove() {
    if (canStage && !inline && table.canDelete && deleteIds.length) {
      setDeleteRow(null);
      setPanel("delete");
    }
  }
  function rowActions(index: number) {
    const item = page?.rows[index];
    if (!item || !active || !table.canDelete || !canStage || inline || !item.hasEditIdentity ||
        changes.some(change => change.id === item.rowId && change.action === "delete")) return [];
    return [{ label: "Stage row deletion…", run: () => { setDeleteRow(item.rowId); setPanel("delete"); } }];
  }
  async function save(request: TableEditRequest) {
    if (await controller.stage(request)) {
      setPanel(null);
      setForm(null);
      setLocalNote("");
    }
  }
  async function stageDeletions() {
    const edits = deleteIds.map(rowId => ({ kind: "delete" as const, rowId }));
    const staged = edits.length === 1 ? await controller.stage(edits[0]) : await controller.stageMany(edits);
    if (!staged) return;
    for (const id of deleteIds) {
      const previous = changes.find(change => change.id === id && change.action === "update");
      if (previous) beforeDelete.current.set(id, previous.fields);
    }
    selectedRows.clear();
    setPanel(null);
  }
  async function discardChange(change: TableStagedChange) {
    const previous = beforeDelete.current.get(change.id);
    if (change.action === "delete" && previous && !conflict && !controller.localDiscard) {
      if (await controller.stage({ kind: "update", rowId: change.id, fields: previous })) {
        beforeDelete.current.delete(change.id);
      }
    } else if (await controller.discard(change.id)) {
      beforeDelete.current.delete(change.id);
    }
  }
  async function openReview() {
    if (active && !inline && !busy && !locked && !conflict && !controller.pageProblem && (await controller.prepare()))
      setPanel("review");
  }
  async function saveChanges() {
    if (!active || !canStage || inline) return;
    const next = await controller.prepare();
    if (next && activeNow.current) await controller.apply(next);
  }
  function canEditCell(point: CellIndex) {
    const current = page?.rows[point.row], field = table.columns[point.col];
    return !!(active && canStage && !inline && table.canUpdate && field?.updatable && current?.hasEditIdentity &&
      !changes.some(change => change.id === current.rowId && change.action === "delete"));
  }
  function editCell(point: CellIndex) {
    if (!canEditCell(point)) return;
    const current = page!.rows[point.row], field = table.columns[point.col];
    const draftRow = changes.find(change => change.id === current.rowId);
    const stagedField = draftRow?.fields.find(edit => edit.column === field.number);
    const input = stagedField ? stagedField.value : postgresInput(current.values[point.col]);
    setCell(point);
    setInline({ point, text: input ?? "", sqlNull: input === null });
  }
  function finishEdit(point: CellIndex) {
    setInline(null);
    setCell(point);
    setFocusCell({ ...point });
  }
  async function acceptEdit(direction?: GridEditDirection) {
    if (!inline || !canStage || !page || !draft) return;
    const { point, text, sqlNull } = inline;
    const current = page.rows[point.row], field = table.columns[point.col];
    const draftRow = changes.find(change => change.id === current.rowId);
    const before = postgresInput(current.values[point.col]);
    const next = sqlNull ? null : text;
    const oldFields = draftRow?.fields ?? [];
    const previousField = oldFields.find(edit => edit.column === field.number);
    if ((previousField ? previousField.value : before) !== next) {
      const fields = oldFields.filter(edit => edit.column !== field.number);
      if (next !== before) fields.push({ column: field.number, value: next });
      const changed = fields.length
        ? await controller.stage({ kind: "update", rowId: current.rowId, fields })
        : await controller.discard(current.rowId);
      if (!changed) return;
    }
    const moved = nextGridCell(columnsOrder.order, page.rows.length, { row: point.row, column: point.col }, direction, true);
    finishEdit({ row: moved.row, col: moved.column });
  }
  function cellEditor(point: CellIndex) {
    if (!inline || inline.point.row !== point.row || inline.point.col !== point.col) return null;
    const field = table.columns[point.col];
    return <div className="grid-inline-editor" onKeyDown={event => {
      if (event.altKey && event.key.toLowerCase() === "n" && field.nullable) {
        event.preventDefault();
        setInline({ ...inline, sqlNull: !inline.sqlNull });
        return;
      }
      gridEditKey(event, { cancel: () => { if (!working) finishEdit(point); }, accept: direction => void acceptEdit(direction) });
    }}>
      <GridValueInput label={"Edit " + field.name} nativeType={field.nativeType} value={inline.text}
        kind={field.enumOptions ? "enum" : undefined} options={field.enumOptions}
        onChange={text => setInline({ ...inline, text, sqlNull: false })} disabled={working} autoFocus/>
      {field.nullable && <label title="SQL NULL (Alt+N)">
        <input type="checkbox" checked={inline.sqlNull} disabled={working}
          onChange={event => setInline({ ...inline, sqlNull: event.target.checked })}/> NULL
      </label>}
      <button type="button" disabled={working} onClick={() => void acceptEdit()}>Stage</button>
    </div>;
  }
  async function follow(rowId: string, id: number) {
    if (followGate.current || locked || reading || controller.pageProblem) return;
    followGate.current = true;
    setFollowing(true);
    setPanel(null);
    setLocalNote("");
    restoreGrid.current = true;
    try {
      await onFollow(rowId, id);
    } catch (error) {
      setLocalNote(tableError(error));
      restoreGrid.current = false;
    } finally {
      followGate.current = false;
      setFollowing(false);
    }
  }
  function chooseForeign(rowId: string, keys: TableForeignKeyInfo[]) {
    if (keys.length === 1) {
      void follow(rowId, keys[0].id);
      return;
    }
    setForeign({ row: rowId, keys });
    setPanel("foreign");
  }
  const guarded = changes.find(d => d.id === receipt?.changeId);
  const banner =
    receipt?.state === "commit_unknown"
      ? controller.archived
        ? "Checked batch archived · Original commit outcome unknown"
        : "Commit outcome unknown. Verify on a fresh session before considering any new change."
      : pending
        ? watch?.missing
          ? "Apply acknowledgement unavailable. Check the original review’s receipt."
          : "Applying the reviewed transaction…"
        : conflict
          ? "A change did not affect the expected row. PostgreSQL rolled back the group. Your edits remain staged."
          : receipt?.state === "committed"
            ? "Saved " + savedCount.toString() + (savedCount === 1n ? " row." : " rows.")
            : receipt?.state === "aborted"
              ? "Transaction aborted. The Data session was retired."
              : receipt?.state === "rolled_back"
                ? "Changes rolled back. The drafts remain staged."
                : receipt?.state === "rejected"
                  ? "Changes rejected before completion."
                  : null;
  const query = controller.navigation.query;

  const gridQuery = useGridQuery({
    columns: table.columns.map(column => ({ ...column, kind: column.enumOptions ? "enum" : undefined, options: column.enumOptions,
      contains: /^(?:text|character(?: varying)?(?:\(\d+\))?)$/.test(column.nativeType),
      between: column.comparable && /^(integer|decimal|date|time|datetime)$/.test(gridValueKind(column.nativeType)),
    })),
    keyColumns: table.keyColumns, query, active: active && view === "Data",
    disabled: !!inline || busy || locked, submit: next => controller.first(next),
  });
  const notice = localNote || problem;
  return (
    <section
      ref={root}
      className="td-workspace"
      aria-label={table.schema + "." + table.name + " Data workspace"}
      onKeyDown={e => {
        if (!panel && !gridQuery.dialog && e.altKey && (e.code === "KeyR" || e.key.toLowerCase() === "r")) {
          e.preventDefault();
          void openReview();
        }
      }}
    >
      <div className="td-target">
        <span className="td-env">{target.environment}</span>
        <Icon name="database" />
        <strong>{target.database}</strong>
        <span>/</span>
        <span>{table.schema}</span>
        <span className="td-role">
          <Icon name="session" />
          {table.role}
        </span>
      </div>
      <div className="td-heading">
        <Icon name="table" />
        <h2>{table.name}</h2>
        <div
          role="tablist"
          aria-label="Table view"
          onKeyDown={e => {
            if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(e.key)) return;
            e.preventDefault();
            const next =
              e.key === "Home" ? "Data" : e.key === "End" ? "Structure" : view === "Data" ? "Structure" : "Data";
            setView(next);
            e.currentTarget.querySelector<HTMLButtonElement>('[data-view="' + next + '"]')?.focus();
          }}
        >
          {(["Data", "Structure"] as const).map(v => (
            <button
              role="tab"
              aria-selected={view === v}
              key={v}
              data-view={v}
              tabIndex={view === v ? 0 : -1}
              onClick={() => setView(v)}
            >
              {v}
            </button>
          ))}
        </div>
        {table.kind==="table" && <button className="td-back" disabled={!active} onClick={onDesigner}>Open table designer</button>}
        {onBack && (
          <button className="td-back" onClick={onBack}>
            Back to source table
          </button>
        )}
      </div>
      {view === "Structure" ? (
        <div className="td-structure" role="tabpanel" aria-label="Structure">
          <table>
            <thead>
              <tr>
                <th>Column</th>
                <th>PostgreSQL type</th>
                <th>Properties</th>
              </tr>
            </thead>
            <tbody>
              {table.columns.map(c => (
                <tr key={c.number}>
                  <td>{c.name}</td>
                  <td>{c.nativeType}</td>
                  <td>
                    {[
                      table.keyColumns.includes(c.number) ? "Reliable key" : "",
                      c.nullable ? "Nullable" : "Required",
                      c.hasDefault ? "Database default" : "",
                      c.generated ? "Generated" : "",
                      c.identity ? "Identity" : "",
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : (
        <>
          {readOnly && (
            <div className="td-notice" role="status">
              <Icon name="lock" />
              <span>
                <strong>Read-only</strong> · {table.readOnlyReason || "No reliable row identity."}
              </span>
            </div>
          )}
          {banner && (
            <div className={"td-notice " + (receipt?.state === "committed" ? "" : "td-warning")} role="status">
              <Icon name={receipt?.state === "committed" ? "check" : "warning"} />
              <div>
                <strong>{banner}</strong>
                {receipt?.message && (receipt.state !== "committed" || !receipt.auditRecorded) && <small>{receipt.message}</small>}
                {receipt?.sqlstate && <small>SQLSTATE {receipt.sqlstate}</small>}
              </div>
              {pending && (
                <button disabled={working} onClick={() => void controller.reconcile()}>
                  Check apply status
                </button>
              )}
              {conflict && guarded && !locked && (
                <button onClick={() => setPanel("conflict")}>Resolve conflict</button>
              )}
              {receipt?.state === "commit_unknown" && !controller.archived && (
                <button
                  disabled={working}
                  onClick={async () => {
                    if (await controller.verify()) setPanel("verify");
                  }}
                >
                  Verify on fresh session
                </button>
              )}
            </div>
          )}
          {controller.journal.map(entry => (
            <div className="td-notice" key={entry.id} role="status">
              <Icon name="info" />
              <div>
                <strong>Activity recording pending</strong>
                <small>
                  {entry.state.replaceAll("_", " ")} · Review {entry.id}
                </small>
                {entry.message && <small>{entry.message}</small>}
              </div>
              <button disabled={entry.checking} onClick={() => void controller.checkJournal(entry.id)}>
                {entry.checking ? "Checking activity…" : "Check activity status"}
              </button>
            </div>
          ))}
          {(controller.availability !== "available" || receipt?.state === "aborted" || controller.archived) && (
            <div className="td-notice td-warning" role="status">
              <Icon name="session" />
              <div>
                <strong>
                  {controller.availability === "unconfirmed"
                    ? "Data session status unconfirmed"
                    : controller.availability === "checking"
                      ? "Checking Data session…"
                      : "Data session closed"}
                </strong>
                {!!changes.length && !controller.archived && <small>Staged changes remain in this tab.</small>}
                {page && <small>Showing the last page received.</small>}
              </div>
              {controller.availability === "unconfirmed" && (
                <button onClick={() => void controller.checkAvailability()}>Check session status</button>
              )}
              {onReopen && controller.availability !== "checking" && (
                <button onClick={onReopen}>Reopen Data tab</button>
              )}
            </div>
          )}
          {notice && (
            <div className="td-notice td-warning" role="status">
              <Icon name="info" />
              <span>{notice}</span>
              {(!draft || controller.draftRisk) && (!locked || controller.localDiscard) && (
                <button onClick={() => void controller.syncDraft()}>Reload draft</button>
              )}
              {controller.pageProblem && !locked && (
                <button onClick={() => controller.first()}>Reload first page</button>
              )}
            </div>
          )}
          {controller.cancelNote && (
            <p className="td-status" role="status">
              {controller.cancelNote}
            </p>
          )}
          <div className="td-toolbar">
            <div>
              <button aria-label="Filter" disabled={!!inline || busy || locked} onClick={() => gridQuery.open("filter")}>
                <Icon name="sliders" />
                Filter{query.filters.length ? " · " + query.filters.length : ""}
              </button>
              <button
                aria-label="Sort"
                disabled={!!inline || busy || locked || !table.columns.some(c => c.comparable)}
                onClick={() => gridQuery.open("sort")}
              >
                <Icon name="format" />
                Sort
              </button>
              {(reading || pending) && (
                <button disabled={controller.cancelling} onClick={() => void controller.cancel()}>
                  <Icon name="stop" />
                  Cancel
                </button>
              )}
            </div>
            <div>
              {revealInExplorer && <button onClick={revealInExplorer}><Icon name="search"/>Reveal in Explorer</button>}
              <button disabled={!!inline || !canStage || !table.canInsert} onClick={insert}>
                <Icon name="plus" />
                Insert row
              </button>
              <button
                disabled={!!inline || !canStage || !table.canUpdate || !row?.hasEditIdentity || staged?.action === "delete"}
                onClick={() => edit()}
              >
                <Icon name="edit" />
                Edit row
              </button>
              <button
                disabled={!canStage || !!inline || !table.canDelete || !deleteIds.length}
                onClick={remove}
              >
                <Icon name="stop" />
                {selectedIds.length ? "Delete selected (" + deleteIds.length + ")" : "Delete row"}
              </button>
              {!!selectedIds.length && <span role="status">{selectedIds.length} selected</span>}
              {table.kind === "table" && <button disabled={!active || !!target.environmentLaunched}
                title={target.environmentLaunched ? "Requires a saved PostgreSQL profile" : undefined}
                onClick={onAi}><Icon name="schema"/>Configure one turn</button>}
              {!target.environmentLaunched && target.environment==="Staging" && table.kind==="table" && <button
                disabled={!active || busy || locked || !!staged || controller.pageProblem || !selectedProposal}
                title="Select a non-nullable text cell in a table with a bigint primary key"
                onClick={()=>{if(selectedProposal)onProposal(selectedProposal);}}>Allow a row change proposal…</button>}
              <button id={"table-builder-"+table.tabId} disabled={!active || busy || locked} onClick={onBuilder}>
                <Icon name="schema" />Query builder
              </button>
              <button id={"table-import-"+table.tabId} aria-label="Import…" disabled={!active || busy || locked || table.kind!=="table"}
                onClick={onImport}><Icon name="folder"/>Import…</button>
              <button id={"table-transfer-"+table.tabId} disabled={!active || busy || locked || table.kind !== "table"}
                onClick={onTransfer}><Icon name="activity"/>Transfer to MySQL…</button>
              <button id={"table-compare-"+table.tabId} disabled={!active || busy || locked || risk || !draft || table.kind !== "table" || table.schema !== "public" || table.name !== "customers"}
                onClick={onCompare}><Icon name="table"/>Compare with MySQL…</button>
              <button id={"table-export-"+table.tabId} className="td-export" aria-label="Export…" disabled={!active || busy || locked || controller.pageProblem || !page}
                onClick={() => onExport({ target, table, query:structuredClone(query) })}><Icon name="export"/>Export…</button>
            </div>
          </div>
          {gridQuery.chips}
          <TableGrid
            table={table}
            page={page}
            drafts={changes}
            cell={selection}
            onCell={setCell}
            active={active}
            editable={canStage}
            canEdit={canEditCell}
            interactions={{ order: columnsOrder, query: gridQuery, revision: page, active: active && !busy && !inline && !locked,
              copy: ({row, column}) => {
                const item = page?.rows[row];
                if (!item) return null;
                const edit = changes.find(change => change.id === item.rowId)?.fields.find(field => field.column === table.columns[column].number);
                return edit ? edit.value ?? "SQL NULL" : postgresInput(item.values[column]) ?? "SQL NULL";
              },
              cellActions: ({row, column}) => gridQuery.filterCell(table.columns[column].number, page?.rows[row]?.values[column]),
              rowActions }}
            follows={!locked && !busy && !controller.pageProblem}
            onEdit={editCell}
            inlineEditor={cellEditor}
            focusCell={focusCell}
            selection={table.keyColumns.length ? {
              keys: selectedRows.selected,
              rowKey: index => page?.rows[index]?.hasEditIdentity ? page.rows[index].rowId : null,
              toggle: (key, range) => { if (!inline && !busy) selectedRows.toggle(key, selectableIds, range); },
              togglePage: () => { if (!inline && !busy) selectedRows.togglePage(selectableIds); },
            } : undefined}
            onInspect={point => { setCell(point); setPanel("inspect"); }}
            onDelete={remove}
            onInsert={insert}
            onForeign={chooseForeign}
            onPage={forward => {
              if (inline || busy || locked || (forward ? !page?.nextCursor : !controller.navigation.previous.length)) return;
              gridPageFocus.current = true;
              if (forward) controller.next();
              else controller.previous();
            }}
          />
          <div className="td-pager">
            <span>
              <Icon name={table.keyColumns.length ? "key" : "lock"} />
              {table.keyColumns.length
                ? "Reliable key · " +
                  table.keyColumns.map(n => table.columns.find(c => c.number === n)?.name).join(", ")
                : "No reliable row key"}
            </span>
            <span className="td-cursor">
              {table.keyColumns.length
                ? "Keyset pagination"
                : <BestEffortPaging/>}
              {!table.keyColumns.length && page?.hasMore && !page.nextCursor && " · Browse limit reached"}
            </span>
            <div>
              <button disabled={!value} onClick={() => setPanel("inspect")}>
                Inspect value
              </button>
              <span role="status" aria-label={pageSummary}>
                {pageSummary}
              </span>
              <button
                disabled={!!inline || busy || locked || !controller.navigation.previous.length}
                aria-label="Previous page"
                onClick={controller.previous}
              >
                ‹
              </button>
              <button disabled={!!inline || busy || locked || !page?.nextCursor} aria-label="Next page" onClick={controller.next}>
                ›
              </button>
            </div>
          </div>
          {(!readOnly || !!changes.length) && (
            <section className="td-staged" aria-label="Staged changes">
              <header>
                <h3>Staged changes</h3>
                <span className="td-count">{controller.archived ? 0 : changes.length}</span>
                <button
                  disabled={!canStage || !!inline || !changes.length}
                  aria-keyshortcuts="Alt+R"
                  onClick={() => void openReview()}
                >
                  Review changes <Icon name="chevron" />
                </button>
                <button className="td-primary" disabled={!canStage || !!inline || !changes.length}
                  onClick={() => void saveChanges()}>
                  Save {changes.length} {changes.length === 1 ? "row" : "rows"}
                </button>
              </header>
              {controller.archived || !changes.length ? (
                <p className="td-empty">No staged changes.</p>
              ) : (
                changes.map(d => (
                  <div className="td-draft" key={d.id}>
                    <strong>{actionNames[d.action]}</strong>
                    <span>{identityLabel(table, d.original, d.fields)}</span>
                    <span>{changeSummary(table, d)}</span>
                    <div>
                      {d.action !== "delete" && (
                        <button
                          disabled={!canStage}
                          aria-label={"Edit staged " + d.action + " " + identityLabel(table, d.original, d.fields)}
                          onClick={() => edit(d)}
                        >
                          Edit
                        </button>
                      )}
                      <button
                        disabled={
                          busy || controller.draftRisk || (controller.localDiscard ? false : locked || !!conflict)
                        }
                        aria-label={"Discard staged " + d.action + " " + identityLabel(table, d.original, d.fields)}
                        onClick={() => void discardChange(d)}
                      >
                        {d.action === "delete" ? "Undo deletion" : "Discard"}
                      </button>
                    </div>
                  </div>
                ))
              )}
            </section>
          )}
        </>
      )}
      {gridQuery.dialog}
      {active && panel === "row" && form && (
        <RowForm table={table} form={form} busy={working} problem={problem} save={save} close={close} />
      )}
      {active && panel === "delete" && !!deleteIds.length && (
        <TableDialog
          compact
          title={deleteIds.length === 1 ? "Stage row deletion?" : "Stage " + deleteIds.length + " row deletions?"}
          subtitle={table.schema + "." + table.name + (deleteRow ? " · " + identityLabel(table, page?.rows.find(item => item.rowId === deleteRow)?.values ?? null)
            : !selectedIds.length && row ? " · " + identityLabel(table, row.values) : "")}
          close={close}
          footer={
            <>
              <button disabled={working} onClick={close}>
                Cancel
              </button>
              <button
                disabled={working}
                onClick={() => void stageDeletions()}
              >
                Stage deletion
              </button>
            </>
          }
        >
          <p>The deletion takes effect when you save the staged changes.</p>
          {problem && <p role="alert">{problem}</p>}
        </TableDialog>
      )}
      {active && panel === "review" && review && draft && !locked && !controller.draftRisk && (
        <ReviewDialog
          target={target}
          table={table}
          draft={draft}
          review={review}
          close={close}
          apply={() => {
            setPanel(null);
            void controller.apply();
          }}
        />
      )}
      {active && panel === "conflict" && receipt && guarded && (
        <ConflictDialog
          target={target}
          table={table}
          change={guarded}
          receipt={receipt}
          busy={working}
          problem={problem}
          close={close}
          rebase={async () => {
            if (await controller.rebase()) {
              setPanel(null);
              setLocalNote("Draft rebased. Review again before applying.");
            }
          }}
          discard={async () => {
            if (await controller.discard(guarded.id)) {
              setPanel(null);
              setLocalNote("Conflicting draft discarded.");
            }
          }}
        />
      )}
      {active && panel === "verify" && controller.verification && (
        <VerificationDialog
          table={table}
          target={target}
          verification={controller.verification}
          changes={changes}
          close={close}
          archive={() => {
            controller.archive();
            setPanel(null);
          }}
        />
      )}
      {active && panel === "inspect" && value && column && (
        <TableDialog
          compact
          title="Inspect value"
          subtitle={column.name + " · " + column.nativeType}
          close={close}
          footer={<button onClick={close}>Close</button>}
        >
          <pre tabIndex={0} aria-label="Exact value" className="td-code">
            {valueLabel(value, true)}
          </pre>
          {(value.kind === "bytes" || value.kind === "native_binary") && (
            <p>{value.value.length} bytes · hexadecimal</p>
          )}
        </TableDialog>
      )}
      {active && panel === "foreign" && foreign && (
        <TableDialog
          compact
          title="Choose relationship"
          subtitle={table.schema + "." + table.name}
          close={close}
          footer={<button onClick={close}>Cancel</button>}
        >
          {foreign.keys.map(f => (
            <button className="td-fk-option" key={f.id} onClick={() => void follow(foreign.row, f.id)}>
              {f.name} → {f.targetSchema}.{f.targetTable}
            </button>
          ))}
        </TableDialog>
      )}
    </section>
  );
}
