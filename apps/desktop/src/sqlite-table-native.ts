import { invoke } from "./native";
import { catalogText } from "./catalog-identifier";
import type { SqliteCatalogError, SqliteCatalogObject, SqliteCatalogObjects, SqliteGridCommand, SqliteTableDirection, SqliteTableResolution, SqliteTableSnapshot, Value } from "../../../packages/contracts/src/index";
import { sqliteClass, sqlValueText } from "./sql-result-grid";

export type TableSelection = Pick<SqliteCatalogObjects, "pageId" | "schemaVersion"> & Pick<SqliteCatalogObject, "objectId" | "name" | "kind">;
type Owner = { sessionId: string; dataId: string };
type Versioned = Owner & { version: number };
const call = (name: string, args: object) => invoke<SqliteTableSnapshot>("sqlite_table_" + name, {...args});

export const sqliteTable = {
  open: (sessionId: string, selection: TableSelection, requestId: string) => call("open",{sessionId,pageId:selection.pageId,objectId:selection.objectId,requestId}),
  status: (owner: Owner) => call("status",owner),
  page: (owner: Versioned, direction: SqliteTableDirection, readToken?: string) =>
    call("page",readToken ? {...owner,direction,readToken} : {...owner,direction}),
  grid: (owner: Versioned, command: SqliteGridCommand, readToken?: string) =>
    call("grid",readToken ? {...owner,command,readToken} : {...owner,command}),
  stage: (owner: Versioned, rowId: string, column: number, integer: string) => call("stage",{...owner,rowId,column,integer}),
  review: (owner: Versioned) => call("review",owner),
  apply: (owner: Owner, reviewId: string) => call("apply",{...owner,reviewId}),
  resolve: (owner: Versioned, resolution: SqliteTableResolution) => call("resolve",{...owner,resolution}),
  verify: (owner: Owner, reviewId: string) => call("verify",{...owner,reviewId}),
  close: (owner: Owner) => invoke<void>("sqlite_table_close",{...owner}),
};

type Expected = Pick<SqliteTableSnapshot,"sessionId"|"requestId"|"objectName"|"objectKind"|"schemaVersion"|"access"> & {dataId?:string};
export function checkedData(s:SqliteTableSnapshot, expected:Expected) {
  if (!s?.dataId || s.sessionId!==expected.sessionId || s.requestId!==expected.requestId || s.access!==expected.access ||
    s.schemaVersion!==expected.schemaVersion || s.objectName!==expected.objectName || s.objectKind!==expected.objectKind ||
    (expected.dataId && s.dataId!==expected.dataId)) throw new Error("The returned rows belong to a different table or file session.");
  if (!Number.isSafeInteger(s.version) || !Number.isInteger(s.page) || s.page<1 || !Array.isArray(s.columns) ||
    !Array.isArray(s.rows) || !Array.isArray(s.keyColumns)) throw new Error("The native table reply is incomplete.");
  const validColumn=(index:number)=>Number.isInteger(index) && index>=0 && index<s.columns.length;
  if (s.keyColumns.some(i=>!validColumn(i)) || new Set(s.keyColumns).size!==s.keyColumns.length ||
    s.rows.some(r=>!r.rowId || !Array.isArray(r.values) || r.values.length!==s.columns.length) ||
    new Set(s.rows.map(r=>r.rowId)).size!==s.rows.length || s.draft && (!validColumn(s.draft.column) ||
    s.draft.row.length!==s.columns.length || s.draft.row[s.draft.column]?.kind!=="int64") ||
    s.batch && !Array.isArray(s.batch.changes) || s.batchReview && (s.batchReview.tabId!==s.dataId || s.batchReview.version!==s.batch.version) ||
    s.receipt?.current && s.receipt.current.length!==s.columns.length) throw new Error("The native row capture is incomplete.");
  return s;
}

export function tableError(cause:unknown) {
  if (cause instanceof Error) return cause.message;
  if (typeof cause==="string") return cause;
  const error=cause as Partial<SqliteCatalogError> | null;
  return [error?.message || "The Table Data request could not be confirmed.",error?.symbol,error?.code].filter(v=>v!=null).join(" · ");
}
export function integerValue(text:string) {
  if (text.length>64 || !/^[+-]?\d+$/.test(text)) return null;
  const n=BigInt(text);
  return BigInt.asIntN(64,n)===n ? n.toString() : null;
}
export function rowIdentity(s: Pick<SqliteTableSnapshot, "keyColumns" | "columns">, row: (Value | null)[], index?: number) {
  return s.keyColumns.length ? s.keyColumns.map(c => catalogText(s.columns[c].name).text + " = " +
    (row[c]?.kind === "native_binary" ? "TEXT bytes " : "") + cellText(row[c], true)).join(" · ")
    : index == null ? "Captured row" : "Row " + (index + 1);
}

export function cellText(value:Value|null, full=false) {
  return value ? sqlValueText(value,full,value.kind==="bytes" || value.kind==="native_binary") : "Value unavailable";
}
export function storage(value:Value|null) {return value ? sqliteClass(value) : "Unavailable";}
export function sameCell(left:Value|null,right:Value|null) {
  if(left==null || right==null)return left===right;
  if(left.kind!==right.kind)return false;
  if(left.kind==="null" || right.kind==="null")return true;
  if(Array.isArray(left.value)){
    const bytes=right.value;
    return Array.isArray(bytes) && left.value.length===bytes.length && left.value.every((byte,i)=>byte===bytes[i]);
  }
  return left.value===right.value;
}
export function isDraftRow(s:SqliteTableSnapshot, row:(Value|null)[]) {
  const d=s.draft;
  return !!d && s.keyColumns.length>0 && s.keyColumns.every(i=>sameCell(row[i],d.row[i]));
}
