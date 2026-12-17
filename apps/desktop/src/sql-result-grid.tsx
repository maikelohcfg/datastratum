import { useLayoutEffect, useRef, useState } from "react";
import type { KeyboardEvent } from "react";
import type { Column, MysqlEditorCell, Value } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";

export function sqlValueText(value: MysqlEditorCell, complete: boolean, mysql: boolean): string {
  switch (value.kind) {
    case "omitted": return "Value omitted · " + new Intl.NumberFormat().format(value.bytes) + " bytes";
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
export const sqliteClass = (value: Value | MysqlEditorCell) => {
  switch (value.kind) {
    case "null": return "NULL";
    case "int64": return "INTEGER";
    case "float": return "REAL";
    case "bytes": return "BLOB";
    case "text": case "native_binary": return "TEXT";
    default: return "Unknown";
  }
};
const numeric = (value: MysqlEditorCell) => ["int64", "uint64", "decimal", "float"].includes(value.kind);
export function CellInspector({ value, column, row, close, query, sqlite = false, duckdb = false }: { value: MysqlEditorCell; column: Column; row: string; close: () => void; query?:string; sqlite?:boolean; duckdb?:boolean }) {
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
    {value.kind==="omitted" ? <p>{sqlValueText(value,true,true)}. The exact value exceeds the result grid’s display budget.</p> :
      <pre tabIndex={0} aria-label="Exact value">{(!query || sqlite || duckdb) && (value.kind === "text" || value.kind === "native_text") ? value.value : sqlValueText(value, true, !!query && !duckdb)}</pre>}
    {(value.kind === "text" || value.kind === "native_text") && <small>{value.value === "" ? "Empty text" : "Text"} · {new TextEncoder().encode(value.value).length} UTF-8 bytes</small>}
    {value.kind === "null" && <small>SQL NULL</small>}
    {query && ["int64","uint64","decimal"].includes(value.kind) && <small>{value.kind === "decimal" ? "Exact decimal" : "Exact integer"}</small>}
    {(value.kind === "bytes" || value.kind === "native_binary") && <small>{value.value.length} bytes · hexadecimal{sqlite && value.kind === "native_binary" ? " · invalid UTF-8 TEXT" : ""}</small>}
  </dialog>;
}
export function ResultGrid({ page, first, select, selected, inspect, turn, mysql = false, sqlite = false, duckdb = false }: {
  page: {columns:Column[];page:{rows:MysqlEditorCell[][]}}; first: bigint; selected: [number, number]; select: (cell: [number, number]) => void;
  inspect: () => void; turn: (direction: number) => void; mysql?:boolean; sqlite?:boolean; duckdb?:boolean;
}) {
  const table = useRef<HTMLTableElement>(null),box=useRef<HTMLDivElement>(null);
  const [viewport,setViewport]=useState({x:0,y:0,width:800,height:300});
  const focus=useRef<[number,number]|null>(null);
  const rows=page.page.rows,columnCount=page.columns.length;
  const virtual=rows.length>80 || columnCount>12 || rows.length*columnCount>720;
  const gutter=Math.max(54,String(first+BigInt(rows.length)).length*8+22),header=44,rowHeight=sqlite ? 48 : 36;
  const width=Math.max(172,Math.floor((viewport.width-gutter)/Math.max(1,columnCount)));
  const fromRow=virtual ? Math.max(0,Math.floor((viewport.y-header)/rowHeight)-3) : 0;
  const toRow=virtual ? Math.min(rows.length,Math.ceil((viewport.y+viewport.height)/rowHeight)+3) : rows.length;
  const fromCol=virtual ? Math.max(0,Math.floor((viewport.x-gutter)/width)-2) : 0;
  const toCol=virtual ? Math.min(columnCount,Math.ceil((viewport.x+viewport.width)/width)+2) : columnCount;
  const before=fromCol*width,after=(columnCount-toCol)*width;
  const inside=selected[0]>=fromRow && selected[0]<toRow && selected[1]>=fromCol && selected[1]<toCol;
  const updateViewport=()=>{const n=box.current;if(n)setViewport(v=>n.scrollLeft===v.x && n.scrollTop===v.y && n.clientWidth===v.width && n.clientHeight===v.height ? v :
    {x:n.scrollLeft,y:n.scrollTop,width:n.clientWidth,height:n.clientHeight});};
  useLayoutEffect(()=>{
    const node=box.current;if(!virtual || !node)return;
    node.scrollTop=0;node.scrollLeft=0;updateViewport();const observer=new ResizeObserver(updateViewport);
    observer.observe(node);return ()=>observer.disconnect();
  },[virtual,page]);
  useLayoutEffect(()=>{
    const next=focus.current;if(!next)return;
    const cell=table.current?.querySelector<HTMLElement>('[data-row="'+next[0]+'"][data-col="'+next[1]+'"]');
    if(cell){cell.focus({preventScroll:true});focus.current=null;}
  });
  function move(dest:[number,number]){
    select(dest);
    const grid=box.current;if(!grid)return;
    if(!virtual){table.current?.rows[dest[0]+1]?.cells[dest[1]+1]?.focus();return;}
    focus.current=dest;
    const left=gutter+dest[1]*width,top=header+dest[0]*rowHeight;
    if(left<grid.scrollLeft+gutter)grid.scrollLeft=Math.max(0,left-gutter);
    else if(left+width>grid.scrollLeft+grid.clientWidth)grid.scrollLeft=left+width-grid.clientWidth;
    if(top<grid.scrollTop+header)grid.scrollTop=Math.max(0,top-header);
    else if(top+rowHeight>grid.scrollTop+grid.clientHeight)grid.scrollTop=top+rowHeight-grid.clientHeight;
    updateViewport();
    const cell=table.current?.querySelector<HTMLElement>('[data-row="'+dest[0]+'"][data-col="'+dest[1]+'"]');
    if(cell){cell.focus({preventScroll:true});focus.current=null;}
  }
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
    move(dest);
  }
  const visibleColumns=page.columns.slice(fromCol,toCol);
  const spacer=(height:number)=>height>0 && <tr aria-hidden="true"><td className="sql-spacer" colSpan={1+visibleColumns.length+Number(!!before)+Number(!!after)} style={{height}}/></tr>;
  return <div className="sql-grid-scroll" ref={box} onScroll={virtual?updateViewport:undefined} tabIndex={virtual && !inside && rows.length?0:-1}
    onFocus={e=>{if(virtual && e.target===e.currentTarget && rows.length)move([Math.min(rows.length-1,Math.max(0,Math.floor(viewport.y/rowHeight))),fromCol]);}}>
    <table className={"sql-grid"+(virtual?" sql-grid-virtual":"")} ref={table} role="grid" aria-label={mysql || sqlite || duckdb ? "Read-only query result" : "Read-only result"} aria-readonly="true"
      aria-rowcount={rows.length+1} aria-colcount={columnCount+1} style={virtual ? {width:gutter+width*columnCount,tableLayout:"fixed"} : undefined}>
    {virtual && <colgroup><col style={{width:gutter}}/>{before>0 && <col style={{width:before}}/>}
      {visibleColumns.map((_,c)=><col key={fromCol+c} style={{width}}/>)}{after>0 && <col style={{width:after}}/>}</colgroup>}
    <thead><tr aria-rowindex={1} style={virtual?{height:header}:undefined}><th scope="col" className="row-number">#</th>
      {before>0 && <th className="sql-spacer" aria-hidden="true"/>}{visibleColumns.map((column,c)=>
      <th scope="col" aria-colindex={fromCol+c+2} key={fromCol+c} title={column.nativeType}>{column.name}<small>{column.nativeType}</small></th>)}
      {after>0 && <th className="sql-spacer" aria-hidden="true"/>}</tr></thead>
    <tbody>{virtual && spacer(fromRow*rowHeight)}{rows.slice(fromRow,toRow).map((cells,i)=>{const row=fromRow+i;return <tr key={row} aria-rowindex={row+2} style={virtual?{height:rowHeight}:undefined}>
      <th scope="row" className="row-number">{String(first + BigInt(row))}</th>{before>0 && <td className="sql-spacer" aria-hidden="true"/>}
      {cells.slice(fromCol,toCol).map((value,c)=>{const col=fromCol+c;
        const active = row === selected[0] && col === selected[1];
        const display = sqlValueText(value, false, mysql || sqlite && value.kind !== "text");
        return <td role="gridcell" key={col} data-row={row} data-col={col} aria-colindex={col+2} tabIndex={active ? 0 : -1} aria-selected={active}
          aria-label={mysql || sqlite || duckdb ? page.columns[col].name + ", row " + String(first + BigInt(row)) + ", " +
            (duckdb ? page.columns[col].nativeType+" · " : "") + display + (sqlite ? " · " + sqliteClass(value) : "") : undefined}
          className={numeric(value) ? "sql-numeric" : ""} onFocus={() => select([row, col])} onClick={() => select([row, col])}
          onDoubleClick={inspect} onKeyDown={event => key(event, row, col)}>
          <span className={value.kind === "null" ? "sql-null" : value.kind === "omitted" ? "sql-omitted" : (("value" in value && value.value === "") || ((value.kind === "bytes" || value.kind === "native_binary") && !value.value.length)) ? "sql-empty" : undefined}>
            {display}</span>{sqlite && <>{" "}<small className="sqlite-storage-class">{sqliteClass(value)}</small></>}</td>;
      })}{after>0 && <td className="sql-spacer" aria-hidden="true"/>}</tr>;})}{virtual && spacer((rows.length-toRow)*rowHeight)}</tbody>
  </table></div>;
}
