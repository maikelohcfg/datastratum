import { useRef, type KeyboardEvent, type ReactNode } from "react";
import { GridMore, isMenuKey, useGridActions, type GridAction } from "./grid-actions";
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
  selection?: GridRowSelection;
  interactions: GridInteractions;
};
export function TableRowGrid({columns, rowKeys, display, rowName, label, position, select, inspect, edit, page,
  canEdit, inlineEditor, selection, interactions}: GridProps) {
  const {order: columnsOrder, query, revision, active, copy, cellActions, rowActions} = interactions;
  const {order} = columnsOrder;
  const rowCount = rowKeys.length;
  const pageKeys = selection ? rowKeys.map((_, row) => selection.rowKey(row)).filter(key => key !== null) : [];
  const selectedCount = pageKeys.filter(key => selection?.keys.has(key)).length;
  const root = useRef<HTMLDivElement>(null);
  const menu = useGridActions<MenuTarget>(active, revision);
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
      case "PageDown": event.preventDefault(); page(event.key === "PageUp" ? "previous" : "next"); return;
      default: return;
    }
    event.preventDefault();
    r = Math.max(0, Math.min(rowCount - 1, r));
    const target = order[Math.max(0, Math.min(order.length - 1, c))];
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
    if (canEdit?.(point)) edit(point); else inspect(point);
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
  return <div className="mt-row-body" ref={root}>
    <div className="mt-grid-clip" data-grid-column-host><table role="grid" aria-label="Table data rows" aria-readonly={!canEdit}><thead><tr>
      <th scope="col" className="grid-row-check">{pageCheckbox ?? "#"}</th>
      {order.map(column => {
        const field = columns[column], number = field.number ?? column;
        return <th scope="col" key={column} aria-sort={gridAriaSort(query?.query, number)}
          className={"grid-column-heading" + (field.key ? " mt-key" : "")} {...columnsOrder.header(column)}
          onContextMenu={event => menu.open(event, { kind: "column", column })} onKeyDown={event => {
            if (isMenuKey(event)) menu.open(event, { kind: "column", column });
            else columnsOrder.keydown(event, column);
          }}>
          <span className="grid-column-content"><bdi>{field.name}</bdi>
            <GridColumnState query={query?.query} number={number}/>{columnButton(column, "Column actions for")}</span>
          <small>{field.declaration}</small>
        </th>;
      })}</tr></thead>
      <tbody>{rowKeys.map((key, row) => {
        const rowKey = selection?.rowKey(row);
        const checked = rowKey != null && !!selection?.keys.has(rowKey);
        return <tr key={key} data-row-selected={checked}>
          <td className="grid-row-check" onContextMenu={event => menu.open(event, { kind: "row", row })}
            onKeyDown={event => { if (isMenuKey(event)) menu.open(event, { kind: "row", row }); }}>
            <span className="grid-row-actions">{selection && <GridRowCheckbox label={"Select row " + rowName(row)}
              checked={checked} disabled={rowKey == null} toggle={range => { if (rowKey != null) selection.toggle(rowKey, range); }}/>}
              {rowButton(row)}</span>
          </td>
          {order.map(column => {
            const editor = inlineEditor?.(row, column);
            const selected = position.row === row && position.column === column;
            return <td key={column} role="gridcell" className="grid-cell-actions" data-cell={row + "-" + column}
              aria-label={label(row, column)} aria-selected={selected} tabIndex={selected ? 0 : -1}
              onFocus={event => { if (event.target === event.currentTarget) select({ row, column }); }}
              onClick={event => {
                if (event.target instanceof Element && event.target.closest(".mt-inline-editor")) return;
                if (rowKey != null && (event.shiftKey || event.metaKey || event.ctrlKey)) selection?.toggle(rowKey, event.shiftKey);
                event.currentTarget.focus();
              }}
              onDoubleClick={event => { if (!(event.target instanceof Element && event.target.closest(".mt-inline-editor"))) doubleClick(row, column); }}
              onContextMenu={event => { if (!editor) menu.open(event, { kind: "cell", row, column }); }}
              onKeyDown={event => { if (event.target === event.currentTarget) move(event, row, column); }}>
              {editor ?? display(row, column)}
              {!editor && active && <GridMore label={"Cell actions for " + columns[column].name + ", row " + (row + 1)}
                tabIndex={-1} className="grid-cell-more" open={event => menu.open(event, { kind: "cell", row, column })}/>}
            </td>;
          })}</tr>;
      })}</tbody></table></div>
    {!!rowCount && <div className="mt-compact" aria-label="Selected row fields">
      <div className="mt-row-picks" role="group" aria-label="Rows on this page">
        {pageCheckbox && <label>{pageCheckbox} Select page</label>}
        {rowKeys.map((key, row) => {
          const rowKey = selection?.rowKey(row);
          return <span key={key}>
            {rowKey != null && selection && <GridRowCheckbox label={"Select row " + rowName(row)} checked={selection.keys.has(rowKey)}
              toggle={range => selection.toggle(rowKey, range)}/>}
            <button aria-pressed={position.row === row} onClick={event => {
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
              onClick={() => select({ row: position.row, column })} onDoubleClick={() => doubleClick(position.row, column)}
              onContextMenu={event => menu.open(event, { kind: "cell", row: position.row, column })}
              onKeyDown={event => move(event, position.row, column, true)}>
              <span><bdi>{field.name}</bdi><small>{field.declaration}</small></span><GridColumnState query={query?.query} number={number}/>
              <b>{display(position.row, column, true)}</b>
            </button>}
          {columnButton(column, "Column actions for")}
        </div>;
      })}
    </div>}
    {!rowCount && <p className="mt-empty">No rows on this page.</p>}
    {menu.render(actions, target => target.kind === "column" ? "Column actions for " + columns[target.column].name
      : target.kind === "row" ? "Row actions" : "Cell actions")}
  </div>;
}
