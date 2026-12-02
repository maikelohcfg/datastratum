import {useEffect,useId,useLayoutEffect,useRef,useState,type ReactNode} from "react";
import type {FixturePhase,FixtureReceipt} from "../../../packages/contracts/src/index";
import type {Target} from "./native";
import {Button,label} from "./backup-panels";
import {limits} from "./private-fixture-native";
import Preview from "./private-fixture-preview";
import {usePrivateFixture} from "./use-private-fixture";
import "./schema-snapshot.css";
import "./private-fixture.css";

type Model=ReturnType<typeof usePrivateFixture>;
const phases:Record<FixturePhase,string>={writing:"Writing",verified:"Verified",published:"Published",unverified:"Unverified",
  occupied:"Stopped",failed:"Stopped",cancelled:"Cancelled"};
function Setup({m,deviceKey}:{m:Model;deviceKey:()=>void}) {
  const {entry,key,file,busy}=m;
  const keysNext=m.keyPage?m.keyPage.next:entry?.keysNext;
  const choose=useId(),sample=useId();
  if (!entry) return <div className="pf-heading"><h2>{busy?"Reading fixture settings…":"Fixture settings unavailable"}</h2>
    {!busy && <Button run={()=>void m.load()}>Read fixture settings</Button>}</div>;
  return <><header className="pf-heading"><div><h2>Prepare fixture</h2><p>Read a bounded customer sample and its visible orders in one source snapshot.</p></div></header>
    <div className="pf-setup">
      <section><h3>Source sample</h3><label htmlFor={sample}>Maximum rows</label><select id={sample} value={m.preset} disabled={!!busy}
        onChange={e=>m.selectPreset(e.target.value==="small"?"small":"standard")}>
        {(["standard","small"] as const).map(p=><option key={p} value={p}>{limits[p][0]} customers · {limits[p][1]} orders</option>)}</select>
        <p>Customers first by signed primary key, then their orders by order ID. Limits can omit further rows.</p></section>
      <section><h3>Device key</h3><label htmlFor={choose}>Saved in the system vault</label><select id={choose} value={m.keyId} disabled={!!busy || !entry.deviceKeysAvailable}
        onChange={e=>m.selectKey(m.shownKeys.find(k=>k.id===e.target.value) ?? null)}><option value="">Choose a local key</option>
          {m.shownKeys.map(k=><option value={k.id} key={k.id}>{label(k.label)}</option>)}</select>
        {(keysNext || m.keyPage) && <div className="pf-actions">
          {m.keyPage && <Button disabled={!!busy} run={()=>void m.changeKeyPage(null)}>Recent keys</Button>}
          {keysNext && <Button disabled={!!busy} run={()=>void m.changeKeyPage(keysNext)}>Earlier keys</Button>}</div>}
        <div><Button run={deviceKey} disabled={!!busy || !entry.deviceKeysAvailable}>Create device key…</Button></div>
        {!entry.deviceKeysAvailable && <div role="status"><p>Unlock the system credential vault to use a device key.</p><Button disabled={!!busy} run={()=>void m.load()}>Check device keys</Button></div>}
        <p>The same key and rules reproduce aliases for the same source identities. Reuse makes fixtures linkable.</p></section>
      <section><h3>New SQLite file</h3><code>{file?label(file.name):"No file chosen"}</code>
        <div><Button disabled={!!busy} run={()=>void m.choose()}>Choose destination…</Button></div></section>
      <section><h3>Source fields read</h3><p><code>customers.id</code>, <code>orders.id</code> and <code>orders.customer_id</code>.</p>
        <p>Names, contact details, free text, original totals and times are excluded.</p></section></div>
    <div className="pf-foot"><span>Source keys remain in the native transformation.</span><Button primary disabled={!!busy || !file || !key || !entry.deviceKeysAvailable} run={()=>void m.prepare()}>Preview transformed rows</Button></div>
  </>;
}
function Receipt({r,m}:{r:FixtureReceipt;m:Model}) {
  const locked=!!m.busy;
  const action=(s:string,fn:()=>void,primary=false)=><Button disabled={locked} primary={primary} run={fn}>{s}</Button>;
  const file=label(r.destinationName);
  let title:string,sub="",buttons:ReactNode,body:ReactNode;
  if (r.phase==="verified") {
    title="Verification receipt";sub="The selected file was reopened read-only.";buttons=action("New fixture…",m.restart);
    const checks=[["Logical rows",r.customers+" customers · "+r.orders+" orders"],["References","All "+r.orders+" child keys resolve · 0 orphan orders"],
      ["Schema","Primary keys, UNIQUE email, child foreign key and total range CHECK"],["SQLite integrity","ok · foreign_key_check returned 0 rows"],
      ["Local key",label(r.keyLabel)+" · vault reference"]];
    body=<div className="pf-receipt"><div className="pf-note good"><strong>SQLite fixture verified</strong><p>The stored logical rows match the reviewed transformed sample.</p></div>
      <table className="pf-table" aria-label="Verification checks"><thead><tr><th>Check</th><th>Fresh observation</th></tr></thead>
        <tbody>{checks.map(([a,b])=><tr key={a}><th scope="row">{a}</th><td>{b}</td></tr>)}</tbody></table></div>;
  } else if (r.phase==="writing") {
    title="Writing private temporary file";sub="Only transformed rows enter the temporary SQLite database.";
    buttons=action("Cancel creation",()=>void m.refreshReceipt("cancel"));body=<div className="pf-receipt"><progress aria-label="Writing fixture"/>
      <p>Validate constraints and logical rows before publishing at the unused path.</p>
      {m.error && action("Read publication receipt",()=>void m.refreshReceipt("status"))}</div>;
  } else if (r.phase==="published" || r.phase==="unverified") {
    title=r.phase==="published"?"File published":"Publication unconfirmed";
    sub="Open the selected path read-only and compare its rows, relationships and constraints with this run.";
    buttons=action("Verify selected file",()=>void m.refreshReceipt("verify"),true);
    body=<div className="pf-receipt"><div className="pf-note warn"><strong>{r.phase==="published"?"Fresh verification pending":"File remains unverified"}</strong><p>{label(r.message)}</p><p>File · {file}</p></div>
      {r.phase==="unverified" && action("Choose another file…",m.restart)}</div>;
  } else {
    title=r.phase==="occupied"?"Destination already exists":r.phase==="cancelled"?"Cancelled before publication":"Fixture creation stopped";
    sub=label(r.message);buttons=action(r.phase==="occupied"?"Choose another file…":"Review settings",m.restart,true);
  }
  return <><header className="pf-heading"><div><h2>{title}</h2>{sub && <p>{sub}</p>}</div><div className="pf-actions">{buttons}</div></header>{body}</>;
}
function Decision({mode,m,close}:{mode:"key"|"publish";m:Model;close:()=>void}) {
  const ref=useRef<HTMLDialogElement>(null),first=useRef<HTMLButtonElement>(null),input=useRef<HTMLInputElement>(null);
  const [name,setName]=useState(""),[notice,setNotice]=useState("");
  const id=useId(),sent=useRef(false),isKey=mode==="key";
  useLayoutEffect(()=>{
    const d=ref.current!,opener=document.activeElement;d.showModal();
    if(isKey) input.current?.focus();else first.current?.focus();
    return ()=>{d.close();if(opener instanceof HTMLElement && opener.isConnected && !opener.closest("[hidden]"))opener.focus();};
  },[isKey]);
  const submit=async ()=>{
    if (sent.current || m.busy) return;
    if (isKey) {
      const value=name.trim();
      if (!value || value.length>48 || /[\p{Cc}\p{Cf}]/u.test(value)) {setNotice("Enter a key label of up to 48 characters.");return;}
      if (m.entry?.keys.some(k=>k.label===value)) {setNotice("A saved key already uses this label.");return;}
      sent.current=true;const ok=await m.addKey(value);sent.current=false;if(ok)close();
    } else {sent.current=true;close();m.create();}
  };
  return <dialog ref={ref} className="snap-dialog pf-dialog" aria-labelledby={id} onCancel={e=>{e.preventDefault();if(!sent.current)close();}}>
    <form onSubmit={e=>{e.preventDefault();void submit();}}><h2 id={id}>{isKey?"Create device key":"Create local SQLite fixture?"}</h2>
      {isKey?<><label>Key label<input ref={input} value={name} maxLength={48} onChange={e=>{setName(e.target.value);setNotice("");}}/></label>
        <p>Create a new private key in this device’s system vault. It produces a distinct set of aliases.</p>
        {(notice || m.error) && <p role="alert">{notice || m.error}</p>}</>:
        m.preview && <><p>Write the reviewed {m.preview.rows.customers.length} masked customers and {m.preview.rows.orders.length} linked orders to a new SQLite file.</p>
        <p><code>{label(m.preview.destination.name)}</code><br/>{label(m.preview.destination.folder)}</p><p>Key · {label(m.preview.key.label)} · The file is an unencrypted local database.</p></>}
      <footer><button ref={first} type="button" className="snap-button" disabled={!!m.busy} onClick={close}>Cancel</button>
        <button type="submit" className="snap-button snap-primary" disabled={!!m.busy}>{isKey?"Create key":"Create fixture"}</button></footer>
    </form></dialog>;
}

export default function PrivateFixtureWorkspace({target,active}:{target:Target;active:boolean}) {
  const m=usePrivateFixture(target,active),[dialog,setDialog]=useState<"key"|"publish"|null>(null);
  const {receipt:r,preview:p,entry}=m;
  useEffect(()=>{
    if(!active)setDialog(null);
    const hide=()=>{if(document.hidden)setDialog(null);};
    document.addEventListener("visibilitychange",hide);return ()=>document.removeEventListener("visibilitychange",hide);
  },[active]);
  const destination=r?.destinationName ?? m.file?.name, folder=r?.destinationFolder ?? m.file?.folder;
  const keyLabel=r?.keyLabel ?? m.key?.label;
  const status=m.unknown?"Unverified":r?phases[r.phase]:p?"Preview":"Setup";
  const h1=useRef<HTMLHeadingElement>(null);
  const previousStage=useRef(status);
  useLayoutEffect(()=>{
    if (active && previousStage.current!==status && !document.hidden) h1.current?.focus();
    previousStage.current=status;
  },[status,active]);
  const historyNext=m.historyPage?m.historyPage.next:entry?.historyNext;
  const earlier=entry && (m.historyPage?.receipts ?? [entry.recovery,...entry.previous]).filter((v):v is FixtureReceipt=>!!v && v.id!==r?.id && ["writing","published","unverified"].includes(v.phase));
  return <section className="snap-workspace pf-workspace" aria-label="Private customer and order fixture">
    <div className="snap-scroll"><div className="snap-surface pf-surface">
      <div className="snap-crumb"><span>{label(target.connectionName)}</span><span>/</span><span>{label(target.database)}</span></div>
      <header className="snap-title"><h1 ref={h1} tabIndex={-1}>Private customer / order fixture</h1><span className={"pf-phase "+(r?.phase==="verified"?"good":status==="Unverified" || status==="Stopped"?"warn":"")}>{status}</span></header>
      <div className="pf-flow"><div><small>Source · PostgreSQL</small><strong>{label(target.connectionName)}</strong><span>{label(target.database)} · public.customers + public.orders</span>
        <span>{entry?label(entry.sourceRole)+" · ":""}Revision {target.connectionRevision}</span></div>
        <div><small>Output · Local SQLite file</small><strong>{destination?label(destination):"Choose an unused file"}</strong>
          <span>{folder?label(folder):"Native save dialog"}</span><span>Key · {keyLabel?label(keyLabel):"Choose a local key"}</span></div></div>
      <section className="pf-board">{m.unknown ? <header className="pf-heading"><div><h2>Publication unconfirmed</h2><p>The creation request has no confirmed receipt. Read its status, or choose a new destination for a separate run.</p></div>
        <div className="pf-actions"><Button disabled={!!m.busy} run={m.restart}>Choose another file…</Button><Button disabled={!!m.busy} primary run={()=>void m.refreshReceipt("status")}>Read publication receipt</Button></div></header> : r?<Receipt r={r} m={m}/> :
        p?<Preview key={p.id} value={p} busy={!!m.busy} edit={()=>void m.edit()} publish={()=>setDialog("publish")}/>:
        <Setup m={m} deviceKey={()=>setDialog("key")}/>}
        {m.error && dialog!=="key" && <div className="pf-note warn" role="alert">{m.error}</div>}
        {m.busy && <p className="pf-busy" role="status">{m.busy}…</p>}</section>
      {earlier && (earlier.length>0 || !!historyNext || !!m.historyPage) && !p && !m.unknown && !m.file && <section className="pf-earlier"><h2>Earlier fixture receipts</h2>{earlier.map(v=>
        <button className="snap-button" key={v.id} disabled={!!m.busy} onClick={()=>m.recover(v)}>{label(v.destinationName)} · {label(v.destinationFolder)} · {phases[v.phase]}</button>)}
        {m.historyPage && <Button disabled={!!m.busy} run={()=>void m.changeHistoryPage(null)}>Recent pending receipts</Button>}
        {historyNext && <Button disabled={!!m.busy} run={()=>void m.changeHistoryPage(historyNext)}>Earlier pending receipts</Button>}</section>}
    </div></div>{dialog && active && (dialog==="key"?!p&&!r:!!p&&!m.unknown&&!r) && <Decision mode={dialog} m={m} close={()=>setDialog(null)}/>}
  </section>;
}
