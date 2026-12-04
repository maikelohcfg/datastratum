// This recognizer only selects a catalog lookup. SQL execution and parsing stay native.
type Token={kind:"name"|"quoted"|"syntax"|"literal"|"comment";text:string;start:number;end:number};
export type CompletionScope={kind:"tables";qualified:boolean}|{kind:"columns";schema:string;table:string}|null;
export type CompletionDialect="postgresql"|"mysql"|"sqlite"|"duckdb"|"sqlserver";
export type CatalogLookup={kind:"tables";schema:string|null;qualified:boolean}|{kind:"columns";schema:string|null;table:string};
type CteLookup={kind:"local";table:string;columns:string[]};
const identifier=/[A-Za-z_\u0080-\uFFFF][A-Za-z0-9_$\u0080-\uFFFF]*/y;
const dollar=/\$(?:[A-Za-z_\u0080-\uFFFF][A-Za-z_0-9\u0080-\uFFFF]*)?\$/y;
const name=(t:Token|undefined)=>t?.kind==="name" || t?.kind==="quoted" ? t.text : undefined;
const kw=(t:Token|undefined,s:string)=>t?.kind==="name" && t.text.toLowerCase()===s;
const symbol=(t:Token|undefined,s:string)=>t?.kind==="syntax" && t.text===s;

function scan(source:string,dialect:CompletionDialect="postgresql",mode=""):Token[]{
  const tokens:Token[]=[];
  let pos=0;
  while(pos<source.length){
    const start=pos,c=source[pos++];
    dollar.lastIndex=start;
    let kind:Token["kind"]="syntax",value=c;
    if(/\s/u.test(c))continue;
    if((source.startsWith("--",start) && (dialect!=="mysql" || /\s|^$/.test(source[start+2]??""))) || (dialect==="mysql" && c==="#")){
      while(pos<source.length && !/[\r\n]/.test(source[pos]))pos++;
      kind="comment";
    }else if(source.startsWith("/*",start)){
      pos++;let nesting=1;
      while(pos<source.length && nesting){
        if((dialect==="postgresql" || dialect==="sqlserver") && source.startsWith("/*",pos)){pos+=2;nesting++;}
        else if(source.startsWith("*/",pos)){pos+=2;nesting--;}else pos++;
      }
      kind="comment";
    }else if(c==='"' || c==="'" || c==="`" && (dialect==="mysql" || dialect==="sqlite") || c==="[" && (dialect==="sqlite" || dialect==="sqlserver")){
      const closer=c==="[" ? "]" : c;
      const quoted=c!=="'" && (c!=='"' || dialect!=="mysql" || /(?:^|,)ANSI(?:_QUOTES)?(?:,|$)/.test(mode));
      const escape=dialect==="mysql" ? !quoted && !/(?:^|,)NO_BACKSLASH_ESCAPES(?:,|$)/.test(mode) : dialect==="postgresql" && c==="'" && /[Ee]/.test(source[start-1]??"") && (start===1 || !/[a-z0-9_$\u0080-\uFFFF]/i.test(source[start-2]));
      let closed=false;
      while(pos<source.length){
        if(escape && source[pos]==="\\"){pos=Math.min(source.length,pos+2);continue;}
        if(source[pos++]!==closer)continue;
        if(source[pos]===closer){pos++;continue;}
        closed=true;break;
      }
      kind=quoted && closed ? "quoted" : "literal";
      if(kind==="quoted")value=source.slice(start+1,pos-1).replaceAll(closer+closer,closer);
    }else if(c==="$" && (dialect==="postgresql" || dialect==="duckdb") && dollar.test(source)){
      const tag=source.slice(start,dollar.lastIndex),end=source.indexOf(tag,dollar.lastIndex);
      pos=end<0?source.length:end+tag.length;kind="literal";
    }else{
      identifier.lastIndex=start;
      const match=identifier.exec(source);
      if(match){pos=identifier.lastIndex;kind="name";value=dialect==="postgresql" ? match[0].replace(/[A-Z]/g,ch=>ch.toLowerCase()) : match[0];}
    }
    tokens.push({kind,text:value,start,end:pos});
  }
  return tokens;
}
const clauses=new Set(["where","join","inner","outer","full","left","right","cross","on","using","group","having","order","limit","offset","fetch","for","window","union","except","intersect","returning"]);

function singleCte(statement:Token[]) {
  if (!kw(statement[0],"with") || !kw(statement[2],"as") || !symbol(statement[3],"(") || !kw(statement[4],"select")) return null;
  const table=name(statement[1]);
  if (!table) return null;
  let depth=1, next=5, from=-1;
  for (;next<statement.length && depth>0;next++) {
    const token=statement[next];
    if (symbol(token,"(")) depth++;
    if (symbol(token,")")) depth--;
    if (depth===1 && from<0 && kw(token,"from")) from=next;
  }
  if (depth || from<0 || !kw(statement[next],"select")) return null;
  const columns:string[]=[];
  let projection:Token[]=[];
  for (const token of [...statement.slice(5,from), {kind:"syntax",text:",",start:0,end:0} as const]) {
    if (symbol(token,"(")) depth++;
    if (symbol(token,")")) depth--;
    if (depth || !symbol(token,",")) {projection.push(token);continue;}
    const heading=kw(projection.at(-2),"as") ? name(projection.at(-1)) : projection.length===1 ? name(projection[0])
      : projection.length===3 && symbol(projection[1],".") && name(projection[0]) ? name(projection[2]) : undefined;
    if (!heading || columns.includes(heading)) return null;
    columns.push(heading);
    projection=[];
  }
  return {table,columns,outer:statement.slice(next)};
}

export function completionLookup(source:string,start:number,caret:number,dialect:CompletionDialect,defaultSchema:string|null,mode=""):CatalogLookup|CteLookup|null {
  if (source.length>128*1024) return null;
  const tokens=scan(source,dialect,mode);
  if(tokens.some(t=>(t.kind==="literal" || t.kind==="quoted" || t.kind==="comment") && t.start<caret &&
      (t.end>caret || t.end===caret && (t.kind==="comment" && !source.slice(t.start,t.end).endsWith("*/") || t.kind==="literal")))) return null;
  let prior=-1;
  for (let i=0;i<tokens.length && tokens[i].end<=start;i++) if (symbol(tokens[i],";")) prior=i;
  const later=tokens.findIndex(token=>token.start>=caret && symbol(token,";"));
  const all=tokens.slice(prior+1,later<0?undefined:later).filter(token=>token.kind!=="comment");
  const cte=singleCte(all);
  const statement=cte?.outer ?? all;
  if (cte && (statement[0]?.start ?? 0)>caret) return null;
  const before=statement.filter(token=>token.end<=start);
  const relation=(token:Token|undefined)=>["from","join","into","update","table"].some(word=>kw(token,word));
  const last=before.at(-1);
  if (relation(last)) return {kind:"tables",schema:defaultSchema,qualified:false};
  if (kw(last,"as")) return null;
  const dot=symbol(last,"."), qualifier=dot ? name(before.at(-2)) : undefined;
  if (dot && qualifier && relation(before.at(-3))) return {kind:"tables",schema:qualifier,qualified:true};
  if (statement.filter(token=>kw(token,"select")).length>1 || statement.some(token=>["with","union","intersect","except"].some(word=>kw(token,word)))) return null;
  const bindings:{schema:string|null;table:string;alias:string}[]=[];
  let nesting=0, sourceList=false;
  for (let i=0;i<statement.length;i++) {
    const token=statement[i];
    if (symbol(token,"(")) { nesting++; continue; }
    if (symbol(token,")")) { nesting--; continue; }
    if (!nesting && sourceList && symbol(token,",")) return null;
    if (!nesting && token.kind==="name" && clauses.has(token.text.toLowerCase()) && !kw(token,"join")) sourceList=false;
    if (nesting || !relation(token)) continue;
    let j=i+1;
    const first=name(statement[j++]);
    if (!first) continue;
    let table=first,schema=defaultSchema;
    if (symbol(statement[j],".")) {
      schema=first; table=name(statement[j+1])??""; j+=2;
      if (!table || symbol(statement[j],".")) continue;
    }
    if (symbol(statement[j],"(") && !kw(token,"into")) continue;
    if (kw(statement[j],"as")) j++;
    const candidate=statement[j], alias=name(candidate);
    const reserved=alias && (clauses.has(alias.toLowerCase()) || ["set","values","output","with"].includes(alias.toLowerCase()));
    if (alias && !reserved && symbol(statement[j+1],"(")) return null;
    sourceList=kw(token,"from") || kw(token,"join");
    bindings.push({schema,table,alias:alias && (candidate.kind==="quoted" || !reserved) ? alias : table});
  }
  if (qualifier && symbol(before.at(-3),".")) {
    const schema=name(before.at(-4));
    return schema && !symbol(before.at(-5),".") ? {kind:"columns",schema,table:qualifier} : null;
  }
  const aliasKey = dialect==="sqlite" || dialect==="duckdb"
    ? (alias:string)=>alias.replace(/[A-Z]/g,ch=>ch.toLowerCase()) : (alias:string)=>alias;
  const names=qualifier ? bindings.filter(binding=>aliasKey(binding.alias)===aliasKey(qualifier)) : bindings;
  if (names.length===1) {
    if (!qualifier) {
      const context=before.slice().reverse().find(token=>relation(token) || ["select","where","on","using","set","having","returning","group","order","output"].some(word=>kw(token,word)));
      if (!context || relation(context)) return null;
    }
    const binding=names[0];
    if (cte && cte.table===binding.table && binding.schema===defaultSchema) return {kind:"local",table:cte.table,columns:cte.columns};
    return {kind:"columns",schema:binding.schema,table:binding.table};
  }
  if (qualifier && qualifier===defaultSchema) return {kind:"tables",schema:qualifier,qualified:true};
  return before.length===0 ? {kind:"tables",schema:defaultSchema,qualified:false} : null;
}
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
