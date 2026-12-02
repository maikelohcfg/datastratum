// This recognizer only selects a catalog lookup. SQL execution and parsing stay native.
type Token={kind:"name"|"quoted"|"syntax"|"literal"|"comment";text:string;start:number;end:number};
export type CompletionScope={kind:"tables";qualified:boolean}|{kind:"columns";schema:string;table:string}|null;
const identifier=/[A-Za-z_\u0080-\uFFFF][A-Za-z0-9_$\u0080-\uFFFF]*/y;
const dollar=/\$(?:[A-Za-z_\u0080-\uFFFF][A-Za-z_0-9\u0080-\uFFFF]*)?\$/y;
const name=(t:Token|undefined)=>t?.kind==="name" || t?.kind==="quoted" ? t.text : undefined;
const kw=(t:Token|undefined,s:string)=>t?.kind==="name" && t.text===s;
const symbol=(t:Token|undefined,s:string)=>t?.kind==="syntax" && t.text===s;

function scan(source:string):Token[]{
  const tokens:Token[]=[];
  let pos=0;
  while(pos<source.length){
    const start=pos,c=source[pos++];
    dollar.lastIndex=start;
    let kind:Token["kind"]="syntax",value=c;
    if(/\s/u.test(c))continue;
    if(source.startsWith("--",start)){
      while(pos<source.length && !/[\r\n]/.test(source[pos]))pos++;
      kind="comment";
    }else if(source.startsWith("/*",start)){
      pos++;let nesting=1;
      while(pos<source.length && nesting){
        if(source.startsWith("/*",pos)){pos+=2;nesting++;}
        else if(source.startsWith("*/",pos)){pos+=2;nesting--;}else pos++;
      }
      kind="comment";
    }else if(c==='"' || c==="'"){
      const escape=c==="'" && /[Ee]/.test(source[start-1]??"") && (start===1 || !/[a-z0-9_$\u0080-\uFFFF]/i.test(source[start-2]));
      let closed=false;
      while(pos<source.length){
        if(escape && source[pos]==="\\"){pos=Math.min(source.length,pos+2);continue;}
        if(source[pos++]!==c)continue;
        if(source[pos]===c){pos++;continue;}
        closed=true;break;
      }
      kind=c==='"' && closed ? "quoted" : "literal";
      if(kind==="quoted")value=source.slice(start+1,pos-1).replaceAll('""','"');
    }else if(c==="$" && dollar.test(source)){
      const tag=source.slice(start,dollar.lastIndex),end=source.indexOf(tag,dollar.lastIndex);
      pos=end<0?source.length:end+tag.length;kind="literal";
    }else{
      identifier.lastIndex=start;
      const match=identifier.exec(source);
      if(match){pos=identifier.lastIndex;kind="name";value=match[0].replace(/[A-Z]/g,ch=>ch.toLowerCase());}
    }
    tokens.push({kind,text:value,start,end:pos});
  }
  return tokens;
}
const clauses=new Set(["where","join","inner","outer","full","left","right","cross","on","using","group","having","order","limit","offset","fetch","for","window","union","except","intersect","returning"]);
export function pgCompletionScope(source:string,wordOffset:number,caret:number,catalogSchema:string):CompletionScope{
  if(source.length>128*1024)return null;
  const tokens=scan(source);
  if(tokens.some(t=>(t.kind==="literal" || t.kind==="quoted" || t.kind==="comment") && t.start<caret &&
    (t.end>caret || t.end===caret && (t.kind==="comment" && !source.slice(t.start,t.end).endsWith("*/") || t.kind==="literal"))))return null;
  let from=0;
  for(let i=0;i<tokens.length && tokens[i].end<=wordOffset;i++)if(symbol(tokens[i],";"))from=i+1;
  const until=tokens.findIndex(t=>t.start>=caret && symbol(t,";"));
  const statement=tokens.slice(from,until<0 ? undefined : until).filter(t=>t.kind!=="comment");
  const before=statement.filter(t=>t.end<=wordOffset);
  if(!symbol(before.at(-1),"."))return {kind:"tables",qualified:false};
  const qualifier=name(before.at(-2));if(!qualifier)return null;
  if(symbol(before.at(-3),".")){
    const schema=name(before.at(-4));return schema && !symbol(before.at(-5),".") ? {kind:"columns",schema,table:qualifier} : null;
  }
  // Only resolve aliases with an explicit schema and one SELECT scope. Subqueries,
  // CTEs and set operations can shadow a visible alias, so they get no inferred lookup.
  const simple=kw(statement[0],"select") && statement.filter(t=>kw(t,"select")).length===1 &&
    !statement.some(t=>kw(t,"with") || kw(t,"union") || kw(t,"except") || kw(t,"intersect"));
  if(simple){
    const firstFrom=statement.findIndex(t=>kw(t,"from"));
    if(firstFrom>=0 && statement.slice(firstFrom).some(t=>symbol(t,",")))return null;
    let matched:{kind:"columns";schema:string;table:string}|undefined;
    for(let i=0;i<statement.length;i++){
      if(!kw(statement[i],"from") && !kw(statement[i],"join"))continue;
      let p=i+1;if(kw(statement[p],"only"))p++;
      const schema=name(statement[p]),table=name(statement[p+2]);
      if(!schema || !symbol(statement[p+1],".") || !table)return null;
      p+=3;
      if(symbol(statement[p],"(") || symbol(statement[p],"."))return null;
      const hasAs=kw(statement[p],"as");if(hasAs)p++;
      const alias=statement[p],explicit=name(alias);
      const binding=explicit && (alias.kind==="quoted" || !clauses.has(explicit)) ? explicit : hasAs ? null : table;
      if(binding!==qualifier)continue;
      if(explicit && symbol(statement[p+1],"("))return null;
      if(matched)return null;
      matched={kind:"columns",schema,table};
    }
    if(matched)return matched;
  }
  return qualifier===catalogSchema ? {kind:"tables",qualified:true} : null;
}
