import { invoke } from "@tauri-apps/api/core";
import type { MysqlCatalogSource, MysqlTableSnapshot, Value } from "../../../packages/contracts/src/index";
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
  stage: (owner: Versioned, rowIndex: number | null, columnIndex: number, decimal: string) =>
    call("stage", { ...owner, rowIndex, columnIndex, decimal }),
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

// Match DECIMAL(38,18) precision exactly. Converting through Number loses significant digits.
export function normalizedDecimal(input: string) {
  if (input.length > 60 || !/^-?\d+(?:\.\d{1,18})?$/.test(input)) return null;
  const [integral, fractional = ""] = input.replace(/^-/, "").split(".");
  const whole = integral.replace(/^0+(?=\d)/, "");
  if (whole.length > 20) return null;
  const sign = input.startsWith("-") && /[1-9]/.test(whole + fractional) ? "-" : "";
  return sign + whole + "." + fractional.padEnd(18, "0");
}
