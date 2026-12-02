import { invoke } from "@tauri-apps/api/core";
import type { AdminReadError, AdminObservation, AdminScope, AdminSource } from "../../../packages/contracts/src/index";
import type { Target } from "./native";

export function sourceOf(t: Target): AdminSource {
  return {connectionId:t.connectionId, connectionRevision:t.connectionRevision, sessionId:t.sessionId, database:t.database};
}
export function sameSource(a: AdminSource, b: AdminSource) {
  return a.connectionId === b.connectionId && a.connectionRevision === b.connectionRevision &&
    a.sessionId === b.sessionId && a.database === b.database;
}
export function scopeId(s: AdminScope) {
  return JSON.stringify([s.kind,s.oid,s.schema,s.name]);
}
export function adminError(value: unknown): AdminReadError {
  if (value && typeof value === "object" && "kind" in value && "message" in value &&
    typeof value.message === "string" && ["denied","stale","unavailable","timeout","busy"].includes(String(value.kind))) {
    return value as AdminReadError;
  }
  return { kind:"unavailable", message:"The administration observation could not be verified.", sqlstate:null, retainForObservation:null };
}
export async function observe(source: AdminSource, previousObservationId: string | null) {
  const result = await invoke<AdminObservation>("pg_admin_observe", {source, previousObservationId});
  const {data} = result;
  if (!result.observationId || result.observationId === previousObservationId || !sameSource(result.source,source) ||
    data.server.database !== source.database || !data.server.login || !data.server.role || !data.server.readOnly ||
    !Number.isFinite(Date.parse(data.observedAt)) || !Number.isInteger(data.backendPid) || data.backendPid < 1 ||
    data.sessions.length > 64 || data.scopes.length > 128 ||
    (data.sessionsError && data.sessions.length) || (data.scopesError && data.scopes.length) ||
    new Set(data.sessions.map(row=>row.pid)).size !== data.sessions.length ||
    data.sessions.some(row=>row.pid < 1 || !Number.isInteger(row.pid) || !row.login || row.isSelf !== (row.pid === data.backendPid) ||
      (!row.readable && [row.startedAt,row.state,row.waitType,row.waitEvent].some(field=>field !== null))) ||
    new Set(data.scopes.map(scopeId)).size !== data.scopes.length ||
    data.scopes.some(s=>!Number.isSafeInteger(s.oid) || s.oid <= 0 || !s.name || !["database","schema","table"].includes(s.kind) ||
      (s.kind === "database" && s.name !== data.server.database) || (s.kind === "table" && !s.schema))) {
    throw Error("Administration observation mismatch");
  }
  return result;
}
