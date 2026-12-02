import { invoke } from "@tauri-apps/api/core";
import type {
  CustomerCompareEntry, CustomerCompareExample, CustomerCompareResult, CustomerCompareStatus,
  CustomerCompareValues, TableDataInfo, TransferEndpoint,
} from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import {hostIdentity} from "./profile-host";

export type CompareOwner = {sessionId:string; tabId:string};
export const compareFields = [
  {key:"id",name:"id",pg:"bigint",mysql:"BIGINT",rule:"Signed primary key"},
  {key:"name",name:"name",pg:"text",mysql:"TEXT",rule:"Exact UTF-8"},
  {key:"email",name:"email",pg:"text",mysql:"VARCHAR(254)",rule:"Exact UTF-8"},
  {key:"creditLimit",name:"credit_limit",pg:"numeric(24,8)",mysql:"DECIMAL(24,8)",rule:"Exact decimal · scale 8"},
  {key:"joinedAt",name:"joined_at",pg:"timestamptz",mysql:"DATETIME(6)",rule:"UTC instant · microseconds"},
  {key:"notes",name:"notes",pg:"text",mysql:"TEXT",rule:"Nullable UTF-8"},
  {key:"phone",name:"phone",pg:"text",mysql:"VARCHAR(32)",rule:"Nullable UTF-8"},
] as const;
export function fieldValue(row:CustomerCompareExample, side:"source"|"target", key:typeof compareFields[number]["key"]) {
  const values=row[side];
  if (values===null) return undefined;
  return key==="id" ? row.key : values[key];
}
const mismatch = () => new Error("The desktop reply did not match this comparison. Reopen the saved sources to check their identities.");
const natural = (s:string) => typeof s==="string" && /^(0|[1-9]\d{0,19})$/.test(s);
const sameProfile = (a:TransferEndpoint,b:TransferEndpoint) => a.profileId===b.profileId && a.revision===b.revision &&
  a.host===b.host && a.port===b.port && a.database===b.database;
function endpoint(e:TransferEndpoint) {
  return !!e?.profileId && Number.isSafeInteger(e.revision) && e.revision>0 && typeof e.name==="string" && !!e.database && !!e.host &&
    Number.isInteger(e.port) && e.port>0 && e.port<=65535 && typeof e.role==="string" && (e.version===null || typeof e.version==="string");
}
export async function compareEntry(owner:CompareOwner,target:Target,table:TableDataInfo) {
  const entry=await invoke<CustomerCompareEntry>("customer_compare_open",owner);
  if(!endpoint(entry.source) || entry.source.profileId!==target.connectionId || entry.source.revision!==target.connectionRevision ||
    hostIdentity(entry.source.host)!==hostIdentity(target.host) || entry.source.port!==target.port || entry.source.database!==target.database || entry.source.schema!==table.schema || entry.source.table!==table.name || entry.source.role!==table.role ||
    !Array.isArray(entry.targets) || !entry.targets.every(t=>endpoint(t) && t.schema===t.database && t.table==="customers") || new Set(entry.targets.map(t=>t.profileId)).size!==entry.targets.length) throw mismatch();
  return entry;
}
function values(row:CustomerCompareValues|null) {
  return !!row && [row.name,row.email,row.creditLimit,row.joinedAt].every(v=>typeof v==="string") &&
    [row.notes,row.phone].every(v=>v===null || typeof v==="string");
}
function resultIsComplete(r:CustomerCompareResult, s:CustomerCompareStatus) {
  if(![r.equal,r.changed,r.sourceOnly,r.targetOnly].every(natural) || !Array.isArray(r.examples) ||
     !Number.isSafeInteger(r.exampleLimit) || r.exampleLimit<0 || r.examples.length>r.exampleLimit) return false;
  const shared=BigInt(r.changed)+BigInt(r.equal);
  const different=BigInt(r.changed)+BigInt(r.sourceOnly)+BigInt(r.targetOnly);
  if(shared+BigInt(r.sourceOnly)!==BigInt(s.sourceRows) || shared+BigInt(r.targetOnly)!==BigInt(s.targetRows) ||
    different<BigInt(r.examples.length) || r.examplesLimited!==(different>BigInt(r.examples.length))) return false;
  let previous:bigint|null=null;
  const shown={changed:0n,source_only:0n,target_only:0n};
  for(const row of r.examples) {
    if(typeof row.key!=="string" || !/^(0|-?[1-9]\d{0,18})$/.test(row.key)) return false;
    const key=BigInt(row.key);
    if (key<-(1n<<63n) || key>=(1n<<63n) || (previous!==null && key<=previous)) return false;
    previous=key;
    if(row.kind==="changed") {
      if(!values(row.source) || !values(row.target) || !compareFields.some(f=>fieldValue(row,"source",f.key)!==fieldValue(row,"target",f.key))) return false;
    } else if(row.kind==="source_only") {
      if(!values(row.source) || row.target!==null) return false;
    } else if(row.kind==="target_only") {
      if(row.source!==null || !values(row.target)) return false;
    } else return false;
    shown[row.kind]++;
  }
  return shown.changed<=BigInt(r.changed) && shown.source_only<=BigInt(r.sourceOnly) && shown.target_only<=BigInt(r.targetOnly);
}
export type CompareRun = {
  owner:CompareOwner; runId:string; source:TransferEndpoint; target:TransferEndpoint;
  sourcePin?:{at:string;version:string|null;rowSecurity:boolean|null};
  targetPin?:{at:string;version:string|null;role:string};
};
function matchesReaders(run:CompareRun,s:CustomerCompareStatus) {
  // Before pinning the native service echoes the saved username. At the pin it
  // returns CURRENT_USER(), which identifies the effective grant account.
  if(s.targetAt===null ? s.target.role!==run.target.role : !s.target.role.includes("@")) return false;
  const a=run.sourcePin,b=run.targetPin;
  return (!a || a.at===s.sourceAt && a.version===s.source.version && a.rowSecurity===s.rowSecurityActive) &&
    (!b || b.at===s.targetAt && b.version===s.target.version && b.role===s.target.role);
}
export function rememberReaders(run:CompareRun,s:CustomerCompareStatus) {
  if(s.sourceAt) run.sourcePin={at:s.sourceAt,version:s.source.version,rowSecurity:s.rowSecurityActive};
  if(s.targetAt) run.targetPin={at:s.targetAt,version:s.target.version,role:s.target.role};
}
export async function compareAction(run:CompareRun, action:"start"|"status"|"cancel") {
  const {owner,runId,source,target}=run;
  const args=action==="start" ? {...owner,runId,targetId:target.profileId,targetRevision:target.revision,interpretUtc:true} : {...owner,runId};
  const s=await invoke<CustomerCompareStatus>("customer_compare_"+action,args);
  if(!s || s.runId!==runId || s.sessionId!==owner.sessionId || s.tabId!==owner.tabId || !endpoint(s.source) || !sameProfile(source,s.source) ||
     s.source.schema!==source.schema || s.source.table!==source.table || s.source.role!==source.role || !endpoint(s.target) || !sameProfile(target,s.target) ||
     s.target.schema!==target.schema || s.target.table!==target.table || !matchesReaders(run,s) || !["running","completed","cancelled","incomplete"].includes(s.phase) || ![s.sourceRows,s.targetRows].every(natural)) throw mismatch();
  if(s.error && (!(["postgresql","mysql","desktop"] as const).includes(s.error.engine) ||
    typeof s.error.message!=="string" || s.error.message.length>2048 ||
    s.error.sqlstate!==null && !/^[A-Z0-9]{5}$/.test(s.error.sqlstate) ||
    s.error.nativeCode!==null && !Number.isSafeInteger(s.error.nativeCode))) throw mismatch();
  if(s.phase==="completed" ? (!s.sourceAt || !s.targetAt || !!s.error || !s.result || !resultIsComplete(s.result,s)) : s.result!==null) throw mismatch();
  return s;
}
export const closeComparison=(r:CompareRun)=>invoke<void>("customer_compare_close",{...r.owner,runId:r.runId});
