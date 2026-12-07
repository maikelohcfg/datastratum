import { useRef, type KeyboardEvent, type ReactNode } from "react";
import { GridRowCheckbox, type GridRowSelection } from "./grid-edit-controls";

export type Position = {row:number;column:number};
export type RowGridControls = {
  position:Position;select:(p:Position)=>void;inspect:(p:Position)=>void;edit:(p:Position)=>void;
  page:(direction:"previous"|"next")=>void;
};
type GridProps = RowGridControls & {
  columns:{name:string;declaration:string;key:boolean}[];rowKeys:(string|number)[];
  display:(row:number,column:number,full?:boolean)=>ReactNode;rowName:(row:number)=>string;
  label:(row:number,column:number)=>string;
  canEdit?:(point:Position)=>boolean;
  inlineEditor?:(row:number,column:number)=>ReactNode;
  selection?: GridRowSelection;
};
export function TableRowGrid({columns,rowKeys,display,rowName,label,position,select,inspect,edit,page,canEdit,inlineEditor,selection}:GridProps) {
  const rowCount=rowKeys.length;
  const pageKeys = selection ? rowKeys.map((_, row) => selection.rowKey(row)).filter(key => key !== null) : [];
  const selectedCount = pageKeys.filter(key => selection?.keys.has(key)).length;
  const root = useRef<HTMLDivElement>(null);
  function move(event: KeyboardEvent, row: number, column: number, compact=false) {
    let r = row, c = column;
    switch (event.key) {
      case "ArrowRight": c++; break;
      case "ArrowLeft": c--; break;
      case "ArrowDown": r++; break;
      case "ArrowUp": r--; break;
      case "Home": c=0; break;
      case "End": c=columns.length-1; break;
      case "Enter": event.preventDefault(); inspect({row,column}); return;
      case "F2": event.preventDefault(); edit({row,column}); return;
      case " ": {
        const key = selection?.rowKey(row);
        if (key && (event.shiftKey || event.ctrlKey || event.metaKey)) {
          event.preventDefault();
          selection?.toggle(key, event.shiftKey);
        }
        return;
      }
      case "PageUp": case "PageDown": event.preventDefault(); page(event.key === "PageUp" ? "previous" : "next"); return;
      default: return;
    }
    event.preventDefault();
    r = Math.max(0, Math.min(rowCount-1,r)); c = Math.max(0, Math.min(columns.length-1,c));
    select({row:r,column:c});
    root.current?.querySelector<HTMLElement>(compact ? '[data-field="'+c+'"]' : '[data-cell="' + r + '-' + c + '"]')?.focus();
  }
  function doubleClick(row:number,column:number) {
    const point={row,column};
    if (canEdit?.(point)) edit(point); else inspect(point);
  }
  return <div className="mt-row-body" ref={root}>
    <div className="mt-grid-clip"><table role="grid" aria-label="Table data rows" aria-readonly={!canEdit}><thead><tr>
      {selection && <th scope="col" className="grid-row-check"><GridRowCheckbox label="Select current page"
        checked={!!pageKeys.length && selectedCount === pageKeys.length} partial={selectedCount > 0 && selectedCount < pageKeys.length}
        disabled={!pageKeys.length} toggle={selection.togglePage}/></th>}
      {columns.map((field,c) => <th scope="col" key={field.name} className={field.key?"mt-key":undefined}>
        <bdi>{field.name}</bdi><small>{field.declaration}</small></th>)}</tr></thead>
      <tbody>{rowKeys.map((key,r) => {
        const rowKey = selection?.rowKey(r);
        const checked = !!rowKey && !!selection?.keys.has(rowKey);
        return <tr key={key} data-row-selected={checked}>
          {selection && <td className="grid-row-check"><GridRowCheckbox label={"Select row " + rowName(r)}
            checked={checked} disabled={!rowKey} toggle={range => { if (rowKey) selection.toggle(rowKey, range); }}/></td>}
          {columns.map((_,c) =>
        <td key={c} role="gridcell" data-cell={r+"-"+c} aria-label={label(r,c)} aria-selected={position.row===r && position.column===c}
          tabIndex={position.row===r && position.column===c?0:-1} onFocus={() => select({row:r,column:c})}
          onClick={e => {
            if (e.target instanceof Element && e.target.closest(".mt-inline-editor")) return;
            if (rowKey && (e.shiftKey || e.metaKey || e.ctrlKey)) selection?.toggle(rowKey, e.shiftKey);
            e.currentTarget.focus();
          }}
          onDoubleClick={e => {if(!(e.target instanceof Element && e.target.closest(".mt-inline-editor")))doubleClick(r,c);}}
          onKeyDown={e => {if(e.target===e.currentTarget)move(e,r,c);}}>{inlineEditor?.(r,c) ?? display(r,c)}</td>)}</tr>;
      })}</tbody></table></div>
    {!!rowCount && <div className="mt-compact" aria-label="Selected row fields">
      <div className="mt-row-picks" role="group" aria-label="Rows on this page">
        {selection && <label><GridRowCheckbox label="Select current page" checked={!!pageKeys.length && selectedCount === pageKeys.length}
          partial={selectedCount > 0 && selectedCount < pageKeys.length} disabled={!pageKeys.length} toggle={selection.togglePage}/> Select page</label>}
        {rowKeys.map((key,r) => {
          const rowKey = selection?.rowKey(r);
          return <span key={key}>
            {rowKey && selection && <GridRowCheckbox label={"Select row " + rowName(r)} checked={selection.keys.has(rowKey)}
              toggle={range => selection.toggle(rowKey, range)}/>}
            <button aria-pressed={position.row===r} onClick={event => {
              if (rowKey && (event.shiftKey || event.metaKey || event.ctrlKey)) selection?.toggle(rowKey, event.shiftKey);
              select({row:r,column:position.column});
            }}>{rowName(r)}</button>
          </span>;
        })}
      </div>
      {columns.map((field,c) => {const editor=inlineEditor?.(position.row,c);return editor ? <div key={field.name} className="mt-field">{editor}</div> :
        <button key={field.name} className="mt-field" data-field={c} aria-pressed={position.column===c} aria-label={label(position.row,c)}
        onClick={() => select({row:position.row,column:c})} onDoubleClick={() => doubleClick(position.row,c)}
        onKeyDown={e=>move(e,position.row,c,true)}>
        <span><bdi>{field.name}</bdi><small>{field.declaration}</small></span><b>{display(position.row,c,true)}</b></button>;})}
    </div>}
    {!rowCount && <p className="mt-empty">No rows on this page.</p>}
  </div>;
}
