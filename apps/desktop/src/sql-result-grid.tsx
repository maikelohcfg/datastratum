import { useLayoutEffect, useRef } from "react";
import type { KeyboardEvent } from "react";
import type { Column, EditorPage, Value } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";

export function sqlValueText(value: Value, complete: boolean, mysql: boolean): string {
  switch (value.kind) {
    case "null": return "NULL";
    case "bytes": case "native_binary": {
      if (!value.value.length) return "0 bytes";
      const bytes = complete ? value.value : value.value.slice(0, 18);
      return (mysql ? "0x" : "") + bytes.map(n => n.toString(16).padStart(2, "0").toUpperCase()).join(mysql ? "" : " ") + (bytes.length < value.value.length ? " …" : "");
    }
    case "bool": return String(value.value);
    default: return value.value === "" ? (mysql ? "Empty string" : "Empty text") : complete || value.value.length <= 180 ? value.value : value.value.slice(0, 180) + "…";
  }
}
export const sqliteClass = (value: Value) => {
  switch (value.kind) {
    case "null": return "NULL";
    case "int64": return "INTEGER";
    case "float": return "REAL";
    case "bytes": return "BLOB";
    case "text": case "native_binary": return "TEXT";
    default: return "Unknown";
  }
};
const numeric = (value: Value) => ["int64", "uint64", "decimal", "float"].includes(value.kind);
export function CellInspector({ value, column, row, close, query, sqlite = false, duckdb = false }: { value: Value; column: Column; row: string; close: () => void; query?:string; sqlite?:boolean; duckdb?:boolean }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const previous = document.activeElement;
    const modal = dialog.current!;
    modal.showModal();
    return () => { modal.close(); if (previous instanceof HTMLElement && previous.isConnected) previous.focus(); };
  }, []);
  return <dialog ref={dialog} className="sql-dialog" aria-label="Inspect value" onCancel={event => { event.preventDefault(); close(); }}>
    <header><strong>Inspect value</strong><button className="icon-button" aria-label="Close inspector" onClick={close}><Icon name="close" /></button></header>
    <div className="inspect-detail">{query && query + " · "}{column.name} · {sqlite ? sqliteClass(value) : column.nativeType} · row {row}</div>
    <pre tabIndex={0} aria-label="Exact value">{(!query || sqlite || duckdb) && (value.kind === "text" || value.kind === "native_text") ? value.value : sqlValueText(value, true, !!query && !duckdb)}</pre>
    {(value.kind === "text" || value.kind === "native_text") && <small>{value.value === "" ? "Empty text" : "Text"} · {new TextEncoder().encode(value.value).length} UTF-8 bytes</small>}
    {value.kind === "null" && <small>SQL NULL</small>}
    {query && ["int64","uint64","decimal"].includes(value.kind) && <small>{value.kind === "decimal" ? "Exact decimal" : "Exact integer"}</small>}
    {(value.kind === "bytes" || value.kind === "native_binary") && <small>{value.value.length} bytes · hexadecimal{sqlite && value.kind === "native_binary" ? " · invalid UTF-8 TEXT" : ""}</small>}
  </dialog>;
}
export function ResultGrid({ page, first, select, selected, inspect, turn, mysql = false, sqlite = false, duckdb = false }: {
  page: EditorPage; first: bigint; selected: [number, number]; select: (cell: [number, number]) => void;
  inspect: () => void; turn: (direction: number) => void; mysql?:boolean; sqlite?:boolean; duckdb?:boolean;
}) {
  const table = useRef<HTMLTableElement>(null);
  function key(event: KeyboardEvent<HTMLTableCellElement>, row: number, col: number) {
    if (event.key === "Enter") { event.preventDefault(); inspect(); return; }
    if (event.key === "PageDown" || event.key === "PageUp") { event.preventDefault(); turn(event.key === "PageDown" ? 1 : -1); return; }
    const moves: Record<string, [number, number]> = {
      ArrowRight: [row, col + 1], ArrowLeft: [row, col - 1], ArrowUp: [row - 1, col], ArrowDown: [row + 1, col],
      Home: [row, 0], End: [row, page.columns.length - 1],
    };
    if (!moves[event.key]) return;
    event.preventDefault();
    const [r, c] = moves[event.key];
    const dest: [number, number] = [Math.max(0, Math.min(page.page.rows.length - 1, r)), Math.max(0, Math.min(page.columns.length - 1, c))];
    select(dest);
    table.current?.rows[dest[0] + 1]?.cells[dest[1] + 1]?.focus();
  }
  return <div className="sql-grid-scroll"><table className="sql-grid" ref={table} role="grid" aria-label={mysql || sqlite || duckdb ? "Read-only query result" : "Read-only result"} aria-readonly="true">
    <thead><tr><th scope="col" className="row-number">#</th>{page.columns.map((column, col) =>
      <th scope="col" key={col} title={column.nativeType}>{column.name}<small>{column.nativeType}</small></th>)}</tr></thead>
    <tbody>{page.page.rows.map((cells, row) => <tr key={row}><th scope="row" className="row-number">{String(first + BigInt(row))}</th>
      {cells.map((value, col) => {
        const active = row === selected[0] && col === selected[1];
        const display = sqlValueText(value, false, mysql || sqlite && value.kind !== "text");
        return <td role="gridcell" key={col} tabIndex={active ? 0 : -1} aria-selected={active}
          aria-label={mysql || sqlite || duckdb ? page.columns[col].name + ", row " + String(first + BigInt(row)) + ", " + (sqlite ? sqliteClass(value)+" · " : duckdb ? page.columns[col].nativeType+" · " : "") + display : undefined}
          className={numeric(value) ? "sql-numeric" : ""} onFocus={() => select([row, col])} onClick={() => select([row, col])}
          onDoubleClick={inspect} onKeyDown={event => key(event, row, col)}>
          <span className={value.kind === "null" ? "sql-null" : (("value" in value && value.value === "") || ((value.kind === "bytes" || value.kind === "native_binary") && !value.value.length)) ? "sql-empty" : undefined}>
            {display}</span>{sqlite && <small className="sqlite-storage-class">{sqliteClass(value)}</small>}</td>;
      })}</tr>)}</tbody>
  </table></div>;
}
