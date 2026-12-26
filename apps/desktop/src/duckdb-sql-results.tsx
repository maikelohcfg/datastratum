import { EmptyOutput } from "./sql-output-layout";
import {useCallback,useState} from "react";
import type {DuckdbEditorSnapshot,DuckdbEditorState} from "../../../packages/contracts/src/index";
import {EditorResultPages,RetainedLimitNotice,defaultResultPageSize,submittedExportRequest,type ReviewResultExport} from "./editor-result-pages";
import {Icon} from "./icons";
import {navigateTabs,Splitter} from "./layout";
import {duckdbEditor} from "./duckdb-editor-native";
import {rangeLabel,scopeNames,type EditorKey} from "./sql-native";
import type {OutputLayout} from "./sql-results";

const stateNames:Record<DuckdbEditorState,string>={queued:"Queued",checking:"Checking",running:"Running",completed:"Completed",refused:"Refused",failed:"Failed",interrupted:"Interrupted",not_sent:"Not sent"};
type Props={snapshot:DuckdbEditorSnapshot;owner:EditorKey;visible:boolean;name:string;submitted?:string;cancelPending:boolean;layout:OutputLayout;
  canRunExport:boolean;reviewExport:ReviewResultExport};
export function DuckdbSqlResults({snapshot,owner,visible,name,submitted,cancelPending,layout,canRunExport,reviewExport}:Props) {
  const {batch}=snapshot, key=batch?.id??"", steps=batch?.statements??[];
  const [choice,setChoice]=useState<{key:string;step:number}|null>(null);
  const [pageSize,setPageSize]=useState(defaultResultPageSize);
  const [view,setView]=useState<{key:string;step:number;label:"Results"|"Messages"}|null>(null);
  const running=steps.findIndex(s=>s.state==="running" || s.state==="checking");
  const last=steps.reduce((pos,s,i)=>s.state==="queued" || s.state==="not_sent"?pos:i,0);
  const step=choice?.key===key && steps[choice.step]?choice.step:running>=0?running:last;
  const statement=steps[step], summary=statement?.result;
  const capped=statement?.state==="completed" && summary?.limited;
  const rerun=capped && submittedExportRequest("duckdb",owner,key,submitted,statement.range);
  const isDiagnostic=statement && ["failed","refused","interrupted","not_sent"].includes(statement.state);
  const tab=view?.key===key && view.step===step?view.label:isDiagnostic?"Messages":"Results";
  const cancelling=!!batch?.active && (cancelPending||batch.cancelRequested);
  const status=cancelling?"Cancellation requested":batch?stateNames[steps[running>=0?running:last]?.state??"queued"]:"Ready";
  const section="duckdb-output-"+snapshot.editorId;
  const readPage=useCallback((page:number,size?:number)=>duckdbEditor.page(owner,key,step,page,size),[owner,key,step]);
  return <section className="results-panel sql-results" id={section} aria-label="Execution output" style={{height:layout.height}}>
    <Splitter side={false} value={layout.height} min={layout.min} max={layout.max} onResize={layout.resize} controls={section}/>
    <div className="output-tabs" role="tablist" aria-label="Execution output tabs" onKeyDown={navigateTabs}>
      {(["Results","Messages"] as const).map(label=><button className="output-tab" role="tab" key={label} id={section+"-"+label}
        aria-controls={section+"-body"} aria-selected={tab===label} tabIndex={tab===label?0:-1} onClick={()=>setView({key,step,label})}>
        <Icon name={label==="Results"?"table":"message"}/>{label}</button>)}
      <span className="sql-batch-state" role="status" aria-label={status}><Icon name={status==="Completed"?"check":"activity"}/>{status}</span>
    </div>
    {batch && <div className="sql-steps"><strong>{scopeNames[batch.scope]}</strong><div role="tablist" aria-label="Statement results" onKeyDown={navigateTabs}>
      {steps.map((s,i)=><button key={i} role="tab" aria-selected={step===i} tabIndex={step===i?0:-1} aria-controls={section+"-body"}
        aria-label={"Statement "+(i+1)+" · "+stateNames[s.state]} title={submitted?.slice(s.range.from,s.range.to).slice(0,140)}
        onClick={()=>setChoice({key,step:i})}>{i+1} <small>{stateNames[s.state]}</small></button>)}
      </div><span className="mysql-step-position">Statement {step+1} of {steps.length}</span></div>}
    {(batch?.cancelRequested || cancelling) && <div className="sql-warning" role="status">{cancelling?"Waiting for DuckDB’s terminal receipt. Later statements stay unsent.":steps[last]?.state==="completed"?
      "The active statement completed before cancellation took effect. Later statements stayed unsent.":"Cancellation settled. Review each statement’s terminal receipt."}</div>}
    {summary?.limited && !capped && <div className="sql-warning" role="status"><Icon name="warning"/>{statement.message ?? "Result retention ended."}</div>}
    <div className="sql-result-body" role="tabpanel" id={section+"-body"} aria-labelledby={section+"-"+tab}>
      {tab==="Messages" && statement && batch ? <dl className="sql-messages"><dt>Statement {step+1}</dt><dd>{stateNames[statement.state]} · {rangeLabel(statement.range.startLine,statement.range.endLine)}</dd>
        <dt>Relation</dt><dd>{snapshot.relation}</dd><dt>Execution scope</dt><dd>{scopeNames[batch.scope]}</dd>
        {statement.nativeType && <><dt>Native diagnostic</dt><dd>{statement.nativeType}</dd></>}
        {statement.message && <><dt>Message</dt><dd>{statement.message}</dd></>}{summary && <><dt>Retained rows</dt><dd>{summary.rows}</dd></>}</dl>:
        tab==="Results" && summary ? <EditorResultPages duckdb key={key+"-"+step} readPage={readPage} statement={step} summary={summary} visible={visible} canRead query={name} pageSize={pageSize} choosePageSize={setPageSize}
          footerNotice={capped && <RetainedLimitNotice rows={summary.rows} disabled={!canRunExport} runAll={visible && rerun ? ()=>reviewExport(rerun) : undefined}/>}
          exportSource={snapshot.available&&statement.state==="completed"?{engine:"duckdb",...owner,runId:key,statement:step,result:0}:undefined}/>:
        !batch && tab==="Results" ? <EmptyOutput/> :
        <div className="sql-empty-output"><Icon name="table"/><strong>{statement?stateNames[statement.state]:tab==="Messages"?"No statements have been submitted.":"Run a statement to see its result"}</strong>
          <small>{statement?statement.message:"The SQL draft is unsent."}</small></div>}
    </div>
  </section>;
}
