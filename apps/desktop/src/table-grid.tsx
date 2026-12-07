import { useLayoutEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties, KeyboardEvent, ReactNode } from "react";
import type {
  TableDataInfo,
  TableDataPage,
  TableForeignKeyInfo,
  TableStagedChange,
} from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { GridRowCheckbox, type GridRowSelection } from "./grid-edit-controls";
import { textLabel, valueLabel } from "./table-values";

export type CellIndex = { row: number; col: number };
const gutter = 34,
  header = 46,
  rowHeight = 36;
const at = (left: number, width: number): CSSProperties => ({ left, width });
const bounded = (v: number, max: number) => Math.max(0, Math.min(v, max));

type GridProps = {
  table: TableDataInfo;
  page: TableDataPage | null;
  drafts: TableStagedChange[];
  cell: CellIndex;
  onCell: (cell: CellIndex) => void;
  onEdit: (point: CellIndex) => void;
  onInspect: () => void;
  onDelete: () => void;
  onInsert: () => void;
  onForeign: (row: string, keys: TableForeignKeyInfo[]) => void;
  onPage: (forward: boolean) => void;
  editable: boolean;
  follows: boolean;
  active: boolean;
  selection?: GridRowSelection;
  inlineEditor?: (point: CellIndex) => ReactNode;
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
  follows,
  active,
  selection,
  inlineEditor,
  focusCell,
}: GridProps) {
  const box = useRef<HTMLDivElement>(null);
  const [viewport, setViewport] = useState({ x: 0, y: 0, width: 750, height: 280 });
  const wantsFocus = useRef(false);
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
    const widths = table.columns.map(c =>
      Math.min(
        310,
        Math.max(
          100,
          c.name.length * 8 + 37,
          c.nativeType.length * 7 + 25,
          /timestamp|uuid/.test(c.nativeType)
            ? 235
            : /bigint|int8|numeric|decimal|json|text/.test(c.nativeType)
              ? 176
              : /bytea/.test(c.nativeType)
                ? 140
                : 0
        )
      )
    );
    const total = widths.reduce((sum, n) => sum + n, gutter);
    const extra = widths.length ? Math.max(0, viewport.width - total) / widths.length : 0;
    let left = gutter;
    const ranges = widths.map((width, i) => {
      const range = { left, width: width + extra, i };
      left += range.width;
      return range;
    });
    return { ranges, width: Math.max(left, viewport.width) };
  }, [table.columns, viewport.width]);
  const rows = page?.rows ?? [];
  const from = Math.max(0, Math.floor((viewport.y - header) / rowHeight) - 2);
  const until = Math.min(rows.length, Math.ceil((viewport.y + viewport.height) / rowHeight) + 3);
  const visibleCols = geometry.ranges.filter(
    c => c.left + c.width >= viewport.x - 200 && c.left <= viewport.x + viewport.width + 200
  );
  const staged = useMemo(() => new Map(drafts.map(d => [d.id, d])), [drafts]);
  const pageKeys = selection ? rows.map((_, r) => selection.rowKey(r)).filter(key => key !== null) : [];
  const selectedCount = pageKeys.filter(key => selection?.keys.has(key)).length;
  function move(row: number, col: number) {
    if (!box.current || !rows.length || !table.columns.length) return;
    row = bounded(row, rows.length - 1);
    col = bounded(col, table.columns.length - 1);
    const elem = box.current,
      range = geometry.ranges[col],
      top = row * rowHeight;
    if (top < elem.scrollTop) elem.scrollTop = top;
    else if (top + rowHeight > elem.scrollTop + elem.clientHeight - header)
      elem.scrollTop = top + rowHeight - elem.clientHeight + header;
    if (range.left < elem.scrollLeft + gutter) elem.scrollLeft = range.left - gutter;
    else if (range.left + range.width > elem.scrollLeft + elem.clientWidth)
      elem.scrollLeft = range.left + range.width - elem.clientWidth;
    wantsFocus.current = true;
    measure();
    onCell({ row, col });
  }
  useLayoutEffect(() => {
    if (focusCell) move(focusCell.row, focusCell.col);
  }, [focusCell]);
  useLayoutEffect(() => {
    if (!wantsFocus.current) return;
    const element = box.current?.querySelector<HTMLElement>(`[data-cell="${cell.row}-${cell.col}"]`);
    if (element) {
      element.focus({ preventScroll: true });
      wantsFocus.current = false;
    }
  });
  function key(e: KeyboardEvent<HTMLDivElement>, r: number, c: number, keys: TableForeignKeyInfo[]) {
    const movements: Record<string, [number, number]> = {
      ArrowUp: [r - 1, c],
      ArrowDown: [r + 1, c],
      ArrowLeft: [r, c - 1],
      ArrowRight: [r, c + 1],
      Home: [r, 0],
      End: [r, table.columns.length - 1],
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
      else onInspect();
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
  return (
    <div
      ref={box}
      className="td-grid-scroll"
      aria-label={page && !rows.length ? "Table data, no matching rows" : "Table data"}
      role="grid"
      aria-readonly={!editable}
      aria-rowcount={rows.length + 1}
      aria-colcount={table.columns.length + 1}
      onScroll={measure}
      tabIndex={
        rows.length && cell.row >= from && cell.row < until && visibleCols.some(c => c.i === cell.col) ? -1 : 0
      }
      onFocus={event => {
        if (event.target === event.currentTarget && rows.length && visibleCols.length)
          move(Math.max(0, Math.floor(viewport.y / rowHeight)), visibleCols[0].i);
      }}
    >
      <div className="td-grid-canvas" style={{ width: geometry.width, height: header + rowHeight * rows.length }}>
        <div role="row" aria-rowindex={1} className="td-grid-head" style={{ height: header }}>
          <div role="columnheader" aria-colindex={1} className="td-marker" style={at(0, gutter)}>
            {selection ? <GridRowCheckbox label="Select current page" disabled={!pageKeys.length}
              checked={!!pageKeys.length && selectedCount === pageKeys.length}
              partial={selectedCount > 0 && selectedCount < pageKeys.length} toggle={selection.togglePage}/> : "#"}
          </div>
          {visibleCols.map(({ i, left, width }) => {
            const c = table.columns[i];
            return (
              <div role="columnheader" aria-colindex={i + 2} key={c.number} style={at(left, width)}>
                <strong>
                  {c.name} {table.keyColumns.includes(c.number) && <Icon name="key" />}
                </strong>
                <small>{c.nativeType}</small>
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
                style={at(0, gutter)}
                title={change ? "Staged " + change.action : undefined}
              >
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
              </div>
              {visibleCols.map(({ i, left, width }) => {
                const column = table.columns[i],
                  value = row.values[i],
                  selected = cell.row === r && cell.col === i;
                const field = change?.fields.find(f => f.column === column.number);
                const keys = table.foreignKeys.filter(f => f.columns.includes(column.number));
                  const editor = inlineEditor?.({ row: r, col: i });
                return (
                  <div
                    role="gridcell"
                    aria-colindex={i + 2}
                    aria-selected={selected}
                    key={column.number}
                    data-cell={r + "-" + i}
                    data-numeric={["int64", "uint64", "float", "decimal"].includes(value.kind)}
                    className="td-grid-cell"
                    style={at(left, width)}
                    tabIndex={selected ? 0 : -1}
                    onFocus={() => {
                      if (!selected) onCell({ row: r, col: i });
                    }}
                    onClick={e => {
                      if (e.target instanceof Element && e.target.closest(".grid-inline-editor")) return;
                      if (rowKey && (e.shiftKey || e.metaKey || e.ctrlKey)) selection?.toggle(rowKey, e.shiftKey);
                      e.currentTarget.focus();
                    }}
                    onDoubleClick={e => {
                      if (e.target instanceof Element && e.target.closest(".grid-inline-editor")) return;
                      if (editable && table.canUpdate && column.updatable) onEdit({ row: r, col: i });
                      else onInspect();
                    }}
                    onKeyDown={e => { if (e.target === e.currentTarget) key(e, r, i, keys); }}
                  >
                    {editor ?? (field ? (
                      <span className="td-changed">
                        <del>{valueLabel(value)}</del> <span>→ {textLabel(field.value)}</span>
                      </span>
                    ) : (
                      <span className={value.kind === "null" ? "td-null" : undefined}>{valueLabel(value)}</span>
                    ))}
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
      {page && !rows.length && <p className="td-empty">No rows match this query.</p>}
    </div>
  );
}
