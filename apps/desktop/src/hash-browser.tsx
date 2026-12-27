import { InspectorNavigation, useBrowserPanes } from "./browser-panes";
import { useDocumentTabId } from "./workspace-documents";
import { useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import type { KeyGridQuery, KeyHashSource } from "../../../packages/contracts/src/index";
import { base64, editableText, escapedKey, formatBytes, hex, replacementBytes, sameBytes, type ByteFormat } from "./key-bytes";
import { ByteViews, KeyName, KeyState } from "./key-inspector";
import { Icon, type IconName } from "./icons";
import { keyAuthentication } from "./key-profile";
import type { HashRead, HashView } from "./hash-read";
import { gridEditKey, useGridSelection, type GridEditDirection } from "./grid-edit-controls";
import type { KeyRecovery } from "./grid-recovery";
import { PageCheckbox, UncertainWrites, useGridDraftGuard, type GridDraftGuard } from "./nosql-grid-controls";
import { GridMore, isMenuKey, useGridActions } from "./grid-actions";
import { compareKeyBytes, emptyKeyQuery, keyIdentity, KeyGridEntry, KeyGridToolbar, KeyMutationReview, KeyQueryDialog, useKeyGrid } from "./key-grid";
import "./hash-browser.css";

const limits={entry_limit:"The reply exceeded 256 field names.",key_limit:"The next field name exceeded 4 KiB.",byte_limit:"The next field name exceeded the 128 KiB batch budget."};
const fieldLabel=(bytes:number[]) => bytes.length ? escapedKey(bytes) : "Empty field name";
function byteCount(length:number | string) {
  const exact=BigInt(length);
  return exact.toLocaleString("en-US") + (exact === 1n ? " byte" : " bytes");
}
function contents(s:HashView) {
  const p=s.page,n=p?.fields.length ?? 0,limit=p && p.end in limits ? limits[p.end as keyof typeof limits] : "";
  if (s.ended) return {status:"Session ended",batch:s.batch ? "Batch " + s.batch + " · Earlier session" : "Earlier session",
    count:n + (n === 1 ? " earlier field name" : " earlier field names"),title:s.error?.code === "IDENTITY_CHANGED" ? "Server identity changed" : limit ? "Field scan stopped" : !n ? "Earlier session ended" : "",
    text:limit ? limit + (s.source?.dedicatedReads === false ? " Earlier complete names are shown. The shared socket closed with the rest of the reply unread." : " Earlier complete names are shown.")
      : s.error?.message ?? "Open a new session for this pinned source.",icon:"warning" as IconName,warning:true};
  if (s.phase === "opening" || s.phase === "scan") return {status:"Scanning fields…",batch:"Requesting batch " + (s.batch || 1),count:s.phase === "opening" ? "Checking the selected hash" : "Waiting for HSCAN",
    title:"Reading field names",text:s.phase === "opening" ? "Connecting this tab to the inspected key." : "Waiting for the next field-only reply.",icon:"clock" as IconName};
  if (s.phase === "ready") return {status:"Ready to scan",batch:"HSCAN NOVALUES",count:"Starts at cursor 0",title:"Start a fresh field scan",
    text:"Request field names for the pinned hash in this session.",icon:"scan" as IconName};
  if (s.error) {
    const e=s.error, code=e.code ?? "";
    if (!s.source) return {status:"Hash source unavailable",batch:"Selected key",count:code,title:"Hash source unavailable",text:e.message + " Inspect this key again from Keys.",icon:"warning" as IconName,warning:true};
    const denied=code === "NOPERM", wrong=code === "WRONGTYPE", unsupported=code === "ERR";
    return {status:denied ? "Field scan denied" : wrong ? "Field scan rejected" : "Field-only scan unavailable",batch:"Field-only HSCAN",count:code,
      title:(denied ? "Field scan denied" : wrong ? "Hash type unavailable" : "Field-only scan unavailable") + (code ? " · " + code : ""),
      text:denied ? "The server denied HSCAN. This request returned no field names." : wrong ? "The server rejected HSCAN for the current key type."
        : unsupported ? "The endpoint rejected HSCAN NOVALUES. This browser requires a field-only reply." : e.message,icon:(denied ? "shield" : "warning") as IconName,warning:true};
  }
  return {status:limit ? "Scan stopped" : p?.end === "more" ? "Cursor available" : "Scan complete",
    batch:"Batch " + s.batch + " · " + (s.earlier ? "Earlier field names" : "Server return order"),
    count:n + (n === 1 ? " field entry " : " field entries ") + (limit ? "retained" : "returned"),
    title:limit ? "Field scan stopped" : n ? "" : p?.end === "more" ? "Empty field batch" : "No field names returned",
    text:limit ? limit + " Earlier complete field names remain available. Restart from cursor 0." : p?.end === "more"
      ? "The server returned a continuation. Scan next to request another batch." : "The server returned cursor 0. This reply alone cannot establish whether the key still exists.",
    icon:(limit ? "warning" : p?.end === "more" ? "scan" : "check") as IconName,warning:!!limit};
}
function Facts({items,className}:{items:[string,string,string?][];className?:string}) {
  return <dl className={className}>{items.map(([label,text,id]) => <div key={label} role="group" aria-label={label+" · "+text}><dt>{label}</dt><dd id={id}>{text}</dd></div>)}</dl>;
}
function SourceDialog({source,ended,close}:{source:KeyHashSource;ended:boolean;close:() => void}) {
  const ref=useRef<HTMLDialogElement>(null),t=source.target, host=t.host.includes(":") && !t.host.startsWith("[") ? "[" + t.host + "]" : t.host;
  useLayoutEffect(() => {
    const d=ref.current!, origin=document.activeElement; d.showModal(); d.querySelector("button")?.focus();
    return () => { d.close(); if (origin instanceof HTMLElement && origin.isConnected && origin.getClientRects().length) origin.focus(); };
  },[]);
  const identity=t.engine.endsWith(" (configured)") ? t.engine.replace(" (configured)"," · configured only") : t.engine + " · reported";
  const authentication = keyAuthentication(t.keyUsername);
  return <dialog className="kh-source" ref={ref} aria-labelledby="hash-source-title" onCancel={e=>{e.preventDefault();close();}}>
    <h2 id="hash-source-title">Hash source</h2><p>Field scans and reads use the exact key and logical database shown here.</p>
    <Facts className="kh-facts" items={[
      ["Profile",t.connectionName+" · revision "+t.connectionRevision],["Environment",t.environment.charAt(0).toUpperCase()+t.environment.slice(1)],
      [source.verifiedTls ? "TLS endpoint" : "Endpoint",host+":"+t.port],["Server identity",identity],["Logical database","DB "+t.database],
      ["Field scan","HSCAN NOVALUES · COUNT 50 hint"],[authentication.label,authentication.value],
      ["Key session",(ended ? "Ended session " : "Session ")+t.sessionId],["Key · escaped bytes",escapedKey(source.key)],
      ["Key · Hex",source.key.length ? hex(source.key) : "0 bytes","hash-source-key-hex"],["Key · Base64",source.key.length ? base64(source.key) : "0 bytes"],
    ]}/><footer><button className="kb-button" onClick={close}>Close</button></footer></dialog>;
}
function Notice({title,body,icon="info",warning=false,children}:{title:string;body:string;icon?:IconName;warning?:boolean;children?:ReactNode}) {
  return <div className="kh-notice" data-warning={warning} role="group" aria-label={title+". "+body}>
    <h3><Icon name={icon}/>{title}</h3><p>{body}</p>{children}</div>;
}
function FieldDetail({s,reopen}:{s:HashView;reopen:() => void}) {
  const detail=s.detail, bytes=detail && s.page?.fields[detail.index], src=s.source;
  const retry=s.ended && src && <button className="kb-button" disabled={s.reopening} onClick={reopen}>{s.reopening ? "Reopening…" : "Reopen key session"}</button>;
  if (!detail || !bytes || !src) return s.ended
    ? <Notice title="Key session ended" body="This field scan belonged to the previous authenticated session." icon="plug" warning>{retry}</Notice>
    : <Notice title="Select a field" body="Choose a returned name to request its value with HGET." icon="table"/>;
  const value=detail.receipt?.value,e=detail.error, target=src.target;
  let display:ReactNode;
  if (detail.reading) display=<Notice title="Reading field value" body="Waiting for the selected field’s HGET reply." icon="clock"/>;
  else if (e) {
    const title=e.code === "IDENTITY_CHANGED" ? "Server identity changed" : e.code === "WRONGTYPE" ? "Key type changed · WRONGTYPE" : e.code === "NOPERM"
      ? "Field value denied · NOPERM" : e.kind === "session_ended" ? "Key session ended" : "Field value unavailable" + (e.code ? " · "+e.code : "");
    const body=e.code === "IDENTITY_CHANGED" ? "The read connection did not match the original server run ID. No field value was accepted." : e.code === "WRONGTYPE"
      ? "This key was observed as a hash. The server rejected HGET because its current type does not accept that command." : e.code === "NOPERM"
      ? "The account can browse field names. The server denied HGET for this read." : e.message;
    display=<Notice title={title} body={body} icon={e.code === "NOPERM" ? "shield" : "warning"} warning>{retry}</Notice>;
  } else if (value?.kind === "nil") display=<Notice title="No value returned · nil" body="HGET found no value for this name. The field or its parent hash may have disappeared."/>;
  else if (value?.kind === "oversize") display=<Notice title="Value exceeds the preview limit" icon="warning" warning body={src.dedicatedReads
    ? "The dedicated read connection closed before accepting the value. " + (s.ended ? "Open a new session to scan or read again." : "Choose another field from the current list.")
    : "The oversized reply closed the shared authenticated connection. Open a new session to scan or read again."}>
    <Facts className="kh-lengths" items={[["Declared reply length",byteCount(value.length),"hash-declared-length"],["Preview limit","4,096 bytes","hash-preview-limit"]]}/>{retry}</Notice>;
  else if (value?.kind === "bytes") display=<section className="kb-value kh-value" aria-label="Returned field value">
    <header><div><h3>Field value</h3><p id="hash-value-caption">{byteCount(value.bytes.length)} returned · RESP bulk string</p></div><span className="kb-range">HGET</span></header>
    <ByteViews bytes={value.bytes} field/></section>;
  else if (s.ended) display=<Notice title="Key session ended" body="Open a new session for this pinned source." icon="plug" warning>{retry}</Notice>;
  const authentication = keyAuthentication(target.keyUsername);
  const context=["Key session "+target.sessionId,authentication.label+" "+authentication.value,"DB "+target.database];
  return <><div className="kb-identity kh-identity"><p className="kb-identity-caption"><Icon name="table"/>Selected field<span>{byteCount(bytes.length)}</span></p>
    <h3 id="hash-field-name"><KeyName label={fieldLabel(bytes)} empty={!bytes.length} emptyLabel="Empty field name"/></h3>
    <details><summary>Field name bytes<Icon name="chevron"/></summary><Facts className="kh-facts" items={[
      ["Hex",bytes.length ? hex(bytes) : "0 bytes","hash-field-hex"],["Base64",bytes.length ? base64(bytes) : "0 bytes","hash-field-base64"],
    ]}/></details></div><div className="kh-context" role="group" aria-label={"Read source · "+context.join(" · ")}><Icon name="session"/>
      {context.map(c=><span key={c}>{c}</span>)}</div>{display}
    {!s.ended && !detail.reading && <p className="kb-observation"><Icon name="info"/>Field names and values are read separately.</p>}</>;
}
export function HashBrowser({hash,active,draftGuard,revealInExplorer,recovery}:{recovery:KeyRecovery;hash:HashRead;active:boolean;draftGuard:GridDraftGuard;revealInExplorer?:()=>void}) {
  const documentTabId = useDocumentTabId();
  const s=hash.state!, p=s.page, info=contents(s), [sourceOpen,setSourceOpen]=useState(false);
  const [focused,setFocused]=useState(0),[face,setFace]=useState(false);
  const panes = useBrowserPanes(face && !!s.detail, "Hash field list width");
  const options=useRef<HTMLDivElement>(null),h=useRef<HTMLHeadingElement>(null),scroll=useRef<HTMLDivElement>(null);
  const masterFocus=useRef(true), detailFocus=useRef(false), returnFocus=useRef(false);
  const labels=useMemo(()=>p?.fields.map(fieldLabel) ?? [],[p]);
  const locked=s.ended || !!s.reopening, pending=s.phase === "opening" || s.phase === "scan";
  const grid = useKeyGrid(s.entry.target.sessionId, recovery, keyIdentity(s.entry.key)), selection = useGridSelection();
  const [queryDialog, setQueryDialog] = useState<"pattern" | "exact" | null>(null), [sorted, setSorted] = useState(false);
  const [inserting, setInserting] = useState(false);
  const [editing, setEditing] = useState<{ index: number; text: string; initial: number[]; format: ByteFormat; original: number[] } | null>(null);
  const [drafts, setDrafts] = useState<Record<number, number[]>>({});
  const [inputError, setInputError] = useState("");
  const errorId = useId(), editInput = useRef<HTMLTextAreaElement>(null);
  const stageButton = useRef<HTMLButtonElement>(null);
  const nextEdit = useRef<number | null>(null);
  const savingDrafts = useRef<{ reviewId: string; pageId: string; values: typeof drafts } | null>(null);
  const hasDrafts = Object.keys(drafts).length > 0;
  const entered = editing && replacementBytes(editing.text, editing.format, !editing.text);
  const unfinished = !!editing && (!entered?.bytes || !sameBytes(entered.bytes, editing.initial));
  const { beforeLeave, confirmation } = useGridDraftGuard(unfinished || hasDrafts, () => {
    setEditing(null); setDrafts({}); setInputError("");
  }, draftGuard);
  const fields = p?.fields ?? [], order = fields.map((_, i) => i);
  if (sorted) order.sort((a, b) => compareKeyBytes(fields[a], fields[b]));
  const ids = [...new Set(order.map(i => keyIdentity(fields[i])))];
  const gridDisabled = locked || pending || !s.source || grid.busy || !!grid.review;
  const rowActions = useGridActions<number>(active && !gridDisabled && !editing, p?.pageId);
  function focusRow(i:number) {
    const row=options.current?.querySelector<HTMLButtonElement>('[data-field-index="' + i + '"]');
    (row ?? document.querySelector<HTMLElement>("#hash-next:enabled, #hash-restart:enabled"))?.focus({preventScroll:true});
    row?.scrollIntoView({block:"nearest"});
  }
  useLayoutEffect(()=>{
    if (!active) return;
    if (s.phase === "scan" || s.phase === "opening" || s.phase === "ready") { setFace(false); setFocused(0); }
    if (s.phase === "opening") masterFocus.current=true;
    if (masterFocus.current && !pending) {
      masterFocus.current=false;
      if (!document.querySelector("dialog[open]") && ["","kb-browse-fields","hash-restart","hash-next","hash-read-again"].includes(document.activeElement?.id ?? "")) focusRow(0);
    }
  },[s.phase,p,active]);
  useLayoutEffect(() => { selection.clear(); setDrafts({}); setEditing(null); setInputError(""); nextEdit.current = null; }, [p?.pageId]);
  useLayoutEffect(() => {
    const i = nextEdit.current, detail = s.detail;
    if (i === null || i !== detail?.index || detail.reading) return;
    nextEdit.current = null;
    if (!active || locked || pending) return;
    const value = detail.receipt?.value;
    if (!s.ended && value?.kind === "bytes") beginEdit(i, value.bytes);
    else setInputError("This field has no editable byte value. Read another field or try again.");
  }, [s.detail]);
  useLayoutEffect(() => {
    const { review, receipt } = grid;
    // Closing a missing receipt must keep the original draft association.
    if (!review || grid.missing) return;
    if (!receipt && p) {
      const values: typeof drafts = {};
      for (const [index, bytes] of Object.entries(drafts)) {
        const field = p.fields[Number(index)];
        if (field && review.items.some(item => item.field && sameBytes(item.field, field)
          && item.proposed && sameBytes(item.proposed, bytes))) values[Number(index)] = bytes;
      }
      savingDrafts.current = { reviewId: review.reviewId, pageId: p.pageId, values };
      return;
    }
    if (receipt?.status === "unknown" && review.target.sessionId === s.entry.target.sessionId && !s.ended) hash.mutationEnded(receipt.code);
    const saved = savingDrafts.current;
    if (receipt?.status === "applied" && saved?.reviewId === receipt.reviewId && saved.pageId === p?.pageId) {
      // A new edit replaces its byte array. Keep it, even if a late receipt
      // for this same field arrives while the new draft is being edited.
      setDrafts(current => Object.fromEntries(Object.entries(current).filter(([i, bytes]) => saved.values[Number(i)] !== bytes)));
    }
    savingDrafts.current = null;
  }, [grid.receipt, grid.review, grid.missing]);
  useLayoutEffect(()=>{
    if (!active) return;
    if (detailFocus.current && face && s.detail) { detailFocus.current=false; scroll.current?.scrollTo(0,0); h.current?.focus({preventScroll:true}); }
    if (returnFocus.current && !face) { returnFocus.current=false; focusRow(focused); }
  },[face,s.detail,active]);
  function back(){ returnFocus.current=true; setFace(false); if(!face){returnFocus.current=false;focusRow(focused);} }
  function choose(index:number) {
    if(locked || pending || !p?.fields[index]) return;
    if (unfinished) { editInput.current?.focus(); return; }
    setEditing(null);
    nextEdit.current = null;
    detailFocus.current=true; setFocused(index); setFace(true);
    options.current?.querySelector<HTMLElement>('[data-field-index="' + index + '"]')?.scrollIntoView({block:"nearest"});
    void hash.inspect(index);
  }
  function move(event:KeyboardEvent<HTMLDivElement>) {
    if(!labels.length || !(event.target instanceof HTMLButtonElement) || event.target.dataset.fieldIndex == null) return;
    const at = Math.max(0, order.indexOf(focused));
    const i=event.key === "Home" ? 0 : event.key === "End" ? labels.length-1 : event.key === "ArrowDown" ? Math.min(labels.length-1,at+1)
      : event.key === "ArrowUp" ? Math.max(0,at-1) : null;
    if(i!==null) {event.preventDefault();setFocused(order[i]);focusRow(order[i]);}
  }
  function scan(next:boolean, query?:KeyGridQuery) {
    beforeLeave(() => { masterFocus.current=true;detailFocus.current=false;setFace(false);setFocused(0);void hash.scan(next,undefined,query); });
  }
  function editField(i: number) {
    if (gridDisabled) return;
    if (unfinished || editing?.index === i) { editInput.current?.focus(); return; }
    setEditing(null);
    openEditor(i);
  }
  function beginEdit(index: number, original: number[]) {
    const initial = drafts[index] ?? original;
    const text = editableText(initial);
    setEditing({ index, text: text ?? hex(initial), format: text === null ? "Hex" : "UTF-8", initial, original });
  }
  function convert(format: ByteFormat) {
    if (!editing || !entered?.bytes) return;
    const text = formatBytes(entered.bytes, format);
    if (text === null) return;
    setInputError("");
    setEditing({ ...editing, text, format });
    editInput.current?.focus();
  }
  function openEditor(i: number) {
    setFace(false);
    setFocused(i);
    setInputError("");
    const detail = s.detail?.index === i ? s.detail : undefined;
    const current = detail?.receipt?.value;
    if (current?.kind === "bytes") {
      nextEdit.current = null;
      beginEdit(i, current.bytes);
    } else {
      nextEdit.current = i;
      if (!detail?.reading) void hash.inspect(i);
    }
  }
  function closeEditor(i: number) {
    setEditing(null);
    setInputError("");
    focusRow(i);
  }
  function review(edits: Record<number, number[]>) {
    stage(Object.entries(edits).map(([index,value]) => ({index:Number(index),value})));
  }
  function accept(direction?: GridEditDirection, reviewNow = false) {
    if (!editing || !entered || gridDisabled) return false;
    const { index, original } = editing;
    if (!entered.bytes) { setInputError(entered.problem); return false; }
    const edits = { ...drafts };
    if (sameBytes(entered.bytes, original)) delete edits[index];
    else edits[index] = entered.bytes;
    if (Object.keys(edits).length > 24) { setInputError("Review up to 24 changed fields at a time."); return false; }
    if (reviewNow && !Object.keys(edits).length) { setInputError("Change the value before reviewing."); return false; }
    setDrafts(edits);
    closeEditor(index);
    if (reviewNow) review(edits);
    if (direction) {
      const next = order[order.indexOf(index) + (direction === "backward" ? -1 : 1)];
      if (next != null) { focusRow(next); openEditor(next); }
    }
    return true;
  }
  function stage(fields: {index:number; value:number[] | null}[]) {
    if (!p || !s.source || !fields.length || gridDisabled) return;
    void grid.stage({ change: { kind: "edit_hash", hashId: s.source.hashId, pageId: p.pageId, fields } });
  }
  function deleteFields(indices: number[]) {
    stage(indices.map(index => ({index, value: null})));
  }
  function reopen() { if (!s.reopening) beforeLeave(() => { masterFocus.current=true; void hash.reopen(); }); }
  const initial=s.phase === "ready";
  const announcement=s.detail?.receipt?.value.kind === "bytes" ? byteCount(s.detail.receipt.value.bytes.length)+" returned."
    : s.detail?.error ? s.detail.error.message : info.status+". "+info.count;
  return <section id="hash-work" role="tabpanel" aria-labelledby={documentTabId("hash-tab")} hidden={!active}>
    <header className="kb-heading kh-heading"><div className="kb-heading-copy"><span className="kb-glyph"><Icon name="table"/></span>
      <div><h1>Hash fields</h1><p id="hash-path"><Icon name="key"/><KeyName label={escapedKey(s.entry.key)} empty={!s.entry.key.length}/></p></div></div>
      <div className="kb-heading-actions"><UncertainWrites grid={grid} label="View uncertain field write" keys/>
        {revealInExplorer && <button className="kb-button" onClick={revealInExplorer}><Icon name="search"/>Reveal in Explorer</button>}
        <button className="kb-button" disabled={!s.source} onClick={event=>{
          // WebKit can leave focus on the previous field when the button is clicked.
          event.currentTarget.focus({preventScroll:true});
          setSourceOpen(true);
        }} aria-haspopup="dialog"><Icon name="route"/>Source</button></div></header>
    <div className="kb-body" {...panes.container}><section id={panes.id} className="kb-master" aria-labelledby="hash-list-title">
      <header className="kb-pane-heading"><div><h2 id="hash-list-title">{labels.length && !face ? "Select a field" : "Returned fields"}</h2><p id="hash-batch-label">{s.query?.exact != null ? "Exact field lookup" : sorted && p ? "Batch " + p.batch + " · Byte order in this batch" : info.batch}</p></div>
        <button id="hash-restart" className="kb-button" disabled={s.reopening || !s.source || !s.ended && (pending || initial)} onClick={()=>s.ended ? reopen() : scan(false)}>
          <Icon name={s.ended ? "plug" : "refresh"}/>{s.ended ? "Reopen session" : "Restart scan"}</button></header>
      <KeyGridToolbar scope="fields" keys={ids} selected={selection.selected} disabled={gridDisabled || !!editing} sorted={sorted} query={s.query}
        toggle={() => selection.togglePage(ids)} sort={() => setSorted(value => !value)}
        remove={() => deleteFields(ids.filter(id => selection.selected.has(id)).map(id => fields.findIndex(field => keyIdentity(field) === id)))}
        filter={() => setQueryDialog("pattern")} exact={() => setQueryDialog("exact")}
        clear={s.query?.pattern != null || s.query?.exact != null ? () => scan(false, emptyKeyQuery) : undefined}
        insert={() => setInserting(true)}/>
      {hasDrafts && <div className="nosql-grid-tools"><button className="kb-button" disabled={gridDisabled || !!editing}
        onClick={() => review(drafts)}>Save hash fields</button>
        <button className="kb-button" disabled={!!editing || grid.busy} onClick={() => setDrafts({})}>Discard field edits</button></div>}
      {(inputError || grid.error && !grid.review && !inserting) && <p id={errorId} className="nosql-mutation-status" role="alert">{inputError || grid.error}</p>}
      {!!labels.length && <div className="kb-captions" aria-hidden="true"><span>Field <small>· escaped bytes</small></span><span>Bytes</span></div>}
      <div className="kb-list-scroll"><div ref={options} id="hash-field-list" role="listbox" aria-label="Returned fields" aria-describedby="hash-keys-help" onKeyDown={move}>
        {p && order.map(i => {
          const label = labels[i], id = keyIdentity(fields[i]);
          return <div className="nosql-record-row" key={i} data-selected={selection.selected.has(id)}
            onContextMenu={event => rowActions.open(event, i)}
            onKeyDown={event => { if (isMenuKey(event)) rowActions.open(event, i); }}>
            <span className="nosql-row-checkbox"><PageCheckbox label={"Select field " + label}
              checked={selection.selected.has(id)} disabled={gridDisabled} change={extend => selection.toggle(id,ids,extend)}/></span>
            <button className="kb-row" role="option" data-field-index={i} tabIndex={i === focused ? 0 : -1}
              aria-disabled={locked} aria-selected={s.detail?.index === i} aria-label={label+", "+byteCount(fields[i].length)}
              onFocus={()=>setFocused(i)} onClick={()=>choose(i)} onDoubleClick={() => editField(i)}
              onKeyDown={event => { if (event.key === "F2") { event.preventDefault(); editField(i); } }}>
              <span><Icon name="table"/><code><KeyName label={label} empty={!fields[i].length} emptyLabel="Empty field name"/></code></span><small>{fields[i].length}</small>
            </button>
            <button type="button" className="kb-row-edit" title="Edit hash field (F2)" aria-label={"Edit hash field " + label}
              tabIndex={i === focused ? 0 : -1} disabled={gridDisabled || !!editing} onClick={() => editField(i)}>
              <Icon name="edit"/><span>Edit</span></button>
            <GridMore label={"Actions for hash field " + label} disabled={gridDisabled || !!editing}
              open={event => rowActions.open(event, i)}/>
            {editing?.index === i && <div className="nosql-cell-editor hash-cell-editor"
              onKeyDown={event => {
                if (event.nativeEvent.isComposing) return;
                if (event.target === editInput.current && event.key === "Enter") {
                  if (event.metaKey || event.ctrlKey) {
                    event.preventDefault(); event.stopPropagation();
                    if (!event.repeat) accept(undefined, true);
                    return;
                  }
                  if (editing.format === "UTF-8") return;
                }
                if (!(event.target instanceof HTMLSelectElement) || event.key === "Escape") {
                  gridEditKey(event, { cancel: () => closeEditor(i), accept, stageButton: stageButton.current });
                }
              }}>
              <select aria-label="Field value encoding" value={editing.format} disabled={gridDisabled || !entered?.bytes}
                onChange={event => convert(event.target.value as ByteFormat)}>
                <option disabled={!entered?.bytes || editableText(entered.bytes) === null}>UTF-8</option>
                <option>Hex</option><option>Base64</option>
              </select>
              <textarea ref={editInput} aria-label={(editing.format === "UTF-8" ? "Value for " : editing.format + " bytes for ") + label}
                rows={editing.text.includes("\n") ? 3 : 1} aria-keyshortcuts="Control+Enter Meta+Enter"
                autoCapitalize="none" autoComplete="off" aria-invalid={!!inputError || undefined}
                aria-describedby={inputError ? errorId : undefined} value={editing.text} autoFocus maxLength={12288}
                spellCheck={false} readOnly={gridDisabled} onChange={event => { setInputError(""); setEditing({ ...editing, text: event.target.value }); }}/>
              <div><button ref={stageButton} type="button" className="kb-button" disabled={gridDisabled} onClick={() => accept()}>Stage</button>
                <button type="button" className="kb-button" onClick={() => closeEditor(i)}>Cancel edit</button>
                <button type="button" className="kb-button kb-primary" disabled={gridDisabled || !entered?.bytes || (!unfinished && !hasDrafts)}
                  onClick={() => accept(undefined, true)}>Review…</button></div>
            </div>}
            {drafts[i] && editing?.index !== i && <small>Staged</small>}
          </div>;
        })}</div>
        {info.title && <KeyState title={info.title} body={info.text} icon={info.icon} warning={info.warning}/>}
        {s.reopenError && <Notice title="Hash session unavailable" body={s.reopenError+" Inspect the key again in Keys to open a new field browser."} warning/>}</div>
      <footer className="kb-page"><div><strong><Icon name={info.icon}/><span id="hash-cursor-label">{info.status}</span></strong><span id="hash-page-count">{info.count}</span>
        <small className="kh-command">HSCAN NOVALUES · COUNT 50 hint</small></div><button id="hash-next" className="kb-button kb-primary"
          disabled={locked || pending || !s.source || !initial && p?.end !== "more"} onClick={()=>scan(!initial)}>{initial ? "Start field scan" : "Scan next"}<Icon name="arrowRight"/></button></footer>
    </section>{panes.splitter}<section className="kb-inspector" aria-labelledby="hash-inspector-title" onKeyDown={e=>{if(e.key === "Escape"){e.preventDefault();back();}}}>
      <InspectorNavigation unit="field" position={s.detail ? order.indexOf(s.detail.index) : -1} count={order.length}
        disabled={gridDisabled || !!editing || !!s.detail?.reading} back={back} move={position=>choose(order[position])}/>
      <div className="kb-inspector-scroll" ref={scroll}><header className="kb-pane-heading kb-detail-heading">
        <h2 id="hash-inspector-title" tabIndex={-1} ref={h}>Field inspector</h2><button id="hash-read-again" className="kb-button" disabled={locked || !s.detail || s.detail.reading}
          onClick={()=>{if(s.detail) choose(s.detail.index);}}><Icon name="refresh"/>Read again</button></header>
        <FieldDetail s={s} reopen={reopen}/></div></section></div>
    <span id="hash-keys-help" className="kb-sr">Use Up, Down, Home or End to choose a field. Enter requests its value. Escape returns to the field list.</span>
    <span className="kb-sr" role="status" aria-live="polite">{announcement}</span>
    {sourceOpen && active && s.source && <SourceDialog source={s.source} ended={s.ended} close={()=>setSourceOpen(false)}/>}
    {active && queryDialog && <KeyQueryDialog field mode={queryDialog} current={s.query} submit={query => scan(false,query)} close={() => setQueryDialog(null)}/>}
    {active && inserting && s.source && <KeyGridEntry field busy={grid.busy} error={grid.error} close={() => setInserting(false)}
      submit={(field,value) => grid.stage({ change: { kind: "insert_hash_field", hashId: s.source!.hashId, field, value } })}/>}
    {rowActions.render(index => {
      const field = fields[index], id = keyIdentity(field);
      return [
        { label: "Inspect field", run: () => choose(index) },
        { label: "Find this exact field", run: () => scan(false, { pattern: null, exact: field }) },
        { label: "Copy escaped field name", run: () => void rowActions.copy(fieldLabel(field)) },
        { label: selection.selected.has(id) ? "Deselect field" : "Select field", run: () => selection.toggle(id, ids) },
        { label: "Edit field", run: () => editField(index) },
        { label: "Review field deletion", run: () => deleteFields([index]) },
      ];
    }, () => "Hash field actions")}
    {active && <KeyMutationReview grid={grid} refresh={() => scan(false)} reopen={s.ended ? reopen : undefined}/>}
    {confirmation}
  </section>;
}
