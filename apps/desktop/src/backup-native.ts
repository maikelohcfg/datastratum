import { invoke } from "./native";
import type { BackupEndpoint, BackupEntry, BackupStatus } from "../../../packages/contracts/src/index";
import type { Target } from "./native";

const mismatch = "The utility receipt does not match the selected database or archive. Reopen its saved receipt.";
const digest = /^[0-9a-f]{64}$/;
const phases = new Set(["selected", "dumping", "incomplete", "saved", "blocked", "ready", "restoring", "stopping", "restored", "failed", "unknown", "writer_active", "verified", "partial", "empty", "different", "unavailable"]);
export const inProgress = (s: BackupStatus) => ["dumping", "restoring", "stopping"].includes(s.phase);

function endpoint(e: BackupEndpoint) {
  return e && !!e.profileId && Number.isSafeInteger(e.revision) && e.revision >= 0 && !!e.database && !!e.role && !!e.host && Number.isInteger(e.port);
}
export function sameEndpoint(a: BackupEndpoint, b: BackupEndpoint) {
  return a.profileId === b.profileId && a.revision === b.revision && a.database === b.database && a.host === b.host && a.port === b.port && a.role === b.role;
}
function checked(s: BackupStatus) {
  if (!s?.id || !endpoint(s.source) || !phases.has(s.phase) || !["backup","restore"].includes(s.operation)
    || (s.operation === "restore" && (!s.archiveId || !s.target || !endpoint(s.target))) || (s.operation === "backup" && s.target)
    || (s.archiveHash !== null && !digest.test(s.archiveHash)) || (s.baselineHash !== null && !digest.test(s.baselineHash))
    || (s.phase === "ready" && (!s.approvalId || !s.archiveHash || !s.baselineHash))
    || (s.holdsTarget !== undefined && typeof s.holdsTarget !== "boolean")
    || !Array.isArray(s.checks) || !Array.isArray(s.differences)) throw Error(mismatch);
  return s;
}
export async function openBackup(target: Target, after: string | null = null) {
  const e = await invoke<BackupEntry>("backup_open", { sessionId: target.sessionId, after });
  if (!endpoint(e.source) || e.source.profileId !== target.connectionId || e.source.revision !== target.connectionRevision
    || (e.nextReceipt !== null && (typeof e.nextReceipt !== "string" || !e.nextReceipt || e.nextReceipt === after))
    || e.source.database !== target.database || !Array.isArray(e.destinations) || !e.destinations.every(endpoint)
    || !Array.isArray(e.receipts) || !e.receipts.every(r => r.id && phases.has(r.phase) && endpoint(r.source))) throw Error(mismatch);
  return e;
}
export async function chooseBackup(target: Target, source: BackupEndpoint) {
  const next = await invoke<BackupStatus | null>("backup_choose", { sessionId: target.sessionId });
  if (!next) return null;
  const s = checked(next);
  if (s.operation !== "backup" || !sameEndpoint(s.source, source)) throw Error(mismatch);
  return s;
}
export async function prepareRestore(archive: BackupStatus, target: BackupEndpoint) {
  const archiveId = archive.operation === "backup" ? archive.id : archive.archiveId;
  if (!archiveId || !archive.archiveHash || !archive.baselineHash) throw Error(mismatch);
  const s = checked(await invoke<BackupStatus>("backup_prepare", { id: archiveId, profileId: target.profileId, revision: target.revision }));
  if (s.operation !== "restore" || s.archiveId !== archiveId || !sameEndpoint(s.source, archive.source) || !s.target || !sameEndpoint(s.target, target)
    || s.archivePath !== archive.archivePath || s.archiveHash !== archive.archiveHash || s.baselineHash !== archive.baselineHash) throw Error(mismatch);
  return s;
}
export async function openBackupReceipt(id: string, source: BackupEndpoint) {
  const s = checked(await invoke<BackupStatus>("backup_status", { id }));
  if (s.id !== id || s.source.profileId !== source.profileId || s.source.revision > source.revision
    || (s.source.revision === source.revision && !sameEndpoint(s.source, source))) throw Error(mismatch);
  return s;
}
export type BackupAction = "status" | "start" | "restore" | "stop" | "verify";
export async function backupAction(prior: BackupStatus, action: BackupAction, trustedArchiveHash?: string) {
  if (action === "restore" && (prior.phase !== "ready" || !prior.approvalId || !trustedArchiveHash || trustedArchiveHash !== prior.archiveHash)) throw Error(mismatch);
  const args = action === "restore" ? { id: prior.id, approvalId: prior.approvalId, trustedArchiveHash } : { id: prior.id };
  const s = checked(await invoke<BackupStatus>("backup_" + action, args));
  if (s.id !== prior.id || s.operation !== prior.operation || s.archiveId !== prior.archiveId || !sameEndpoint(s.source, prior.source)
    || (prior.target && (!s.target || !sameEndpoint(s.target, prior.target))) || (prior.archiveHash && s.archiveHash !== prior.archiveHash)
    || (prior.baselineHash && s.baselineHash !== prior.baselineHash) || s.archivePath !== prior.archivePath) throw Error(mismatch);
  return s;
}
// A held restore is observed through a chosen current profile. The original database and role must stay the same.
export async function verifyThrough(prior: BackupStatus, profile: BackupEndpoint) {
  if (prior.operation !== "restore" || !prior.holdsTarget || !prior.target || !endpoint(profile)) throw Error(mismatch);
  const s = checked(await invoke<BackupStatus>("backup_verify_through", { id: prior.id, profileId: profile.profileId, revision: profile.revision }));
  const bound = s.target && (sameEndpoint(s.target, prior.target) || (s.target.profileId === profile.profileId && s.target.revision === profile.revision
    && s.target.host === profile.host && s.target.port === profile.port && s.target.role === profile.role));
  if (s.id !== prior.id || s.operation !== prior.operation || s.archiveId !== prior.archiveId || !sameEndpoint(s.source, prior.source)
    || !bound || s.target!.database !== prior.target.database || s.target!.role !== prior.target.role
    || s.archiveHash !== prior.archiveHash || s.baselineHash !== prior.baselineHash || s.archivePath !== prior.archivePath) throw Error(mismatch);
  return s;
}
