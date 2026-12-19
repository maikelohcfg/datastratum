import { invoke } from "./native";
import type {SqlServerExecution,EditorPage,SqlServerCatalogColumn,SqlServerNativeError,SqlServerObjects,SqlServerOpened,SqlServerTransaction} from "../../../packages/contracts/src/index";

export const server={
  open:(workspaceKey?:string,catalogSession?:string)=>invoke<SqlServerOpened>("sqlserver_open",workspaceKey ? {workspaceKey,catalogSession} : undefined),
  close:(sessionId:string,discard:boolean)=>invoke<void>("sqlserver_close",{sessionId,discard}),
  objects:(sessionId:string,afterId:number,search="",schema:string|null=null,exact=false)=>invoke<SqlServerObjects>("sqlserver_objects",{sessionId,afterId,limit:50,...(search && {search}),...(schema && {schema}),...(exact && {exact})}),
  catalogObjects:(workspaceKey:string,sessionId:string,afterId:number,search="",schema:string|null=null,exact=false)=>
    invoke<SqlServerObjects>("sqlserver_objects",{workspaceKey,sessionId,afterId,limit:50,search,schema,exact},{workspace:workspaceKey}),
  columns:(sessionId:string,objectId:number)=>invoke<SqlServerCatalogColumn[]>("sqlserver_columns",{sessionId,objectId}),
  execute:(sessionId:string,requestId:string,sequence:number,sql:string,scope:"batch"|"selection"|"all",start:number,end:number,timeLimitSeconds?:number)=>
    invoke<SqlServerExecution>("sqlserver_execute",{sessionId,requestId,sequence,sql,scope,start,end,...(timeLimitSeconds!==undefined ? {timeLimitSeconds} : {})}),
  page:(sessionId:string,runId:string,result:number,index:number,size?:number)=>
    invoke<EditorPage>("sqlserver_page",{sessionId,runId,result,index,size}),
  execution:(sessionId:string,sequence:number)=>
    invoke<SqlServerExecution|null>("sqlserver_execution",{sessionId,sequence}),
  format:(sql:string)=>invoke<string>("sqlserver_format",{sql}),
  cancel:(sessionId:string,requestId:string)=>invoke<void>("sqlserver_cancel",{sessionId,requestId}),
};
export const isSqlServer = (engine:string) => /^SQL Server(?: |$)/.test(engine);
const messages:Record<SqlServerNativeError["kind"],string>={
  invalid:"The native driver rejected this SQL or batch range.",connection:"Connection unavailable.",tls:"Could not verify the encrypted connection.",
  server:"SQL Server reported an error.",target_changed:"The server session or database identity changed.",closed:"The SQL Server session ended.",
  busy:"The tab has a request in progress. This SQL was not submitted.",
  limit:"The response exceeded the SQL Server driver limits.",unsupported_type:"The result contains an unsupported native type.",
  money_projection_required:"Project money or smallmoney as decimal(19,4) to preserve its exact value.",cancelled:"Execution cancelled.",
  timed_out:"Execution timed out.",outcome_unknown:"Execution outcome unknown.",
};
export function nativeError(e:unknown):SqlServerNativeError|null{
  if(e && typeof e==="object" && "kind" in e && typeof e.kind==="string" && Object.hasOwn(messages,e.kind))return e as SqlServerNativeError;
  return null;
}
export function problem(e:unknown,defaultText:string){
  const detail=nativeError(e);if(!detail)return typeof e==="string" ? e.slice(0,512) : defaultText;
  const facts=[detail.number!==null && "Number "+detail.number,detail.state!==null && "State "+detail.state,
    detail.severity!==null && "Severity "+detail.severity,detail.line!==null && "Line "+detail.line].filter(Boolean);
  const message=detail.kind==="server" && detail.number===701
    ? "SQL Server could not allocate enough memory for the request." : messages[detail.kind];
  return [message,facts.join(" · ")].filter(Boolean).join(" ");
}
export function transactionName(tx:SqlServerTransaction|null){
  if(!tx)return "Unconfirmed";
  return tx.state===-1 ? "Rollback required" : tx.state===1 ? "Active" : "Idle";
}
