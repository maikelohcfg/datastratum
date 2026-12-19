import {useLayoutEffect,useRef,useState,type ReactNode} from "react";
import {analytics,analyticsError,type AnalyticsDataset,type AnalyticsReview,type AnalyticsSelection,type Column} from "./analytics-native";
import {byteSize,exactCount} from "./export-formats";

export function AnalyticsDialog({title,children,close}:{title:string;children:ReactNode;close:()=>void}) {
  const ref=useRef<HTMLDialogElement>(null);
  useLayoutEffect(()=>{
    const previous=document.activeElement,dlg=ref.current!;
    dlg.showModal();
    return ()=>{dlg.close();if(previous instanceof HTMLElement && previous.isConnected)previous.focus();};
  },[]);
  return <dialog ref={ref} className="an-dialog" aria-label={title} onCancel={e=>{e.preventDefault();close();}}>
    <h2>{title}</h2>{children}
  </dialog>;
}

function ColumnList({columns}:{columns:Column[]}) {
  return <section className="an-columns"><h3>Columns</h3><div className="an-gridwrap" role="region" aria-label="Source columns" tabIndex={0}>
    <table><thead><tr><th scope="col">Field</th><th scope="col">Native type</th></tr></thead>
      <tbody>{columns.map(c=><tr key={c.name}><td>{c.name}</td><td>{c.nativeType}</td></tr>)}</tbody></table></div></section>;
}

function SourceFacts({path,table}:{path:string;table?:ReactNode}) {
  return <dl className="an-facts"><dt>Source file</dt><dd><bdi>{path}</bdi></dd>
    {table && <><dt>Base table</dt><dd>{table}</dd></>}
    <dt>Source access</dt><dd>Read only</dd><dt>Destination</dt><dd>Temporary DuckDB workspace file, removed when the workspace closes</dd></dl>;
}

export function DatasetDetails({dataset,close}:{dataset:AnalyticsDataset;close:()=>void}) {
  return <AnalyticsDialog title={dataset.alias} close={close}><SourceFacts path={dataset.path} table={dataset.table?"main."+dataset.table:null}/>
    <p>{exactCount(dataset.rows)} copied rows{dataset.storedBytes?" · "+byteSize(dataset.storedBytes)+" on disk":""} · Independent of the original file</p><ColumnList columns={dataset.columns}/>
    <div className="an-actions"><button className="an-button" onClick={close}>Close</button></div></AnalyticsDialog>;
}

export function CopyReview({workspaceId,selection,initialAlias,fixedAlias,datasets,copy,close,busy,disabled,error}:{workspaceId:string;
  selection:AnalyticsSelection;initialAlias:string;fixedAlias:boolean;datasets:AnalyticsDataset[];
  copy:(review:AnalyticsReview,alias:string)=>Promise<void>;close:()=>void;busy:boolean;disabled:boolean;error:string}) {
  const [alias,setAlias]=useState(initialAlias),[tableId,setTableId]=useState(""),[review,setReview]=useState<AnalyticsReview|null>(null);
  const [message,setMessage]=useState(""),[reading,setReading]=useState(false),[retry,setRetry]=useState(0);
  const isDb=selection.kind==="database";
  useLayoutEffect(()=>{
    let live=true;setReview(null);setMessage("");setReading(false);
    if(isDb&&!tableId)return;
    setReading(true);
    void analytics.review(workspaceId,selection.selectionId,tableId||null).then(next=>{
      if(!live)return;
      if(next.selectionId!==selection.selectionId || next.kind!==selection.kind || next.path!==selection.path || !next.reviewId) {
        setMessage("The source review could not be confirmed.");return;
      }
      setReview(next);
    },e=>{if(live)setMessage(analyticsError(e));}).finally(()=>{if(live)setReading(false);});
    return ()=>{live=false;};
  },[workspaceId,isDb,selection,tableId,retry]);
  const name=alias.trim();
  const validName=/^[A-Za-z_][A-Za-z0-9_]{0,31}$/.test(name) && !datasets.some(d=>d.alias.toLowerCase()===name.toLowerCase());
  return <AnalyticsDialog title="Review dataset copy" close={()=>{if(!busy)close();}}>
    <SourceFacts path={selection.path} table={isDb?<select aria-label="Base table" value={tableId} disabled={busy || disabled || reading}
      onChange={e=>setTableId(e.target.value)}>
      <option value="">Choose a base table</option>
      {selection.tables.map(t=><option key={t.tableId} value={t.tableId}>main.{t.name}</option>)}
    </select>:null}/>
    {isDb && !selection.tables.length && <p role="status">No eligible base tables were found.</p>}
    {selection.tablesLimited && <p role="status">The table list reached its native limit.</p>}
    <label className="an-field">Copy name<input value={alias} maxLength={32} disabled={busy || disabled || fixedAlias} onChange={e=>setAlias(e.target.value)}/></label>
    {reading && <p role="status">Reading native columns…</p>}
    {review && <ColumnList columns={review.columns}/>}
    {review && !review.schemaMatches && <p className="an-warning" role="alert">This source does not match the saved schema. Choose a source with the expected columns and native types.</p>}
    {message && <div role="alert" className="an-warning">{message} <button className="text-action" onClick={()=>setRetry(r=>r+1)} disabled={busy || disabled}>Retry review</button></div>}
    {error && <p className="an-warning" role="alert">{error}</p>}
    {!validName && <p className="an-warning">Use a unique SQL name of 1–32 letters, digits or underscores, starting with a letter or underscore.</p>}
    {review && <CopySize review={review}/>}
    <div className="an-actions"><button className="an-button" disabled={busy} onClick={close}>Cancel</button>
      <button className="an-button primary" disabled={busy || disabled || !review?.schemaMatches || !validName || reading}
        onClick={()=>{if(review)void copy(review,name);}}>Copy dataset</button></div>
  </AnalyticsDialog>;
}

export function SaveDefinition({defaultName,save,close,busy,disabled,error}:{defaultName:string;save:(name:string)=>void;close:()=>void;busy:boolean;disabled:boolean;error:string}) {
  const [name,setName]=useState(defaultName);
  return <AnalyticsDialog title="Save analysis definition" close={()=>{if(!busy)close();}}>
    <label className="an-field">Definition name<input autoFocus maxLength={48} value={name} disabled={busy} onChange={e=>setName(e.target.value)}/></label>
    <dl className="an-facts"><dt>Workspace</dt><dd>Local workspace</dd><dt>Includes</dt><dd>Dataset aliases, expected schemas, join query and chart settings</dd></dl>
    <p>Reopening requires selecting and copying both inputs again. Rows and file permissions stay in this session.</p>
    {error && <p role="alert" className="an-warning">{error}</p>}
    <div className="an-actions"><button className="an-button" disabled={busy} onClick={close}>Cancel</button>
      <button className="an-button primary" disabled={busy || disabled || !name.trim()} onClick={()=>save(name.trim())}>Save definition</button></div>
  </AnalyticsDialog>;
}

/** What the copy is expected to take, and whether the workspace has room for it. */
function CopySize({review}:{review:AnalyticsReview}) {
  const rows=review.estimatedRows?`About ${exactCount(review.estimatedRows)} rows`:"Row count unknown";
  const needed=review.neededBytes?`about ${byteSize(review.neededBytes)} on disk`:"size unknown";
  const left=review.availableBytes?` · ${byteSize(review.availableBytes)} left in the workspace`:"";
  // The estimate can be several times the stored size, so it only warns; the copy stops at the budget.
  if(!review.fits)return <p className="an-warning" role="status">{rows} · {needed}, more than the {byteSize(review.availableBytes ?? "0")} left in the workspace. The estimate is often several times the stored size, so the copy may still fit; it stops and is discarded if it reaches the workspace's limit.</p>;
  return <p>{rows} · {needed}{left}. Every row is copied; Cancel stops the copy and discards it.</p>;
}
