import type {
  McpAccessGrant, McpAccessObject, McpAccessOptions, McpAccessPage, McpAccessReview, McpAccessScope, MovementEndpointId,
  McpGrantDuration, McpSetGrant, McpSetReview, McpSetScope, McpSetSelection, McpSqlReview,
} from "../../../packages/contracts/src/index";
import { validCaps, validGrantDuration, validGrantExpiry } from "./mcp-sql-native";
import { invoke } from "./native";
import { catalogText } from "./catalog-identifier";

export const ACCESS_MAX_OBJECTS = 128;
const capabilities = ["schema", "sql", "monitoring", "navigate", "propose"] as const;
export type AccessCapability = typeof capabilities[number];
export const accessCapabilities = capabilities;

const nonempty = (value: unknown) => typeof value === "string" && !!value.length;
const stringList = (values: unknown) => Array.isArray(values) && values.every(value => typeof value === "string");
const unique = (values: string[]) => new Set(values).size === values.length;
export const accessObjectKey = (object: McpAccessObject) => JSON.stringify([object.namespace, object.name, object.kind]);

export function accessObjectLabel(object: McpAccessObject) {
  return [object.namespace, object.name].filter(Boolean).map(value => {
    const display = catalogText(value).text;
    return display === value && /[."]/.test(value) ? JSON.stringify(value) : display;
  }).join(".");
}

function check(value: unknown): asserts value {
  if (!value) throw new Error("The desktop returned an access receipt that does not match its contract.");
}

function checkScope(scope: McpAccessScope, clientId: string, endpoint: MovementEndpointId, server = false) {
  check(scope && nonempty(scope.id) && scope.clientId === clientId && scope.workspaceId === endpoint.workspaceId && scope.sessionId === endpoint.sessionId);
  check(nonempty(scope.connectionId) && typeof scope.connectionName === "string" && (server ? typeof scope.database === "string" : nonempty(scope.database)) && nonempty(scope.engine)
    && typeof scope.environment === "string" && typeof scope.role === "string" && Number.isInteger(scope.connectionRevision));
  check(stringList(scope.capabilities) && unique(scope.capabilities) && stringList(scope.warnings) && typeof scope.productionEnabled === "boolean");
}

function isObject(object: McpAccessObject) {
  return object && typeof object.namespace === "string" && nonempty(object.name) && nonempty(object.kind);
}

function checkOptions(options: McpAccessOptions) {
  check(options && stringList(options.capabilities) && options.capabilities.length > 0 && unique(options.capabilities)
    && options.capabilities.every(capability => capabilities.some(candidate => candidate === capability)));
  if (options.permissions) {
    const keys = ["schema","sql","explain","monitoring","navigate","propose"] as const;
    check(keys.every(key=>["allow","ask","block"].includes(options.permissions![key])));
    const enabled = new Set(keys.filter(key=>options.permissions![key]!=="block").map(key=>key==="explain"?"sql":key));
    check(enabled.size===options.capabilities.length && options.capabilities.every(key=>enabled.has(key as AccessCapability)));
  }
  check(validGrantDuration(options.minutes) && options.caps && validCaps(options.caps) && typeof options.automaticRelease === "boolean");
  check(options.objects === null || (Array.isArray(options.objects) && options.objects.length > 0 && options.objects.length <= ACCESS_MAX_OBJECTS
    && options.objects.every(isObject) && unique(options.objects.map(accessObjectKey))));
}

// Native may canonicalize the order of capabilities or objects. Compare their
// identities and the limits separately from that display order.
function optionsKey(options: McpAccessOptions) {
  return JSON.stringify([[...options.capabilities].sort(), options.objects?.map(accessObjectKey).sort() ?? null, options.minutes,
    options.caps.maxRows, options.caps.maxBytes, options.caps.timeoutSeconds, options.automaticRelease, options.permissions ? Object.entries(options.permissions).sort() : null]);
}

function checkSameScope(scope: McpAccessScope, original: McpAccessScope, server = false) {
  checkScope(scope, original.clientId, original, server);
  check(scope.id === original.id && scope.connectionId === original.connectionId && scope.connectionRevision === original.connectionRevision
    && scope.database === original.database && scope.engine === original.engine && scope.role === original.role);
}

function approvedLogin(sql: McpSqlReview | null, acknowledged: boolean) {
  return !sql || (sql.grantable && (acknowledged ||
    !(sql.identity.canWrite || sql.identity.superuser || sql.identity.readsOtherSessions)));
}

export const aiAccessNative = {
  forget: (clientId: string, id: string) => invoke<void>("mcp_access_forget", { clientId, id }),
  restore: (clientId: string, id: string) => invoke<void>("mcp_access_restore", { clientId, id }),
  async duration(clientId: string, grantId: string, minutes: McpGrantDuration) {
    check(validGrantDuration(minutes));
    const grant = await invoke<McpAccessGrant>("mcp_access_duration", { clientId, grantId, minutes });
    check(grant && grant.id === grantId && grant.clientId === clientId && grant.options.minutes === minutes
      && validGrantExpiry(minutes, grant.expiresAt));
    checkOptions(grant.options);
    return grant;
  },
  async inspect(clientId: string, endpoint: MovementEndpointId) {
    const scope = await invoke<McpAccessScope>("mcp_access_inspect", { clientId, ...endpoint }, { workspace: endpoint.workspaceId });
    checkScope(scope, clientId, endpoint);
    return scope;
  },
  async objects(scope: McpAccessScope, after: string | null) {
    const page = await invoke<McpAccessPage>("mcp_access_objects", { clientId: scope.clientId, scopeId: scope.id, after }, { workspace: scope.workspaceId });
    check(page && Array.isArray(page.objects) && page.objects.length <= ACCESS_MAX_OBJECTS && page.objects.every(isObject)
      && unique(page.objects.map(accessObjectKey))
      && (page.next === null || nonempty(page.next) && page.next !== after));
    return page;
  },
  async review(scope: McpAccessScope, options: McpAccessOptions, replaceGrantId?: string) {
    checkOptions(options);
    const review = await invoke<McpAccessReview>("mcp_access_review", { clientId: scope.clientId, scopeId: scope.id, options, replaceGrantId }, { workspace: scope.workspaceId });
    check(review && nonempty(review.id) && stringList(review.operations) && stringList(review.warnings));
    checkSameScope(review.scope, scope);
    checkOptions(review.options);
    check(optionsKey(review.options) === optionsKey(options));
    check(review.options.capabilities.includes("sql") === !!review.sql);
    if (review.sql) check(review.sql.clientId === scope.clientId && review.sql.connectionId === scope.connectionId
      && review.sql.connectionRevision === scope.connectionRevision && review.sql.identity.database === scope.database
      && typeof review.sql.identity.superuser === "boolean" && typeof review.sql.grantable === "boolean");
    return review;
  },
  async grant(review: McpAccessReview, consent: boolean, acknowledgeWrite: boolean) {
    check(consent && approvedLogin(review.sql, acknowledgeWrite));
    const result = await invoke<McpAccessGrant>("mcp_access_grant", {
      clientId: review.scope.clientId, reviewId: review.id, consent, acknowledgeWrite,
    }, { workspace: review.scope.workspaceId });
    check(result && nonempty(result.id) && result.clientId === review.scope.clientId && validGrantExpiry(review.options.minutes, result.expiresAt)
      && stringList(result.operations) && (result.sqlGrantId === null || nonempty(result.sqlGrantId)));
    checkSameScope(result.scope, review.scope);
    checkOptions(result.options);
    check(optionsKey(result.options) === optionsKey(review.options));
    return result;
  },
  revoke: (clientId: string, grantId: string) => invoke<void>("mcp_access_revoke", { clientId, grantId }),
};

function selectionKey(selection: McpSetSelection) {
  check(selection && stringList(selection.databases) && unique(selection.databases) && Array.isArray(selection.overrides));
  checkOptions(selection.defaults);
  const overrides = selection.overrides.map(({ database, options }) => {
    checkOptions(options);
    return JSON.stringify([database, optionsKey(options)]);
  });
  return JSON.stringify([selection.mode, [...selection.databases].sort(), optionsKey(selection.defaults), overrides.sort()]);
}

export const accessSetNative = {
  async duration(clientId: string, setId: string, minutes: McpGrantDuration) {
    check(validGrantDuration(minutes));
    const set = await invoke<McpSetGrant>("mcp_access_set_duration", { clientId, setId, minutes });
    check(set && set.id === setId && set.server.clientId === clientId && set.defaults.minutes === minutes
      && validGrantExpiry(minutes, set.expiresAt));
    checkOptions(set.defaults);
    return set;
  },
  async inspect(clientId: string, endpoint: MovementEndpointId, replaceSetId?: string) {
    const scope = await invoke<McpSetScope>("mcp_access_set_inspect", { clientId, ...endpoint, replaceSetId }, { workspace: endpoint.workspaceId });
    check(scope && Number.isInteger(scope.remaining) && scope.remaining >= 0 && Array.isArray(scope.databases));
    checkScope(scope.server, clientId, endpoint, true);
    check(scope.databases.every(db => nonempty(db.name) && typeof db.system === "boolean" && typeof db.shared === "boolean")
      && unique(scope.databases.map(db => db.name)));
    return scope;
  },
  async review(scope: McpSetScope, selection: McpSetSelection, replaceSetId?: string) {
    const { server } = scope;
    const { clientId, workspaceId, id: scopeId } = server;
    const requested = selectionKey(selection);
    const review = await invoke<McpSetReview>("mcp_access_set_review", { clientId, workspaceId, scopeId, selection, replaceSetId }, { workspace: workspaceId });
    check(review && nonempty(review.id) && Array.isArray(review.members) && stringList(review.warnings));
    checkSameScope(review.server, server, true);
    check(selectionKey(review.selection) === requested);
    const selected = new Set(selection.databases);
    const names = new Set(scope.databases.filter(db => selection.mode === "selected" ? selected.has(db.name) : !db.system).map(db => db.name));
    const overrides = new Map(selection.overrides.map(item => [item.database, item.options]));
    for (const member of review.members) {
      const { scope: target, sql } = member;
      checkScope(target, clientId, server);
      check(names.delete(target.database) && target.connectionId === server.connectionId && target.connectionRevision === server.connectionRevision
        && target.engine === server.engine && target.environment === server.environment && stringList(member.operations) && stringList(member.warnings));
      checkOptions(member.options);
      check(optionsKey(member.options) === optionsKey(overrides.get(target.database) ?? selection.defaults));
      check(member.options.capabilities.includes("sql") === !!sql);
      if (sql) check(sql.clientId === clientId && sql.connectionId === target.connectionId && sql.connectionRevision === target.connectionRevision
        && sql.identity.database === target.database && typeof sql.identity.canWrite === "boolean" && stringList(sql.identity.writePrivileges)
        && stringList(sql.warnings) && typeof sql.identity.superuser === "boolean" && typeof sql.grantable === "boolean");
    }
    check(names.size === 0);
    return review;
  },
  async grant(review: McpSetReview, consent: boolean, acknowledgeWrite: boolean, acknowledgeFuture: boolean) {
    const { clientId, workspaceId } = review.server;
    check(consent && (review.selection.mode === "future") === acknowledgeFuture
      && review.members.every(({ sql }) => approvedLogin(sql, acknowledgeWrite)));
    const result = await invoke<McpSetGrant>("mcp_access_set_grant", {
      clientId, workspaceId, reviewId: review.id, consent, acknowledgeWrite, acknowledgeFuture,
    }, { workspace: workspaceId });
    check(result && nonempty(result.id) && result.mode === review.selection.mode && validGrantExpiry(review.selection.defaults.minutes, result.expiresAt));
    checkSameScope(result.server, review.server, true);
    checkOptions(result.defaults);
    check(optionsKey(result.defaults) === optionsKey(review.selection.defaults) && stringList(result.grantIds) && unique(result.grantIds)
      && result.grantIds.length === review.members.length && result.grantIds.every(nonempty) && stringList(result.excluded)
      && (result.notice === null || typeof result.notice === "string"));
    return result;
  },
  async refresh(set: McpSetGrant) {
    const result = await invoke<McpSetGrant>("mcp_access_set_refresh", { clientId: set.server.clientId, setId: set.id });
    check(result && result.id === set.id && result.mode === set.mode && result.expiresAt === set.expiresAt);
    checkSameScope(result.server, set.server, true);
    checkOptions(result.defaults);
    check(optionsKey(result.defaults) === optionsKey(set.defaults) && stringList(result.grantIds) && unique(result.grantIds)
      && result.grantIds.every(nonempty) && stringList(result.excluded) && unique(result.excluded) && result.excluded.every(nonempty)
      && (result.notice === null || typeof result.notice === "string"));
    return result;
  },
  revoke: (clientId: string, setId: string) => invoke<void>("mcp_access_set_revoke", { clientId, setId }),
};
