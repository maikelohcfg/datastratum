import { invoke } from "@tauri-apps/api/core";
import type { McpChangeGrant, McpChangeScope, TableDataInfo, TableDataRow } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { bigintKey } from "./mcp-row-native";

export type ProposalCell={target:Target;tabId:string;rowId:string;column:number;schema:string;table:string;field:string;expected:string;keyColumn:string;keyValue:string};
const allowedText=(value:unknown):value is string=>typeof value==="string" && !value.includes("\0") && new TextEncoder().encode(value).length<=256;
export function proposalCell(target:Target,table:TableDataInfo,row:TableDataRow|undefined,index:number):ProposalCell|null {
  const field=table.columns[index],value=row?.values[index];
  if(!row?.hasEditIdentity || target.environment!=="Staging" || target.environmentLaunched || table.kind!=="table" || table.keyColumns.length!==1 ||
    !field || field.nativeType!=="text" || field.nullable || field.generated || field.number===table.keyColumns[0] ||
    value?.kind!=="text" || !allowedText(value.value))return null;
  const keyIndex=table.columns.findIndex(c=>c.number===table.keyColumns[0] && c.nativeType==="bigint");
  const key=row.values[keyIndex];
  if(key?.kind!=="int64" || !bigintKey(key.value))return null;
  return {target,tabId:table.tabId,rowId:row.rowId,column:field.number,schema:table.schema,table:table.name,field:field.name,
    expected:value.value,keyColumn:table.columns[keyIndex].name,keyValue:key.value};
}
function check(ok:unknown):asserts ok{if(!ok)throw Error("The staging row proposal receipt could not be verified.");}
function checkedScope(scope:McpChangeScope){
  check(scope?.id && scope.connectionId && scope.connectionName && Number.isSafeInteger(scope.connectionRevision) && scope.database && scope.schema && scope.table &&
    scope.keyColumn && bigintKey(scope.keyValue) && scope.column && allowedText(scope.expected) && scope.writer==="ds_mcp_row_writer" && scope.sql &&
    [scope.relationOid,scope.xmin,scope.wrapBoundary].every(n=>typeof n==="string" && /^[0-9]{1,20}$/.test(n)));
  return scope;
}
export async function captureChange(clientId:string,cell:ProposalCell) {
  const s=checkedScope(await invoke<McpChangeScope>("mcp_change_scope",{clientId,sessionId:cell.target.sessionId,tabId:cell.tabId,rowId:cell.rowId,column:cell.column}));
  check(s.connectionId===cell.target.connectionId && s.connectionRevision===cell.target.connectionRevision && s.connectionName===cell.target.connectionName &&
    s.database===cell.target.database && s.schema===cell.schema && s.table===cell.table && s.column===cell.field &&
    s.keyColumn===cell.keyColumn && s.keyValue===cell.keyValue && s.expected===cell.expected);
  return s;
}
export const observations:Record<string,string>={
  intended:"Intended value observed",original:"Original value observed",different:"Different value observed",missing:"Row absent",
  busy:"Original writer still active",unavailable:"Verification unavailable",oversized:"Current value exceeds the preview limit",
};
export function checkedChange(g:McpChangeGrant) {
  checkedScope(g.scope);
  check(g.id && typeof g.canRevoke==="boolean" && Number.isFinite(Date.parse(g.expiresAt)) && ["granted","proposed","review","running","committed","failed","conflict","archived","unknown","declined","denied","expired","revoked"].includes(g.phase));
  check(g.observation===null || Object.hasOwn(observations,g.observation));
  if(g.phase==="review")check(g.approvalId && g.proposalId && g.digest && g.decisionExpiresAt && Number.isFinite(Date.parse(g.decisionExpiresAt)) &&
    allowedText(g.replacement) && g.replacement!==g.scope.expected);
}
