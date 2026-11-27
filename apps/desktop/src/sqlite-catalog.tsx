import { useLayoutEffect, useRef, useState } from "react";
import type { SqliteCatalogColumns, SqliteCatalogDirection, SqliteCatalogObject, SqliteCatalogObjects } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { sqliteSessionChecks } from "./native";
import { Icon } from "./icons";
import { catalogColumns, catalogIssue, catalogObjects, columnKinds, objectKinds, validateCatalog } from "./sqlite-catalog-native";
import type {TableSelection} from "./sqlite-table-native";
import type { FileReceipt } from "./sqlite-file-native";
import "./sqlite-catalog.css";

type Page = {
  objects: SqliteCatalogObjects | null; selected: SqliteCatalogObject | null; columns: SqliteCatalogColumns | null;
  issue: ReturnType<typeof catalogIssue> | null; pending: boolean;
};
const empty: Page = {objects:null, selected:null, columns:null, issue:null, pending:false};

function Pager({ label, offset, count, previous, next, move }: {
  label:"Objects" | "Columns"; offset:number; count:number; previous:boolean; next:boolean; move:(direction:SqliteCatalogDirection)=>void;
}) {
  const range = count ? label + " " + (offset+1) + "–" + (offset+count) : "0 " + label.toLowerCase();
  return <div className="sc-pager" role="group" aria-label={range}><span>{range}</span><div>
    <button className="icon-button" aria-label={"Previous " + label.toLowerCase()} disabled={!previous} onClick={()=>move("previous")}><Icon name="chevron"/></button>
    <button className="icon-button" aria-label={"Next " + label.toLowerCase()} disabled={!next} onClick={()=>move("next")}><Icon name="chevron"/></button>
  </div></div>;
}

export function SqliteCatalog({ receipt, visible, confirmed, retired, openReceipt, checkCurrent, setVersion, newQuery, canOpen, openData, selectionChanged, canBrowse }: {
  receipt:FileReceipt; visible:boolean; confirmed:boolean; retired:boolean; openReceipt:()=>void; checkCurrent:()=>void; setVersion:(version:number|null)=>void; newQuery:()=>void; canOpen:boolean;
  openData:(selection:TableSelection)=>void;selectionChanged:(selection:TableSelection|null)=>void;canBrowse:boolean;
}) {
  const [page, setPage] = useState<Page>(empty);
  const [compactDetail,setCompactDetail] = useState(false);
  const generation = useRef(0);
  const [checking,setChecking] = useState(false);
  const validating = useRef<number | null>(null);
  const validationQueue = useRef(Promise.resolve());
  const checkAgain = useRef(false);
  const checkAfterRead = useRef(false);
  const returnFocus = useRef<HTMLElement | null>(null);
  const contents = useRef<HTMLDivElement>(null);
  const track = useRef(page); track.current = page;
  const objectsHeading = useRef<HTMLHeadingElement>(null);
  const detailHeading = useRef<HTMLHeadingElement>(null);
  const selectedButton = useRef<HTMLButtonElement>(null);
  function focusHeading(ticket:number, which:"objects"|"detail") {
    requestAnimationFrame(() => {
      if (ticket === generation.current && !document.querySelector("dialog[open]")) (which === "objects" ? objectsHeading : detailHeading).current?.focus({preventScroll:true});
    });
  }
  function fail(ticket:number,reason:unknown, passive=false) {
    if (generation.current !== ticket) return;
    const issue = catalogIssue(reason);
    track.current = {...empty,issue};
    setPage(track.current); setChecking(false); setVersion(null); setCompactDetail(false);
    if (!passive) focusHeading(ticket,"objects");
    if (issue.kind === "closed") checkCurrent();
  }
  // Passive status checks share the file session's existing visible-window poll.
  // A returning tab keeps its native tokens but withholds their contents until SQLite
  // verifies them. Serialize overlapping checks even across rapid tab switches.
  async function verifyCached() {
    if (!confirmed || !visible) return;
    if (track.current.pending) { checkAfterRead.current = true; return; }
    const objects = track.current.objects;
    if (!objects) return;
    if (validating.current === generation.current) { checkAgain.current = true; return; }
    const ticket = ++generation.current;
    validating.current = ticket;
    const focused = document.activeElement;
    if (focused instanceof HTMLElement && contents.current?.contains(focused)) returnFocus.current = focused;
    setChecking(true); setVersion(null);
    try {
      do {
        checkAgain.current = false;
        const check = validationQueue.current.then(async () => {
          if (ticket === generation.current) await validateCatalog(objects);
        });
        validationQueue.current = check.catch(()=>{});
        await check;
        if (ticket !== generation.current) return;
      } while (checkAgain.current);
      setChecking(false); setVersion(objects.schemaVersion);
    } catch (reason) { fail(ticket,reason,true); }
    finally { if (validating.current === ticket) validating.current = null; }
  }
  useLayoutEffect(() => {
    if (!checking && returnFocus.current) {
      const previous = returnFocus.current; returnFocus.current = null;
      if (visible && confirmed && previous.isConnected && previous.getClientRects().length && document.activeElement === document.body) {
        previous.focus({preventScroll:true});
      }
    }
  }, [checking,visible,confirmed]);
  function finishRead(ticket:number, next: Page, which:"objects"|"detail") {
    if (generation.current !== ticket) return;
    track.current = next; setPage(next); setVersion(next.objects?.schemaVersion ?? null);
    if (checkAfterRead.current) void verifyCached();
    else focusHeading(ticket,which);
  }
  async function readObjects(direction:SqliteCatalogDirection) {
    if (!confirmed || !visible) return;
    const prior = direction === "first" ? null : track.current.objects;
    if (!prior && direction !== "first") return;
    const ticket = ++generation.current;
    checkAfterRead.current = false; setChecking(false);
    track.current = {...empty,pending:true};
    setPage(track.current); setCompactDetail(false); setVersion(null);
    try {
      const objects = await catalogObjects(receipt.sessionId,prior,direction);
      finishRead(ticket,{...empty,objects},"objects");
    } catch (reason) { fail(ticket,reason); }
  }
  async function inspect(selected:SqliteCatalogObject, direction:SqliteCatalogDirection) {
    const objects = track.current.objects;
    if (!visible || !confirmed || !objects) return;
    const prior = direction === "first" ? null : track.current.columns;
    if (!prior && direction !== "first") return;
    const ticket = ++generation.current;
    checkAfterRead.current = false; setChecking(false);
    track.current = {...empty,objects,selected,pending:true};
    setPage(track.current); setCompactDetail(true);
    try {
      const columns = await catalogColumns(objects,selected,prior,direction);
      finishRead(ticket,{...empty,objects,selected,columns},"detail");
    } catch (reason) { fail(ticket,reason); }
  }
  useLayoutEffect(() => {
    if (!confirmed || !visible) {
      if (!confirmed || track.current.pending) {
        track.current = empty; setPage(empty); setChecking(false); setVersion(null); setCompactDetail(false);
      }
    } else if (track.current.objects) void verifyCached();
    else if (!track.current.issue) void readObjects("first");
    sqliteSessionChecks.addEventListener("check",verifyCached);
    return () => {
      generation.current++;
      sqliteSessionChecks.removeEventListener("check",verifyCached);
    };
  }, [visible, confirmed, receipt.sessionId]);
  const {objects,selected,columns,issue} = page;
  const selection=visible && confirmed && !checking && !page.pending && !issue && objects && selected && columns && selected.kind!=="virtual" ?
    {pageId:objects.pageId,objectId:selected.objectId,schemaVersion:objects.schemaVersion,name:selected.name,kind:selected.kind}:null;
  useLayoutEffect(()=>{selectionChanged(selection);return ()=>selectionChanged(null);},[selectionChanged,visible,confirmed,checking,page]);
  const ended = retired || issue?.kind === "closed";
  const problem = !confirmed || issue;
  const heading = ended ? "File session ended" : !confirmed ? "File session unconfirmed" : issue?.title;
  const message = ended ? "The selected file moved or its session closed. Check the connection receipt." : !confirmed
    ? "Check the connection receipt to confirm the file session." : issue?.message;
  const access = receipt.access === "read_only" ? "Read only" : "Read and write";
  return <section id="sqlite-catalog" role="tabpanel" aria-labelledby="sqlite-catalog-tab" className="sqlite-catalog" hidden={!visible}>
    <div className="sc-target"><Icon name="database"/><strong title={receipt.name}>{receipt.name}</strong><span>/</span><code>main</code><small>{access} · SQLite {receipt.sqliteVersion}</small></div>
    <header className="sc-header"><div className="sc-glyph"><Icon name="schema"/></div><div><h1>Database catalog</h1><p>Tables and views in the main schema</p></div>
      <button className="sc-button" disabled={!confirmed || ended || page.pending} onClick={()=>readObjects("first")}><Icon name="refresh"/>Refresh catalog</button><button className="sc-button sc-new-query" disabled={!canOpen} onClick={newQuery}><Icon name="code"/>New query</button></header>
    {checking && <p className="sc-note" role="status">Checking catalog…</p>}
    <div className="sc-body" ref={contents} hidden={checking} data-detail={compactDetail && !problem}>
      <section className="sc-objects" aria-labelledby="sc-objects-heading"><header><h2 id="sc-objects-heading" ref={objectsHeading} tabIndex={-1}>Objects</h2>
        {objects && !problem && <small title="Objects on this page">{objects.objects.length}</small>}</header>
        {problem ? <div className="sc-issue" role="alert"><Icon name="info"/><h3>{heading}</h3><p>{message}</p>
          {issue?.diagnostic && <code>{issue.diagnostic}</code>}
          {ended || !confirmed ? <button className="sc-button" onClick={openReceipt}>Open connection receipt</button>
           : issue?.kind !== "limit" && <button className="sc-button" onClick={()=>readObjects("first")}>{issue?.kind === "busy" ? "Retry read" : "Reload objects"}</button>}</div>
         : !objects ? <p className="sc-note" role="status">Reading metadata…</p> : !objects.objects.length ? <div className="sc-note"><h3>No tables or views</h3>
           <p>The main schema contains no user tables or views.</p></div> :
          <><div className="sc-list">{objects.objects.map(object=>{
            const current = selected?.objectId === object.objectId;
            const name = catalogText(object.name);
            return <button key={object.objectId} aria-label={"Inspect " + objectKinds[object.kind].toLowerCase() + " " + name.label}
              ref={current ? selectedButton : undefined} aria-current={current || undefined} onClick={()=>inspect(object,"first")}>
              <Icon name={object.kind === "view" ? "view" : "table"}/><span><strong><bdi>{name.text}</bdi></strong><small>{objectKinds[object.kind]}</small></span></button>;
          })}</div><Pager label="Objects" offset={objects.offset} count={objects.objects.length} previous={objects.hasPrevious} next={objects.hasNext} move={readObjects}/></>}
      </section>
      <section className="sc-detail" aria-label="Object structure">
        <button className="sc-back" onClick={()=>{setCompactDetail(false); requestAnimationFrame(()=>selectedButton.current?.focus({preventScroll:true}));}}><Icon name="chevron"/>Objects</button>
        {problem || !selected || !columns ? <div className="sc-placeholder"><Icon name="schema"/><h2>{problem ? "Structure unavailable" : page.pending ? "Reading metadata…" : "Select an object"}</h2>
          {!problem && !page.pending && <p>Choose a table or view to inspect its columns.</p>}</div> :
         <><small className="sc-schema">main</small><div className="sc-detail-title"><span className="sc-glyph"><Icon name={selected.kind === "view" ? "view" : "table"}/></span>
            <h2 tabIndex={-1} ref={detailHeading} aria-label={catalogText(selected.name).label}><bdi>{catalogText(selected.name).text}</bdi></h2>
            <button className="sc-button sc-open-data" disabled={!selection || !canBrowse} onClick={()=>{if(selection)openData(selection);}}><Icon name="table"/>Browse data</button></div>
          {selected.kind==="virtual" && <p className="sc-footnote">Virtual tables are catalog-only.</p>}
          <dl className="sc-facts"><div><dt>Kind</dt><dd>{objectKinds[selected.kind]}</dd></div>
            {selected.kind === "table" && <><div><dt>STRICT</dt><dd>{selected.strict ? "Yes" : "No"}</dd></div><div><dt>WITHOUT ROWID</dt><dd>{selected.withoutRowid ? "Yes" : "No"}</dd></div></>}</dl>
          <div className="sc-columns"><header><Icon name="table"/><h3>Columns</h3><small>{selected.columnCount} columns</small></header>
            <table aria-label="Column definitions"><thead><tr>{["#","Column","Declared type","NOT NULL¹","Primary key","Column kind"].map(label=><th key={label} scope="col">{label}</th>)}</tr></thead>
              <tbody>{columns.columns.map((column,i)=>{
                const name = catalogText(column.name), type = catalogText(column.declaredType);
                return <tr key={column.cid}>
                <td>{columns.offset+i+1}</td><th scope="row" aria-label={name.label !== column.name ? name.label : undefined} aria-describedby={name.label !== column.name ? "sc-flags-"+column.cid : undefined}><bdi>{name.text}</bdi><small id={"sc-flags-"+column.cid}>{column.notNull ? "NOT NULL" : "NOT NULL flag off"}{column.pkPosition ? " · PK " + column.pkPosition : ""} · {columnKinds[column.kind]}</small></th>
                <td aria-label={column.declaredType && type.label !== column.declaredType ? type.label : undefined}>{column.declaredType ? <bdi>{type.text}</bdi> : "Undeclared"}</td><td>{column.notNull ? "Yes" : "No"}</td><td>{column.pkPosition ? "Position "+column.pkPosition : "—"}</td>
                <td>{columnKinds[column.kind]}</td></tr>;})}</tbody></table>
            <Pager label="Columns" offset={columns.offset} count={columns.columns.length} previous={columns.hasPrevious} next={columns.hasNext} move={direction=>inspect(selected,direction)}/></div>
          <p className="sc-footnote"><Icon name="info"/>¹ NOT NULL shows SQLite’s constraint flag. Declared types come from the schema. Stored values can have different storage classes.</p></>}
      </section>
    </div>
  </section>;
}
