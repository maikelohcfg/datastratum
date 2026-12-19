import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type {
  TableDataInfo,
  TableDataPage,
  TableDataRow,
  TableEditRequest,
  TableFieldEdit,
  TableForeignKeyInfo,
  TableQuery,
  TableStagedChange,
} from "../../../packages/contracts/src/index";
import { useOnScreen, type Target } from "./native";
import { proposalCell, type ProposalCell } from "./mcp-change-native";
import { Icon } from "./icons";
import type { ExportSource } from "./export-formats";
import { useTableController } from "./table-controller";
import { BestEffortPaging, useGridQuery } from "./grid-query-form";
import { connectedGridSource, rememberTablePageSize, tablePageSizes, useGridColumnOrder } from "./grid-column-order";
import { gridValueKind, useGridSelection } from "./grid-edit-controls";
import { TableCellEditor, TableDataPager } from "./table-data-controls";
import { RowForm, TableDialog, type EditFormState } from "./table-forms";
import { TableGrid, type CellIndex } from "./table-grid";
import { ConflictDialog, ReviewDialog, VerificationDialog } from "./table-review";
import { identityLabel, postgresInput, safeText, tableError, valueLabel } from "./table-values";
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
type Panel = "row" | "delete" | "discard" | "review" | "conflict" | "verify" | "inspect" | "foreign" | null;
type InlineEdit = {
  point: CellIndex;
  capture: { page: TableDataPage; row: TableDataRow; field: TableDataInfo["columns"][number]; version: number };
  text: string;
  sqlNull: boolean;
};

export function TableWorkspace(props: Props) {
  return (
    <TableDocument
      key={JSON.stringify([props.target.connectionId, props.target.sessionId, props.target.connectionRevision, props.table.tabId])}
      {...props}
    />
  );
}

function TableDocument({
  target,
  table,
  initialQuery,
  importRefresh,
  active: documentActive,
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
  const active = useOnScreen() && documentActive;
  const controller = useTableController(table, target, initialQuery);
  const { draft, page, watch, review, problem, reading, working, pending, lost, conflict, locked } = controller;
  const changes = draft?.changes ?? [];
  const [panel, setPanel] = useState<Panel>(null),
    [view, setView] = useState<"Data" | "Structure">("Data");
  const [cell, setCell] = useState<CellIndex>({ row: 0, col: 0 }),
    [form, setForm] = useState<EditFormState | null>(null);
  const [foreign, setForeign] = useState<{ row: string; keys: TableForeignKeyInfo[] } | null>(null),
    [following, setFollowing] = useState(false);
  const [localNote, setLocalNote] = useState("");
  const [inline, setInline] = useState<InlineEdit | null>(null);
  const [focusCell, setFocusCell] = useState<CellIndex | null>(null);
  const [deleteRow, setDeleteRow] = useState<string | null>(null);
  const beforeDelete = useRef(new Map<string, TableFieldEdit[]>());
  const selectedRows = useGridSelection();
  const dataVisible = active && view === "Data";
  const visibility = useRef({ active: dataVisible, epoch: 0 });
  if (visibility.current.active !== dataVisible)
    visibility.current = { active: dataVisible, epoch: visibility.current.epoch + 1 };
  const inlineNow = useRef(inline);
  inlineNow.current = inline;
  const followGate = useRef(false),
    restoreGrid = useRef(false),
    root = useRef<HTMLElement>(null);
  const gridPageFocus = useRef(false);
  const retainSelection = useRef<{ focused: string | null; checked: Set<string> } | null>(null);
  const keyIndices = table.keyColumns.map(number => table.columns.findIndex(field => field.number === number)).filter(i => i >= 0);
  function selectionKey(item: TableDataRow | undefined) {
    return item?.hasEditIdentity && keyIndices.length ? JSON.stringify(keyIndices.map(i => item.values[i])) : null;
  }
  useEffect(() => {
    selectedRows.clear();
    const keep = retainSelection.current;
    retainSelection.current = null;
    const focused = keep?.focused ? page?.rows.findIndex(item => selectionKey(item) === keep.focused) ?? -1 : -1;
    setCell(old => ({ row: Math.max(focused, 0), col: old.col }));
    if (focused > 0 && dataVisible) setFocusCell({ row: focused, col: cell.col });
    if (keep?.checked.size && page) {
      const retained = page.rows.filter(item => {
        const key = selectionKey(item);
        return key !== null && keep.checked.has(key);
      }).map(item => item.rowId);
      selectedRows.togglePage(retained);
    }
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
  const gridSource = connectedGridSource(target, table.schema, table.name);
  const columnsOrder = useGridColumnOrder(gridSource, table.columns.map(column => column.name), !dataVisible || !!inline, keyIndices);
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
      panel === "review" ||
      panel === "discard");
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
  // Report risk before paint so window close protection never misses unfinished work.
  useLayoutEffect(() => {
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
    if (!dataVisible || inline || !canStage || (!existing && !row?.hasEditIdentity)) return;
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
    if (dataVisible && !inline && canStage && table.canInsert) {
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
    const shown = visibility.current;
    const reviewHere = () => visibility.current === shown;
    if (await controller.stage(request, request.kind === "insert" ? reviewHere : undefined) && reviewHere()) {
      setPanel(request.kind === "insert" ? "review" : null);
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
    if (!dataVisible || inline || busy || locked || conflict || controller.pageProblem) return;
    const shown = visibility.current;
    if (await controller.prepare() && visibility.current === shown) setPanel("review");
  }
  function canEditCell(point: CellIndex) {
    const current = page?.rows[point.row], field = table.columns[point.col];
    return !!(dataVisible && canStage && !panel && !inline && !changes.length &&
      table.canUpdate && field?.updatable && current?.hasEditIdentity);
  }
  function editCell(point: CellIndex) {
    if (!canEditCell(point) || !page || !draft) return;
    const current = page.rows[point.row], field = table.columns[point.col];
    const input = postgresInput(current.values[point.col]);
    setCell(point);
    setInline({ point, capture: { page, row: current, field, version: draft.version },
      text: input ?? "", sqlNull: input === null });
  }
  function finishEdit(point: CellIndex) {
    inlineNow.current = null;
    setInline(null);
    setCell(point);
    setFocusCell({ ...point });
  }
  const nextValue = inline?.sqlNull ? null : inline?.text;
  const canSaveCell = !!(inline && canStage && dataVisible && page === inline.capture.page &&
    (!changes.length || controller.ownsCellDraft(inline.capture)) &&
    nextValue !== postgresInput(inline.capture.row.values[inline.point.col]));
  async function acceptEdit() {
    if (!inline || !canSaveCell || panel || nextValue === undefined || !document.hasFocus()) return;
    const shown = visibility.current;
    const current = () => visibility.current === shown && inlineNow.current === inline && document.hasFocus();
    const result = await controller.saveCell(inline.capture, nextValue, current, () => finishEdit(inline.point));
    if (result === "review" && current()) setPanel("review");
  }
  async function cancelEdit() {
    if (!inline || working) return;
    if (controller.ownsCellDraft(inline.capture) && !await controller.discardCell(inline.capture)) return;
    finishEdit(inline.point);
  }
  async function changePageSize(size: number) {
    if (!dataVisible || inline || busy || locked || !tablePageSizes.includes(size) || size === query.limit) return;
    const keep = {
      focused: selectionKey(row),
      checked: new Set(page?.rows.flatMap(item => {
        const key = selectionKey(item);
        return key !== null && selectedRows.selected.has(item.rowId) ? [key] : [];
      })),
    };
    retainSelection.current = keep;
    if (await controller.first({ ...query, limit: size })) rememberTablePageSize(gridSource, size);
    else if (retainSelection.current === keep) retainSelection.current = null;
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
  const keyLabel = table.columns.find(column => column.number === table.keyColumns[0])?.name;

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
        if (!dataVisible || e.nativeEvent.isComposing) return;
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
        <h2>{safeText(table.name)}</h2>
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
          {notice && (!inline || controller.draftRisk || controller.pageProblem) && (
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
              {(reading && !controller.counting || pending) && (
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
              {!!changes.length && !controller.archived && !inline && <>
                <button disabled={!canStage} aria-keyshortcuts="Alt+R" onClick={() => void openReview()}>
                  Review changes
                </button>
                {changes.length === 1 && !staged && changes[0].action !== "delete" &&
                  <button disabled={!canStage} onClick={() => edit(changes[0])}>Edit draft</button>}
                {staged?.action === "delete" && <button disabled={busy || controller.draftRisk || !controller.localDiscard && (locked || !!conflict)}
                  onClick={() => void discardChange(staged)}>Undo deletion</button>}
                <button disabled={busy || controller.draftRisk || !controller.localDiscard && (locked || !!conflict)}
                  onClick={() => setPanel("discard")}>Discard {changes.length === 1 ? "draft" : "drafts"}</button>
              </>}
              {table.kind === "table" && <button disabled={!active || !!target.environmentLaunched}
                title={target.environmentLaunched ? "Requires a saved PostgreSQL profile" : undefined}
                onClick={onAi}><Icon name="schema"/>Configure one turn</button>}
              {!target.environmentLaunched && target.environment==="Staging" && table.kind==="table" && <button
                disabled={!active || busy || locked || !!inline || !!staged || controller.pageProblem || !selectedProposal}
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
            editing={inline?.point}
            table={table}
            page={page}
            drafts={changes}
            cell={selection}
            onCell={point => { if (!inline) setCell(point); }}
            active={active}
            editable={canStage && !inline}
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
            follows={!inline && !locked && !busy && !controller.pageProblem}
            onEdit={editCell}
            focusCell={focusCell}
            selection={table.keyColumns.length ? {
              keys: selectedRows.selected,
              rowKey: index => page?.rows[index]?.hasEditIdentity ? page.rows[index].rowId : null,
              toggle: (key, range) => { if (!inline && !busy) selectedRows.toggle(key, selectableIds, range); },
              togglePage: () => { if (!inline && !busy) selectedRows.togglePage(selectableIds); },
            } : undefined}
            onInspect={point => { if (!inline) { setCell(point); setPanel("inspect"); } }}
            onDelete={remove}
            onInsert={insert}
            onForeign={chooseForeign}
            onPage={forward => {
              if (inline || busy || locked || (forward ? !page?.nextCursor : !controller.canPrevious)) return;
              gridPageFocus.current = true;
              if (forward) controller.next();
              else controller.previous();
            }}
          />
          {dataVisible && inline && <TableCellEditor field={inline.capture.field.name}
            rowLabel={identityLabel(table, inline.capture.row.values)}
            nativeType={inline.capture.field.nativeType} options={inline.capture.field.enumOptions}
            kind={inline.capture.field.enumOptions ? "enum" : undefined}
            value={inline.text} onChange={text => setInline({ ...inline, text, sqlNull: false })}
            onSave={() => void acceptEdit()} onCancel={() => void cancelEdit()}
            canSave={canSaveCell} saveLabel={target.environment === "Production" ? "Review cell change" : "Save cell"}
            busy={working} isNull={inline.sqlNull}
            onNullChange={inline.capture.field.nullable ? sqlNull => setInline({ ...inline, sqlNull }) : undefined}
            error={page === inline.capture.page ? problem : "The page changed. Reopen the cell before saving."}/>}
          <TableDataPager page={controller.navigation.number} rowCount={page?.rows.length ?? 0}
            pageSize={query.limit} onPageSize={size => void changePageSize(size)}
            rowStart={controller.navigation.start} total={controller.total} count={controller.countRows}
            counting={controller.counting} cancelCount={()=>void controller.cancel()}
            navigationProblem={controller.navigationProblem}
            first={controller.firstPage} seek={table.keyColumns.length ? controller.seek : undefined} seekLimit={controller.seekLimit}
            previous={controller.previous} next={controller.next}
            canPrevious={controller.canPrevious} canNext={!!page?.nextCursor}
            last={controller.canLast ? controller.last : undefined} fromEnd={controller.navigation.fromEnd}
            estimate={controller.estimate} slow={controller.slow}
            goToKey={keyLabel ? { label: keyLabel, go: controller.goToKey } : undefined}
            disabled={!dataVisible || !!inline || busy || locked}>
            <div className="td-paging-context">
              {page?.paging === "row_id" && <span title={"This table has no key. Rows are ordered by their physical location (ctid). "
                + "A row that is updated between pages can repeat or be missed."}>Ordered by row location</span>}
              {!table.keyColumns.length && page?.paging !== "row_id" && <BestEffortPaging/>}
              <button disabled={!value || !!inline} onClick={() => setPanel("inspect")}>Inspect value</button>
            </div>
          </TableDataPager>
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
          subtitle={safeText(table.schema) + "." + safeText(table.name) + (deleteRow ? " · " + identityLabel(table, page?.rows.find(item => item.rowId === deleteRow)?.values ?? null)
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
          <p>Confirm the deletion in Review changes before applying it.</p>
          {problem && <p role="alert">{problem}</p>}
        </TableDialog>
      )}
      {dataVisible && panel === "discard" && !!changes.length && (
        <TableDialog compact title={changes.length === 1 ? "Discard draft?" : "Discard drafts?"}
          subtitle={safeText(table.schema) + "." + safeText(table.name)} close={close}
          footer={<>
            <button disabled={working} onClick={close}>Cancel</button>
            <button disabled={working} onClick={async () => {
              if (await controller.discard(null)) {
                beforeDelete.current.clear();
                setPanel(null);
              }
            }}>Discard {changes.length === 1 ? "draft" : "drafts"}</button>
          </>}>
          <p>{changes.length === 1 ? "Remove the prepared change from this table." : "Remove all prepared changes from this table."}</p>
          {problem && <p role="alert">{problem}</p>}
        </TableDialog>
      )}
      {dataVisible && panel === "review" && review && draft && !locked && !controller.draftRisk && (
        <ReviewDialog
          target={target}
          table={table}
          draft={draft}
          review={review}
          close={close}
          apply={() => {
            void controller.apply(review,
              () => visibility.current.active && (!inline || controller.ownsCellDraft(inline.capture) && inlineNow.current === inline),
              () => {
                setPanel(null);
                if (inline) finishEdit(inline.point);
              });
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
          subtitle={safeText(table.schema) + "." + safeText(table.name)}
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
