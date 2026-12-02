import {useId,useLayoutEffect,useRef,useState} from "react";
import type {FixturePreview} from "../../../packages/contracts/src/index";
import {Button} from "./backup-panels";

const tabs=["Customers","Orders","Rules"] as const;
type Tab=typeof tabs[number];
const short=(s:string)=>s.slice(0,8)+"…"+s.slice(-4);
function Rules() {
  const rules=[
    ["customers.id","customer_ref","Private keyed customer token used by each matching order."],
    ["orders.id","order_ref","Independent order token, including when an order and a customer share a numeric ID."],
    ["orders.customer_id","customer_ref","Same token as the selected parent."],
    ["Generated customer fields","display_name, email","Customer label from the token prefix and a unique full-token address at example.invalid."],
    ["Generated order fields","placed_on, total_cents","Generated dates in 2024 and integer amounts from 100 to 250,000 cents."]
  ];
  return <><table className="pf-table" aria-label="Transformation rules"><thead><tr><th>Input</th><th>Fixture field</th><th>Rule</th></tr></thead>
    <tbody>{rules.map(([input,field,rule])=><tr key={input}><td>{input}</td><td><code>{field}</code></td><td>{rule}</td></tr>)}</tbody></table>
    <div className="pf-note"><strong>Excluded from the file</strong><p>Original IDs, names, email, phone, notes, credit limits, customer join times, order status, placement times, totals and row versions.</p></div></>;
}
export default function Preview({value,busy,edit,publish}:{value:FixturePreview;busy:boolean;edit:()=>void;publish:()=>void}) {
  const [tab,setTab]=useState<Tab>("Customers"),[index,setIndex]=useState(0);
  const [focus,setFocus]=useState(0);
  const inspector=useRef<HTMLHeadingElement>(null),base=useId();
  useLayoutEffect(()=>{if (focus) inspector.current?.focus();},[focus]);
  const {customers,orders,moreCustomers,moreOrders}=value.rows;
  const customer=tab==="Customers"?customers[index]:null,order=tab==="Orders"?orders[index]:null;
  const selected=customer ?? order, rows=tab==="Customers"?customers:orders;
  const offset=Math.floor(index/3)*3;
  function inspect(i:number) {setIndex(i);setFocus(n=>n+1);}
  function change(t:Tab) {setTab(t);setIndex(0);document.getElementById(base+t)?.focus();}
  const omitted=[moreCustomers?"customers":"",moreOrders?"orders for these customers":""].filter(Boolean).join(" and ");
  return <>
    <header className="pf-heading"><div><h2>Transformed preview</h2><p>These are the rows selected for the new file.</p></div>
      <div className="pf-actions"><Button disabled={busy} run={edit}>Change settings</Button><Button disabled={busy} primary run={publish}>Create SQLite file…</Button></div></header>
    <div className="pf-tabbar"><div role="tablist" aria-label="Preview sections">{tabs.map((t,i)=><button id={base+t} role="tab" aria-controls={base+"panel"}
      aria-selected={t===tab} tabIndex={t===tab?0:-1} key={t} onClick={()=>change(t)} onKeyDown={e=>{
        const n=e.key==="ArrowRight"?(i+1)%3:e.key==="ArrowLeft"?(i+2)%3:e.key==="Home"?0:e.key==="End"?2:-1;
        if (n>=0) {e.preventDefault();e.stopPropagation();change(tabs[n]);}
      }}>{t}{t==="Customers"?" · "+customers.length:t==="Orders"?" · "+orders.length:""}</button>)}</div><small>Private transformations · v1</small></div>
    <div role="tabpanel" id={base+"panel"} aria-labelledby={base+tab}>{tab==="Rules"?<Rules/>:
      <div className="pf-grid"><div>
        <table className="pf-table" aria-label={tab+" sample"}><thead><tr>{(tab==="Customers"?["Customer ref","Generated name","Generated email"]:["Order ref","Customer ref","Generated date","Total cents"]).map(h=><th key={h}>{h}</th>)}</tr></thead>
          <tbody>{rows.slice(offset,offset+3).map((r,i)=><tr key={r.reference} aria-current={i+offset===index}>
            <td><button className="pf-link" aria-label={"Inspect "+(tab==="Customers"?"customer ":"order ")+r.reference} onClick={()=>inspect(i+offset)}>{short(r.reference)}</button></td>
            {"displayName" in r?<><td><code>{r.displayName}</code></td><td><code>{short(r.reference)}@example.invalid</code></td></>:
              <><td><code>{short(r.customerReference)}</code></td><td><code>{r.orderDate}</code></td><td><code>{r.totalCents}</code></td></>}
          </tr>)}</tbody></table>
        {!rows.length && <p className="pf-empty">No visible {tab.toLowerCase()} in this sample.</p>}
        <div className="pf-pager"><button disabled={!offset} onClick={()=>inspect(offset-3)}>Previous</button>
          <span>{rows.length ? (offset+1)+"–"+Math.min(rows.length,offset+3)+" of "+rows.length : "0 rows"}</span>
          <button disabled={offset+3>=rows.length} onClick={()=>inspect(offset+3)}>Next</button></div></div>
        <aside className="pf-inspector" aria-label="Transformed row"><small>Transformed row</small><h3 ref={inspector} tabIndex={-1}>{selected?short(selected.reference):"Select a row"}</h3>
          {selected && <><dl>{customer?<><dt>Display name</dt><dd>{customer.displayName}</dd><dt>Generated email</dt><dd><code>{customer.email}</code></dd></>:
            order && <><dt>Customer ref</dt><dd><button className="pf-link" aria-label={"Inspect parent customer "+order.customerReference} onClick={()=>{
              const parent=customers.findIndex(c=>c.reference===order.customerReference);if(parent>=0){setTab("Customers");inspect(parent);}
            }}>{short(order.customerReference)}</button></dd><dt>Generated date</dt><dd>{order.orderDate}</dd><dt>Total cents</dt><dd>{order.totalCents}</dd></>}</dl>
            <details key={selected.reference}><summary>Full pseudonym</summary><code>{selected.reference}</code></details></>}</aside></div>}</div>
    <div className="pf-foot"><span>{omitted ? "Bounded sample · further "+omitted+" omitted" : "All visible rows within the selected sample"}</span><span>Tokens shortened in grid</span></div>
    <div className="pf-note"><strong>Pseudonymized sample</strong><p>The file retains relationship patterns. Anyone with two copies made with the same key can link matching tokens.</p></div>
  </>;
}
