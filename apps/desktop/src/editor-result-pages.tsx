import {useEffect,useState} from "react";
import type {EditorPage} from "../../../packages/contracts/src/index";
import {Icon} from "./icons";
import {CellInspector,ResultGrid} from "./sql-result-grid";
import {nativeMessage} from "./sql-native";

export function EditorResultPages({readPage,statement,summary,visible,canRead,query,sqlite=false,duckdb=false}:{
  readPage:(page:number)=>Promise<EditorPage>; statement:number; summary:{rows:string;pages:number;limited:boolean}; sqlite?:boolean; duckdb?:boolean; visible:boolean; canRead:boolean; query:string;
}) {
  const [wanted,setWanted] = useState(0), [retry,setRetry] = useState(0);
  const [loaded,setLoaded] = useState<{index:number;data:EditorPage} | null>(null), [error,setError] = useState("");
  const [selected,select] = useState<[number,number]>([0,0]), [inspecting,setInspecting] = useState(false);
  useEffect(() => {
    if (!visible || !canRead || wanted >= summary.pages || loaded?.index === wanted) return;
    let current = true; setError("");
    void readPage(wanted).then(data => {
      if (!current) return;
      if (!/^[1-9]\d*$/.test(data.firstRow) || !Array.isArray(data.columns) || !Array.isArray(data.page?.rows)
        || data.page.rows.some(row => !Array.isArray(row) || row.length !== data.columns.length)) {
        setError("The returned result page was incomplete."); return;
      }
      setLoaded({index:wanted,data}); select([0,0]); setInspecting(false);
    },reason => { if (current) setError(nativeMessage(reason,"The stored result page is unavailable.")); });
    return () => { current = false; };
  },[readPage,wanted,loaded?.index,visible,canRead,summary.pages,retry]);
  useEffect(()=>{if(!visible)setInspecting(false);},[visible]);
  const pos = loaded?.index ?? 0, first = BigInt(loaded?.data.firstRow ?? "1"), count = loaded?.data.page.rows.length ?? 0;
  const range = count ? "Rows " + String(first) + "–" + String(first + BigInt(count-1)) + " of " + summary.rows : summary.rows + " rows";
  const pageLabel = summary.pages ? "Page " + (pos + 1) + " of " + summary.pages : "No retained pages";
  const value = loaded?.data.page.rows[selected[0]]?.[selected[1]];
  function turn(direction:number) {
    const next = pos + direction;
    if (canRead && next >= 0 && next < summary.pages) {setWanted(next);setInspecting(false);}
  }
  return <>
    {error && <div className="sql-warning" role="status">{error} {loaded && "Showing " + pageLabel + "."}
      <button className="text-action" onClick={() => setRetry(n=>n+1)}>Retry page fetch</button></div>}
    {loaded && <ResultGrid mysql={!sqlite && !duckdb} sqlite={sqlite} duckdb={duckdb} page={loaded.data} first={first} selected={selected} select={select} turn={turn} inspect={() => setInspecting(true)}/>}
    {!count && <div className="sql-empty-output">{loaded || !summary.pages ? (summary.limited?"No rows retained.":"No rows.") : !canRead?"The previous session’s stored page is unavailable.":error?"Page unavailable.":"Reading result page…"}</div>}
    <div className="sql-grid-footer" role="group" aria-label={range + (summary.limited ? " retained" : "") + " · " + pageLabel}>
      <span className="readonly"><Icon name="lock"/>Read-only result</span><span>{range}{summary.limited && " retained"}</span>
      <span className="sql-page-actions"><button disabled={!value} onClick={() => setInspecting(true)}><Icon name="search"/>Inspect value</button>
        <button aria-label="Previous result page" disabled={!canRead || pos===0} onClick={()=>turn(-1)}>‹</button><span>{pageLabel}</span>
        <button aria-label="Next result page" disabled={!canRead || pos+1>=summary.pages} onClick={()=>turn(1)}>›</button></span></div>
    {visible && inspecting && loaded && value && <CellInspector sqlite={sqlite} duckdb={duckdb} query={query + " · Statement " + (statement+1)}
      value={value} column={loaded.data.columns[selected[1]]} row={String(first+BigInt(selected[0]))} close={()=>setInspecting(false)}/>}
  </>;
}
