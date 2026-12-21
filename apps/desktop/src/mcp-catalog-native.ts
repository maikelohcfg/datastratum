import { invoke } from "./native";
import { revokeThenRead } from "./revoke-native";
import type {McpCatalogEdge,McpCatalogGrant,McpCatalogObject,McpCatalogReview,McpCatalogScope} from "../../../packages/contracts/src/index";
import type {Target} from "./native";

const operations=["list_connections","get_connection_capabilities","list_objects","get_relationships"];
function check(ok:unknown):asserts ok {
  if(!ok)throw new Error("The catalog receipt did not match the reviewed relationship.");
}
function sameObject(a:McpCatalogObject,b:McpCatalogObject) { return a.schema===b.schema && a.table===b.table; }
function sameEdge(a:McpCatalogEdge,b:McpCatalogEdge) {
  return a.constraint===b.constraint && sameObject(a.from,b.from) && sameObject(a.to,b.to) &&
    a.pairs.length===b.pairs.length && a.pairs.every((p,i)=>p.from===b.pairs[i].from && p.to===b.pairs[i].to);
}
// Rust's JSON object keys may have a different ordering from the TS representation.
function sameJson(a:unknown,b:unknown):boolean {
  if(a===b)return true;
  if(!a || !b || typeof a!=="object" || typeof b!=="object" || Array.isArray(a)!==Array.isArray(b))return false;
  const aa=a as Record<string,unknown>,bb=b as Record<string,unknown>;
  return Object.keys(aa).length===Object.keys(bb).length && Object.keys(aa).every(k=>Object.hasOwn(bb,k) && sameJson(aa[k],bb[k]));
}
const uuid=/^[\da-f]{8}-[\da-f]{4}-[\da-f]{4}-[\da-f]{4}-[\da-f]{12}$/i;
export function checkedGrant(g:McpCatalogGrant){
  check(g && uuid.test(g.id) && ["active","revoked","changed","expired"].includes(g.status) && Number.isFinite(Date.parse(g.expiresUtc)));
  return g;
}
export const catalogApi={
  async scope(clientId:string,target:Target,from:McpCatalogObject,to:McpCatalogObject) {
    const s=await invoke<McpCatalogScope>("mcp_catalog_scope",{clientId,sessionId:target.sessionId,fromSchema:from.schema,fromTable:from.table,toSchema:to.schema,toTable:to.table});
    check(s.id && sameObject(s.from,from) && sameObject(s.to,to) && s.connectionName===target.connectionName &&
      s.connectionRevision===target.connectionRevision && s.database===target.database && s.role==="ds_ai_meta" && Array.isArray(s.edges) && s.edges.length<=16);
    check(new Set(s.edges.map(e=>e.constraint)).size===s.edges.length && s.edges.every(e=>typeof e.constraint==="string" && e.constraint && sameObject(e.from,from) &&
      sameObject(e.to,to) && Array.isArray(e.pairs) && e.pairs.length>=1 && e.pairs.length<=8 && e.pairs.every(p=>typeof p.from==="string" && p.from && typeof p.to==="string" && p.to)));
    return s;
  },
  async review(clientId:string,scope:McpCatalogScope,edge:McpCatalogEdge){
    const review=await invoke<McpCatalogReview>("mcp_catalog_review",{clientId,scopeId:scope.id,constraint:edge.constraint});
    check(review.id && sameJson(scope,review.scope) && sameEdge(edge,review.edge) && typeof review.disclosureJson==="string" && new TextEncoder().encode(review.disclosureJson).length<=4096);
    const body=JSON.parse(review.disclosureJson),handle=body?.list_connections?.connections?.[0]?.connection;
    check(typeof handle==="string" && uuid.test(handle));
    const from={schema:edge.from.schema,table:edge.from.table},to={schema:edge.to.schema,table:edge.to.table};
    const expectedEdge={constraint:edge.constraint,from,to,pairs:edge.pairs.map(p=>({from:p.from,to:p.to}))};
    check(sameJson(body,{list_connections:{connections:[{connection:handle}]},get_connection_capabilities:{operations},
      list_objects:{objects:sameObject(from,to)?[from]:[from,to]},get_relationships:{relationships:[expectedEdge]}}));
    return {review,handle};
  },
  async status(clientId:string){
    const g=await invoke<McpCatalogGrant|null>("mcp_catalog_status",{clientId});return g===null ? null : checkedGrant(g);
  },
  async grant(clientId:string,reviewId:string,handle:string){
    const g=checkedGrant(await invoke<McpCatalogGrant>("mcp_catalog_grant",{clientId,reviewId,consent:true}));
    check(g.id===handle && g.status==="active");return g;
  },
  // The revoke answers nothing; the receipt is read after it (see revoke-native.ts).
  async revoke(clientId:string,grantId:string){
    const g=await revokeThenRead(()=>invoke<null>("mcp_catalog_revoke",{clientId,grantId}),
      ()=>invoke<McpCatalogGrant|null>("mcp_catalog_status",{clientId}));
    if(g===null)return null;
    checkedGrant(g);check(g.id!==grantId || g.status!=="active");return g;
  },
};
