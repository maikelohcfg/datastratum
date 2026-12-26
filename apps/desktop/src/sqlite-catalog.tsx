import { useDocumentTabId, useLocalFileName } from "./workspace-documents";
import { useLayoutEffect, useMemo, useRef, useState, type Ref } from "react";
import type { SqliteCatalogColumns, SqliteCatalogDirection, SqliteCatalogObject, SqliteCatalogObjects } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { onSqliteSessionCheck, useOnScreen } from "./native";
import { Icon } from "./icons";
import { catalogColumns, catalogIssue, catalogObjects, columnKinds, objectKinds, reportSqliteSchema, validateCatalog } from "./sqlite-catalog-native";
import type {TableSelection} from "./sqlite-table-native";
import type { FileReceipt } from "./sqlite-file-native";
import "./sqlite-catalog.css";

type ObjectEntry = { source: SqliteCatalogObjects; item: SqliteCatalogObject };
type Page = {
  snapshot: SqliteCatalogObjects | null; inventory: ObjectEntry[]; selected: ObjectEntry | null; columns: SqliteCatalogColumns | null;
  issue: ReturnType<typeof catalogIssue> | null; pending: boolean;
};
const empty: Page = {snapshot:null, inventory:[], selected:null, columns:null, issue:null, pending:false};

function ColumnPager({ offset, count, previous, next, move }: {
  offset:number; count:number; previous:boolean; next:boolean; move:(direction:SqliteCatalogDirection)=>void;
}) {
  const range = count ? "Columns " + (offset+1) + "–" + (offset+count) : "0 columns";
  return <div className="sc-pager" role="group" aria-label={range}><span>{range}</span><div>
    <button className="icon-button" aria-label="Previous columns" disabled={!previous} onClick={()=>move("previous")}><Icon name="chevron"/></button>
    <button className="icon-button" aria-label="Next columns" disabled={!next} onClick={()=>move("next")}><Icon name="chevron"/></button>
  </div></div>;
}

const rowHeight = 42;
function CatalogRows({ rows, selected, selectedButton, inspect, open }: {
  open?: (entry: ObjectEntry) => void;
  rows: ObjectEntry[]; selected: ObjectEntry | null; selectedButton: Ref<HTMLButtonElement>; inspect: (object: ObjectEntry) => void;
}) {
  const viewport = useRef<HTMLDivElement>(null);
  const [bounds, setBounds] = useState([0, 40]);
  const [focused, setFocused] = useState<number | null>(null);
  const moveFocus = useRef<number | null>(null);
  const virtual = rows.length > 50;
  function measure() {
    const node = viewport.current;
    if (!node?.clientHeight) return;
    const start = Math.max(0, Math.floor(node.scrollTop / rowHeight) - 5);
    const end = Math.ceil((node.scrollTop + node.clientHeight) / rowHeight) + 5;
    setBounds(previous => previous[0] === start && previous[1] === end ? previous : [start, end]);
  }
  useLayoutEffect(() => {
    if (!virtual || !viewport.current) return;
    const observer = new ResizeObserver(measure);
    observer.observe(viewport.current);
    measure();
    return () => observer.disconnect();
  }, [virtual]);
  useLayoutEffect(() => {
    if (moveFocus.current === null) return;
    const row = viewport.current?.querySelector<HTMLElement>(`button[data-row="${moveFocus.current}"]`);
    moveFocus.current = null;
    row?.focus({preventScroll:true});
    row?.scrollIntoView({block:"nearest"});
  }, [focused]);
  const [start,end] = virtual ? bounds : [0,rows.length];
  const indexes = rows.slice(start,end).map((_,i) => start+i);
  if (focused !== null && rows[focused] && (focused < start || focused >= end)) {
    indexes.push(focused);
    indexes.sort((a,b) => a-b);
  }
  return <div className="sc-list" ref={viewport} onScroll={virtual ? measure : undefined}>
    <ul aria-label="Tables and views" data-windowed={virtual} style={virtual ? {height:rows.length * rowHeight} : undefined}
      onBlur={event=>{if (!event.currentTarget.contains(event.relatedTarget)) setFocused(null);}}
      onKeyDown={event=>{
        if (!(event.target instanceof HTMLButtonElement) || event.target.dataset.row === undefined) return;
        const index = Number(event.target.dataset.row);
        if (event.key === "Tab" && !event.shiftKey && event.target.nextElementSibling?.matches("button:enabled")) return;
        const next = event.key === "Home" ? 0 : event.key === "End" ? rows.length-1
          : event.key === "ArrowDown" || event.key === "Tab" && !event.shiftKey ? index+1
          : event.key === "ArrowUp" || event.key === "Tab" && event.shiftKey ? index-1 : index;
        if (next === index || next < 0 || next >= rows.length) return;
        event.preventDefault(); moveFocus.current = next; setFocused(next);
      }}>
      {indexes.map(index=>{
        const entry = rows[index], item = entry.item;
        const current = selected?.item.objectId === item.objectId;
        const name = catalogText(item.name);
        return <li key={item.objectId} aria-posinset={virtual ? index+1 : undefined} aria-setsize={virtual ? rows.length : undefined}
          style={virtual ? {top:index * rowHeight} : undefined}>
          <button aria-label={"Inspect " + objectKinds[item.kind].toLowerCase() + " " + name.label} title={name.text} data-row={index}
            ref={current ? selectedButton : undefined} aria-current={current || undefined} onFocus={()=>setFocused(index)} onClick={()=>inspect(entry)}>
            <Icon name={item.kind === "view" ? "view" : "table"}/><span><strong><bdi>{name.text}</bdi></strong><small>{objectKinds[item.kind]}</small></span></button>
          {item.kind !== "virtual" && <button className="text-action" aria-label={"Open data for " + name.label}
            disabled={!open} onFocus={()=>setFocused(index)} onClick={()=>open?.(entry)}>Data</button>}
        </li>;
      })}
    </ul>
  </div>;
}

export function SqliteCatalog({ receipt, visible: selectedTab, confirmed, retired, openReceipt, checkCurrent, setVersion, newQuery, canOpen, openData, canBrowse }: {
  receipt:FileReceipt; visible:boolean; confirmed:boolean; retired:boolean; openReceipt:()=>void; checkCurrent:()=>void; setVersion:(version:number|null)=>void; newQuery:()=>void; canOpen:boolean;
  openData:(selection:TableSelection, stillCurrent:()=>boolean)=>void;canBrowse:boolean;
}) {
  const visible = useOnScreen() && selectedTab;
  const documentTabId = useDocumentTabId();
  const fileName = useLocalFileName(receipt.name);
  const [page, setPage] = useState<Page>(empty);
  const [search,setSearch] = useState("");
  const [compactDetail,setCompactDetail] = useState(false);
  const generation = useRef(0);
  // Passive validation changes the read generation, but an unchanged page
  // still belongs to the same visit until the user leaves this catalog.
  const visit = useRef(0);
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
  function focusHeading(ticket:number, which:"objects"|"detail", origin:Element|null) {
    const active = document.activeElement;
    if (active !== origin && active !== document.body) return;
    requestAnimationFrame(() => {
      if (ticket === generation.current && (document.activeElement === active || document.activeElement === document.body) &&
          !document.querySelector("dialog[open]")) (which === "objects" ? objectsHeading : detailHeading).current?.focus({preventScroll:true});
    });
  }
  function fail(ticket:number,reason:unknown, origin?:Element|null) {
    if (generation.current !== ticket) return;
    const issue = catalogIssue(reason);
    track.current = {...empty,issue};
    setPage(track.current); setChecking(false); setVersion(null); setCompactDetail(false);
    if (origin !== undefined) focusHeading(ticket,"objects",origin);
    if (issue.kind === "changed" || issue.kind === "stale") reportSqliteSchema(receipt.sessionId, null);
    if (issue.kind === "closed") checkCurrent();
  }
  // Passive status checks share the file session's existing visible-window poll.
  // A returning tab keeps its native tokens but withholds their contents until SQLite
  // verifies them. Serialize overlapping checks even across rapid tab switches.
  async function verifyCached() {
    if (!confirmed || !visible) return;
    if (track.current.pending) { checkAfterRead.current = true; return; }
    const objects = track.current.snapshot;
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
    } catch (reason) { fail(ticket,reason); }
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
  function finishRead(ticket:number, next: Page, which:"objects"|"detail", origin:Element|null) {
    if (generation.current !== ticket) return;
    track.current = next; setPage(next); setVersion(next.snapshot?.schemaVersion ?? null);
    if (checkAfterRead.current) void verifyCached();
    else focusHeading(ticket,which,origin);
  }
  async function readObjects() {
    if (!confirmed || !visible) return;
    const ticket = ++generation.current;
    const origin = document.activeElement;
    checkAfterRead.current = false; setChecking(false);
    track.current = {...empty,pending:true};
    setPage(track.current); setCompactDetail(false); setVersion(null);
    try {
      const inventory: ObjectEntry[] = [];
      let source = await catalogObjects(receipt.sessionId,null,"first");
      const snapshot = source;
      while (ticket === generation.current) {
        for (const item of source.objects) inventory.push({source,item});
        if (!source.hasNext) {
          reportSqliteSchema(receipt.sessionId, snapshot.schemaVersion);
          finishRead(ticket,{...empty,snapshot,inventory},"objects",origin);
          return;
        }
        source = await catalogObjects(receipt.sessionId,source,"next");
      }
    } catch (reason) { fail(ticket,reason,origin); }
  }
  async function inspect(selected:ObjectEntry, direction:SqliteCatalogDirection) {
    const current = track.current;
    if (!visible || !confirmed || !current.snapshot) return;
    const prior = direction === "first" ? null : track.current.columns;
    if (!prior && direction !== "first") return;
    const ticket = ++generation.current;
    const origin = document.activeElement;
    checkAfterRead.current = false; setChecking(false);
    track.current = {...current,columns:null,selected,pending:true};
    setPage(track.current); setCompactDetail(true);
    try {
      const columns = await catalogColumns(selected.source,selected.item,prior,direction);
      finishRead(ticket,{...current,selected,columns,pending:false},"detail",origin);
    } catch (reason) { fail(ticket,reason,origin); }
  }
  useLayoutEffect(() => {
    if (!confirmed || !visible) {
      if (!confirmed || track.current.pending) {
        track.current = empty; setPage(empty); setChecking(false); setVersion(null); setCompactDetail(false);
      }
      return;
    }
    if (track.current.snapshot) void verifyCached();
    else if (!track.current.issue) void readObjects();
    const stop = onSqliteSessionCheck(receipt.sessionId, verifyCached);
    return () => {
      generation.current++;
      visit.current++;
      stop();
    };
  }, [visible, confirmed, receipt.sessionId]);
  const {snapshot,inventory,columns,issue} = page;
  const selected = page.selected?.item;
  const term = search.trim().toLowerCase();
  const rows = useMemo(()=>term ? inventory.filter(({item})=>item.name.toLowerCase().includes(term)) : inventory,[term,inventory]);
  const ready = visible && confirmed && !checking && !page.pending && !issue;
  function openListed({ source, item }: ObjectEntry) {
    if (!ready || !canBrowse || item.kind === "virtual") return;
    const openedFrom = visit.current;
    openData({ pageId:source.pageId, objectId:item.objectId, schemaVersion:source.schemaVersion, name:item.name, kind:item.kind },
      () => openedFrom === visit.current && track.current === page);
  }
  const ended = retired || issue?.kind === "closed";
  const problem = !confirmed || issue;
  const heading = ended ? "File session ended" : !confirmed ? "File session unconfirmed" : issue?.title;
  const message = ended ? "The selected file moved or its session closed. Check the connection receipt." : !confirmed
    ? "Check the connection receipt to confirm the file session." : issue?.message;
  const access = receipt.access === "read_only" ? "Read only" : "Read and write";
  return <section id="sqlite-catalog" role="tabpanel" aria-labelledby={documentTabId("sqlite-catalog-tab")} className="sqlite-catalog" hidden={!visible}>
    <div className="sc-target"><Icon name="database"/><strong title={fileName}>{catalogText(fileName).text}</strong><span>/</span><code>main</code><small>{access} · SQLite {receipt.sqliteVersion}</small></div>
    <header className="sc-header"><div className="sc-glyph"><Icon name="schema"/></div><div><h1>Database catalog</h1><p>Tables and views in the main schema</p></div>
      <button className="sc-button" disabled={!confirmed || ended || page.pending} onClick={readObjects}><Icon name="refresh"/>Refresh catalog</button><button className="sc-button sc-new-query" disabled={!canOpen} onClick={newQuery}><Icon name="code"/>New query</button></header>
    {checking && <p className="sc-note" role="status">Checking catalog…</p>}
    <div className="sc-body" ref={contents} hidden={checking} data-detail={compactDetail && !problem}>
      <section className="sc-objects" aria-labelledby="sc-objects-heading"><header><h2 id="sc-objects-heading" ref={objectsHeading} tabIndex={-1}>Objects</h2>
        {snapshot && !problem && <small>{term && `${rows.length} of `}{inventory.length} {inventory.length === 1 ? "object" : "objects"}</small>}</header>
        {snapshot && !problem && <label className="sc-search"><Icon name="search"/><input type="search" aria-label="Search tables and views" placeholder="Search tables and views"
          value={search} onChange={event=>setSearch(event.target.value)}/></label>}
        {problem ? <div className="sc-issue" role="alert"><Icon name="info"/><h3>{heading}</h3><p>{message}</p>
          {issue?.diagnostic && <code>{issue.diagnostic}</code>}
          {ended || !confirmed ? <button className="sc-button" onClick={openReceipt}>Open connection receipt</button>
           : issue?.kind !== "limit" && <button className="sc-button" onClick={readObjects}>{issue?.kind === "busy" ? "Retry read" : "Reload objects"}</button>}</div>
         : !snapshot ? <p className="sc-note" role="status">Reading metadata…</p>
         : !inventory.length ? <div className="sc-note"><h3>No tables or views</h3><p>The main schema contains no user tables or views.</p></div>
         : !rows.length ? <p className="sc-note" role="status">No matching tables or views.</p>
         : <CatalogRows key={term} rows={rows} selected={page.selected} selectedButton={selectedButton} inspect={entry=>inspect(entry,"first")}
            open={ready && canBrowse ? openListed : undefined}/>}
      </section>
      <section className="sc-detail" aria-label="Object structure">
        <button className="sc-back" onClick={()=>{setCompactDetail(false); requestAnimationFrame(()=>selectedButton.current?.focus({preventScroll:true}));}}><Icon name="chevron"/>Objects</button>
        {problem || !selected || !columns ? <div className="sc-placeholder"><Icon name="schema"/><h2>{problem ? "Structure unavailable" : page.pending ? "Reading metadata…" : "Select an object"}</h2>
          {!problem && !page.pending && <p>Choose a table or view to inspect its columns.</p>}</div> :
         <><small className="sc-schema">main</small><div className="sc-detail-title"><span className="sc-glyph"><Icon name={selected.kind === "view" ? "view" : "table"}/></span>
            <h2 tabIndex={-1} ref={detailHeading} aria-label={catalogText(selected.name).label}><bdi>{catalogText(selected.name).text}</bdi></h2>
            <button className="sc-button sc-open-data" disabled={!ready || !canBrowse || selected.kind==="virtual"} onClick={()=>{if(page.selected)openListed(page.selected);}}><Icon name="table"/>Browse data</button></div>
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
            <ColumnPager offset={columns.offset} count={columns.columns.length} previous={columns.hasPrevious} next={columns.hasNext} move={direction=>{if(page.selected) void inspect(page.selected,direction);}}/></div>
          <p className="sc-footnote"><Icon name="info"/>¹ NOT NULL shows SQLite’s constraint flag. Declared types come from the schema. Stored values can have different storage classes.</p></>}
      </section>
    </div>
  </section>;
}
