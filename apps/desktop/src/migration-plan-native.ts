import { invoke } from "./native";
import type { MigrationPlanPage, MigrationRisk, MigrationSection, MigrationSqlPage, MigrationStep, MigrationStepKind, SnapshotKeyKind, SnapshotReceipt } from "../../../packages/contracts/src/index";
import { classLabels, validObject } from "./schema-comparison-native";
import { checkedReceipt } from "./schema-snapshot-native";

export const stepNames = {
  add_column: "Add column", create_index: "Create index", set_default: "Set default", drop_default: "Drop default",
  drop_column: "Drop column", build_replacement_index: "Build replacement index", drop_index: "Drop index",
  rename_index: "Rename replacement index", add_check: "Add CHECK constraint", validate_check: "Validate CHECK constraint",
  drop_check: "Drop CHECK constraint",
} satisfies Record<MigrationStepKind, string>;
export const keyKindNames = {
  primary: "primary key", foreign: "foreign key", check: "CHECK constraint", unique: "UNIQUE constraint", exclusion: "EXCLUDE constraint",
  not_null: "unvalidated NOT NULL constraint",
} satisfies Record<SnapshotKeyKind, string>;
const blocking = { reads_and_writes: "Blocks reads and writes", writes: "Blocks writes", schema_changes: "Blocks schema changes" } satisfies Record<MigrationRisk["blocking"], string>;
const data = { none: null, scans: "Scans table data", validates: "Validates existing rows" } satisfies Record<MigrationRisk["data"], string | null>;
/** Every risk of a step in words. Color is never the only signal. */
export function riskLabels(risk: MigrationRisk) {
  const labels = [blocking[risk.blocking]];
  if (data[risk.data]) labels.push(data[risk.data]!);
  if (risk.destructive) labels.push("Destructive");
  return labels;
}
export function validDestructive(numbers: unknown, stepCount: number) {
  return Array.isArray(numbers) && numbers.every((n, i) => Number.isSafeInteger(n) && n > 0 && n <= stepCount && (i === 0 || n > numbers[i - 1]));
}
const validRisk = (s: MigrationStep) => !!s.risk && Object.hasOwn(blocking, s.risk.blocking) && Object.hasOwn(data, s.risk.data) &&
  typeof s.risk.destructive === "boolean" && (s.transaction === 1 || (s.transaction === 2 && s.kind === "validate_check"));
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
      !validDestructive(page.destructiveSteps, page.stepCount) || ![0, 1, 2].includes(page.transactionCount) ||
      (page.stepCount > 0) !== (page.transactionCount > 0) ||
      (page.planFingerprint !== null && !digest.test(page.planFingerprint)) ||
      (page.state === "ready" && page.stepCount > 0 && page.planFingerprint === null) ||
      (page.state !== "ready" && (page.planFingerprint !== null || page.steps.length || page.omissions.length)) ||
      (section === "steps" ? page.omissions.length : page.steps.length) ||
      (page.nextOffset !== null && (!rows.length || page.nextOffset !== offset + rows.length)) ||
      page.steps.some((s, i) => s.number !== offset + i + 1 || s.number > page.stepCount || !Object.hasOwn(stepNames, s.kind) ||
        !validObject(s.object) || !s.sql || !s.effect || !s.lock || !Array.isArray(s.preconditions) || !validRisk(s) ||
        s.transaction > page.transactionCount || s.risk.destructive !== page.destructiveSteps.includes(s.number) ||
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
