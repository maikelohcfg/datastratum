import { useState } from "react";
import type { DesignerBaseline, DesignerColumnDraft, DesignerDefault, DesignerDraft, DesignerTableDraft, DesignerType } from "../../../packages/contracts/src/index";
import { Button, Facts, safe } from "./table-designer-panels";

export const allTypes:DesignerType[]=["text","varchar","char","smallint","integer","bigint","numeric","real","double_precision","boolean","date","time","timestamp","timestamptz","uuid","json","jsonb","bytea"];
const typeLabel:Record<DesignerType,string>={text:"text",varchar:"character varying",char:"character",smallint:"smallint",integer:"integer",bigint:"bigint",numeric:"numeric",real:"real",
  double_precision:"double precision",boolean:"boolean",date:"date",time:"time",timestamp:"timestamp",timestamptz:"timestamp with time zone",uuid:"uuid",json:"json",jsonb:"jsonb",bytea:"bytea"};
const whole=(t:DesignerType)=>t==="smallint" || t==="integer" || t==="bigint";
const sized=(t:DesignerType)=>t==="varchar" || t==="char";
const blankColumn=():DesignerColumnDraft=>({name:"",dataType:"text",length:null,precision:null,scale:null,nullable:true,default:null,identity:null});
export const emptyTable=():DesignerTableDraft=>({columns:[{...blankColumn(),name:"id",dataType:"bigint",nullable:false,identity:"always"}],primaryKey:{name:null,columns:["id"]},uniques:[],comment:null});
export const createDraft=(table:DesignerTableDraft):DesignerDraft=>({column:"",dataType:"text",uniqueName:null,length:null,precision:null,scale:null,default:null,create:table});
/// Every column is named before the native preview is asked for; all other rules are native.
export const tableReady=(t:DesignerTableDraft)=>t.columns.length>0 && t.columns.every(c=>c.name.length>0 && (c.default?.kind!=="literal" || c.dataType==="text" || sized(c.dataType) || c.default.value.trim().length>0));

type Flags={primary:boolean;unique:boolean};
const readFlags=(t:DesignerTableDraft):Flags[]=>t.columns.map(c=>({primary:!!t.primaryKey?.columns.includes(c.name),unique:t.uniques.some(u=>u.columns.length===1 && u.columns[0]===c.name)}));
function build(columns:DesignerColumnDraft[],flags:Flags[],comment:string|null):DesignerTableDraft {
  const primary=columns.filter((_,i)=>flags[i].primary).map(c=>c.name);
  return {columns,primaryKey:primary.length?{name:null,columns:primary}:null,comment,
    uniques:columns.filter((_,i)=>flags[i].unique && !(flags[i].primary && primary.length===1)).map(c=>({name:null,columns:[c.name]}))};
}
const number=(text:string)=>{const n=Number(text);return text.trim() && Number.isInteger(n) && n>=0 && n<=10485760?n:null;};
const defaultChoices=(c:DesignerColumnDraft):[string,string][]=>[["","No default"],...(c.nullable?[["null","NULL"] as [string,string]]:[]),["literal","Value"],
  ...(c.dataType==="timestamp" || c.dataType==="timestamptz"?[["now","now()"] as [string,string]]:[]),
  ...(c.dataType==="date"?[["current_date","CURRENT_DATE"] as [string,string]]:[]),...(c.dataType==="uuid"?[["random_uuid","gen_random_uuid()"] as [string,string]]:[])];
function chosen(kind:string,prior:DesignerDefault|null):DesignerDefault|null {
  return kind==="literal"?{kind,value:prior?.kind==="literal"?prior.value:""}:kind==="null" || kind==="now" || kind==="current_date" || kind==="random_uuid"?{kind}:null;
}
/// Keep only the parameters, default and identity the newly chosen type can carry.
function retyped(c:DesignerColumnDraft,dataType:DesignerType):DesignerColumnDraft {
  const next={...c,dataType,length:sized(dataType)?c.length:null,precision:dataType==="numeric"?c.precision:null,scale:dataType==="numeric"?c.scale:null,identity:whole(dataType)?c.identity:null};
  return {...next,default:next.default && defaultChoices(next).some(([k])=>k===next.default!.kind)?next.default:null};
}

export function TableEditor({table,change,busy,max}: {table:DesignerTableDraft;change:(t:DesignerTableDraft)=>void;busy:boolean;max:number}) {
  const [flags,setFlags]=useState<Flags[]>(()=>readFlags(table));
  const put=(columns:DesignerColumnDraft[],f:Flags[]=flags,comment:string|null=table.comment)=>{setFlags(f);change(build(columns,f,comment));};
  const column=(i:number,c:DesignerColumnDraft)=>put(table.columns.map((old,at)=>at===i?c:old));
  const flag=(i:number,f:Partial<Flags>)=>{
    const next=flags.map((old,at)=>at===i?{...old,...f}:old);
    // A primary key column is always NOT NULL, so its checkbox follows the key.
    put(table.columns.map((c,at)=>at===i && f.primary?{...c,nullable:false,default:c.default?.kind==="null"?null:c.default}:c),next);
  };
  const solePrimary=flags.filter(f=>f.primary).length===1;
  return <fieldset disabled={busy} className="dsnr-inputs">
    <div className="dsnr-grid" role="table" aria-label="New table columns">
      <div className="dsnr-grid-head" role="row">{["Column name","Native type","Default","Rules",""].map((h,i)=><span role="columnheader" key={i}>{h}</span>)}</div>
      {table.columns.map((c,i)=>{
        const label=(what:string)=>what+" for column "+(i+1);
        return <div className="dsnr-grid-row" role="row" key={i}>
          <span role="cell"><input aria-label={label("Name")} value={c.name} autoComplete="off" spellCheck={false} maxLength={max} onChange={e=>column(i,{...c,name:e.target.value})}/></span>
          <span role="cell" className="dsnr-grid-type"><select aria-label={label("Type")} value={c.dataType} onChange={e=>column(i,retyped(c,e.target.value as DesignerType))}>
            {allTypes.map(t=><option key={t} value={t}>{typeLabel[t]}</option>)}</select>
            {sized(c.dataType) && <input aria-label={label("Length")} inputMode="numeric" placeholder="Length" value={c.length??""} onChange={e=>column(i,{...c,length:number(e.target.value)})}/>}
            {c.dataType==="numeric" && <><input aria-label={label("Precision")} inputMode="numeric" placeholder="Precision" value={c.precision??""}
              onChange={e=>column(i,{...c,precision:number(e.target.value),scale:number(e.target.value)===null?null:c.scale})}/>
              <input aria-label={label("Scale")} inputMode="numeric" placeholder="Scale" disabled={c.precision===null} value={c.scale??""} onChange={e=>column(i,{...c,scale:number(e.target.value)})}/></>}
            {whole(c.dataType) && <select aria-label={label("Identity")} value={c.identity??""}
              onChange={e=>column(i,{...c,identity:e.target.value==="always" || e.target.value==="by_default"?e.target.value:null,...(e.target.value?{nullable:false,default:null}:{})})}>
              <option value="">Not generated</option><option value="always">Identity · always</option><option value="by_default">Identity · by default</option></select>}</span>
          <span role="cell" className="dsnr-grid-type"><select aria-label={label("Default")} disabled={c.identity!==null} value={c.default?.kind??""} onChange={e=>column(i,{...c,default:chosen(e.target.value,c.default)})}>
            {defaultChoices(c).map(([k,text])=><option key={k} value={k}>{text}</option>)}</select>
            {c.default?.kind==="literal" && <input aria-label={label("Default value")} value={c.default.value} autoComplete="off" spellCheck={false}
              onChange={e=>column(i,{...c,default:{kind:"literal",value:e.target.value}})}/>}</span>
          <span role="cell" className="dsnr-grid-rules"><label><input type="checkbox" aria-label={label("Primary key")} checked={flags[i].primary} onChange={e=>flag(i,{primary:e.target.checked})}/>Key</label>
            <label><input type="checkbox" aria-label={label("Required")} checked={!c.nullable} disabled={flags[i].primary || c.identity!==null}
              onChange={e=>column(i,{...c,nullable:!e.target.checked,default:e.target.checked && c.default?.kind==="null"?null:c.default})}/>Required</label>
            <label><input type="checkbox" aria-label={label("Unique")} checked={flags[i].unique && !(flags[i].primary && solePrimary)} disabled={flags[i].primary && solePrimary}
              onChange={e=>flag(i,{unique:e.target.checked})}/>Unique</label></span>
          <span role="cell"><button type="button" className="text-action" aria-label={"Remove column "+(i+1)} disabled={table.columns.length===1}
            onClick={()=>put(table.columns.filter((_,at)=>at!==i),flags.filter((_,at)=>at!==i))}>Remove</button></span>
        </div>;
      })}
    </div>
    <div className="dsnr-grid-foot"><Button disabled={table.columns.length>=64} run={()=>put([...table.columns,blankColumn()],[...flags,{primary:false,unique:false}])}>Add column</Button>
      <span className="dsnr-hint">{table.columns.length} of 64 columns · Key columns are always required</span></div>
    <label className="dsnr-key">Table comment<input value={table.comment??""} autoComplete="off" onChange={e=>put(table.columns,flags,e.target.value || null)}/></label>
  </fieldset>;
}

/// `baseline` is the reviewed vacancy: it lists the default privileges PostgreSQL will apply to the new table.
export function CreateImpact({table,baseline}: {table:DesignerTableDraft;baseline:DesignerBaseline}) {
  const keys=(table.primaryKey?1:0)+table.uniques.length;
  const granted=baseline.definitions.filter(d=>d.kind==="default privilege");
  return <Facts rows={[["New table",table.columns.length+(table.columns.length===1?" column":" columns")],["Existing tables","Not changed"],
    ["Key indexes",keys?keys+" built in this transaction":"None requested"],
    ["Privileges",granted.length?<>Default privileges of role <code>{safe(baseline.role)}</code> apply{granted.map(d=><span key={d.name}><br/>{safe(d.name)} · <code>{d.definition}</code></span>)}</>:"Owner only · no default privileges"],
    ["Transaction","One explicit commit"]]}/>;
}
const described=(b:DesignerBaseline,name:string)=>{
  const c=b.columns.find(c=>c.name===name);
  return c?safe(c.nativeType)+" · "+(c.nullable?"nullable":"required")+" · "+(c.expression===null?"no default":"default "+safe(c.expression)):"Reviewed column absent";
};
/// What a fresh session saw for each reviewed column and key.
export function createdRows(table:DesignerTableDraft,observed:DesignerBaseline|null):[string,string][] {
  if(!observed)return [];
  const keys=observed.definitions.filter(d=>d.kind==="constraint");
  return [...table.columns.map(c=>[safe(c.name),described(observed,c.name)] as [string,string]),
    ["Keys",keys.length?keys.map(k=>safe(k.name)+" · "+k.definition).join("; "):table.primaryKey || table.uniques.length?"Reviewed keys absent":"None requested"]];
}
