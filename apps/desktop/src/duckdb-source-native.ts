import { invoke } from "./native";
import type {
  DuckdbSourceChoice, DuckdbSourceError, DuckdbSourceKind, DuckdbSourcePreview, DuckdbSourceReceipt, WorkbenchContext,
} from "../../../packages/contracts/src/index";

export type { DuckdbSourceKind, DuckdbSourceReceipt };
export const sourceLabel = { database: "DuckDB database", parquet: "Parquet file" };
export function duckdbDataRelations(receipt: DuckdbSourceReceipt) {
  const listed=receipt.dataTables ?? [];
  const included=new Set(listed.map(table=>table.tableId));
  return [...listed,...receipt.tables.filter(table=>!included.has(table.tableId)).map(table=>({...table,schema:"main"}))];
}

export function sourceProblem(reason: unknown, kind: DuckdbSourceKind) {
  const error = reason as Partial<DuckdbSourceError> | null;
  const titles: Record<DuckdbSourceError["kind"], string> = {
    missing: "File moved or missing", replaced: "Source file changed", protected: "Private DataStratum file",
    invalid: kind === "database" ? "Invalid DuckDB database" : "Invalid Parquet file", permission: "File access denied",
    stale: "Source selection changed", busy: kind === "database" ? "Database is locked" : "Source is busy",
    limit: "Source limit reached", unavailable: "Source unavailable",
  };
  const code = error?.kind && Object.hasOwn(titles, error.kind) ? error.kind : "unavailable";
  return { kind: code, title: titles[code], message: typeof error?.message === "string" ? error.message : "The native source operation could not be confirmed.",
    nativeType: typeof error?.nativeType === "string" ? error.nativeType : null };
}
export function sameSource(receipt: DuckdbSourceReceipt, expected: Pick<DuckdbSourceChoice,"selectionId"|"kind"|"name"|"path">, requestId: string) {
  return receipt.selectionId === expected.selectionId && receipt.requestId === requestId && receipt.kind === expected.kind
    && receipt.name === expected.name && receipt.path === expected.path && !!receipt.sessionId
    && !!receipt.databaseName && !!receipt.duckdbVersion && Array.isArray(receipt.tables)
    && receipt.tables.every(table => !!table.tableId && typeof table.name === "string")
    && new Set(receipt.tables.map(table => table.tableId)).size === receipt.tables.length
    && (receipt.dataTables === undefined || Array.isArray(receipt.dataTables) &&
      receipt.dataTables.every(table=>!!table.tableId && typeof table.schema==="string" && typeof table.name==="string") &&
      new Set(receipt.dataTables.map(table=>table.tableId)).size===receipt.dataTables.length)
    && (expected.kind === "database" || receipt.tables.length === 0 && !receipt.dataTables?.length);
}
export const duckdbSource = {
  async pick(kind: DuckdbSourceKind, workspace?: string | null) {
    const next = await invoke<DuckdbSourceChoice | null>("duckdb_source_select", { kind }, { workspace });
    if (next && (!next.selectionId || next.kind !== kind || !next.name || !next.path)) {
      if (next.selectionId) await duckdbSource.release(next.selectionId, workspace);
      throw new Error("Unconfirmed selection");
    }
    return next;
  },
  release: (selectionId: string, workspace?: string | null) => invoke<void>("duckdb_source_release", { selectionId }, { workspace }),
  async open(selected: DuckdbSourceChoice, requestId: string, workspace?: string | null, writable = false) {
    let result: WorkbenchContext;
    try {
      result = await invoke<WorkbenchContext>("duckdb_source_open", { selectionId: selected.selectionId, requestId, ...(writable?{writable:true}:{}) }, { workspace });
      if (result.state === "duckdb" && sameSource(result.receipt, selected, requestId) && !!result.receipt.writable === writable) return result.receipt;
    } catch (reason) {
      if (typeof reason === "object" && reason && "kind" in reason) throw reason;
    }
    result = await duckdbSource.read(workspace);
    if (result.state === "duckdb" && sameSource(result.receipt, selected, requestId) && !!result.receipt.writable === writable) return result.receipt;
    throw new Error("Unconfirmed source open");
  },
  status: (sessionId: string) => invoke<WorkbenchContext>("duckdb_source_status", { sessionId }),
  /** Read one workspace's status. A pane names its own workspace, never the one on screen. */
  read: (workspace?: string | null) => invoke<WorkbenchContext>("workbench_context", { retry: false }, { workspace }),
  disconnect: (sessionId: string) => invoke<WorkbenchContext>("workbench_disconnect", { sessionId }),
  async preview(sessionId: string, tableId: string | null) {
    const result = await invoke<DuckdbSourcePreview>("duckdb_source_preview", { sessionId, tableId });
    if (!result || result.sessionId !== sessionId || result.tableId !== tableId || !Array.isArray(result.columns)
      || !Array.isArray(result.rows) || result.rows.length > 25 || !result.columns.length
      || result.rows.some(row => !Array.isArray(row) || row.length !== result.columns.length)) throw new Error("Unconfirmed preview");
    return result;
  },
};
