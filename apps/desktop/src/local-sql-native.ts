import { invoke } from "./native";
import type {EditorPage,EditorScope,EditorRange} from "../../../packages/contracts/src/index";
import type {EditorKey} from "./sql-native";

export type LocalSqlInput={sql:string;start:number;end:number;scope:EditorScope};
export function localEditorCommands<S>(engine:"duckdb"|"sqlite",onError?:(sessionId:string)=>void) {
  const prefix=engine+"_editor_";
  function call<T>(op:string,args:EditorKey & Record<string,unknown>) {
    const reply=invoke<T>(prefix+op,args);
    return onError?reply.catch(cause=>{onError(args.sessionId);throw cause;}):reply;
  }
  return {
    close:(key:EditorKey)=>call<void>("close",key),
    status:(key:EditorKey)=>call<S>("status",key),
    async preview(key:EditorKey,input:LocalSqlInput) {
      const ranges=await call<EditorRange[]>("preview",{...key,...input});
      let end=0;
      for(const range of ranges) {
        if (!Number.isInteger(range.from) || !Number.isInteger(range.to) || range.from<end || range.to<=range.from || range.to>input.sql.length
          || input.scope==="selection" && (range.from<input.start || range.to>input.end)) throw new Error("The native editor returned invalid statement boundaries.");
        end=range.to;
      }
      return ranges;
    },
    format:(key:EditorKey,sql:string,start:number,end:number)=>call<string>("format",{...key,sql,start,end}),
    run:(key:EditorKey,input:LocalSqlInput,requestId:string,previousRunId:string|null,timeLimitSeconds?:number)=>
      call<S>("run",{...key,...input,requestId,previousRunId,...(timeLimitSeconds!==undefined ? {timeLimitSeconds} : {})}),
    cancel:(key:EditorKey,runId:string)=>call<S>("cancel",{...key,runId}),
    page:(key:EditorKey,runId:string,statement:number,page:number,pageSize?:number)=>call<EditorPage>("page",{...key,runId,statement,page,pageSize}),
  };
}
