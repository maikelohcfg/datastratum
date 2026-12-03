import { invoke } from "./native";
import type { MigrationApplyEvidencePage, MigrationApplyStatus, MigrationEvidenceSection, SnapshotReceipt } from "../../../packages/contracts/src/index";
import { validObject } from "./schema-comparison-native";
import { checkedReceipt } from "./schema-snapshot-native";
import { validDestructive } from "./migration-plan-native";

export type ApplyPair = { reference: SnapshotReceipt; target: SnapshotReceipt; fingerprint: string };
const digest = /^[a-f0-9]{64}$/;
const mismatch = "The receipt did not match the reviewed migration.";
const bound = (reference: SnapshotReceipt, target: SnapshotReceipt) => ({ referenceId: reference.id, targetId: target.id });
const count = (n: number) => Number.isSafeInteger(n) && n >= 0;
const phases = new Set(["disconnected", "connected", "ready", "denied", "stale", "running", "cancelling", "committing", "validating", "rolled_back", "committed", "partial", "unknown", "failed"]);
const observations = new Set(["unchecked", "writer_active", "unavailable", "expected", "baseline", "different"]);

function check(s: MigrationApplyStatus, reference: SnapshotReceipt, target: SnapshotReceipt, hash?: string) {
  if (s.referenceId !== reference.id || s.targetId !== target.id || !digest.test(s.planFingerprint) || !digest.test(s.sqlHash) ||
      (hash && hash !== s.planFingerprint) || !phases.has(s.phase) || !observations.has(s.verification) ||
      ![s.stepCount, s.completedSteps, s.omissionCount, s.unexpectedCount].every(count) || !s.stepCount ||
      s.completedSteps > s.stepCount || (s.phase === "ready" && !s.approvalId) || !validDestructive(s.destructiveSteps, s.stepCount) ||
      (["running", "cancelling", "committing", "validating", "rolled_back", "committed", "partial", "unknown"].includes(s.phase) && !s.runId)) throw Error(mismatch);
  if (s.freshTarget) {
    const r = checkedReceipt(s.freshTarget);
    const verifiedLaterRevision = s.runId && ["expected", "baseline", "different"].includes(s.verification) && r.connectionRevision > target.connectionRevision;
    if (r.formatVersion !== target.formatVersion || r.connectionId !== target.connectionId || r.server !== target.server ||
        (r.connectionRevision !== target.connectionRevision && !verifiedLaterRevision) ||
        r.schema !== target.schema || r.database !== target.database || r.role !== target.role) throw Error(mismatch);
  }
  return s;
}
export async function getApplyStatus(reference: SnapshotReceipt, target: SnapshotReceipt, hash?: string) {
  const s = await invoke<MigrationApplyStatus | null>("migration_apply_status", bound(reference, target));
  return s == null ? null : check(s, reference, target, hash);
}

export type ApplyAction = "prepare" | "connect" | "check" | "start" | "cancel" | "verify";
/** `confirmed` lists the destructive steps the operator confirmed. It must name exactly the plan's. */
export async function applyAction(pair: ApplyPair, action: ApplyAction, current?: MigrationApplyStatus, confirmed?: number[]) {
  const args = bound(pair.reference, pair.target);
  let extra: Record<string, string | number[]> = {};
  if (action === "prepare") extra = { planFingerprint: pair.fingerprint };
  if (action === "start") {
    if (current?.phase !== "ready" || !current.approvalId || !confirmed ||
        confirmed.join() !== current.destructiveSteps.join()) throw Error(mismatch);
    extra = { approvalId: current.approvalId, planFingerprint: pair.fingerprint, sqlHash: current.sqlHash, destructiveSteps: confirmed };
  }
  if (action === "cancel" || action === "verify") {
    if (!current?.runId) throw Error(mismatch);
    extra = { runId: current.runId };
  }
  const reply = check(await invoke<MigrationApplyStatus>("migration_apply_" + action, { ...args, ...extra }), pair.reference, pair.target, pair.fingerprint);
  if (current?.runId && reply.runId !== current.runId) throw Error(mismatch);
  return reply;
}
export function closeApply(reference: SnapshotReceipt, target: SnapshotReceipt) {
  return invoke<void>("migration_apply_close", bound(reference, target));
}
export async function applyEvidence(s: MigrationApplyStatus, section: MigrationEvidenceSection, offset: number) {
  const page = await invoke<MigrationApplyEvidencePage>("migration_apply_evidence", {
    referenceId: s.referenceId, targetId: s.targetId, section, offset,
  });
  const total = section === "steps" ? s.stepCount : section === "omissions" ? s.omissionCount : s.unexpectedCount;
  if (page.referenceId !== s.referenceId || page.targetId !== s.targetId || page.planFingerprint !== s.planFingerprint ||
      page.section !== section || page.offset !== offset || offset + page.items.length > total ||
      (page.nextOffset !== null && (!page.items.length || page.nextOffset !== offset + page.items.length)) ||
      page.items.some(row => !validObject(row.object) || !row.label || typeof row.expected !== "string" ||
        (row.observed !== null && typeof row.observed !== "string"))) throw Error(mismatch);
  return page;
}
