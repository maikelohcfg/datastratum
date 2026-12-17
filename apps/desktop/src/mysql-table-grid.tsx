import type { MysqlTableSnapshot } from "../../../packages/contracts/src/index";
import type { ReactNode } from "react";
import { accessibleIdentifier } from "./catalog-identifier";
import { dataValue, mysqlRowKey } from "./mysql-table-native";
import type { GridRowSelection } from "./grid-edit-controls";

import {TableRowGrid, type Position, type GridInteractions} from "./table-row-grid";
export type {Position} from "./table-row-grid";
type Props = {
  snapshot:MysqlTableSnapshot; position:Position; select:(p:Position)=>void;
  inspect:(p:Position)=>void; edit:(p:Position)=>void; page:(direction:"previous"|"next")=>void;
  canEdit:(p:Position)=>boolean; inlineEditor:(row:number,column:number)=>ReactNode;
  editing?: Position;
  selection?: GridRowSelection;
  interactions: GridInteractions;
};

export function gridDraft(snapshot: MysqlTableSnapshot, index: number) {
  const key = mysqlRowKey(snapshot, snapshot.rows[index]);
  return key && snapshot.batch?.changes.find(change => mysqlRowKey(snapshot, change.original ?? undefined) === key) || undefined;
}
export function draftRow(snapshot: MysqlTableSnapshot, index: number) {
  const key = snapshot.keyColumn, row = snapshot.rows[index], before = snapshot.draft?.row;
  return key !== null && !!row?.[key] && !!before && row[key]?.kind === before[key]?.kind &&
    dataValue(row[key], true) === dataValue(before[key], true);
}

export function MysqlTableGrid({ snapshot:s, ...controls }: Props) {
  function display(row: number, column: number, full = false) {
    const changed = draftRow(s,row) && s.draft?.column === column;
    const staged = gridDraft(s, row);
    const field = staged?.fields.find(field => field.column === column);
    const value = s.rows[row][column];
    if (staged?.action === "delete") return <del>{dataValue(value,full)}</del>;
    if (field) return <><del>{dataValue(staged?.original?.[column] ?? null,full)}</del><ins>{dataValue(field.value,full)}</ins></>;
    return changed && s.draft
      ? <><del>{dataValue(s.draft.row[column],true)}</del><ins>{dataValue(s.draft.proposed,true)}</ins></>
      : <span className={!value || value.kind === "null" || ("value" in value && (value.value === "" || Array.isArray(value.value) && !value.value.length)) ? "mt-null" : undefined}>{dataValue(value,full)}</span>;
  }
  const keys = s.keyColumns ?? (s.keyColumn === null ? [] : [s.keyColumn]);
  const rowName = (row: number) => !keys.length ? "Row " + (row+1) :
    keys.map(key => s.columns[key].name + " = " + dataValue(s.rows[row][key])).join(", ");
  const label = (row: number, column: number) => {
    const staged = gridDraft(s, row);
    const pending = staged?.fields.find(field => field.column === column)?.value ??
      (draftRow(s,row) && s.draft?.column === column ? s.draft.proposed : undefined);
    return (accessibleIdentifier(s.columns[column].name) ?? s.columns[column].name) +
      ", row " + (row+1) + ", " + dataValue(s.rows[row][column]) +
      (staged?.action === "delete" ? ", staged for deletion" : pending ? ", staged " + dataValue(pending) : "");
  };
  return <TableRowGrid columns={s.columns.map((field,i)=>({name:field.name,declaration:field.nativeType,key:keys.includes(i)}))}
    rowKeys={s.rows.map((row,i)=>mysqlRowKey(s,row) ?? i)} display={display} rowName={rowName} label={label}
    {...controls}/>;
}
