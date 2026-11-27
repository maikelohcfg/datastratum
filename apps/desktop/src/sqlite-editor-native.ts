import {invoke} from "@tauri-apps/api/core";
import type { SqliteEditorSnapshot, SqliteFileAccess } from "../../../packages/contracts/src/index";
import {localEditorCommands,type LocalSqlInput} from "./local-sql-native";

export type SqliteInput = LocalSqlInput;
export function checkSqliteEditor(value:SqliteEditorSnapshot, sessionId:string, requestId:string, access:SqliteFileAccess, editorId?:string) {
  if (!value?.editorId || value.sessionId !== sessionId || value.requestId !== requestId || value.access !== access
      || editorId && editorId !== value.editorId) throw new Error("SQLite returned a different editor session.");
  return value;
}
export const sqliteEditor = {
  open:(sessionId:string,requestId:string)=>invoke<SqliteEditorSnapshot>("sqlite_editor_open",{sessionId,requestId}),
  ...localEditorCommands<SqliteEditorSnapshot>("sqlite"),
};
export const sqliteTransaction={idle:"Idle",active:"Open",failed:"Failed",unknown:"Unknown"};
export function sqliteSessionStatus(snapshot:SqliteEditorSnapshot) {
  return "Autocommit "+(snapshot.autocommit===null ? "unknown" : snapshot.autocommit ? "on" : "off")+" · Transaction "+sqliteTransaction[snapshot.transaction].toLowerCase();
}
export function sqliteDiagnostic(code:number|null|undefined) {
  if(code==null) return "";
  const symbols:Record<number,string>={1:"SQLITE_ERROR",5:"SQLITE_BUSY",6:"SQLITE_LOCKED",8:"SQLITE_READONLY",9:"SQLITE_INTERRUPT",
    10:"SQLITE_IOERR",11:"SQLITE_CORRUPT",14:"SQLITE_CANTOPEN",17:"SQLITE_SCHEMA",18:"SQLITE_TOOBIG",19:"SQLITE_CONSTRAINT",20:"SQLITE_MISMATCH",23:"SQLITE_AUTH",26:"SQLITE_NOTADB"};
  const extended:Record<number,string>={1555:"SQLITE_CONSTRAINT_PRIMARYKEY",2067:"SQLITE_CONSTRAINT_UNIQUE",1811:"SQLITE_CONSTRAINT_TRIGGER",
    787:"SQLITE_CONSTRAINT_FOREIGNKEY",1299:"SQLITE_CONSTRAINT_NOTNULL",275:"SQLITE_CONSTRAINT_CHECK",517:"SQLITE_BUSY_SNAPSHOT"};
  const symbol=extended[code] ?? symbols[code & 255];
  return symbol ? symbol+" · "+code : "SQLite code "+code;
}
