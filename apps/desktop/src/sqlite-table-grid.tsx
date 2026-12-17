import type {SqliteTableSnapshot} from "../../../packages/contracts/src/index";
import {catalogText} from "./catalog-identifier";
import {cellText, isDraftRow, rowIdentity, storage} from "./sqlite-table-native";
import {TableRowGrid, type RowGridControls} from "./table-row-grid";
import type {ComponentProps} from "react";
import {sqliteSelectionKey} from "./sqlite-grid-edit";
import {textLabel} from "./table-values";

export function SqliteTableGrid({snapshot:s,...controls}:RowGridControls & {snapshot:SqliteTableSnapshot} &
  Pick<ComponentProps<typeof TableRowGrid>, "canEdit" | "editing" | "inlineEditor" | "selection" | "interactions">) {
  const changed=(r:number,c:number)=>s.draft?.column===c && isDraftRow(s,s.rows[r].values);
  const staged=(r:number)=>s.batch?.changes.find(change=>change.original &&
    sqliteSelectionKey(s,change.original)===sqliteSelectionKey(s,s.rows[r].values));
  function display(r:number,c:number,full=false) {
    const value=s.rows[r].values[c];
    const change=staged(r),field=change?.fields.find(f=>f.column===c);
    if(field)return <><del>{cellText(value,full)}</del><ins>{textLabel(field.value,full)}</ins></>;
    if(change?.action==="delete")return <del>{cellText(value,full)}</del>;
    return <>{changed(r,c) && s.draft ? <><del>{cellText(s.draft.row[c])}</del><ins>{s.draft.integer}</ins></>
      : <span className={value==null || value.kind==="null" ? "mt-null":undefined}>{cellText(value,full)}</span>}
      {" "}<small className="st-storage">{storage(value)}</small></>;
  }
  return <TableRowGrid {...controls} columns={s.columns.map((f,i)=>({name:catalogText(f.name).text,
    declaration:f.declaredType?catalogText(f.declaredType).text:"Undeclared",key:s.keyColumns.includes(i)}))}
    rowKeys={s.rows.map(row=>row.rowId)} rowName={r=>rowIdentity(s,s.rows[r].values,r)} display={display}
    label={(r,c)=>{
      const change = staged(r), field = change?.fields.find(field => field.column === c);
      const value = s.rows[r].values[c];
      return catalogText(s.columns[c].name).label + ", row " + (r+1) + ", " + cellText(value) + " · " + storage(value) +
        (change?.action === "delete" ? ", staged for deletion" : field ? ", staged " + textLabel(field.value) :
          changed(r,c) ? ", staged " + s.draft!.integer : "");
    }}/>;
}
