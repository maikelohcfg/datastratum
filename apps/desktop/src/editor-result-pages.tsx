import {useEffect,useState,type ReactNode} from "react";
import type {EditorPage,EditorRange,MysqlEditorPage,QueryExportEngine,QueryExportRequest,QueryResultSource} from "../../../packages/contracts/src/index";
import {Icon} from "./icons";
import {QueryExportButton} from "./query-export";
import {CellInspector,ResultGrid} from "./sql-result-grid";
import {nativeMessage} from "./sql-native";

export const defaultResultPageSize = 50;
export type ReviewResultExport = (request:Extract<QueryExportRequest,{kind:"run"}>)=>void;

export function submittedExportRequest(engine:QueryExportEngine,owner:{editorId:string;sessionId:string},previousRunId:string,
  sql:string|undefined,range:EditorRange) {
  if(!sql || range.from>=range.to || range.to>sql.length)return undefined;
  return {kind:"run" as const,source:{engine,...owner,previousRunId,sql,start:range.from,end:range.to,bindings:[],sequence:null}};
}

export function RetainedLimitNotice({rows,runAll,disabled,label="Run again and export all rows…"}: {
  rows:string;runAll?:()=>void;disabled?:boolean;label?:string;
}) {
  return <div className="sql-result-limit">
    <span role="status">Query completed. {rows==="0" ? "No rows could be retained." : rows==="1" ? "Showing the first row." :
      `Showing the first ${Number(rows).toLocaleString("en-US")} rows.`}</span>
    {runAll && <button className="sql-button query-export-trigger" disabled={disabled} onClick={runAll}><Icon name="export"/>{label}</button>}
  </div>;
}

export function ResultPageSize({size,choose,disabled}: {size:number;choose:(size:number)=>void;disabled?:boolean}) {
  return <label className="sql-page-size">Rows per page <select aria-label="Rows per page" value={size} disabled={disabled}
    onChange={event=>choose(Number(event.target.value))}>
    {[25,50,100,250,500,1000].map(rows=><option key={rows}>{rows}</option>)}
  </select></label>;
}

export function ResultPageJump({page,pages,go,disabled}:{
  page:number;pages:number;go:(page:number)=>void;disabled?:boolean;
}) {
  if(pages < 2) return null;
  return <form className="sql-page-jump" onSubmit={event=>{
    event.preventDefault();
    const requested=Number(new FormData(event.currentTarget).get("page"));
    if(Number.isSafeInteger(requested) && requested>=1 && requested<=pages) go(requested-1);
  }}>
    <input key={page} name="page" type="number" min={1} max={pages} step={1} required
      aria-label="Result page number" defaultValue={page+1} disabled={disabled}/>
    <button type="submit" aria-label="Go to result page" disabled={disabled}>Go</button>
  </form>;
}

export function EditorResultPages({readPage,statement,summary,visible,canRead,query,sqlite=false,duckdb=false,sqlserver=false,pageSize,choosePageSize,exportSource,footerNotice}:{
  readPage:(page:number,size?:number)=>Promise<EditorPage|MysqlEditorPage>; statement:number;
  summary:{rows:string;pages:number;limited:boolean;incomplete?:boolean}; sqlite?:boolean; duckdb?:boolean; visible:boolean; canRead:boolean; query:string;
  pageSize?:number; choosePageSize?:(size:number)=>void; sqlserver?:boolean; exportSource?:Omit<QueryResultSource,"page">;
  footerNotice?:ReactNode;
}) {
  const [wanted,setWanted] = useState(0), [retry,setRetry] = useState(0);
  const [loaded,setLoaded] = useState<{index:number;size?:number;data:EditorPage|MysqlEditorPage} | null>(null), [error,setError] = useState("");
  const [selected,select] = useState<[number,number]>([0,0]), [inspecting,setInspecting] = useState(false);
  const pages = loaded?.data.pageCount ?? summary.pages;
  const currentPage = loaded?.index===wanted && loaded?.size===pageSize;
  useEffect(() => {
    if (!visible || !canRead || !summary.pages || currentPage) return;
    let current = true; setError("");
    void readPage(wanted,pageSize).then(data => {
      if (!current) return;
      if (!/^[1-9]\d*$/.test(data.firstRow) || !Array.isArray(data.columns) || !Array.isArray(data.page?.rows)
        || (data.pageCount!==undefined && (!Number.isSafeInteger(data.pageCount) || data.pageCount<=wanted))
        || data.page.rows.some(row => !Array.isArray(row) || row.length !== data.columns.length)) {
        setError("The returned result page was incomplete."); return;
      }
      setLoaded({index:wanted,size:pageSize,data}); select([0,0]); setInspecting(false);
    },reason => { if (current) setError(nativeMessage(reason,"The stored result page is unavailable.")); });
    return () => { current = false; };
  },[readPage,wanted,pageSize,currentPage,visible,canRead,summary.pages,retry]);
  useEffect(()=>{if(!visible)setInspecting(false);},[visible]);
  const pos = loaded?.index ?? 0, first = BigInt(loaded?.data.firstRow ?? "1"), count = loaded?.data.page.rows.length ?? 0;
  const range = count ? "Rows " + String(first) + "–" + String(first + BigInt(count-1)) + " of " + summary.rows : summary.rows + " rows";
  const pageLabel = pages ? "Page " + (pos + 1) + " of " + pages : "No retained pages";
  const retained=summary.limited || summary.incomplete;
  const value = loaded?.data.page.rows[selected[0]]?.[selected[1]];
  function turn(direction:number) {
    const next = pos + direction;
    if (canRead && (!choosePageSize || currentPage) && next >= 0 && next < pages) {setWanted(next);setInspecting(false);}
  }
  return <>
    {error && <div className="sql-warning" role="status">{error} {loaded && "Showing " + pageLabel + "."}
      <button className="text-action" onClick={() => setRetry(n=>n+1)}>Retry page fetch</button></div>}
    {loaded && <ResultGrid mysql={!sqlite && !duckdb && !sqlserver} sqlite={sqlite} duckdb={duckdb} page={loaded.data} first={first} selected={selected} select={select} turn={turn} inspect={() => setInspecting(true)}/>}
    {!count && <div className="sql-empty-output">{loaded || !summary.pages ? (retained?"No rows retained.":"No rows.") : !canRead?"The previous session’s stored page is unavailable.":error?"Page unavailable.":"Reading result page…"}</div>}
    <div className="sql-grid-footer" role="group" aria-label={range + (retained ? " retained" : "") + " · " + pageLabel}>
      <span className="readonly"><Icon name="lock"/>Read-only result</span><span>{range}{retained && " retained"}</span>
      {choosePageSize && <ResultPageSize size={pageSize ?? defaultResultPageSize} disabled={!canRead} choose={size=>{
        setWanted(0);setInspecting(false);choosePageSize(size);
      }}/>}
      <div className="sql-page-actions">
        {visible && canRead && loaded && !!loaded.data.columns.length && exportSource &&
          <QueryExportButton disabled={!currentPage} request={{kind:"retained",source:{...exportSource,page:{index:loaded.index,size:loaded.size??null}}}}/>}
        <button disabled={!value} onClick={() => setInspecting(true)}><Icon name="search"/>Inspect value</button>
        <button aria-label="Previous result page" disabled={!canRead || pos===0 || !!choosePageSize && !currentPage} onClick={()=>turn(-1)}>‹</button><span>{pageLabel}</span>
        <button aria-label="Next result page" disabled={!canRead || pos+1>=pages || !!choosePageSize && !currentPage} onClick={()=>turn(1)}>›</button>
        <ResultPageJump page={pos} pages={pages} disabled={!canRead || !currentPage} go={next=>{
          setWanted(next);setInspecting(false);
        }}/></div>
      {footerNotice}</div>
    {visible && inspecting && loaded && value && <CellInspector sqlite={sqlite} duckdb={duckdb} query={sqlserver?undefined:query + " · Statement " + (statement+1)}
      value={value} column={loaded.data.columns[selected[1]]} row={String(first+BigInt(selected[0]))} close={()=>setInspecting(false)}/>}
  </>;
}
