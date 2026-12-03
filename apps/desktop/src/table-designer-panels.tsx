import { useLayoutEffect, useRef, type ReactNode } from "react";
import { catalogText, displayPgIdentifier } from "./catalog-identifier";

export const safe = (value: string) => catalogText(value).text;
export const qualified = (schema:string, table:string) => displayPgIdentifier(schema)+"."+displayPgIdentifier(table);
export function Button({children,run,primary=false,disabled=false}: {children:ReactNode;run:()=>void;primary?:boolean;disabled?:boolean}) {
  return <button type="button" disabled={disabled} onClick={run} className={"snap-button"+(primary ? " snap-primary" : "")}>{children}</button>;
}
export function Heading({title,description,children}: {title:string;description:string;children?:ReactNode}) {
  return <header className="dsnr-head"><div><h2 tabIndex={-1}>{title}</h2><p>{description}</p></div><div className="dsnr-actions">{children}</div></header>;
}
export function Facts({rows}: {rows:[string,ReactNode][]}) {
  return <dl className="dsnr-facts">{rows.map(([k,v])=><div key={k}><dt>{k}</dt><dd>{v}</dd></div>)}</dl>;
}
export function Impact({unique}: {unique:boolean}) {
  return <Facts rows={[["Table lock","ACCESS EXCLUSIVE"],["New field in existing rows","NULL"],["Unique index",unique ? "Built in this transaction" : "None requested"],["Transaction","One explicit commit"]]}/>;
}
export function Sql({statements,empty="Complete the column definition to preview SQL."}: {statements:readonly string[];empty?:string}) {
  return <><div className="dsnr-sql-caption"><h3>DDL preview</h3><small>PostgreSQL</small></div>
    <pre className="dsnr-code" aria-label="Exact SQL" tabIndex={0}>{statements.length ? statements.join("\n\n") : empty}</pre></>;
}
export function Notice({title,children,good=false}: {title:string;children:ReactNode;good?:boolean}) {
  return <div role="status" className={"dsnr-notice"+(good ? " dsnr-good" : "")}><strong>{title}</strong><p>{children}</p></div>;
}
export function Confirmation({connection,database,revision,table,role,statements,create=false,dismiss,apply}: {
  connection:string;database:string;revision:number;table:string;role:string;statements:readonly string[];create?:boolean;dismiss:()=>void;apply:()=>void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  useLayoutEffect(()=>{
    const previous = document.activeElement;
    const el = dialog.current!;
    el.showModal();cancel.current?.focus();
    return ()=>{el.close();if(previous instanceof HTMLElement && previous.isConnected)previous.focus();};
  },[]);
  return <dialog ref={dialog} aria-labelledby="dsnr-confirm-title" className="dsnr-dialog" onCancel={e=>{e.preventDefault();dismiss();}}>
    <h2 id="dsnr-confirm-title">{create?"Create this table?":"Apply this table change?"}</h2>
    <p>Apply {statements.length} reviewed {statements.length===1 ? "statement" : "statements"} in one transaction.</p>
    <Facts rows={[["Connection",safe(connection)+" · Revision "+revision],["Database",safe(database)],[create?"New table":"Table",table],["Effective role",safe(role)],
      create?["Existing tables","Not changed"]:["Table lock","ACCESS EXCLUSIVE"]]}/>
    <pre className="dsnr-code" tabIndex={0} aria-label="Exact SQL">{statements.join("\n\n")}</pre>
    <footer><button ref={cancel} className="snap-button" onClick={dismiss}>Cancel</button><Button primary run={apply}>Apply reviewed DDL</Button></footer>
  </dialog>;
}
