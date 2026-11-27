import {invoke} from "@tauri-apps/api/core";
import type {DuckdbEditorSnapshot,DuckdbSourceKind} from "../../../packages/contracts/src/index";
import {localEditorCommands} from "./local-sql-native";

type Owner = {sessionId:string;requestId:string;kind:DuckdbSourceKind;tableId:string|null};
export function checkDuckdbEditor(value:DuckdbEditorSnapshot,owner:Owner,initial?:DuckdbEditorSnapshot) {
  if (!value?.editorId || value.sessionId!==owner.sessionId || value.requestId!==owner.requestId || value.kind!==owner.kind
    || value.tableId!==owner.tableId || !value.relation || !value.starterSql || (value.kind==="parquet" && value.relation!=="selected_file")
    || (initial && (value.editorId!==initial.editorId || value.relation!==initial.relation || value.starterSql!==initial.starterSql))) {
    throw new Error("The native response belongs to a different DuckDB editor target.");
  }
  return value;
}
const failures=new Map<string,()=>void>();
export function observeDuckdbEditorErrors(sessionId:string,check:()=>void) {
  failures.set(sessionId,check);
  return ()=>{if(failures.get(sessionId)===check)failures.delete(sessionId);};
}
function checkSourceAfterError(sessionId:string) {failures.get(sessionId)?.();}
export const duckdbEditor={
  ...localEditorCommands<DuckdbEditorSnapshot>("duckdb",checkSourceAfterError),
  open:(sessionId:string,requestId:string,tableId:string|null)=>invoke<DuckdbEditorSnapshot>("duckdb_editor_open",{sessionId,requestId,tableId}).catch(cause=>{checkSourceAfterError(sessionId);throw cause;}),
  check:(value:DuckdbEditorSnapshot,initial:DuckdbEditorSnapshot)=>checkDuckdbEditor(value,initial,initial),
  isAvailable:(value:DuckdbEditorSnapshot)=>value.available,
  unconfirmed:"DuckDB has not confirmed this run. Check this editor’s status before running again.",
};
