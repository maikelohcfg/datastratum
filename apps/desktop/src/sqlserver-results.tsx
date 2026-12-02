import {useMemo,useState} from "react";
import type {SqlServerBatch} from "../../../packages/contracts/src/index";
import {ResultGrid,CellInspector} from "./sql-result-grid";

export function ServerResults({batch}:{batch:SqlServerBatch}){
  const [index,setIndex]=useState(0),[cell,choose]=useState<[number,number]>([0,0]),[inspect,setInspect]=useState(false);
  const set=batch.sets[index],page=useMemo(()=>set?{columns:set.columns,page:{rows:set.rows}}:null,[set]);
  function change(i:number){setIndex(i);choose([0,0]);setInspect(false);}
  const current=set?.rows[cell[0]]?.[cell[1]];
  return <section className="tds-results" aria-label="SQL Server results"><header><h2>Results</h2><span>{batch.completedBatches} {batch.completedBatches===1?"batch":"batches"} completed</span></header>
    {set && page ? <><label className="tds-set">Result set<select aria-label="Result set" value={index} onChange={e=>change(Number(e.target.value))}>
      {batch.sets.map((s,i)=><option key={i} value={i}>Batch {s.batchIndex+1} · Result {i+1}</option>)}</select></label>
      <ResultGrid page={page} first={1n} select={choose} selected={cell} inspect={()=>setInspect(true)} turn={d=>change(Math.max(0,Math.min(batch.sets.length-1,index+d)))}/>
      <div className="sql-grid-footer"><span>{set.rows.length} {set.rows.length===1?"row":"rows"} displayed{set.truncated?" · Result truncated":""}</span>
      <button className="text-action" disabled={!current} onClick={()=>setInspect(true)}>Inspect value</button></div>
      {inspect && current && <CellInspector column={set.columns[cell[1]]} row={String(cell[0]+1)} value={current} close={()=>setInspect(false)}/>}</> :
      <p className="sql-empty-output">Batch completed without a result set.</p>}</section>;
}
