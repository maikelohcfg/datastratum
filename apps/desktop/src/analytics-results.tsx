import {Fragment,useState} from "react";
import {Icon} from "./icons";
import {valueLabel} from "./table-values";
import type {AnalyticsOutput,Column,Value} from "./analytics-native";

function specialValue(cell:Value) {
  if(cell.kind==="null")return {text:"NULL",description:"SQL NULL"};
  if((cell.kind==="text" || cell.kind==="native_text") && cell.value==="")return {text:"Empty text",description:"Empty text, zero characters"};
  return null;
}

export function ExactTable({columns,rows,label}:{columns:Column[];rows:Value[][];label:string}) {
  return <div className="an-gridwrap" role="region" aria-label={label} tabIndex={0}>
    <table><thead><tr>{columns.map((c,i)=><th key={i} scope="col">{c.name}<small>{c.nativeType}</small></th>)}</tr></thead>
      <tbody>{rows.map((row,i)=><tr key={i}>{row.map((cell,j)=>{
        const special=specialValue(cell);
        return <td key={j} aria-label={special?.description}>{special?<em>{special.text}</em>:valueLabel(cell,true)}</td>;
      })}</tr>)}</tbody></table>
  </div>;
}

const panels = ["Chart","Chart data","Joined rows","SQL"] as const;
type Panel = typeof panels[number];

function BarChart({result}:{result:AnalyticsOutput}) {
  // Pixel positions are approximate. The labels and accessible table retain DuckDB's exact values.
  const points = result.chartRows.map(([group,total])=>{
    const text = valueLabel(total,true);
    const numeric = total.kind==="null" ? null : Number(text);
    return {label:valueLabel(group,true),groupMarker:specialValue(group),text:total.kind==="null"?"NULL":text,
      numeric:numeric!==null && Number.isFinite(numeric)?numeric:null};
  });
  const maximum = points.reduce((max,p)=>Math.max(max,Math.abs(p.numeric??0)),0);
  const exponent = maximum>0 ? Math.floor(Math.log10(maximum)) : 0;
  const unit = 10**exponent;
  const rounded = Math.ceil(maximum/unit*2)/2*unit;
  const extent = Number.isFinite(rounded) && rounded>0 ? rounded : maximum||1;
  const axis = new Intl.NumberFormat("en",{notation:"compact",maximumFractionDigits:2}).format(extent);
  return <>
    <h3>Totals by {result.config.group}</h3>
    <p className="an-metric">SUM({result.config.measure}) · {result.chartColumns[1]?.nativeType}</p>
    <div className="an-graph" aria-label="Totals chart">
      {points.map((p,i)=><Fragment key={i}>
        <span className="an-row-name">{p.groupMarker?<em title={p.groupMarker.description}>{p.groupMarker.text}<span className="an-reader"> · {p.groupMarker.description}</span></em>:p.label}</span>
        <span className="an-track" aria-hidden="true">{p.numeric!==null && <i className={p.numeric<0?"negative":"positive"}
          style={{width:Math.min(50,Math.abs(p.numeric)/extent*50)+"%"}}/>}</span>
        <span className="an-exact">{p.text}</span>
      </Fragment>)}
      <div className="an-axis" aria-hidden="true"><span>−{axis}</span><span>0</span><span>+{axis}</span></div>
    </div>
    <p className="an-caption">Labels show exact totals, including values smaller than one display pixel.</p>
  </>;
}

export function JoinResult({result}:{result:AnalyticsOutput}) {
  const [panel,setPanel]=useState<Panel>("Chart");
  return <section className="an-output" aria-label="Join result">
    <header><div className="an-line"><h2>Join result</h2><strong><Icon name="check"/> Completed</strong></div>
      <p>{BigInt(result.matchedRows).toLocaleString()} matched {result.matchedRows==="1"?"row":"rows"}
        {result.joinedValueTooLarge
          ? result.joinedRows.length ? ` · Joined rows shows the first ${result.joinedRows.length.toLocaleString()}; the next row holds a value too large to show` : " · Joined rows cannot show the first row: it holds a value too large to show"
          : BigInt(result.matchedRows)>BigInt(result.joinedRows.length)?` · Joined rows shows the first ${result.joinedRows.length.toLocaleString()}`:""}
        {" · "}{result.chartRows.length} {result.chartRows.length===1?"group":"groups"} · Workspace copies</p>
    </header>
    <div className="an-switches" role="group" aria-label="Result views">
      {panels.map(p=><button key={p} aria-pressed={p===panel} onClick={()=>setPanel(p)}>{p}</button>)}
    </div>
    <section className="an-result-pane" aria-label={panel}>
      {panel==="SQL" ? <><h3>Chart query</h3><pre>{result.chartSql}</pre><details><summary>Joined rows query</summary><pre>{result.joinedSql}</pre></details></>
        : result.matchedRows==="0" ? <p>No matching rows for these join columns.</p>
        : panel==="Chart" ? <BarChart result={result}/>
        : panel==="Chart data" ? <ExactTable label="Exact chart data" columns={result.chartColumns} rows={result.chartRows}/>
        : <ExactTable label="Exact joined rows" columns={result.joinedColumns} rows={result.joinedRows}/>}
    </section>
  </section>;
}
