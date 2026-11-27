import { useRef, type KeyboardEvent } from "react";
import type { MysqlTableSnapshot } from "../../../packages/contracts/src/index";
import { accessibleIdentifier } from "./catalog-identifier";
import { dataValue } from "./mysql-table-native";

export type Position = { row: number; column: number };
type Props = {
  snapshot:MysqlTableSnapshot; position:Position; select:(p:Position)=>void;
  inspect:(p:Position)=>void; edit:(p:Position)=>void; page:(direction:"previous"|"next")=>void;
};

export function draftRow(snapshot: MysqlTableSnapshot, index: number) {
  const key = snapshot.keyColumn, row = snapshot.rows[index], before = snapshot.draft?.row;
  return key !== null && !!row?.[key] && !!before && row[key]?.kind === before[key]?.kind &&
    dataValue(row[key], true) === dataValue(before[key], true);
}

export function MysqlTableGrid({ snapshot:s, position, select, inspect, edit, page }: Props) {
  const root = useRef<HTMLDivElement>(null);
  function move(event: KeyboardEvent, row: number, column: number) {
    let r = row, c = column;
    switch (event.key) {
      case "ArrowRight": c++; break;
      case "ArrowLeft": c--; break;
      case "ArrowDown": r++; break;
      case "ArrowUp": r--; break;
      case "Home": c=0; break;
      case "End": c=s.columns.length-1; break;
      case "Enter": event.preventDefault(); inspect({row,column}); return;
      case "F2": event.preventDefault(); edit({row,column}); return;
      case "PageUp": case "PageDown": event.preventDefault(); page(event.key === "PageUp" ? "previous" : "next"); return;
      default: return;
    }
    event.preventDefault();
    r = Math.max(0, Math.min(s.rows.length-1,r)); c = Math.max(0, Math.min(s.columns.length-1,c));
    select({row:r,column:c});
    root.current?.querySelector<HTMLElement>('[data-cell="' + r + '-' + c + '"]')?.focus();
  }
  function display(row: number, column: number, full = false) {
    const changed = draftRow(s,row) && s.draft?.column === column;
    const value = s.rows[row][column];
    return changed && s.draft
      ? <><del>{dataValue(s.draft.row[column],true)}</del><ins>{s.draft.decimal}</ins></>
      : <span className={!value || value.kind === "null" || ("value" in value && (value.value === "" || Array.isArray(value.value) && !value.value.length)) ? "mt-null" : undefined}>{dataValue(value,full)}</span>;
  }
  const rowName = (row: number) => s.keyColumn === null ? "Sample row " + (row+1) :
    s.columns[s.keyColumn].name + " = " + dataValue(s.rows[row][s.keyColumn]);
  const label = (row: number, column: number) => (accessibleIdentifier(s.columns[column].name) ?? s.columns[column].name) +
    ", row " + (row+1) + ", " + dataValue(s.rows[row][column]) + (draftRow(s,row) && s.draft?.column === column ? ", staged " + s.draft.decimal : "");
  return <div className="mt-row-body" ref={root}>
    <div className="mt-grid-clip"><table role="grid" aria-label="Table data rows" aria-readonly="true"><thead><tr>
      {s.columns.map((field,c) => <th scope="col" key={field.name} className={c===s.keyColumn?"mt-key":undefined}>
        <bdi>{field.name}</bdi><small>{field.nativeType}</small></th>)}</tr></thead>
      <tbody>{s.rows.map((row,r) => <tr key={r}>{row.map((_,c) =>
        <td key={c} role="gridcell" data-cell={r+"-"+c} aria-label={label(r,c)} aria-selected={position.row===r && position.column===c}
          tabIndex={position.row===r && position.column===c?0:-1} onFocus={() => select({row:r,column:c})}
          onClick={e => e.currentTarget.focus()} onDoubleClick={() => inspect({row:r,column:c})}
          onKeyDown={e => move(e,r,c)}>{display(r,c)}</td>)}</tr>)}</tbody></table></div>
    {!!s.rows.length && <div className="mt-compact" aria-label="Selected row fields">
      <div className="mt-row-picks" role="group" aria-label="Rows on this page">{s.rows.map((_,r) =>
        <button key={r} aria-pressed={position.row===r} onClick={() => select({row:r,column:position.column})}>{rowName(r)}</button>)}</div>
      {s.columns.map((field,c) => <button key={field.name} className="mt-field" aria-pressed={position.column===c} aria-label={label(position.row,c)}
        onClick={() => select({row:position.row,column:c})} onDoubleClick={() => inspect({row:position.row,column:c})}
        onKeyDown={e => { if(e.key==="F2" || e.key==="Enter") { e.preventDefault(); (e.key==="F2"?edit:inspect)({row:position.row,column:c}); } }}>
        <span><bdi>{field.name}</bdi><small>{field.nativeType}</small></span><b>{display(position.row,c,true)}</b></button>)}
    </div>}
    {!s.rows.length && <p className="mt-empty">No rows on this page.</p>}
  </div>;
}
