import {useState} from "react";
import {Icon} from "./icons";
import type {AnalyticsConfig,AnalyticsDataset,AnalyticsSnapshot,Column} from "./analytics-native";

const canSum = (c:Column)=>/^(TINYINT|SMALLINT|INTEGER|BIGINT|HUGEINT|UTINYINT|USMALLINT|UINTEGER|UBIGINT|DECIMAL\(\d+,\d+\))$/.test(c.nativeType);

export function defaultConfig(left:AnalyticsDataset,right:AnalyticsDataset):AnalyticsConfig {
  const pair = left.columns.find(l=>right.columns.some(r=>l.name===r.name && l.nativeType===r.nativeType));
  const leftKey=pair??left.columns[0];
  const rightKey=pair??right.columns.find(c=>c.nativeType===leftKey?.nativeType)??right.columns[0];
  return {leftKey:leftKey?.name??"",rightKey:rightKey?.name??"",
    group:(right.columns.find(c=>c.name!==rightKey?.name && c.nativeType==="VARCHAR")??right.columns[0])?.name??"",
    measure:(left.columns.find(c=>c.name!==leftKey?.name && canSum(c))??left.columns.find(canSum))?.name??""};
}

export function sameConfig(a:AnalyticsConfig,b:AnalyticsConfig) {
  return a.leftKey===b.leftKey && a.rightKey===b.rightKey && a.group===b.group && a.measure===b.measure;
}

function ColumnSelect({label,columns,value,change,metric=false}:{label:string;columns:Column[];value:string;change:(v:string)=>void;metric?:boolean}) {
  return <label className="an-field">{label}<select value={value} onChange={e=>change(e.target.value)}>
    {!columns.length && <option value="">No compatible column</option>}
    {columns.map(c=><option key={c.name} value={c.name}>{metric?"Sum of "+c.name:c.name+" · "+c.nativeType}</option>)}
  </select></label>;
}

export function JoinForm({left,right,config,change,busy,run,output}:{left:AnalyticsDataset;right:AnalyticsDataset;config:AnalyticsConfig;
  change:(config:AnalyticsConfig)=>void;busy:boolean;run:()=>void;output:AnalyticsSnapshot["output"]}) {
  const [expanded,setExpanded] = useState(!output);
  const l=left.columns.find(c=>c.name===config.leftKey),r=right.columns.find(c=>c.name===config.rightKey);
  const compatible=!!l && !!r && l.nativeType===r.nativeType;
  const measures=left.columns.filter(canSum);
  const update=(key:keyof AnalyticsConfig,value:string)=>change({...config,[key]:value});
  return <details className="an-configure" open={expanded} onToggle={e=>setExpanded(e.currentTarget.open)}>
    <summary><Icon name="schema"/> Inner join <code>{left.alias}.{config.leftKey} = {right.alias}.{config.rightKey}</code></summary>
    <fieldset disabled={busy}><legend className="sr-only">Join settings</legend><div className="an-settings">
      <ColumnSelect label={left.alias+" · Join column"} columns={left.columns} value={config.leftKey} change={v=>update("leftKey",v)}/>
      <ColumnSelect label={right.alias+" · Join column"} columns={right.columns} value={config.rightKey} change={v=>update("rightKey",v)}/>
      <ColumnSelect label="Chart measure" columns={measures} value={config.measure} change={v=>update("measure",v)} metric/>
      <ColumnSelect label="Group by" columns={right.columns} value={config.group} change={v=>update("group",v)}/>
    </div><div className="an-line">
      {!compatible?<span className="an-warning">Choose join columns with the same native type.</span>
        :!measures.length?<span className="an-warning">The Parquet copy has no exact numeric column to sum.</span>
        :<small>Shows the first 1,000 joined rows · up to 1,000 groups.</small>}
      <button className="an-button primary" disabled={!compatible || !measures.some(c=>c.name===config.measure) || !right.columns.some(c=>c.name===config.group)}
        onClick={run}>Run join</button>
    </div></fieldset>
  </details>;
}
