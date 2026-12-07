import {useCallback,useState} from "react";
import type {SqlServerExecution} from "../../../packages/contracts/src/index";
import {EditorResultPages,RetainedLimitNotice} from "./editor-result-pages";
import {server} from "./sqlserver-native";

export function ServerResults({batch,sessionId,name,visible,canRead,pageSize,choosePageSize,reviewExport}:{
  batch:SqlServerExecution;sessionId:string;name:string;visible:boolean;canRead:boolean;
  pageSize:number;choosePageSize:(size:number)=>void;reviewExport?:()=>void;
}){
  const [index,setIndex]=useState(0);
  const set=batch.sets[index];
  const readPage=useCallback((page:number,size?:number)=>server.page(sessionId,batch.runId,index,page,size),[sessionId,batch.runId,index]);
  return <section className="tds-results" aria-label="SQL Server results"><header><h2>Results</h2>
    <span>{batch.completedBatches} {batch.completedBatches===1?"batch":"batches"} completed</span></header>
    {set ? <>
      <label className="tds-set">Result set<select aria-label="Result set" value={index} onChange={event=>setIndex(Number(event.target.value))}>
        {batch.sets.map((result,i)=><option key={i} value={i}>Batch {result.batchIndex+1} · Result {i+1}</option>)}
      </select></label>
      <EditorResultPages key={index} statement={set.batchIndex} summary={set} readPage={readPage} visible={visible} canRead={canRead}
        query={name} sqlserver pageSize={pageSize} choosePageSize={choosePageSize}
        footerNotice={set.limited && <RetainedLimitNotice rows={set.rows} disabled={!canRead} runAll={index===0 && visible ? reviewExport : undefined}/>}
        exportSource={{engine:"sqlserver",sessionId,editorId:sessionId,runId:batch.runId,statement:set.batchIndex,result:index}}/>
    </> : <p className="sql-empty-output">Batch completed without a result set.</p>}
  </section>;
}
