import { invoke } from "./native";
import type { MysqlCatalogSource, MysqlTableField, MysqlTableSnapshot, Value } from "../../../packages/contracts/src/index";
import { sameMysqlSource } from "./mysql-sql-native";
import { sqlValueText } from "./sql-result-grid";

type Owner = { source: MysqlCatalogSource; dataId: string };
type Versioned = Owner & { version: number };
const call = (name: string, args: object) => invoke<MysqlTableSnapshot>("mysql_table_" + name, { ...args });

export const mysqlTable = {
  open: (source: MysqlCatalogSource, pageId: string, objectName: string, requestId: string) =>
    call("open", { source, pageId, objectName, requestId }),
  status: (owner: Owner) => call("status", owner),
  page: (owner: Versioned, direction: "refresh" | "next" | "previous") => call("page", { ...owner, direction }),
  stage: (owner: Versioned, rowIndex: number | null, columnIndex: number, proposed: Value) =>
    call("stage", { ...owner, rowIndex, columnIndex, proposed }),
  review: (owner: Versioned) => call("review", owner),
  apply: (owner: Owner, reviewId: string) => call("apply", { ...owner, reviewId }),
  resolve: (owner: Versioned, action: "discard" | "rebase" | "archive") => call("resolve", { ...owner, action }),
  verify: (owner: Owner, reviewId: string) => call("verify", { ...owner, reviewId }),
  fresh: (owner: Owner, requestId: string) => call("fresh", { ...owner, requestId }),
  close: (owner: Owner) => invoke<void>("mysql_table_close", { ...owner }),
};

export function checkedTable(snapshot: MysqlTableSnapshot, source: MysqlCatalogSource, objectName: string, dataId?: string) {
  if (!snapshot?.dataId || !sameMysqlSource(snapshot.source, source) || snapshot.objectName !== objectName ||
      (dataId !== undefined && snapshot.dataId !== dataId) || !Number.isSafeInteger(snapshot.version) ||
      !Array.isArray(snapshot.columns) || !Array.isArray(snapshot.rows) ||
      snapshot.rows.some(row => !Array.isArray(row) || row.length !== snapshot.columns.length)) {
    throw new Error("The returned data did not match this table and session.");
  }
  const width = snapshot.columns.length;
  if (!Number.isInteger(snapshot.page) || snapshot.page < 1 ||
      (snapshot.keyColumn !== null && (!Number.isInteger(snapshot.keyColumn) || snapshot.keyColumn < 0 || snapshot.keyColumn >= width)) ||
      (snapshot.draft && (snapshot.draft.row?.length !== width || !snapshot.columns[snapshot.draft.column])) ||
      (snapshot.receipt?.current && snapshot.receipt.current.length !== width)) {
    throw new Error("The returned row or field identity was incomplete.");
  }
  return snapshot;
}

export function dataValue(value: Value | null, complete = false) {
  return value === null ? "Value unavailable" : sqlValueText(value, complete, true);
}

export function dataError(reason: unknown) {
  if (reason instanceof Error) return reason.message;
  if (typeof reason === "string") return reason;
  const diagnostic = reason as { message?:string; code?:number; sqlstate?:string } | null;
  return [diagnostic?.message || "The Table Data request could not be confirmed.", diagnostic?.code,
    diagnostic?.sqlstate && "SQLSTATE " + diagnostic.sqlstate].filter(item => item !== null && item !== undefined && item !== "").join(" · ");
}

export function typedTableInput(field: MysqlTableField, input: string, nullValue: boolean): Value | null {
  if (nullValue) return field.nullable ? {kind:"null"} : null;
  if (field.editKind === "text") return new TextEncoder().encode(input).length <= 16 * 1024 ? {kind:"text",value:input} : null;
  if (input.length > 128) return null;
  switch (field.editKind) {
    case "int64": case "uint64":
      return (field.editKind === "int64" ? /^-?\d+$/ : /^\d+$/).test(input) ? {kind:field.editKind,value:input} : null;
    case "decimal":
      if (!/^-?\d+(\.\d+)?$/.test(input)) return null;
      {
        const info=/^decimal\((\d+),(\d+)\)(?: (unsigned))?/i.exec(field.nativeType);
        if(!info || info[3] && input.startsWith("-"))return null;
        const scale=Number(info[2]), [whole,fraction=""]=input.replace(/^-/,"").split(".");
        const digits=whole.replace(/^0+/,"");
        if(digits.length>Number(info[1])-scale || fraction.length>scale)return null;
        const sign=input.startsWith("-") && /[1-9]/.test(digits+fraction)?"-":"";
        return {kind:"decimal",value:sign+(digits||"0")+(scale ? "."+fraction.padEnd(scale,"0") : "")};
      }
    case "date":
      return /^\d{4}-\d{2}-\d{2}$/.test(input) ? {kind:"temporal",value:input} : null;
    case "datetime":
      return /^\d{4}-\d{2}-\d{2}[ T]\d{2}:\d{2}:\d{2}(\.\d{1,6})?$/.test(input) ? {kind:"temporal",value:input} : null;
    default: return null;
  }
}
