import { invoke } from "@tauri-apps/api/core";
import type { ComparisonClass, ComparisonObject, McpComparisonOpen, McpComparisonReview, SnapshotReceipt, SnapshotReceiptPage } from "../../../packages/contracts/src/index";
import { validObject } from "./schema-comparison-native";
import { checkedReceipt } from "./schema-snapshot-native";

type Observation = ComparisonObject & { classification: Exclude<ComparisonClass, "uncertain"> };
type Disclosure = {schema: string; reference: string; target: string; observations: Observation[]; uncertainCount: number};

function check(condition: unknown): asserts condition {
  if (!condition) throw Error("Invalid comparison grant receipt");
}

function capture(receipt: SnapshotReceipt) {
  check(checkedReceipt(receipt).formatVersion === 1 && typeof receipt.connectionName === "string");
  return receipt;
}
function pair(reference: SnapshotReceipt, target: SnapshotReceipt) {
  check(capture(reference).id !== capture(target).id && reference.schema === target.schema);
}
export function reviewedResult(review: McpComparisonReview) {
  pair(review.reference,review.target);
  check(review.id && typeof review.canPropose === "boolean" && typeof review.resultJson === "string");
  const bytes = new TextEncoder().encode(review.resultJson).length;
  check(bytes <= 4096);
  const value: Disclosure = JSON.parse(review.resultJson);
  check(value && value.schema === review.reference.schema && value.reference === review.reference.id && value.target === review.target.id);
  check(Array.isArray(value.observations) && value.observations.length <= 32 && Number.isSafeInteger(value.uncertainCount) && value.uncertainCount >= 0);
  check(value.observations.every(row => validObject(row) && ["changed","reference_only","target_only"].includes(row.classification)));
  return {value,bytes};
}
export const comparisonGrantApi = {
  async captures(clientId: string, offset: number) {
    const page = await invoke<SnapshotReceiptPage>("mcp_comparison_captures",{clientId,offset});
    check(page.offset === offset && (page.nextOffset === null || Number.isSafeInteger(page.nextOffset) && page.nextOffset > 0 && (offset === 0 || page.nextOffset < offset)));
    check(Array.isArray(page.items) && new Set(page.items.map(r=>capture(r).id)).size === page.items.length);
    return page;
  },
  async review(clientId: string, referenceId: string, targetId: string) {
    const review = await invoke<McpComparisonReview>("mcp_comparison_review",{clientId,referenceId,targetId});
    reviewedResult(review);
    check(review.reference.id === referenceId && review.target.id === targetId);
    return review;
  },
  async take(requestId: string) {
    const open = await invoke<McpComparisonOpen>("mcp_comparison_take",{requestId});
    pair(open.reference,open.target);
    check(/^[a-f0-9]{64}$/.test(open.planFingerprint));
    return open;
  },
  opened: (requestId: string) => invoke<void>("mcp_comparison_opened",{requestId}),
};
