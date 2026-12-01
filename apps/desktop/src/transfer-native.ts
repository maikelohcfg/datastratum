import { invoke } from "@tauri-apps/api/core";
import type { TableDataInfo, TransferEndpoint, TransferEntry, TransferStatus, TransferTables } from "../../../packages/contracts/src/index";
import type { Target } from "./native";

export type TransferOrigin = { sessionId: string; tabId: string };
const mismatch = "The transfer receipt does not match this source and destination. Reopen the transfer before continuing.";
const digest = /^[0-9a-f]{64}$/;
const count = (v: number) => Number.isSafeInteger(v) && v >= 0;
const phases = new Set(["mapping", "ready", "blocked", "running", "stopping", "paused", "conflict", "unknown", "writer_active", "resumable", "retryable", "transferred", "verified", "different"]);
export const isMoving = (s: TransferStatus) => s.phase === "running" || s.phase === "stopping";

function validEndpoint(e: TransferEndpoint) {
  return !!e?.profileId && count(e.revision) && !!e.name && !!e.database && !!e.host && Number.isInteger(e.port) && e.port > 0 && e.port <= 65535;
}
function sameProfile(a: TransferEndpoint, b: TransferEndpoint) {
  return a.profileId === b.profileId && a.revision === b.revision && a.host === b.host && a.port === b.port && a.database === b.database;
}
function sameTable(a: TransferEndpoint, b: TransferEndpoint) {
  return sameProfile(a, b) && a.schema === b.schema && a.table === b.table && a.role === b.role;
}
export async function openTransfer(owner: TransferOrigin, target: Target, table: TableDataInfo) {
  const e = await invoke<TransferEntry>("transfer_open", owner);
  if (!validEndpoint(e.source) || e.source.profileId !== target.connectionId || e.source.revision !== target.connectionRevision ||
      e.source.schema !== table.schema || e.source.table !== table.name || e.source.database !== target.database || e.source.role !== table.role ||
      !Array.isArray(e.destinations) || !e.destinations.every(validEndpoint) || !Array.isArray(e.receipts) ||
      !e.receipts.every(r => r.id && phases.has(r.phase) && typeof r.destination === "string")) throw Error(mismatch);
  return e;
}
export async function getTables(owner: TransferOrigin, dest: TransferEndpoint, after: string | null) {
  const p = await invoke<TransferTables>("transfer_tables", { ...owner, destinationId: dest.profileId, destinationRevision: dest.revision, after });
  if (!Array.isArray(p.tables) || !p.tables.every(t => typeof t === "string" && t.length > 0) ||
      (p.nextAfter !== null && (!p.nextAfter || p.nextAfter === after))) throw Error(mismatch);
  return p;
}
function checked(s: TransferStatus, source: TransferEndpoint) {
  if (!s?.id || !validEndpoint(s.destination) || !sameTable(s.source, source) || !phases.has(s.phase) ||
      ![s.rows, s.chunks, s.acknowledgedRows, s.observedRows, s.completedChunks, s.existingRows, s.chunkRows, s.chunkBytes, s.unknownAttempts].every(count) ||
      s.completedChunks > s.chunks || s.acknowledgedRows + s.observedRows > s.rows ||
      (["ready", "resumable", "retryable"].includes(s.phase) && (!s.approvalId || !s.storeUtc || !s.manifest || !digest.test(s.manifest))) ||
      !Array.isArray(s.mappings) || new Set(s.mappings.map(m => m.column)).size !== s.mappings.length) throw Error(mismatch);
  const range = s.recovery;
  if (range && (![range.chunk, range.matched, range.missing, range.different].every(count) ||
      range.chunk < 1 || range.chunk > s.chunks || !range.firstKey || !range.lastKey ||
      range.matched + range.missing + range.different > s.chunkRows)) throw Error(mismatch);
  return s;
}
export async function prepareTransfer(owner: TransferOrigin, source: TransferEndpoint, dest: TransferEndpoint, table: string, storeUtc: boolean) {
  const s = checked(await invoke<TransferStatus>("transfer_prepare", {
    ...owner, destinationId: dest.profileId, destinationRevision: dest.revision, table, storeUtc,
  }), source);
  if (!sameProfile(s.destination, dest) || s.destination.table !== table || s.storeUtc !== storeUtc) throw Error(mismatch);
  return s;
}
export type TransferAction = "status" | "start" | "stop" | "verify" | "resume";
export async function readTransfer(source: TransferEndpoint, id: string) {
  const s = await invoke<TransferStatus | null>("transfer_status", { id });
  if (s === null) return null;
  if (s.id !== id || !validEndpoint(s.source) || s.source.profileId !== source.profileId ||
      s.source.schema !== source.schema || s.source.table !== source.table || s.source.revision > source.revision ||
      (s.source.revision === source.revision && !sameTable(s.source,source))) throw Error(mismatch);
  return checked(s, s.source);
}
export async function actOnTransfer(s: TransferStatus, action: TransferAction) {
  const approves = action === "start" || action === "resume";
  if (approves && (!s.approvalId || (action === "start" ? s.phase !== "ready" : !["resumable","retryable"].includes(s.phase)))) throw Error(mismatch);
  const args = approves ? {id: s.id, approvalId: s.approvalId} : {id: s.id};
  const reply = await invoke<TransferStatus | null>("transfer_" + action, args);
  if (reply === null && action === "status") return null;
  if (!reply) throw Error(mismatch);
  const next = checked(reply, s.source);
  if (s.id !== next.id || !sameTable(s.destination, next.destination) || (s.manifest && s.manifest !== next.manifest)) throw Error(mismatch);
  return next;
}
export const releaseTransfer = (id: string) => invoke<void>("transfer_close", { id });
export function transferError(err: unknown) {
  const value = err instanceof Error ? err.message : typeof err === "string" ? err : err && typeof err === "object" && "message" in err ? err.message : null;
  return typeof value === "string" && value.trim() ? value.slice(0, 1200) : "The desktop could not read this transfer. Check the saved connections and try again.";
}
