import { invoke } from "@tauri-apps/api/core";
import type { MigrationPlanPage, MigrationSection, MigrationSqlPage, MigrationStepKind, SnapshotReceipt } from "../../../packages/contracts/src/index";
import { classLabels, validObject } from "./schema-comparison-native";
import { checkedReceipt } from "./schema-snapshot-native";

export const stepNames = { add_column: "Add column", create_index: "Create index", set_default: "Set default" } satisfies Record<MigrationStepKind, string>;
const invalid = "The response did not match the selected migration plan.";
const digest = /^[a-f0-9]{64}$/;
const natural = (n: number) => Number.isSafeInteger(n) && n >= 0;

export async function planPage(reference: SnapshotReceipt, target: SnapshotReceipt, section: MigrationSection, offset: number) {
  const referenceId = reference.id, targetId = target.id;
  const page = await invoke<MigrationPlanPage>("migration_plan_page", { referenceId, targetId, section, offset });
  const rows = section === "steps" ? page.steps : page.omissions;
  if (page.referenceId !== referenceId || page.targetId !== targetId || page.referenceFingerprint !== reference.fingerprint ||
      page.targetFingerprint !== target.fingerprint || page.offset !== offset || page.section !== section ||
      !["ready", "limited", "matching", "stale"].includes(page.state) || ![page.stepCount, page.omissionCount, page.uncertainCount].every(natural) ||
      (page.planFingerprint !== null && !digest.test(page.planFingerprint)) ||
      (page.state === "ready" && page.stepCount > 0 && page.planFingerprint === null) ||
      (page.state !== "ready" && (page.planFingerprint !== null || page.steps.length || page.omissions.length)) ||
      (section === "steps" ? page.omissions.length : page.steps.length) ||
      (page.nextOffset !== null && (!rows.length || page.nextOffset !== offset + rows.length)) ||
      page.steps.some((s, i) => s.number !== offset + i + 1 || s.number > page.stepCount || !Object.hasOwn(stepNames, s.kind) ||
        !validObject(s.object) || !s.sql || !s.effect || !s.lock || !Array.isArray(s.preconditions) ||
        s.dependsOn.some(n => !natural(n) || n === 0 || n >= s.number)) ||
      page.omissions.some(o => !o.reason || !validObject(o.observation.object) || !Object.hasOwn(classLabels, o.observation.classification))) throw Error(invalid);
  if (page.state === "stale") {
    const newer = page.newerTarget && checkedReceipt(page.newerTarget);
    if (!newer || newer.id === targetId || newer.connectionId !== target.connectionId || newer.connectionRevision !== target.connectionRevision ||
        newer.role !== target.role || newer.database !== target.database || newer.schema !== target.schema || newer.formatVersion !== target.formatVersion ||
        newer.fingerprint === target.fingerprint) throw Error(invalid);
  } else if (page.newerTarget !== null) throw Error(invalid);
  return page;
}

export async function readPlanSql(referenceId: string, targetId: string, planFingerprint: string, active: () => boolean, command: "migration_plan_sql" | "migration_apply_sql" = "migration_plan_sql") {
  const chunks: string[] = [];
  const encoder = new TextEncoder();
  let offset = 0;
  while (active()) {
    const page = await invoke<MigrationSqlPage>(command, { referenceId, targetId, planFingerprint, offset });
    if (!active()) return null;
    if (page.referenceId !== referenceId || page.targetId !== targetId || page.planFingerprint !== planFingerprint ||
        page.offset !== offset || typeof page.text !== "string" || !page.text ||
        (page.nextOffset !== null && page.nextOffset !== offset + encoder.encode(page.text).length)) throw Error(invalid);
    if (offset + encoder.encode(page.text).length > 8 * 1024 * 1024) throw Error(invalid);
    chunks.push(page.text);
    if (page.nextOffset === null) return chunks.join("");
    offset = page.nextOffset;
  }
  return null;
}
