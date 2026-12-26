import { useLayoutEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, KeyboardEvent, ReactNode } from "react";
import type {
  TableDataInfo,
  TableDataPage,
  TableForeignKeyInfo,
  TableStagedChange,
} from "../../../packages/contracts/src/index";
import { GridHeaderName, TableGridTools } from "./table-grid-tools";
import { Icon } from "./icons";
import { GridMore, isMenuKey, useGridActions, type GridAction } from "./grid-actions";
import { GridColumnState, gridAriaSort } from "./grid-query-form";
import type { GridInteractions } from "./table-row-grid";
import { GridRowCheckbox, type GridRowSelection } from "./grid-edit-controls";
import { textLabel, valueLabel } from "./table-values";

export type CellIndex = { row: number; col: number };
const gutter = 56, header = 46;
const at = (left: number, width: number): CSSProperties => ({ left, width });
const bounded = (v: number, max: number) => Math.max(0, Math.min(v, max));

type GridProps = {
  table: TableDataInfo;
  page: TableDataPage | null;
  drafts: TableStagedChange[];
  cell: CellIndex;
  onCell: (cell: CellIndex) => void;
  onEdit: (point: CellIndex) => void;
  onInspect: (point: CellIndex) => void;
  onDelete: () => void;
  onInsert: () => void;
  onForeign: (row: string, keys: TableForeignKeyInfo[]) => void;
  onPage: (forward: boolean) => void;
  editable: boolean;
  canEdit: (point: CellIndex) => boolean;
  interactions: GridInteractions;
  follows: boolean;
  active: boolean;
  selection?: GridRowSelection;
  inlineEditor?: (point: CellIndex) => ReactNode;
  editing?: CellIndex;
  focusCell?: CellIndex | null;
};
export function TableGrid({
  table,
  page,
  drafts,
  cell,
  onCell,
  onEdit,
  onInspect,
  onDelete,
  onInsert,
  onForeign,
  onPage,
  editable,
  canEdit,
  interactions,
  follows,
  active,
  selection,
  inlineEditor,
  editing,
  focusCell,
}: GridProps) {
  const {order: columnOrder, query, revision, active: actionsActive, copy, cellActions, rowActions} = interactions;
  const order = columnOrder.order;
  const rowHeight = columnOrder.compact ? 28 : 36;
  const [jumpTo, setJumpTo] = useState<number | null>(null);
  const menu = useGridActions<
    { kind: "column"; col: number } | { kind: "row"; row: number } | { kind: "cell"; row: number; col: number }
  >(actionsActive, revision);
  const box = useRef<HTMLDivElement>(null);
  const [viewport, setViewport] = useState({ x: 0, y: 0, width: 750, height: 280 });
  const wantsFocus = useRef<CellIndex | null>(null);
  function measure() {
    const node = box.current;
    if (!node || !node.clientWidth) return;
    const next = { x: node.scrollLeft, y: node.scrollTop, width: node.clientWidth, height: node.clientHeight };
    setViewport(prev =>
      Object.keys(next).every(k => next[k as keyof typeof next] === prev[k as keyof typeof next]) ? prev : next
    );
  }
  useLayoutEffect(() => {
    const node = box.current;
    if (!node) return;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    measure();
    return () => observer.disconnect();
  }, []);
  useLayoutEffect(() => {
    if (active) measure();
  }, [active]);
  useLayoutEffect(() => {
    if (box.current) {
      box.current.scrollTop = 0;
      measure();
    }
  }, [page]);
  const geometry = useMemo(() => {
    let left = gutter;
    const ranges = order.map((i, position) => {
      const width = columnOrder.width(i);
      const range = { left, width, i, position };
      left += width;
      return range;
    });
    return {ranges, width: Math.max(left, viewport.width)};
  }, [columnOrder, order, viewport.width]);
  function pinned(i: number) {
    const left = columnOrder.left(i);
    return left !== undefined && left + columnOrder.width(i) < viewport.width - 90;
  }
  function cellStyle(i: number, left: number, width: number): CSSProperties {
    return pinned(i) ? {left: left + viewport.x, width, zIndex: 1} : at(left, width);
  }
  const rows = page?.rows ?? [];
  const from = Math.max(0, Math.floor((viewport.y - header) / rowHeight) - 2);
  const until = Math.min(rows.length, Math.ceil((viewport.y + viewport.height) / rowHeight) + 3);
  const visibleCols = geometry.ranges.filter(
    c => pinned(c.i) || c.left + c.width >= viewport.x - 200 && c.left <= viewport.x + viewport.width + 200
  );
  const staged = useMemo(() => new Map(drafts.map(d => [d.id, d])), [drafts]);
  const pageKeys = selection ? rows.map((_, r) => selection.rowKey(r)).filter(key => key !== null) : [];
  const selectedCount = pageKeys.filter(key => selection?.keys.has(key)).length;
  function move(row: number, col: number) {
    if (!box.current || !rows.length || !table.columns.length) return;
    row = bounded(row, rows.length - 1);
    col = bounded(col, table.columns.length - 1);
    const elem = box.current,
      range = geometry.ranges.find(column => column.i === col),
      top = row * rowHeight;
    if (!range) return;
    if (top < elem.scrollTop) elem.scrollTop = top;
    else if (top + rowHeight > elem.scrollTop + elem.clientHeight - header)
      elem.scrollTop = top + rowHeight - elem.clientHeight + header;
    const pinnedEnd = gutter + geometry.ranges.reduce((sum, r) => sum + (pinned(r.i) ? r.width : 0), 0);
    if (!pinned(col) && range.left < elem.scrollLeft + pinnedEnd) elem.scrollLeft = range.left - pinnedEnd;
    else if (!pinned(col) && range.left + range.width > elem.scrollLeft + elem.clientWidth)
      elem.scrollLeft = range.left + range.width - elem.clientWidth;
    wantsFocus.current = { row, col };
    measure();
    onCell({ row, col });
  }
  useLayoutEffect(() => {
    if (jumpTo !== null && order.includes(jumpTo)) {
      if (rows.length) move(cell.row, jumpTo);
      else if (box.current) box.current.scrollLeft = geometry.ranges.find(c => c.i === jumpTo)!.left - gutter;
      setJumpTo(null);
    } else if (order.length && !order.includes(cell.col)) onCell({...cell, col: order[0]});
  }, [jumpTo, order, cell]);
  useLayoutEffect(() => {
    if (focusCell) move(focusCell.row, focusCell.col);
  }, [focusCell]);
  useLayoutEffect(() => {
    // A column jump can schedule a new selection during this same layout pass.
    if (wantsFocus.current?.row !== cell.row || wantsFocus.current.col !== cell.col) return;
    const element = box.current?.querySelector<HTMLElement>(`[data-cell="${cell.row}-${cell.col}"]`);
    if (element) {
      element.focus({ preventScroll: true });
      wantsFocus.current = null;
    }
  });
  function key(e: KeyboardEvent<HTMLDivElement>, r: number, c: number, keys: TableForeignKeyInfo[]) {
    if (isMenuKey(e)) { menu.open(e, { kind: "cell", row: r, col: c }); return; }
    const position = order.indexOf(c);
    const movements: Record<string, [number, number]> = {
      ArrowUp: [r - 1, c],
      ArrowDown: [r + 1, c],
      ArrowLeft: [r, order[bounded(position - 1, order.length - 1)]],
      ArrowRight: [r, order[bounded(position + 1, order.length - 1)]],
      Home: [r, order[0]],
      End: [r, order[order.length - 1]],
    };
    if (movements[e.key]) {
      e.preventDefault();
      move(...movements[e.key]);
      return;
    }
    if (e.key === "PageUp" || e.key === "PageDown") {
      e.preventDefault();
      onPage(e.key === "PageDown");
    }
    if (e.key === "Enter") {
      e.preventDefault();
      if (follows && keys.length && rows[r].values[c].kind !== "null") onForeign(rows[r].rowId, keys);
      else onInspect({ row: r, col: c });
    }
    if (e.key === "F2" && editable) {
      e.preventDefault();
      onEdit({ row: r, col: c });
    }
    if (e.key === " " && (e.shiftKey || e.metaKey || e.ctrlKey)) {
      const rowKey = selection?.rowKey(r);
      if (rowKey) {
        e.preventDefault();
        selection?.toggle(rowKey, e.shiftKey);
      }
    }
    if (e.key === "Insert" && editable) {
      e.preventDefault();
      onInsert();
    }
    if (e.key === "Delete" && editable) {
      e.preventDefault();
      onDelete();
    }
  }
  function actions(target: Parameters<typeof menu.open>[1]): GridAction[] {
    if (target.kind === "column") return [...query?.columnActions(table.columns[target.col].number) ?? [], ...columnOrder.actions(target.col)];
    const row = target.row;
    if (target.kind === "row") {
      const rowKey = selection?.rowKey(row);
      return [
        { label: "Inspect row value", run: () => onInspect({ row, col: cell.col }) },
        ...(rowKey && selection ? [{ label: selection.keys.has(rowKey) ? "Deselect row" : "Select row",
          run: () => selection.toggle(rowKey) }] : []),
        ...rowActions?.(row) ?? [],
      ];
    }
    const point = { row, col: target.col };
    const value = copy({ row, column: target.col });
    const keys = table.foreignKeys.filter(key => key.columns.includes(table.columns[target.col].number));
    return [
      { label: "Inspect value", run: () => onInspect(point) },
      ...(canEdit(point) ? [{ label: "Edit value", run: () => onEdit(point) }] : []),
      { label: "Copy value", disabled: value === null, run: () => { if (value !== null) void menu.copy(value); } },
      ...(follows && keys.length && rows[row].values[target.col].kind !== "null" ? [{
        label: "Follow relationship…", run: () => { onCell(point); onForeign(rows[row].rowId, keys); },
      }] : []),
      ...cellActions?.({ row, column: target.col }) ?? [],
    ];
  }
  return (<>
    <TableGridTools columns={table.columns.map(c => c.name)} layout={columnOrder} active={actionsActive} jump={setJumpTo}/>
    <div
      ref={box}
      className="td-grid-scroll"
      data-grid-column-host
      aria-label={page && !rows.length ? "Table data, no matching rows" : "Table data"}
      role="grid"
      aria-readonly={!editable}
      aria-rowcount={rows.length + 1}
      aria-colcount={order.length + 1}
      onScroll={measure}
      tabIndex={
        rows.length && cell.row >= from && cell.row < until && visibleCols.some(c => c.i === cell.col) ? -1 : 0
      }
      onFocus={event => {
        if (!editing && event.target === event.currentTarget && rows.length && visibleCols.length)
          move(Math.max(0, Math.floor(viewport.y / rowHeight)), visibleCols[0].i);
      }}
    >
      <div className="td-grid-canvas" style={{ width: geometry.width, height: header + rowHeight * rows.length }}>
        <div role="row" aria-rowindex={1} className="td-grid-head" style={{ height: header }}>
          <div role="columnheader" aria-colindex={1} className="td-marker" style={{left: viewport.x, width: gutter, zIndex: 1}}>
            {selection ? <GridRowCheckbox label="Select current page" disabled={!pageKeys.length}
              checked={!!pageKeys.length && selectedCount === pageKeys.length}
              partial={selectedCount > 0 && selectedCount < pageKeys.length} toggle={selection.togglePage}/> : "#"}
          </div>
          {visibleCols.map(({ i, left, width, position }) => {
            const c = table.columns[i];
            return (
              <div role="columnheader" aria-colindex={position + 2} aria-sort={gridAriaSort(query?.query, c.number)}
                aria-label={c.name} title={c.name} className="grid-column-heading" key={c.number} style={cellStyle(i, left, width)} {...columnOrder.header(i)}
                onContextMenu={event => menu.open(event, { kind: "column", col: i })}
                onKeyDown={event => {
                  if (isMenuKey(event)) menu.open(event, { kind: "column", col: i });
                  else columnOrder.keydown(event, i);
                }}>
                <span className="grid-column-content"><strong><GridHeaderName name={c.name} width={width}/> {table.keyColumns.includes(c.number) && <Icon name="key" />}</strong>
                  <GridColumnState query={query?.query} number={c.number}/>
                  <GridMore label={"Column actions for " + c.name} disabled={!actionsActive}
                    open={event => menu.open(event, { kind: "column", col: i })}/>
                </span>
                <small>{c.nativeType}</small><span {...columnOrder.resizeHandle(i)}/>
              </div>
            );
          })}
        </div>
        {rows.slice(from, until).map((row, offset) => {
          const r = from + offset,
            change = staged.get(row.rowId);
          const rowKey = selection?.rowKey(r), checked = !!rowKey && !!selection?.keys.has(rowKey);
          return (
            <div
              role="row"
              aria-rowindex={r + 2}
              key={row.rowId}
              className="td-grid-row"
              data-deleted={change?.action === "delete"}
              data-row-selected={checked}
              style={{ top: header + r * rowHeight, height: rowHeight }}
            >
              <div
                role="rowheader"
                aria-colindex={1}
                className="td-marker"
                style={{left: viewport.x, width: gutter, zIndex: 1}}
                title={change ? "Staged " + change.action : undefined}
                onContextMenu={event => menu.open(event, { kind: "row", row: r })}
                onKeyDown={event => { if (isMenuKey(event)) menu.open(event, { kind: "row", row: r }); }}
              >
                <span className="grid-row-actions">
                {selection && rowKey ? (
                  <GridRowCheckbox label={"Select row " + (r + 1)} checked={checked}
                    toggle={range => selection.toggle(rowKey, range)}/>
                ) : change ? (
                  <>
                    <Icon name={change.action === "delete" ? "stop" : "edit"} />
                    <span className="td-sr">Staged {change.action}</span>
                  </>
                ) : (
                  r + 1
                )}
                <GridMore label={"Actions for row " + (r + 1)} disabled={!actionsActive}
                  open={event => menu.open(event, { kind: "row", row: r })}/>
                </span>
              </div>
              {visibleCols.map(({ i, left, width, position }) => {
                const column = table.columns[i],
                  value = row.values[i],
                  selected = cell.row === r && cell.col === i;
                const field = change?.fields.find(f => f.column === column.number);
                const keys = table.foreignKeys.filter(f => f.columns.includes(column.number));
                  const editor = inlineEditor?.({ row: r, col: i });
                return (
                  <div
                    role="gridcell"
                    aria-colindex={position + 2}
                    aria-selected={selected}
                    aria-label={change?.action === "delete" ? column.name + ", " + valueLabel(value) + ", staged for deletion"
                      : field ? column.name + ", " + valueLabel(value) + ", staged " + textLabel(field.value) : undefined}
                    key={column.number}
                    data-cell={r + "-" + i}
                    data-numeric={["int64", "uint64", "float", "decimal"].includes(value.kind)}
                    className="td-grid-cell grid-cell-actions"
                    style={cellStyle(i, left, width)}
                    tabIndex={selected ? 0 : -1}
                    onFocus={event => {
                      if (!editing && !selected && event.target === event.currentTarget) onCell({ row: r, col: i });
                    }}
                    onMouseDown={event => { if (editing && !editor && event.button === 0) event.preventDefault(); }}
                    onClick={e => {
                      if (editing || e.target instanceof Element && e.target.closest(".grid-inline-editor")) return;
                      if (rowKey && (e.shiftKey || e.metaKey || e.ctrlKey)) selection?.toggle(rowKey, e.shiftKey);
                      e.currentTarget.focus();
                    }}
                    onDoubleClick={e => {
                      if (e.target instanceof Element && e.target.closest(".grid-inline-editor")) return;
                      if (editing || canEdit({ row: r, col: i })) onEdit({ row: r, col: i });
                      else onInspect({ row: r, col: i });
                    }}
                    onContextMenu={event => { if (!editor) menu.open(event, { kind: "cell", row: r, col: i }); }}
                    onKeyDown={e => { if (!editing && e.target === e.currentTarget) key(e, r, i, keys); }}
                  >
                    {editor ?? (field ? (
                      <span className="td-changed">
                        <del>{valueLabel(value)}</del> <span>→ {textLabel(field.value)}</span>
                      </span>
                    ) : (
                      <span className={value.kind === "null" ? "td-null" : undefined}>{valueLabel(value)}</span>
                    ))}
                    {!editor && actionsActive && <GridMore label={"Cell actions for " + column.name + ", row " + (r + 1)}
                      className="grid-cell-more" tabIndex={-1} open={event => menu.open(event, { kind: "cell", row: r, col: i })}/>}
                    {!editor && !!keys.length && follows && value.kind !== "null" && (
                      <button
                        type="button"
                        tabIndex={-1}
                        className="td-fk"
                        aria-label={`Follow relationship from ${column.name}`}
                        onClick={e => {
                          e.stopPropagation();
                          onCell({ row: r, col: i });
                          onForeign(row.rowId, keys);
                        }}
                      >
                        <Icon name="external" />
                      </button>
                    )}
                  </div>
                );
              })}
            </div>
          );
        })}
      </div>
      {page && !rows.length && <p className="td-empty" role="status">{query?.query?.filters.length ? "No matching rows. Change or remove a filter above." : "No rows on this page."}</p>}
      {menu.render(actions, target => target.kind === "column" ? "Column actions for " + table.columns[target.col].name
        : target.kind === "row" ? "Row actions" : "Cell actions")}
    </div></>
  );
}
