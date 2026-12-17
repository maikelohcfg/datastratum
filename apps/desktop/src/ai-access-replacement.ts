import type {McpAccessGrant,McpAccessScope,McpSetGrant} from "../../../packages/contracts/src/index";

export type Replacement = {kind:"database"; grant:McpAccessGrant} | {kind:"set"; set:McpSetGrant; members:McpAccessGrant[]};
export function matchesReplacement(before:McpAccessScope, after:McpAccessScope) {
  return before.clientId===after.clientId && before.connectionId===after.connectionId && before.connectionRevision===after.connectionRevision &&
    before.engine===after.engine && before.role===after.role && before.environment===after.environment;
}
