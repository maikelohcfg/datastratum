import { invoke } from "@tauri-apps/api/core";
import type {
  ComparisonClass, ComparisonDetail, ComparisonEvidence, ComparisonObject, ComparisonPage,
} from "../../../packages/contracts/src/index";

export const classLabels = { changed: "Changed", reference_only: "Reference only", target_only: "Target only", uncertain: "Uncertain" } satisfies Record<ComparisonClass, string>;
export const kindLabels = { table: "Table", column: "Column", key: "Key", index: "Index" } satisfies Record<ComparisonObject["kind"], string>;
const invalid = "The response did not match the selected comparison.";
export function objectId(o: ComparisonObject) { return JSON.stringify([o.table, o.kind, o.name]); }
export function validObject(o: ComparisonObject) {
  return o && Object.hasOwn(kindLabels, o.kind) && typeof o.table === "string" && !!o.table && typeof o.name === "string" && !!o.name
    && (o.kind !== "table" || o.table === o.name);
}
function validSide(e: ComparisonEvidence | null, o: ComparisonObject) {
  if (e === null) return true;
  if (!e || e.kind !== o.kind) return false;
  switch (e.kind) {
    case "table": return e.table?.name === o.name;
    case "column": return e.column?.name === o.name && Number.isInteger(e.position) && e.position > 0;
    case "key": return e.key?.name === o.name;
    case "index": return e.index?.name === o.name;
  }
}
export const comparisonApi = {
  async page(referenceId: string, targetId: string, filter: ComparisonClass | null, offset: number) {
    const page = await invoke<ComparisonPage>("snapshot_compare_page", { referenceId, targetId, filter, offset });
    if (page.referenceId !== referenceId || page.targetId !== targetId || page.filter !== filter || page.offset !== offset ||
      (page.nextOffset !== null && (!page.items.length || page.nextOffset !== offset + page.items.length)) ||
      ![page.counts.changed, page.counts.referenceOnly, page.counts.targetOnly, page.counts.uncertain].every(n => Number.isSafeInteger(n) && n >= 0) ||
      page.items.some(item => !validObject(item.object) || !Object.hasOwn(classLabels, item.classification) || (filter !== null && item.classification !== filter))) throw Error(invalid);
    return page;
  },
  async detail(referenceId: string, targetId: string, object: ComparisonObject, classification: ComparisonClass) {
    const result = await invoke<ComparisonDetail>("snapshot_compare_detail", { referenceId, targetId, object });
    if (result.referenceId !== referenceId || result.targetId !== targetId || !validObject(result.observation.object) ||
      objectId(result.observation.object) !== objectId(object) || result.observation.classification !== classification ||
      !validSide(result.reference, object) || !validSide(result.target, object) || (!result.reference && !result.target)) throw Error(invalid);
    return result;
  },
};
