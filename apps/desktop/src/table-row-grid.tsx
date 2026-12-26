import { useLayoutEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode } from "react";
import { GridMore, isMenuKey, useGridActions, type GridAction } from "./grid-actions";
import { TableGridTools, GridHeaderName } from "./table-grid-tools";
import type { GridColumnOrder } from "./grid-column-order";
import { GridRowCheckbox, type GridRowSelection } from "./grid-edit-controls";
import { GridColumnState, gridAriaSort, type GridQueryControls } from "./grid-query-form";

export type Position = { row: number; column: number };
export type RowGridControls = {
  position: Position;
  select: (point: Position) => void;
  inspect: (point: Position) => void;
  edit: (point: Position) => void;
  page: (direction: "previous" | "next") => void;
};
export type GridInteractions = {
  order: GridColumnOrder;
  query?: GridQueryControls;
  revision: unknown;
  active: boolean;
  copy: (point: Position) => string | null;
  cellActions?: (point: Position) => GridAction[];
  rowActions?: (row: number) => GridAction[];
};
type MenuTarget = { kind: "column"; column: number } | { kind: "row"; row: number } | ({ kind: "cell" } & Position);
type GridProps = RowGridControls & {
  columns: { name: string; declaration: string; key: boolean; number?: number }[];
  rowKeys: (string | number)[];
  display: (row: number, column: number, full?: boolean) => ReactNode;
  rowName: (row: number) => string;
  label: (row: number, column: number) => string;
  canEdit?: (point: Position) => boolean;
  inlineEditor?: (row: number, column: number) => ReactNode;
  editing?: Position;
  selection?: GridRowSelection;
  interactions: GridInteractions;
};
export function TableRowGrid({columns, rowKeys, display, rowName, label, position, select, inspect, edit, page,
  canEdit, inlineEditor, editing, selection, interactions}: GridProps) {
  const {order: columnsOrder, query, revision, active, copy, cellActions, rowActions} = interactions;
  const {order} = columnsOrder;
  const rowCount = rowKeys.length;
  const pageKeys = selection ? rowKeys.map((_, row) => selection.rowKey(row)).filter(key => key !== null) : [];
  const selectedCount = pageKeys.filter(key => selection?.keys.has(key)).length;
  const root = useRef<HTMLDivElement>(null);
  const menu = useGridActions<MenuTarget>(active, revision);
  const clip = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({x: 0, y: 0, w: 900, h: 400, narrow: false});
  const [jumpTo, setJumpTo] = useState<number | null>(null);
  const focusAfterScroll = useRef<Position | null>(null);
  const rowHeight = columnsOrder.compact ? 28 : 36;
  const headerHeight = 49, gutter = 56;
  function measure() {
    const node = clip.current;
    if (!node) return;
    const next = {x: node.scrollLeft, y: node.scrollTop, w: node.clientWidth, h: node.clientHeight,
      narrow: getComputedStyle(node).display === "none"};
    setView(v => v.x === next.x && v.y === next.y && v.w === next.w && v.h === next.h && v.narrow === next.narrow ? v : next);
  }
  useLayoutEffect(() => {
    const observer = new ResizeObserver(measure);
    observer.observe(clip.current!); measure();
    return () => observer.disconnect();
  }, []);
  let tableWidth = gutter;
  const ranges = order.map((column, index) => {
    const left = tableWidth, width = columnsOrder.width(column);
    tableWidth += width;
    const offset = columnsOrder.left(column);
    const pinned = offset !== undefined && offset + width < view.w - 90;
    return {column, left, width, pinned, index};
  });
  const pinnedEnd = ranges.reduce((edge, r) => r.pinned ? r.left + r.width : edge, gutter);
  const virtual = rowCount * order.length > 1400 || rowCount > 120 || order.length > 64;
  const from = virtual ? Math.max(0, Math.min(rowCount, Math.floor((view.y - headerHeight) / rowHeight) - 3)) : 0;
  const until = virtual ? Math.min(rowCount, Math.ceil((view.y + view.h) / rowHeight) + 4) : rowCount;
  const visible = ranges.filter(r => !virtual || r.pinned || r.left + r.width >= view.x - 160 && r.left <= view.x + view.w + 160);
  type Range = typeof ranges[number];
  const slots: (Range | {gap: number})[] = [];
  let end = gutter;
  for (const range of visible) {
    if (range.left > end) slots.push({gap: range.left - end});
    slots.push(range); end = range.left + range.width;
  }
  if (tableWidth > end) slots.push({gap: tableWidth - end});
  function geometry(r: Range): CSSProperties {
    return r.pinned ? {width: r.width, position: "sticky", left: r.left} : {width: r.width};
  }
  const pagingFrom = useRef<{origin: HTMLElement; revision: unknown} | null>(null);
  function reveal(point: Position) {
    const node = clip.current, range = ranges.find(r => r.column === point.column);
    if (!node || !range) return;
    if (!range.pinned) {
      if (range.left < node.scrollLeft + pinnedEnd) node.scrollLeft = range.left - pinnedEnd;
      else if (range.left + range.width > node.scrollLeft + node.clientWidth) node.scrollLeft = range.left + range.width - node.clientWidth;
    }
    if (point.row * rowHeight < node.scrollTop) node.scrollTop = point.row * rowHeight;
    else if ((point.row + 1) * rowHeight + headerHeight > node.scrollTop + node.clientHeight)
      node.scrollTop = (point.row + 1) * rowHeight + headerHeight - node.clientHeight;
    measure();
  }
  function navigate(point: Position) {
    if (rowCount) { focusAfterScroll.current = point; select(point); }
    reveal(point);
  }
  useLayoutEffect(() => {
    if (jumpTo !== null && order.includes(jumpTo)) {
      navigate({row: position.row, column: jumpTo}); setJumpTo(null);
    } else if (order.length && !order.includes(position.column)) select({...position, column: order[0]});
  }, [jumpTo, order, position]);
  useLayoutEffect(() => {
    if (!active || !rowCount) return;
    const request = pagingFrom.current;
    if (request && request.revision !== revision) {
      pagingFrom.current = null;
      if (document.activeElement === request.origin || !request.origin.isConnected && document.activeElement === document.body)
        focusAfterScroll.current = position;
    }
    reveal(position);
  }, [active, revision, position.row, position.column, rowCount]);
  useLayoutEffect(() => {
    const point = focusAfterScroll.current;
    if (!point) return;
    const target = root.current?.querySelector<HTMLElement>(view.narrow ? '[data-field="' + point.column + '"]'
      : '[data-cell="' + point.row + '-' + point.column + '"]');
    if (target) {target.focus({preventScroll: !view.narrow}); focusAfterScroll.current = null;}
  });
  function move(event: KeyboardEvent<HTMLElement>, row: number, column: number, compact = false) {
    if (isMenuKey(event)) { menu.open(event, { kind: "cell", row, column }); return; }
    let r = row, c = order.indexOf(column);
    switch (event.key) {
      case "ArrowRight": c++; break;
      case "ArrowLeft": c--; break;
      case "ArrowDown": r++; break;
      case "ArrowUp": r--; break;
      case "Home": c = 0; break;
      case "End": c = order.length - 1; break;
      case "Enter": event.preventDefault(); inspect({ row, column }); return;
      case "F2": event.preventDefault(); edit({ row, column }); return;
      case " ": {
        const key = selection?.rowKey(row);
        if (key !== null && key !== undefined && (event.shiftKey || event.ctrlKey || event.metaKey)) {
          event.preventDefault();
          selection?.toggle(key, event.shiftKey);
        }
        return;
      }
      case "PageUp":
      case "PageDown":
        event.preventDefault();
        pagingFrom.current = {origin: event.currentTarget, revision};
        page(event.key === "PageUp" ? "previous" : "next");
        return;
      default: return;
    }
    event.preventDefault();
    r = Math.max(0, Math.min(rowCount - 1, r));
    const target = order[Math.max(0, Math.min(order.length - 1, c))];
    if (!compact) { navigate({row: r, column: target}); return; }
    select({ row: r, column: target });
    root.current?.querySelector<HTMLElement>(compact ? '[data-field="' + target + '"]' : '[data-cell="' + r + '-' + target + '"]')?.focus();
  }
  function toggleRow(row: number): GridAction[] {
    const key = selection?.rowKey(row);
    if (key == null || !selection) return [];
    return [{ label: selection.keys.has(key) ? "Deselect row" : "Select row", run: () => selection.toggle(key) }];
  }
  function actions(target: MenuTarget) {
    if (target.kind === "column") return [...query?.columnActions(columns[target.column].number ?? target.column) ?? [],
      ...columnsOrder.actions(target.column)];
    const row = target.row;
    if (target.kind === "row") return [
      { label: "Inspect row value", disabled: !columns.length, run: () => inspect({ row, column: position.column }) },
      ...toggleRow(row), ...rowActions?.(row) ?? [],
    ];
    const point = { row, column: target.column };
    const value = copy(point);
    return [
      { label: "Inspect value", run: () => inspect(point) },
      ...(canEdit?.(point) ? [{ label: "Edit value", run: () => edit(point) }] : []),
      { label: "Copy value", disabled: value === null, run: () => { if (value !== null) void menu.copy(value); } },
      ...cellActions?.(point) ?? [],
    ];
  }
  function doubleClick(row: number, column: number) {
    const point = { row, column };
    if (editing || canEdit?.(point)) edit(point); else inspect(point);
  }
  const pageCheckbox = selection && <GridRowCheckbox label="Select current page"
    checked={!!pageKeys.length && selectedCount === pageKeys.length} partial={selectedCount > 0 && selectedCount < pageKeys.length}
    disabled={!pageKeys.length} toggle={selection.togglePage}/>;
  function columnButton(column: number, prefix: string) {
    return <GridMore label={prefix + " " + columns[column].name} disabled={!active}
      open={event => menu.open(event, { kind: "column", column })}/>;
  }
  function rowButton(row: number) {
    return <GridMore label={"Actions for " + rowName(row)} disabled={!active}
      open={event => menu.open(event, { kind: "row", row })}/>;
  }
  function spacer(height: number) {
    return height > 0 && <tr aria-hidden="true"><td className="table-virtual-gap" colSpan={slots.length + 1} style={{height}}/></tr>;
  }
  return <div className="mt-row-body table-relational-grid" ref={root} style={{"--data-row-height": rowHeight + "px"} as CSSProperties}>
    <TableGridTools columns={columns.map(c => c.name)} layout={columnsOrder} active={active} jump={setJumpTo}/>
    <div className="mt-grid-clip" data-grid-column-host ref={clip} onScroll={measure}><table role="grid" style={{width: tableWidth}}
      aria-rowcount={rowCount + 1} aria-colcount={order.length + 1} aria-label="Table data rows" aria-readonly={!canEdit}><thead><tr aria-rowindex={1}>
      <th scope="col" className="grid-row-check" style={{width:gutter}}>{pageCheckbox ?? "#"}</th>
      {slots.map((range, index) => {
        if ("gap" in range) return <th key={"gap" + index} aria-hidden="true" className="table-virtual-gap" style={{width:range.gap}}/>;
        const column = range.column;
        const field = columns[column], number = field.number ?? column;
        return <th scope="col" key={column} aria-colindex={range.index + 2} aria-label={field.name} title={field.name} style={geometry(range)} data-pinned={range.pinned || undefined} aria-sort={gridAriaSort(query?.query, number)}
          className={"grid-column-heading" + (field.key ? " mt-key" : "")} {...columnsOrder.header(column)}
          onContextMenu={event => menu.open(event, { kind: "column", column })} onKeyDown={event => {
            if (isMenuKey(event)) menu.open(event, { kind: "column", column });
            else columnsOrder.keydown(event, column);
          }}>
          <span className="grid-column-content"><GridHeaderName name={field.name} width={range.width}/>
            <GridColumnState query={query?.query} number={number}/>{columnButton(column, "Column actions for")}</span>
          <small>{field.declaration}</small><span {...columnsOrder.resizeHandle(column)}/>
        </th>;
      })}</tr></thead>
      <tbody>{spacer(from * rowHeight)}{rowKeys.slice(from, until).map((key, offset) => {
        const row = from + offset;
        const rowKey = selection?.rowKey(row);
        const checked = rowKey != null && !!selection?.keys.has(rowKey);
        return <tr key={key} aria-rowindex={row + 2} data-row-selected={checked}>
          <td className="grid-row-check" onContextMenu={event => menu.open(event, { kind: "row", row })}
            onKeyDown={event => { if (isMenuKey(event)) menu.open(event, { kind: "row", row }); }}>
            <span className="grid-row-actions">{selection && <GridRowCheckbox label={"Select row " + rowName(row)}
              checked={checked} disabled={rowKey == null} toggle={range => { if (rowKey != null) selection.toggle(rowKey, range); }}/>}
              {rowButton(row)}</span>
          </td>
          {slots.map((range, index) => {
            if ("gap" in range) return <td key={"gap" + index} aria-hidden="true" className="table-virtual-gap"/>;
            const column = range.column;
            const editor = inlineEditor?.(row, column);
            const selected = position.row === row && position.column === column;
            return <td key={column} role="gridcell" aria-colindex={range.index + 2} style={geometry(range)} data-pinned={range.pinned || undefined} className="grid-cell-actions" data-cell={row + "-" + column}
              aria-label={label(row, column)} aria-selected={selected} tabIndex={selected ? 0 : -1}
              onFocus={event => { if (!editing && event.target === event.currentTarget) select({ row, column }); }}
              // While a cell editor is open, the selection and focus stay with it.
              onMouseDown={event => { if (editing && !editor && event.button === 0) event.preventDefault(); }}
              onClick={event => {
                if (editing || event.target instanceof Element && event.target.closest(".mt-inline-editor")) return;
                if (rowKey != null && (event.shiftKey || event.metaKey || event.ctrlKey)) selection?.toggle(rowKey, event.shiftKey);
                event.currentTarget.focus();
              }}
              onDoubleClick={event => { if (!(event.target instanceof Element && event.target.closest(".mt-inline-editor"))) doubleClick(row, column); }}
              onContextMenu={event => { if (!editor) menu.open(event, { kind: "cell", row, column }); }}
              onKeyDown={event => { if (event.target === event.currentTarget) move(event, row, column); }}>
              {editor ?? <span className="table-cell-preview">{display(row, column)}</span>}
              {!editor && active && <GridMore label={"Cell actions for " + columns[column].name + ", row " + (row + 1)}
                tabIndex={-1} className="grid-cell-more" open={event => menu.open(event, { kind: "cell", row, column })}/>}
            </td>;
          })}</tr>;
      })}{spacer((rowCount - until) * rowHeight)}</tbody></table></div>
    {view.narrow && !!rowCount && <div className="mt-compact" aria-label="Selected row fields">
      <div className="mt-row-picks" role="group" aria-label="Rows on this page">
        {pageCheckbox && <label>{pageCheckbox} Select page</label>}
        {rowKeys.map((key, row) => {
          const rowKey = selection?.rowKey(row);
          return <span key={key}>
            {rowKey != null && selection && <GridRowCheckbox label={"Select row " + rowName(row)} checked={selection.keys.has(rowKey)}
              toggle={range => selection.toggle(rowKey, range)}/>}
            <button aria-pressed={position.row === row} onClick={event => {
              if (editing) return;
              if (rowKey != null && (event.shiftKey || event.metaKey || event.ctrlKey)) selection?.toggle(rowKey, event.shiftKey);
              select({ row, column: position.column });
            }} onKeyDown={event => { if (isMenuKey(event)) menu.open(event, { kind: "row", row }); }}>{rowName(row)}</button>
            {position.row === row && rowButton(row)}
          </span>;
        })}
      </div>
      {order.map(column => {
        const field = columns[column], editor = inlineEditor?.(position.row, column), number = field.number ?? column;
        return <div key={column} className="grid-compact-item">
          {editor ? <div className="mt-field">{editor}</div> :
            <button className="mt-field" data-field={column} aria-pressed={position.column === column} aria-label={label(position.row, column)}
              onMouseDown={event => { if (editing && event.button === 0) event.preventDefault(); }}
              onClick={() => { if (!editing) select({ row: position.row, column }); }} onDoubleClick={() => doubleClick(position.row, column)}
              onContextMenu={event => menu.open(event, { kind: "cell", row: position.row, column })}
              onKeyDown={event => { if (!editing) move(event, position.row, column, true); }}>
              <span><bdi>{field.name}</bdi><small>{field.declaration}</small></span><GridColumnState query={query?.query} number={number}/>
              <b>{display(position.row, column, true)}</b>
            </button>}
          {columnButton(column, "Column actions for")}
        </div>;
      })}
    </div>}
    {!rowCount && <p className="mt-empty" role="status">{query?.query?.filters.length ? "No matching rows. Change or remove a filter above." : "No rows on this page."}</p>}
    {menu.render(actions, target => target.kind === "column" ? "Column actions for " + columns[target.column].name
      : target.kind === "row" ? "Row actions" : "Cell actions")}
  </div>;
}
