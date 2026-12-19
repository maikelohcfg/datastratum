import type {SqliteEditorSnapshot} from "../../../packages/contracts/src/index";
import {checkSqliteEditor,sqliteEditor} from "./sqlite-editor-native";
import {useLocalEditorRun} from "./use-local-editor-run";
import {editorTimeLimit} from "./editor-time-limit";

/** Local files are never Production. The setting is kept per opened file session. */
export const sqliteTimeLimitKey=(initial:SqliteEditorSnapshot)=>"sqlite:"+initial.sessionId;

const adapter={
  ...sqliteEditor,
  check:(value:SqliteEditorSnapshot,initial:SqliteEditorSnapshot)=>checkSqliteEditor(value,initial.sessionId,initial.requestId,initial.access,initial.editorId),
  isAvailable:(value:SqliteEditorSnapshot)=>value.transaction!=="unknown",
  unconfirmed:"SQLite has not confirmed this run. Verify the expected outcome from a fresh query.",
};
export function useSqliteEditorRun(initial:SqliteEditorSnapshot,sourceActive:boolean) {
  return useLocalEditorRun(initial,sourceActive,adapter,()=>editorTimeLimit(sqliteTimeLimitKey(initial),false));
}
