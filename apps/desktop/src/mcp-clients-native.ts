import { checkedChange, observations } from "./mcp-change-native";
import { projectedPlan } from "./mcp-query-native";
import { checkedRowScope, checkedRowWindow } from "./mcp-row-native";
import { reviewedResult } from "./mcp-comparison-native";
import { invoke } from "./native";
import { revokeThenRead } from "./revoke-native";
import type { McpClient, McpClientsState, McpScope } from "../../../packages/contracts/src/index";
import type { Target } from "./native";

function check(test: unknown): asserts test {
  if (!test) throw new Error("Invalid external client receipt");
}
function separate(ids: string[]) {
  return ids.every(id => typeof id === "string" && id.length > 0) && new Set(ids).size === ids.length;
}
async function state(command: string, args?: Record<string, unknown>): Promise<McpClientsState> {
  const view = await invoke<McpClientsState>(command, args);
  check(view && (view.configuration === null || typeof view.configuration === "string") && typeof view.message === "string");
  check(Array.isArray(view.clients) && Array.isArray(view.pending) && Array.isArray(view.activity) && view.activity.every(s => typeof s === "string"));
  check(separate(view.clients.map(c => c.id)) && separate(view.pending.map(r => r.id)));
  if (view.persistent !== undefined) {
    check(Array.isArray(view.persistent) && separate(view.persistent.map(item => item.id)));
    check(view.persistent.every(item => view.clients.some(c => c.id === item.clientId && !!c.clientKeyFingerprint)
      && typeof item.active === "boolean" && typeof item.paused === "boolean" && typeof item.future === "boolean"
      && typeof item.connectionName === "string" && Array.isArray(item.databases) && separate(item.databases)
      && (item.database === null || typeof item.database === "string")));
  }
  const identity = (c: Pick<McpClient,"label" | "keyFingerprint" | "clientKeyFingerprint">) =>
    typeof c.label === "string" && typeof c.keyFingerprint === "string" && (c.clientKeyFingerprint === null || typeof c.clientKeyFingerprint === "string");
  check(view.pending.every(p => identity(p) && Number.isInteger(p.remainingSeconds) && Number.isInteger(p.attemptsLeft)
    && (p.phase === "waiting" || p.phase === "codeShown") && (p.codeRemainingSeconds === null || Number.isInteger(p.codeRemainingSeconds))
    && typeof p.group === "string" && Number.isInteger(p.sequence) && typeof p.dismissed === "boolean"));
  check(view.clients.every(c => identity(c) && typeof c.connected === "boolean" && typeof c.status === "string" && (!c.grant ||
    (Array.isArray(c.grant.columns) && c.grant.columns.length <= 3 && separate(c.grant.columns) && typeof c.grant.expiresAt === "string"))));
  for (const {comparison} of view.clients) {
    if (!comparison) continue;
    check(comparison.id && Number.isFinite(Date.parse(comparison.expiresAt)) && typeof comparison.allowProposal === "boolean"
      && typeof comparison.delivered === "boolean" && typeof comparison.opened === "boolean");
    reviewedResult(comparison.review);
  }
  for (const {rowRead} of view.clients) {
    if (!rowRead) continue;
    check(rowRead.id && Number.isFinite(Date.parse(rowRead.expiresAt)) &&
      ["active","delivered","uncertain","revoked","expired","changed","disconnected"].includes(rowRead.status));
    checkedRowWindow(rowRead.review);
  }
  for(const {query} of view.clients){
    if(!query)continue;
    check(query.id && Number.isFinite(Date.parse(query.expiresAt)) && typeof query.allowEditor==="boolean" &&
      ["active","pendingEstimate","delivered","pendingEditor","opened","revoked","expired","changed","uncertainEstimate","uncertainEditor"].includes(query.status));
    checkedRowScope(query.review.scope);
    check(Number.isInteger(query.review.nodeCount) && query.review.nodeCount>0 && query.review.nodeCount<=64);
    if(query.status==="active")projectedPlan(query.review);
  }
  for(const client of view.clients)if(client.change)checkedChange(client.change);
  if(view.changeReceipts)check(Array.isArray(view.changeReceipts) && view.changeReceipts.every(r=>r.jobId && r.approvalId &&
    typeof r.status==="string" && (!r.sqlstate || /^[0-9A-Z]{5}$/.test(r.sqlstate)) && typeof r.canVerify==="boolean" && (r.observation===null || Object.hasOwn(observations,r.observation))));
  return view;
}
// Each revoke answers nothing; the state is read after it (see revoke-native.ts).
const revoked = (command: string, args: Record<string, unknown>) =>
  revokeThenRead(() => invoke<null>(command, args), () => state("mcp_clients_state"));
export const mcpNative = {
  state: () => state("mcp_clients_state"),
  grantChange:(clientId:string,scopeId:string)=>state("mcp_change_grant",{clientId,scopeId,consent:true}),
  revokeChange:(clientId:string,grantId:string)=>revoked("mcp_change_revoke",{clientId,grantId}),
  decideChange:(clientId:string,approvalId:string,digest:string,approve:boolean)=>state("mcp_change_decide",{clientId,approvalId,digest,approve}),
  verifyChange:(jobId:string)=>state("mcp_change_verify",{jobId}),
  archiveChange:(jobId:string)=>state("mcp_change_archive",{jobId}),
  grantQuery:(clientId:string,reviewId:string,allowEditor:boolean)=>state("mcp_query_grant",{clientId,reviewId,consent:true,allowEditor}),
  revokeQuery:(clientId:string,grantId:string)=>revoked("mcp_query_revoke",{clientId,grantId}),
  grantRow: (clientId:string, reviewId:string, minutes:number) => state("mcp_row_grant",{clientId,reviewId,minutes,consent:true}),
  revokeRow: (clientId:string, grantId:string) => revoked("mcp_row_revoke",{clientId,grantId}),
  grantComparison: (clientId: string, reviewId: string, minutes: number, allowProposal: boolean) =>
    state("mcp_comparison_grant",{clientId,reviewId,minutes,allowProposal,consent:true}),
  revokeComparison: (clientId: string, grantId: string) => revoked("mcp_comparison_revoke",{clientId,grantId}),
  // Pairing: review asks the request's own bridge to show a fresh code, which
  // never comes back here. Reject ends the request; dismiss hides its notice.
  review: (requestId: string) => state("mcp_clients_review", { requestId }),
  reject: (requestId: string) => state("mcp_clients_reject", { requestId }),
  dismiss: (requestId: string) => state("mcp_clients_dismiss", { requestId }),
  confirm: (requestId: string, code: string) => state("mcp_clients_confirm", { requestId, code }),
  decline: (requestId: string) => state("mcp_clients_decline", { requestId }),
  revoke: (clientId: string) => revoked("mcp_clients_revoke", { clientId }),
  // The revoke alone, for a caller that revokes several clients and reads once after.
  revokeOnly: (clientId: string) => invoke<null>("mcp_clients_revoke", { clientId }),
  async scope(clientId: string, target: Target, schema: string, table: string) {
    const scope = await invoke<McpScope>("mcp_clients_scope", { clientId, sessionId: target.sessionId, schema, table });
    check(scope && scope.id && scope.table === table && scope.schema === schema && scope.database === target.database &&
      String(scope.connectionRevision) === String(target.connectionRevision) && scope.connectionName === target.connectionName && scope.role);
    check(Array.isArray(scope.columns) && separate(scope.columns.map(c => c.name)) &&
      scope.columns.every(c => typeof c.nativeType === "string" && typeof c.nullable === "boolean"));
    return scope;
  },
  grant: (clientId: string, scopeId: string, columns: string[], minutes: number, reconnect: boolean, consent: boolean) =>
    state("mcp_clients_grant", { clientId, scopeId, columns, minutes, reconnect, consent }),
};
