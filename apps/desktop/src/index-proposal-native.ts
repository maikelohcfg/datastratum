import { invoke } from "@tauri-apps/api/core";
import type { IndexPlanNode, IndexProposal } from "../../../packages/contracts/src/index";

const phases = new Set(["review", "declined", "expired", "production", "changed", "running", "stale",
  "ack", "unknown", "verified", "observed", "absent", "conflict", "busy", "unavailable", "failed"]);

export function validIndexPlan(plan: IndexPlanNode[]): boolean {
  return Array.isArray(plan) && plan.length <= 64 && plan.every(node =>
    node && typeof node.node === "string" && Number.isInteger(node.depth) && node.depth >= 0 && node.depth < 16 &&
    typeof node.rows === "string" && typeof node.cost === "string");
}

function validate(p: IndexProposal, id?: string) {
  if (!p || !p.id || (id && p.id !== id) || !p.digest || !phases.has(p.phase) ||
      !Number.isSafeInteger(p.remainingSeconds) || p.remainingSeconds < 0 ||
      ![p.turnId, p.connectionName, p.connectionRevision, p.environment, p.database, p.schema, p.table,
        p.writer, p.planner, p.indexName, p.sql, p.query, p.parameterType, p.parameterValue, p.message].every(s => typeof s === "string") ||
      !Array.isArray(p.events) || !p.events.every(s => typeof s === "string") || !validIndexPlan(p.plan) || !p.plan.length) {
    throw new Error("The native response did not match the requested proposal.");
  }
  return p;
}

export async function listIndexProposals(sessionId: string, schema: string, table: string) {
  const rows = await invoke<IndexProposal[]>("index_proposal_list", {sessionId, schema, table});
  if (!Array.isArray(rows) || rows.length > 32) throw new Error("Invalid proposal list.");
  return rows.map(p => validate(p)).filter(p => p.schema === schema && p.table === table);
}

export async function readIndexProposal(sessionId: string, proposalId: string) {
  return validate(await invoke<IndexProposal>("index_proposal_status", {sessionId, proposalId}), proposalId);
}

export async function decideIndexProposal(action: "approve" | "decline" | "verify", sessionId: string, p: IndexProposal) {
  const args = {sessionId, proposalId: p.id};
  const result = validate(await invoke<IndexProposal>("index_proposal_" + action,
    action === "verify" ? args : {...args, digest: p.digest}), p.id);
  if (result.digest !== p.digest) throw new Error("The reviewed proposal changed.");
  return result;
}
