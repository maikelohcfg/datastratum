import type { MysqlTableSnapshot } from "../../../packages/contracts/src/index";
import type { ReactNode } from "react";
import { accessibleIdentifier } from "./catalog-identifier";
import { dataValue } from "./mysql-table-native";

import {TableRowGrid, type Position} from "./table-row-grid";
export type {Position} from "./table-row-grid";
type Props = {
  snapshot:MysqlTableSnapshot; position:Position; select:(p:Position)=>void;
  inspect:(p:Position)=>void; edit:(p:Position)=>void; page:(direction:"previous"|"next")=>void;
  canEdit:(p:Position)=>boolean; inlineEditor:(row:number,column:number)=>ReactNode;
};

export function draftRow(snapshot: MysqlTableSnapshot, index: number) {
  const key = snapshot.keyColumn, row = snapshot.rows[index], before = snapshot.draft?.row;
  return key !== null && !!row?.[key] && !!before && row[key]?.kind === before[key]?.kind &&
    dataValue(row[key], true) === dataValue(before[key], true);
}

export function MysqlTableGrid({ snapshot:s, ...controls }: Props) {
  function display(row: number, column: number, full = false) {
    const changed = draftRow(s,row) && s.draft?.column === column;
    const value = s.rows[row][column];
    return changed && s.draft
      ? <><del>{dataValue(s.draft.row[column],true)}</del><ins>{dataValue(s.draft.proposed,true)}</ins></>
      : <span className={!value || value.kind === "null" || ("value" in value && (value.value === "" || Array.isArray(value.value) && !value.value.length)) ? "mt-null" : undefined}>{dataValue(value,full)}</span>;
  }
  const rowName = (row: number) => s.keyColumn === null ? "Sample row " + (row+1) :
    s.columns[s.keyColumn].name + " = " + dataValue(s.rows[row][s.keyColumn]);
  const label = (row: number, column: number) => (accessibleIdentifier(s.columns[column].name) ?? s.columns[column].name) +
    ", row " + (row+1) + ", " + dataValue(s.rows[row][column]) + (draftRow(s,row) && s.draft?.column === column ? ", staged " + dataValue(s.draft.proposed) : "");
  return <TableRowGrid columns={s.columns.map((field,i)=>({name:field.name,declaration:field.nativeType,key:i===s.keyColumn}))}
    rowKeys={s.rows.map((_,i)=>i)} display={display} rowName={rowName} label={label}
    {...controls}/>;
}
