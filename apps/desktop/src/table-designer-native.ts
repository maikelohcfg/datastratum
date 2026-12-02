import { invoke } from "@tauri-apps/api/core";
import type { DesignerDraft, DesignerError, DesignerSource, DesignerView } from "../../../packages/contracts/src/index";
import type { Target } from "./native";

export function designerSource(target: Target,schema:string,table:string): DesignerSource {
  return {connectionId:target.connectionId,connectionRevision:target.connectionRevision,sessionId:target.sessionId,database:target.database,schema,table};
}
export function sameSource(a:DesignerSource,b:DesignerSource) {
  return a.connectionId===b.connectionId && a.connectionRevision===b.connectionRevision && a.sessionId===b.sessionId &&
    a.database===b.database && a.schema===b.schema && a.table===b.table;
}
export function sameDraft(a:DesignerDraft|null,b:DesignerDraft|null) {
  return !!a && !!b && a.column===b.column && a.dataType===b.dataType && a.uniqueName===b.uniqueName;
}
export function reason(error:unknown): DesignerError {
  return error && typeof error==="object" && "kind" in error && "message" in error && typeof error.message==="string"
    ? error as DesignerError : {kind:"unavailable",message:"The native designer response could not be verified.",sqlstate:null};
}
function checked(source:DesignerSource,v:DesignerView,baselineId?:string,reviewId?:string) {
  const b=v.baseline;
  if (!sameSource(source,v.source) || !v.baselineId || (baselineId && v.baselineId!==baselineId) ||
    (reviewId && v.reviewId!==reviewId) || b.database!==source.database || b.schema!==source.schema || b.table!==source.table ||
    !b.fingerprint || !b.role || !b.login || !Number.isSafeInteger(b.maxIdentifierBytes) || b.maxIdentifierBytes<1 ||
    !["draft","reviewed","applying","committing","committed","unknown","failed"].includes(v.phase) ||
    !["unchecked","expected","original","different","writer_active","unavailable"].includes(v.verification) ||
    (v.phase!=="draft" && (!v.reviewId || !v.draft || v.sql.length!==(v.draft.uniqueName===null?1:2))) ||
    (v.observed && (v.observed.database!==b.database || v.observed.schema!==b.schema || v.observed.table!==b.table ||
      v.observed.role!==b.role || v.observed.login!==b.login))) throw Error("Designer target mismatch");
  return v;
}
export async function openDesigner(source:DesignerSource,fresh:boolean) {
  return checked(source,await invoke<DesignerView>("pg_designer_open",{source,fresh}));
}
export async function draftSql(source:DesignerSource,baselineId:string,draft:DesignerDraft) {
  const sql=await invoke<string[]>("pg_designer_preview",{source,baselineId,draft});
  if (sql.length!==(draft.uniqueName===null?1:2) || sql.some(s=>typeof s!=="string" || !s.length)) throw Error("Invalid SQL preview");
  return sql;
}
export async function reviewDesigner(source:DesignerSource,baselineId:string,draft:DesignerDraft,preview:string[]) {
  const v=checked(source,await invoke<DesignerView>("pg_designer_review",{source,baselineId,draft}),baselineId);
  if (v.phase!=="reviewed" || !sameDraft(v.draft,draft) || !preview.every((s,i)=>s===v.sql[i])) throw Error("Reviewed SQL changed");
  return v;
}
export async function designerAction(action:"apply"|"status"|"verify",previous:DesignerView) {
  const {source,reviewId,baselineId}=previous;
  if(!reviewId)throw Error("Missing immutable review");
  const v=checked(source,await invoke<DesignerView>("pg_designer_"+action,{source,reviewId}),baselineId,reviewId);
  if(!sameDraft(v.draft,previous.draft) || v.sql.length!==previous.sql.length || v.sql.some((s,i)=>s!==previous.sql[i]) ||
     v.baseline.fingerprint!==previous.baseline.fingerprint || v.baseline.role!==previous.baseline.role || v.baseline.login!==previous.baseline.login) throw Error("Reviewed intent mismatch");
  return v;
}
