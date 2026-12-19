import { invoke } from "./native";
import type {
  ExportFormat,
  ImportJob,
  ImportProblem,
  ImportReview,
  ImportSelection,
  TableDataInfo,
} from "../../../packages/contracts/src/index";

export type {
  ExportFormat,
  ImportJob,
  ImportPhase,
  ImportProblem,
  ImportReview,
  ImportSelection,
  TableDataInfo,
  Value,
} from "../../../packages/contracts/src/index";
export type ImportOwner = { sessionId: string; tabId: string };
export const importApi = {
  pick: (owner: ImportOwner, format: ExportFormat) =>
    invoke<ImportSelection | null>("import_pick", { ...owner, format }),
  release: (owner: ImportOwner, token: string) => invoke<void>("import_release", { ...owner, token }),
  review: (owner: ImportOwner, token: string, mapping: (number | null)[]) =>
    invoke<ImportReview>("import_review", { ...owner, token, mapping }),
  start: (owner: ImportOwner, reviewId: string, jobId: string) =>
    invoke<ImportJob>("import_start", { ...owner, reviewId, jobId }),
  list: (owner: ImportOwner) => invoke<ImportJob[]>("import_list", owner),
  status: (owner: ImportOwner, jobId: string) => invoke<ImportJob>("import_status", { ...owner, jobId }),
  cancel: (owner: ImportOwner, jobId: string) => invoke<ImportJob>("import_cancel", { ...owner, jobId }),
  verify: (owner: ImportOwner, jobId: string, token: string | null) =>
    invoke<ImportJob>("import_verify", { ...owner, jobId, token }),
  /** Stop this tab's file reads or its verification. An append has its own Cancel. */
  stop: (owner: ImportOwner, kind: "file" | "verification") => invoke<void>("import_stop", { ...owner, kind }),
};
export function jobForTable(j: ImportJob, table: TableDataInfo) {
  return (
    !!j?.id &&
    j.connectionId === table.connectionId &&
    j.connectionRevision === table.connectionRevision &&
    j.schema === table.schema &&
    j.table === table.name
  );
}
export function describeProblem(problem: ImportProblem) {
  return [
    problem.row !== null ? "Row " + problem.row : null,
    problem.field,
    problem.message,
    problem.sqlstate ? "SQLSTATE " + problem.sqlstate : null,
  ]
    .filter(Boolean)
    .join(" · ");
}
export function importError(e: unknown) {
  if (e && typeof e === "object" && "message" in e && typeof e.message === "string") {
    const p = e as Partial<ImportProblem>;
    return describeProblem({
      row: p.row ?? null,
      field: p.field ?? null,
      message: e.message,
      sqlstate: p.sqlstate ?? null,
    });
  }
  return typeof e === "string" ? e : "The native import operation could not be confirmed.";
}
export const liveImport = (phase: ImportJob["phase"]) =>
  ["queued", "inserting", "cancelling", "committing"].includes(phase);
export const heldImport = (phase: ImportJob["phase"]) =>
  ["commit_unknown", "verification_pending", "verified_mixed"].includes(phase);

// The native start boundary returns a structured problem only for a definitive
// refusal before admission. Journal and transport failures remain unclassified.
export function rejectedAdmission(start: unknown, status: unknown) {
  return (
    status === "This import job belongs to a different target or review." &&
    start !== null &&
    typeof start === "object" &&
    "message" in start &&
    typeof start.message === "string" &&
    "row" in start &&
    "field" in start &&
    "sqlstate" in start
  );
}
