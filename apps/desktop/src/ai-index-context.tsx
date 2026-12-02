import { useEffect, useState } from "react";
import type { AiColumn, AiIndexQuery, IndexProposal } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { listIndexProposals } from "./index-proposal-native";

export const emptyIndexQuery: AiIndexQuery = {projection:"", equality:"", ordering:"", value:""};

export function validIndexQuery(q: AiIndexQuery) {
  if (!q.projection || !q.equality || !q.ordering || new Set([q.projection,q.equality,q.ordering]).size !== 3 ||
      !/^-?\d{1,19}$/.test(q.value)) return false;
  const v = BigInt(q.value);
  return v >= -9223372036854775808n && v <= 9223372036854775807n;
}

function supportedColumn(key: "equality" | "ordering" | "projection", type: string) {
  if (key === "equality") return type === "bigint";
  if (["smallint", "integer", "bigint", "date"].includes(type) ||
      /^timestamp(?:\(\d+\))? (?:with|without) time zone$/.test(type)) return true;
  return key === "projection" && (["boolean", "text", "real", "double precision", "uuid"].includes(type) ||
    /^numeric(?:\(\d+,\s*-?\d+\))?$/.test(type));
}

export function IndexFields({columns, query, change, busy}: {columns: AiColumn[]; query: AiIndexQuery; change: (q: AiIndexQuery)=>void; busy: boolean}) {
  return <fieldset className="ai-index-fields" disabled={busy}><legend>Query to estimate</legend>
    {([["projection","Return column"],["equality","Equality column"],["ordering","Order by descending"]] as const).map(([key,label]) =>
      <label key={key}>{label}<select value={query[key]} onChange={e => change({...query,[key]:e.target.value})}>
        <option value="">Choose a column</option>{columns.filter(c => supportedColumn(key,c.nativeType)).map(c =>
          <option key={c.name} value={c.name} disabled={Object.entries(query).some(([other,v]) => other!==key && other!=="value" && v===c.name)}>
            {catalogText(c.name).text} · {catalogText(c.nativeType).text}</option>)}</select></label>)}
    <label>Equality value · bigint<input type="text" inputMode="text" autoComplete="off" maxLength={20} value={query.value}
      onChange={e => change({...query,value:e.target.value})}/></label>
    <p>The query estimates up to five matching rows. The desktop asks before reading the plan and before sending it to the provider.</p>
  </fieldset>;
}

export function SavedProposals({sessionId,schema,table,active,open}: {sessionId: string; schema: string; table: string; active: boolean; open: (id:string)=>void}) {
  const [items,setItems] = useState<IndexProposal[]>([]);
  const [unavailable,setUnavailable] = useState(false), [attempt,setAttempt] = useState(0);
  useEffect(() => {
    let current=true;
    setItems([]); setUnavailable(false);
    if (active) listIndexProposals(sessionId,schema,table).then(rows=>{if(current)setItems(rows);},
      ()=>{if(current)setUnavailable(true);});
    return () => {current=false;};
  }, [sessionId,schema,table,active,attempt]);
  if (unavailable) return <p className="ai-recent">Saved index proposals are unavailable. <button onClick={()=>setAttempt(a=>a+1)}>Check saved proposals</button></p>;
  if (!items.length) return null;
  return <details className="ai-log"><summary>Saved index proposals · {items.length}</summary>
    <ol>{items.map(p=><li key={p.id}><button onClick={()=>open(p.id)}>Open {catalogText(p.indexName).text} · {p.id.slice(0,8)}</button></li>)}</ol></details>;
}
