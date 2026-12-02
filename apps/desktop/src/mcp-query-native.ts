import { invoke } from "@tauri-apps/api/core";
import type { McpQueryOpen, McpQueryReview, McpRowScope } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { bigintKey, checkedRowScope, tableScope } from "./mcp-row-native";

type Node = {depth:number;type:string;startupCost:string;totalCost:string;rows:string;width:string};
function check(ok:unknown):asserts ok {
  if(!ok)throw Error("The query plan receipt does not match the reviewed estimate.");
}
function metric(v:unknown,integer=false) {
  return typeof v==="string" && v.length<=64 && (integer ? /^[0-9]+$/ : /^(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$/).test(v) && Number.isFinite(Number(v));
}
export function projectedPlan(review:McpQueryReview) {
  checkedRowScope(review.scope);
  check(review.id && bigintKey(review.afterKey) && typeof review.sql==="string" && !!review.sql && review.sql.length<=4096);
  check(review.columns[0]===review.scope.primaryKey && review.columns.length<=3 && new Set(review.columns).size===review.columns.length &&
    review.columns.every(name=>review.scope.columns.some(c=>c.name===name)));
  const bytes=new TextEncoder().encode(review.resultJson).length;
  check(bytes>0 && bytes<=4096);
  const body=JSON.parse(review.resultJson) as {nodes:Node[]};
  check(body && Object.keys(body).length===1 && Array.isArray(body.nodes) && body.nodes.length===review.nodeCount && body.nodes.length>0 && body.nodes.length<=64);
  body.nodes.forEach((node,i)=>{
    check(Object.keys(node).length===6 && Number.isInteger(node.depth) && node.depth<12 && (i===0 ? node.depth===0 : node.depth>0 && node.depth<=body.nodes[i-1].depth+1));
    check(typeof node.type==="string" && /^[A-Za-z ]{1,32}$/.test(node.type) && metric(node.startupCost) && metric(node.totalCost) && metric(node.rows,true) && metric(node.width,true));
  });
  return {nodes:body.nodes,bytes};
}
export async function fingerprint(sql:string) {
  const digest=await crypto.subtle.digest("SHA-256",new TextEncoder().encode(sql));
  return Array.from(new Uint8Array(digest),b=>b.toString(16).padStart(2,"0")).join("");
}
export const queryApi={
  scope:(clientId:string,target:Target,schema:string,table:string)=>tableScope("mcp_query_scope",clientId,target,schema,table),
  async review(clientId:string,scope:McpRowScope,columns:string[],afterKey:string){
    const r=await invoke<McpQueryReview>("mcp_query_review",{clientId,scopeId:scope.id,columns,afterKey});
    check(r.scope.id===scope.id && r.scope.schema===scope.schema && r.scope.table===scope.table && r.scope.connectionName===scope.connectionName &&
      r.scope.connectionRevision===scope.connectionRevision && r.scope.database===scope.database && r.scope.primaryKey===scope.primaryKey &&
      r.afterKey===afterKey && JSON.stringify(r.columns)===JSON.stringify(columns));
    projectedPlan(r);
    return r;
  },
  async take(requestId:string){
    const open=await invoke<McpQueryOpen>("mcp_query_take",{requestId});
    check(open && typeof open.sql==="string" && open.sql.length>0 && open.sql.length<=4096 && /^[a-f0-9]{64}$/.test(open.sqlFingerprint));
    check(open.editor && open.editor.transaction==="idle" && open.editor.batch===null && open.editor.editorId &&
      open.editor.connectionId===open.connectionId && open.editor.connectionRevision===open.connectionRevision && open.sessionId);
    check(await fingerprint(open.sql)===open.sqlFingerprint);
    return open;
  },
  opened:(requestId:string,sqlFingerprint:string,editorId:string)=>invoke<void>("mcp_query_opened",{requestId,sqlFingerprint,editorId}),
};
