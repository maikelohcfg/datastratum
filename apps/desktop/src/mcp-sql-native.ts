import { invoke } from "./native";
import type { McpGrantDuration, McpSqlReview, McpSqlState, RestrictedReadCaps } from "../../../packages/contracts/src/index";
import { revokeThenRead } from "./revoke-native";

export const SQL_LIMITS = { maxRows: 200, minBytes: 1024, maxBytes: 256 * 1024, maxSeconds: 30 };
export const DEFAULT_CAPS: RestrictedReadCaps = { maxRows: 200, maxBytes: 64 * 1024, timeoutSeconds: 30 };

function check(ok: unknown): asserts ok {
  if (!ok) throw new Error("The desktop returned an SQL grant state that does not match its contract.");
}
const id = (v: unknown) => typeof v === "string" && v.length > 0;
const unique = (ids: string[]) => ids.every(id) && new Set(ids).size === ids.length;
function caps(c: RestrictedReadCaps) {
  return Number.isInteger(c.maxRows) && c.maxRows >= 1 && c.maxRows <= SQL_LIMITS.maxRows
    && Number.isInteger(c.maxBytes) && c.maxBytes >= SQL_LIMITS.minBytes && c.maxBytes <= SQL_LIMITS.maxBytes
    && Number.isInteger(c.timeoutSeconds) && c.timeoutSeconds >= 1 && c.timeoutSeconds <= SQL_LIMITS.maxSeconds;
}
export function validCaps(c: RestrictedReadCaps) { return caps(c); }
export function validGrantDuration(minutes: McpGrantDuration) {
  return minutes === 15 || minutes === 60 || minutes === 480 || minutes === "session" || minutes === "persistent";
}
export function validGrantExpiry(minutes: McpGrantDuration, expiresAt: string | null) {
  return validGrantDuration(minutes) && (typeof minutes === "number"
    ? typeof expiresAt === "string" && Number.isFinite(Date.parse(expiresAt)) : expiresAt === null);
}

async function state(command: string, args?: Record<string, unknown>) {
  const s = await invoke<McpSqlState>(command, args);
  check(s && Array.isArray(s.connections) && Array.isArray(s.grants) && Array.isArray(s.results) && Array.isArray(s.activity));
  check(s.activity.every(line => typeof line === "string"));
  check(unique(s.grants.map(g => g.id)) && unique(s.results.map(r => r.id)));
  check(s.grants.every(g => caps(g.caps) && typeof g.automaticRelease === "boolean" && Array.isArray(g.warnings)
    && validGrantExpiry(g.duration, g.expiresAt) && typeof g.login === "string" && typeof g.role === "string"
    && Number.isInteger(g.failures) && Number.isInteger(g.failureBudget) && g.failures >= 0 && g.failureBudget > 0));
  check(s.results.every(r => s.grants.some(g => g.id === r.grantId) && typeof r.payloadJson === "string" && typeof r.sql === "string"
    && /^sha256:[0-9a-f]{64}$/.test(r.statementDigest) && Number.isInteger(r.rowCount)));
  return s;
}

export const sqlNative = {
  state: () => state("mcp_sql_state"),
  async inspect(clientId: string, connectionId: string) {
    const review = await invoke<McpSqlReview>("mcp_sql_inspect", { clientId, connectionId });
    check(review && id(review.id) && review.clientId === clientId && review.connectionId === connectionId);
    check(typeof review.identity.login === "string" && typeof review.identity.role === "string" && typeof review.identity.superuser === "boolean");
    check(typeof review.identity.canWrite === "boolean" && Array.isArray(review.warnings) && typeof review.grantable === "boolean");
    return review;
  },
  grant: (clientId: string, reviewId: string, minutes: McpGrantDuration, limits: RestrictedReadCaps, automaticRelease: boolean, consent: boolean, acknowledgeWrite: boolean) => {
    check(caps(limits) && validGrantDuration(minutes) && minutes !== "persistent");
    return state("mcp_sql_grant", { clientId, reviewId, minutes, caps: limits, automaticRelease, consent, acknowledgeWrite });
  },
  async duration(clientId: string, grantId: string, minutes: McpGrantDuration) {
    check(validGrantDuration(minutes) && minutes !== "persistent");
    const result = await state("mcp_sql_duration", { clientId, grantId, minutes });
    check(result.grants.some(g => g.clientId === clientId && g.id === grantId && g.duration === minutes));
    return result;
  },
  revoke: (grantId: string) => revokeThenRead(() => invoke<null>("mcp_sql_revoke", { grantId }), () => state("mcp_sql_state")),
  release: (resultId: string) => state("mcp_sql_release", { resultId }),
  decline: (resultId: string) => state("mcp_sql_decline", { resultId }),
  resume: (grantId: string) => state("mcp_sql_resume", { grantId }),
  production: (connectionId: string, revision: number, enabled: boolean) => state("mcp_sql_production", { connectionId, revision, enabled }),
};

export const kib = (bytes: number) => bytes % 1024 === 0 ? bytes / 1024 + " KiB" : bytes + " B";
export function payloadBytes(json: string) { return new TextEncoder().encode(json).length; }
