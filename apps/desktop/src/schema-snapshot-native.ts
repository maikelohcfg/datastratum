import { invoke } from "@tauri-apps/api/core";
import type {
  SnapshotDefinitionsPage, SnapshotErrorInfo, SnapshotJob, SnapshotReceipt, SnapshotReceiptPage,
  SnapshotTablesPage, SnapshotSection,
} from "../../../packages/contracts/src/index";
import type { Target } from "./native";

export type Section = SnapshotSection;
const problem = "The response did not match the requested schema snapshot.";

export function captureError(cause: unknown): SnapshotErrorInfo | null {
  if (typeof cause !== "object" || cause === null || !("kind" in cause) || !("message" in cause)) return null;
  if (!["denied", "limit", "interrupted", "stale", "storage", "invalid"].includes(String(cause.kind)) || typeof cause.message !== "string") return null;
  return cause as SnapshotErrorInfo;
}
export function sameTarget(receipt: SnapshotReceipt, target: Target | null) {
  return !!target && receipt.connectionId === target.connectionId && receipt.connectionRevision === target.connectionRevision
    && receipt.schema === target.schema && receipt.database === target.database;
}
export function checkedReceipt(r: SnapshotReceipt) {
  if (!r || !r.id || !r.connectionId || !r.schema || !r.database || !r.role || !Number.isSafeInteger(r.sequence)
    || r.sequence < 1 || !Number.isInteger(r.connectionRevision) || !Number.isFinite(Date.parse(r.capturedAt))
    || !Number.isSafeInteger(r.formatVersion) || r.formatVersion < 1 || !["captured_scope", "limited"].includes(r.coverage) || !/^[0-9a-f]{64}$/.test(r.fingerprint)) throw Error(problem);
  return r;
}
function checkPage(request: number, actual: number, next: number | null, length: number, opaque = false) {
  if (request !== actual || (next !== null && (!length || !Number.isSafeInteger(next) || (opaque ? next === actual : next !== actual + length)))) throw Error(problem);
}
export const snapshotApi = {
  async job(command: "start" | "cancel" | "status", target: Target, requestId: string) {
    const args = { sessionId: target.sessionId, requestId, ...(command === "start" ? { schema: target.schema } : {}) };
    const result = await invoke<SnapshotJob>("snapshot_" + command, args);
    if (result.sessionId !== target.sessionId || result.requestId !== requestId ||
      !["capturing", "completed", "cancelled", "failed"].includes(result.phase)) throw Error(problem);
    if (result.phase === "completed" && (!result.receipt || result.receipt.formatVersion !== 1 || !sameTarget(checkedReceipt(result.receipt), target))) throw Error(problem);
    return result;
  },
  async list(connectionId: string | null, schema: string | null, offset: number) {
    const page = await invoke<SnapshotReceiptPage>("snapshot_list", { connectionId, schema, offset });
    checkPage(offset, page.offset, page.nextOffset, page.items.length, true);
    for (const r of page.items) {
      checkedReceipt(r);
      if ((connectionId !== null && r.connectionId !== connectionId) || (schema !== null && r.schema !== schema)) throw Error(problem);
    }
    return page;
  },
  async tables(snapshotId: string, offset: number) {
    const page = await invoke<SnapshotTablesPage>("snapshot_tables", { snapshotId, offset });
    if (page.snapshotId !== snapshotId) throw Error(problem);
    checkPage(offset, page.offset, page.nextOffset, page.items.length);
    return page;
  },
  async definitions(snapshotId: string, table: string, section: Section, offset: number, comparison?: { comparisonReferenceId: string; comparisonTargetId: string }) {
    const page = await invoke<SnapshotDefinitionsPage>("snapshot_definitions", { snapshotId, table, section, offset, ...comparison });
    if (page.snapshotId !== snapshotId || page.table !== table || page.section !== section) throw Error(problem);
    checkPage(offset, page.offset, page.nextOffset, page[section].length);
    return page;
  },
};
