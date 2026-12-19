import { invoke } from "./native";
import type { EditorRange, EditorScope, MysqlCatalogSource, MysqlEditorOutline, MysqlEditorPage, MysqlEditorSnapshot } from "../../../packages/contracts/src/index";

export type MysqlEditorOwner = {source:MysqlCatalogSource; editorId:string};
export type MysqlSqlInput = {sql:string; start:number; end:number; scope:EditorScope};

export function sameMysqlSource(left:MysqlCatalogSource | undefined, right:MysqlCatalogSource) {
  return left?.sessionId === right.sessionId && left.connectionId === right.connectionId &&
    left.connectionRevision === right.connectionRevision && left.database === right.database;
}

export function checkedMysqlEditor(snapshot:MysqlEditorSnapshot, source:MysqlCatalogSource, editorId?:string) {
  if (!snapshot?.editorId || !sameMysqlSource(snapshot.source,source) || (editorId && snapshot.editorId !== editorId))
    throw new Error("The returned query session did not match this editor.");
  return snapshot;
}

export const mysqlEditor = {
  open: (source:MysqlCatalogSource, requestId:string) => invoke<MysqlEditorSnapshot>("mysql_editor_open",{source,requestId}),
  status: (owner:MysqlEditorOwner) => invoke<MysqlEditorSnapshot>("mysql_editor_status",owner),
  preview: (owner:MysqlEditorOwner,input:MysqlSqlInput) => invoke<EditorRange[]>("mysql_editor_preview",{...owner,...input}),
  outline: (owner:MysqlEditorOwner,sql:string) => invoke<MysqlEditorOutline>("mysql_editor_outline",{...owner,sql}),
  validateFormat: (owner:MysqlEditorOwner,sql:string,start:number,end:number,formatted:string) =>
    invoke<void>("mysql_editor_validate_format",{...owner,sql,start,end,formatted}),
  run: (owner:MysqlEditorOwner,input:MysqlSqlInput,previousRunId:string | null,timeLimitSeconds?:number) =>
    invoke<MysqlEditorSnapshot>("mysql_editor_run",{...owner,...input,previousRunId,
      ...(timeLimitSeconds!==undefined ? {timeLimitSeconds} : {})}),
  cancel: (owner:MysqlEditorOwner,runId:string) => invoke<MysqlEditorSnapshot>("mysql_editor_cancel",{...owner,runId}),
  page: (owner:MysqlEditorOwner,runId:string,statement:number,result:number,page:number,pageSize?:number) =>
    invoke<MysqlEditorPage>("mysql_editor_page",{...owner,runId,statement,result,page,pageSize}),
  close: (owner:MysqlEditorOwner) => invoke<void>("mysql_editor_close",owner),
};

export const mysqlTransaction = {idle:"Idle",active:"Open",failed:"Failed",unknown:"Unknown"};
export function mysqlSessionStatus(snapshot:MysqlEditorSnapshot) {
  return "Autocommit " + (snapshot.autocommit === null ? "unknown" : snapshot.autocommit ? "on" : "off")
    + " · Transaction " + mysqlTransaction[snapshot.transaction].toLowerCase();
}
