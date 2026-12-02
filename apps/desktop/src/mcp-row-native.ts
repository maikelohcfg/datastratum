import { invoke } from "@tauri-apps/api/core";
import type { McpRowReview, McpRowScope } from "../../../packages/contracts/src/index";
import type { Target } from "./native";

type Column = { name: string; type: string };
type RowBody = { schema:string; table:string; columns:Column[]; rows:(string | boolean | null)[][] };

function check(condition: unknown): asserts condition {
  if (!condition) throw Error("The row receipt did not match the reviewed window.");
}

export function bigintKey(input: string) {
  if (!/^-?\d{1,19}$/.test(input)) return false;
  const key=BigInt(input);
  return key>=-9223372036854775808n && key<=9223372036854775807n;
}

export function checkedRowScope(s: McpRowScope) {
  check(s && s.id && s.role==="ds_mcp_reader" && s.connectionName && s.connectionRevision && s.database && s.schema && s.table);
  check(Array.isArray(s.columns) && new Set(s.columns.map(c=>c.name)).size===s.columns.length &&
    s.columns.every(c=>c.name && ["text","boolean","bigint"].includes(c.nativeType) && typeof c.nullable==="boolean"));
  check(s.columns.some(c=>c.name===s.primaryKey && c.nativeType==="bigint" && !c.nullable));
  return s;
}

export function checkedRowWindow(review: McpRowReview) {
  const scope=checkedRowScope(review.scope);
  check(review.id && [1,3,5].includes(review.limit) && (review.afterKey===null || bigintKey(review.afterKey)));
  check(review.columns.length>=1 && review.columns.length<=3 && new Set(review.columns).size===review.columns.length &&
    review.columns[0]===scope.primaryKey && review.columns.every(n=>scope.columns.some(c=>c.name===n)));
  check(Number.isInteger(review.rowCount) && review.rowCount>=0 && review.rowCount<=review.limit);
}

export function reviewedRows(review: McpRowReview) {
  checkedRowWindow(review);
  check(typeof review.resultJson==="string");
  const bytes=new TextEncoder().encode(review.resultJson).length;
  check(bytes<=4096);
  const value: RowBody=JSON.parse(review.resultJson);
  const scope=review.scope;
  check(value && Object.keys(value).length===4 && value.schema===scope.schema && value.table===scope.table && Array.isArray(value.rows) && value.rows.length===review.rowCount);
  check(Array.isArray(value.columns) && value.columns.length===review.columns.length &&
    value.columns.every((c,i)=>Object.keys(c).length===2 && c.name===review.columns[i] && c.type===scope.columns.find(sc=>sc.name===c.name)?.nativeType));
  const keyIndex=review.columns.indexOf(scope.primaryKey);
  let previous=review.afterKey===null ? null : BigInt(review.afterKey);
  for(const row of value.rows) {
    check(Array.isArray(row) && row.length===value.columns.length);
    row.forEach((v,i)=>{
      const c=value.columns[i];
      if(v===null)check(scope.columns.find(sc=>sc.name===c.name)?.nullable);
      else if(c.type==="boolean")check(typeof v==="boolean");
      else check(typeof v==="string" && (c.type!=="bigint" || bigintKey(v)));
    });
    const key=row[keyIndex];
    check(typeof key==="string" && bigintKey(key) && (previous===null || BigInt(key)>previous));
    previous=BigInt(key);
  }
  return {value,bytes};
}

export async function tableScope(command:"mcp_row_scope"|"mcp_query_scope",clientId:string, target:Target, schema:string, table:string) {
    const scope=checkedRowScope(await invoke<McpRowScope>(command,{clientId,sessionId:target.sessionId,schema,table}));
    check(scope.connectionName===target.connectionName && String(target.connectionRevision)===scope.connectionRevision &&
      scope.database===target.database && scope.schema===schema && scope.table===table);
    return scope;
  }

export const rowApi = {
  scope: (clientId:string,target:Target,schema:string,table:string) => tableScope("mcp_row_scope",clientId,target,schema,table),
  async preview(clientId:string, scope:McpRowScope, columns:string[], afterKey:string|null, limit:number) {
    const review=await invoke<McpRowReview>("mcp_row_review",{clientId,scopeId:scope.id,columns,afterKey,limit});
    check(review.scope.id===scope.id && review.scope.schema===scope.schema && review.scope.table===scope.table &&
      review.scope.connectionName===scope.connectionName && review.scope.connectionRevision===scope.connectionRevision &&
      review.scope.database===scope.database && review.scope.primaryKey===scope.primaryKey && review.afterKey===afterKey && review.limit===limit &&
      JSON.stringify(review.columns)===JSON.stringify(columns));
    reviewedRows(review);
    return review;
  },
};
