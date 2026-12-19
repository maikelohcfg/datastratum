import type {
  SqlServerGridDirection, SqlServerGridOpened, SqlServerGridPage, SqlServerGridReceipt,
  SqlServerGridVerification, TableChangeReview, TableEditRequest, TableQuery, Value,
} from "../../../packages/contracts/src/index";
import { invoke } from "./native";
import { nativeError, problem } from "./sqlserver-native";

export const sqlServerGrid = {
  open: (sessionId: string, objectId: number, workspaceKey?: string) =>
    invoke<SqlServerGridOpened>("sqlserver_grid_open", { sessionId, objectId, ...(workspaceKey && { workspaceKey }) }, { workspace: workspaceKey }),
  page: (sessionId: string, version: number, direction: SqlServerGridDirection, query: TableQuery | null, columns?: string[], offset?: number,
    key?: Value[], requestId?: string) =>
    invoke<SqlServerGridPage>("sqlserver_grid_page", { sessionId, version, direction, query, columns, offset, key, requestId }),
  count: (sessionId: string, version: number, requestId: string) =>
    invoke<string | null>("sqlserver_grid_count", { sessionId, version, requestId }),
  /** Stops the running count or page read with this request id on the server. */
  cancelCount: (sessionId: string, requestId: string) =>
    invoke<void>("sqlserver_grid_cancel_count", { sessionId, requestId }),
  review: (sessionId: string, version: number, changes: TableEditRequest[]) =>
    invoke<TableChangeReview>("sqlserver_grid_review", { sessionId, version, changes }),
  apply: (sessionId: string, reviewId: string) => invoke<SqlServerGridReceipt>("sqlserver_grid_apply", { sessionId, reviewId }),
  receipt: (sessionId: string, reviewId: string) => invoke<SqlServerGridReceipt | null>("sqlserver_grid_receipt", { sessionId, reviewId }),
  verify: (sessionId: string, reviewId: string) => invoke<SqlServerGridVerification>("sqlserver_grid_verify", { sessionId, reviewId }),
  close: (sessionId: string) => invoke<void>("sqlserver_grid_close", { sessionId }),
};

export function gridProblem(error: unknown, fallback: string) {
  if (nativeError(error)?.kind === "invalid") return "A value or operation does not fit its SQL Server column or the reviewed table.";
  return problem(error, fallback);
}

export function formatGridValue(value: Value) {
  if (value.kind === "null") return null;
  if (value.kind === "bytes" || value.kind === "native_binary") {
    return "0x" + value.value.map(byte => byte.toString(16).padStart(2, "0")).join("");
  }
  return String(value.value);
}

export function normalizeGridValue(type: string, value: string) {
  return ["datetime", "datetime2", "datetimeoffset", "smalldatetime"].includes(type)
    ? value.replace(/^(\d{4}-\d{2}-\d{2}) /, "$1T") : value;
}

export function parseGridValue(type: string, source: string): Value | null {
  const value = normalizeGridValue(type, source);
  switch (type) {
    case "bit": return value === "true" || value === "false" ? { kind: "bool", value: value === "true" } : null;
    case "tinyint": return /^\d+$/.test(value) ? { kind: "uint64", value } : null;
    case "bigint": case "int": case "smallint": return /^[+-]?\d+$/.test(value) ? { kind: "int64", value } : null;
    case "decimal": case "numeric": case "money": case "smallmoney":
      return /^[+-]?(?:\d+\.?\d*|\.\d+)$/.test(value) ? { kind: "decimal", value } : null;
    case "float": case "real":
      return /^[+-]?(?:\d+\.?\d*|\.\d+)(?:[Ee][+-]?\d+)?$/.test(value) ? { kind: "float", value } : null;
    case "binary": case "varbinary": case "timestamp": {
      const hex = value.replace(/^0x/i, "");
      return /^(?:[A-Fa-f0-9]{2})*$/.test(hex)
        ? { kind: "bytes", value: Array.from(hex.matchAll(/../g), pair => parseInt(pair[0], 16)) } : null;
    }
    case "uniqueidentifier": return value ? { kind: "uuid", value } : null;
    case "date": case "time": case "datetime": case "datetime2": case "datetimeoffset": case "smalldatetime":
      return value ? { kind: "temporal", value } : null;
    default: return { kind: "text", value };
  }
}

export function matchesGridBinding(type: string, nativeType:string, input: string | null, bound: string | null) {
  if(input===bound)return true;
  if(input===null || bound===null)return false;
  const value=parseGridValue(type,input);
  if(!value)return false;
  if(value.kind==="bytes")return formatGridValue(value)===bound.toLowerCase();
  if(value.kind==="int64" || value.kind==="uint64")return BigInt(value.value).toString()===bound;
  if(value.kind==="decimal"){
    const normalize=(text:string)=>{
      const [whole,fraction=""]=text.replace(/^[+-]/,"").split(".");
      const digits=(whole.replace(/^0+/,"")||"0")+"."+fraction.replace(/0+$/,"");
      return text.startsWith("-") && digits!=="0." ? "-"+digits : digits;
    };
    return /^-?\d+(?:\.\d+)?$/.test(bound) && normalize(value.value)===normalize(bound);
  }
  if(value.kind==="float"){
    const inputNumber=Number(value.value), boundNumber=Number(bound);
    const lowPrecision=type==="real" || Number(/^float\((\d+)\)$/i.exec(nativeType)?.[1]??53)<=24;
    return Number.isFinite(inputNumber) && Number.isFinite(boundNumber) &&
      (lowPrecision?Math.fround(inputNumber)===Math.fround(boundNumber):inputNumber===boundNumber);
  }
  return false;
}
