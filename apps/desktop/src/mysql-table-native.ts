import { invoke } from "./native";
import type { MysqlCatalogSource, MysqlGridEdit, MysqlTableDirection, MysqlTableField, MysqlTableResolution, MysqlTableSnapshot, TableQuery, Value } from "../../../packages/contracts/src/index";
import { gridValueKind, type GridValueKind } from "./grid-edit-controls";
import { sameMysqlSource } from "./mysql-sql-native";
import { sqlValueText } from "./sql-result-grid";

type Owner = { source: MysqlCatalogSource; dataId: string };
type Versioned = Owner & { version: number };
const call = (name: string, args: object) => invoke<MysqlTableSnapshot>("mysql_table_" + name, { ...args });

export const mysqlTable = {
  open: (source: MysqlCatalogSource, pageId: string, objectName: string, requestId: string) =>
    call("open", { source, pageId, objectName, requestId }),
  status: (owner: Owner) => call("status", owner),
  page: (owner: Versioned, direction: MysqlTableDirection, query?: TableQuery, columns?: string[], readToken?: string) =>
    call("page", { ...owner, direction, query, columns, readToken }),
  stage: (owner: Versioned, rowIndex: number | null, columnIndex: number, proposed: Value) =>
    call("stage", { ...owner, rowIndex, columnIndex, proposed }),
  stageGrid: (owner: Versioned, edit: MysqlGridEdit) => call("grid_stage", { ...owner, edit }),
  review: (owner: Versioned) => call("review", owner),
  apply: (owner: Owner, reviewId: string) => call("apply", { ...owner, reviewId }),
  resolve: (owner: Versioned, action: MysqlTableResolution) => call("resolve", { ...owner, action }),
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
      (snapshot.keyColumns && snapshot.keyColumns.some(column => !Number.isInteger(column) || column < 0 || column >= width)) ||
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

const integerWidths: Record<string, bigint> = { tinyint: 8n, smallint: 16n, mediumint: 24n, int: 32n, bigint: 64n };

function validMysqlDate(text: string) {
  const parts = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text);
  if (!parts) return false;
  const [, yearText, monthText, dayText] = parts;
  const year = Number(yearText), month = Number(monthText), day = Number(dayText);
  return year >= 1000 && month >= 1 && month <= 12 &&
    day >= 1 && day <= new Date(Date.UTC(year, month, 0)).getUTCDate();
}

function validMysqlClock(text: string, scale: number, duration: boolean) {
  const parts = /^(-?)(\d{1,3}):(\d{2}):(\d{2})(?:\.(\d+))?$/.exec(text);
  if (!parts) return false;
  const [, sign, hour, minute, second, fraction = ""] = parts;
  return (duration || !sign && hour.length === 2) && Number(hour) <= (duration ? 838 : 23) &&
    Number(minute) <= 59 && Number(second) <= 59 && fraction.length <= scale;
}

export function typedTableInput(field: MysqlTableField, input: string, nullValue: boolean): Value | null {
  if (nullValue) return field.nullable ? {kind:"null"} : null;
  if (field.editKind === "text") return new TextEncoder().encode(input).length <= 16 * 1024 ? {kind:"text",value:input} : null;
  if (field.editKind === "json") {
    if (new TextEncoder().encode(input).length > 16 * 1024) return null;
    try { JSON.parse(input); return {kind:"json",value:input}; } catch { return null; }
  }
  if (!field.editKind && /^(?:var)?binary\b/.test(field.nativeType)) {
    const hex = input.replace(/^0x|^\\x/i, "");
    if (hex.length > 32 * 1024 || !/^(?:[0-9a-f]{2})*$/i.test(hex)) return null;
    return {kind:"bytes", value:hex.match(/../g)?.map(byte => parseInt(byte, 16)) ?? []};
  }
  if (field.editKind === "enum") return field.options.includes(input) ? {kind:"text",value:input} : null;
  if (input.length > 128) return null;
  switch (field.editKind) {
    case "int64": case "uint64": {
      const signed = field.editKind === "int64";
      if (input.length > 21 || !(signed ? /^-?\d+$/ : /^\d+$/).test(input)) return null;
      const bits = integerWidths[field.nativeType.toLowerCase().split(/[ (]/, 1)[0]];
      if (!bits) return null;
      const value = BigInt(input);
      const edge = 1n << (signed ? bits - 1n : bits);
      return value >= (signed ? -edge : 0n) && value < edge ? {kind:field.editKind,value:input} : null;
    }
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
      return validMysqlDate(input) ? {kind:"temporal",value:input} : null;
    case "datetime": {
      const scale = Number(/\((\d+)\)/.exec(field.nativeType)?.[1] ?? 0);
      const timestamp = /^timestamp\b/i.test(field.nativeType);
      const cleaned = timestamp ? input.replace(/(?:Z|\+00:00)$/, "") : input;
      const date = cleaned.slice(0, 10), clock = cleaned.slice(11);
      return /[ T]/.test(cleaned[10] ?? "") && validMysqlDate(date) && validMysqlClock(clock, scale, false) ?
        {kind:"temporal",value:input} : null;
    }
    case "time": {
      const scale = Number(/\((\d+)\)/.exec(field.nativeType)?.[1] ?? 0);
      return validMysqlClock(input, scale, true) ? {kind:"temporal",value:input} : null;
    }
    case "boolean":
      return input === "true" || input === "false" ? {kind:"bool",value:input === "true"} : null;
    default: return null;
  }
}

export function mysqlGridKind(field: MysqlTableField): GridValueKind {
  return field.editKind === "enum" || field.editKind === "json" || field.editKind === "boolean"
    ? field.editKind : gridValueKind(field.nativeType);
}

export function mysqlRowKey(snapshot: MysqlTableSnapshot, row?: (Value | null)[]) {
  const keys = snapshot.keyColumns ?? (snapshot.keyColumn === null ? [] : [snapshot.keyColumn]);
  if (!row || !keys.length) return null;
  const values = keys.map(index => row[index]);
  return values.some(value => !value || value.kind === "null") ? null : JSON.stringify(values);
}

export function sameValues(left: (Value | null)[] | null, right: (Value | null)[]) {
  return left?.length===right.length && left.every((value,index)=>JSON.stringify(value)===JSON.stringify(right[index]));
}

export function sameMysqlGridValue(field: MysqlTableField, left: Value, right: Value | null) {
  if (!right || left.kind!==right.kind) return false;
  if (left.kind==="null" || right.kind==="null") return true;
  if (left.value===right.value) return true;
  if (left.kind==="bytes" && right.kind==="bytes") {
    return left.value.length === right.value.length && left.value.every((byte, index) => byte === right.value[index]);
  }
  if ((left.kind==="int64" || left.kind==="uint64") &&
      typeof right.value==="string" && /^-?\d+$/.test(left.value) && /^-?\d+$/.test(right.value)) {
    return BigInt(left.value)===BigInt(right.value);
  }
  if (left.kind==="temporal" && right.kind==="temporal" && field.editKind!=="date") {
    const normalize=(value:string)=>value.replace("T"," ").replace(/(?:Z|\+00:00)$/,"")
      .replace(/^(-?)(\d):/,(_,sign,hour)=>sign+"0"+hour+":").replace(/(\.\d*?[1-9])0+$/,"$1").replace(/\.0+$/,"")
      .replace(/^-0+:00:00$/,"00:00:00");
    return normalize(left.value)===normalize(right.value);
  }
  return false;
}
