import {invoke} from "@tauri-apps/api/core";
import type {
  FixtureDestination, FixtureEntry, FixtureHistoryPage, FixtureKeyPage, FixtureKey, FixturePreset, FixturePreview, FixtureReceipt
} from "../../../packages/contracts/src/index";
import type {Target} from "./native";
import {hostIdentity} from "./profile-host";

export const limits = {small:[3,6], standard:[6,12]} as const;
function requireMatch(ok:boolean): asserts ok {
  if (!ok) throw new Error("The native reply does not match this fixture. Reopen the fixture from the selected database.");
}
const text = (v:unknown, n=1024): v is string => typeof v==="string" && v.length>0 && v.length<=n;
const count = (v:number, max:number) => Number.isInteger(v) && v>=0 && v<=max;
const keyValid = (k:FixtureKey) => !!k && text(k.id,100) && text(k.label,192);
const fileValid = (f:FixtureDestination) => !!f && text(f.id,100) && text(f.name) && text(f.folder,32768);

export async function openFixture(t:Target) {
  const e=await invoke<FixtureEntry>("private_fixture_open",{sessionId:t.sessionId});
  const s=e.source;
  requireMatch(!!s && !s.environmentLaunched && s.sessionId===t.sessionId && s.connectionId===t.connectionId &&
    s.connectionRevision===t.connectionRevision && s.database===t.database && hostIdentity(s.host)===hostIdentity(t.host) &&
    s.port===t.port && s.connectionName===t.connectionName && text(e.sourceRole) &&
    typeof e.deviceKeysAvailable==="boolean" && Array.isArray(e.keys) && e.keys.length<=64 && e.keys.every(keyValid) &&
    new Set(e.keys.map(k=>k.id)).size===e.keys.length);
  if (e.recovery) checkReceipt(e.recovery,e.recovery.id);
  requireMatch(Array.isArray(e.previous) && e.previous.length<=32 &&
    (e.keysNext===null || text(e.keysNext,100)) && (e.historyNext===null || text(e.historyNext,100)));
  e.previous.forEach(r=>checkReceipt(r,r.id));
  return e;
}
export async function readKeyPage(sessionId:string,before:string|null) {
  const page=await invoke<FixtureKeyPage>("private_fixture_keys",{sessionId,before});
  requireMatch(Array.isArray(page.keys) && page.keys.length<=64 && page.keys.every(keyValid) &&
    new Set(page.keys.map(k=>k.id)).size===page.keys.length &&
    (page.next===null || (text(page.next,100) && page.next!==before && page.next===page.keys.at(-1)?.id)));
  return page;
}
export async function readHistoryPage(sessionId:string,before:string|null) {
  const page=await invoke<FixtureHistoryPage>("private_fixture_history",{sessionId,before});
  requireMatch(Array.isArray(page.receipts) && page.receipts.length<=32 &&
    new Set(page.receipts.map(r=>r.id)).size===page.receipts.length &&
    (page.next===null || (text(page.next,100) && page.next!==before && page.next===page.receipts.at(-1)?.id)));
  for (const receipt of page.receipts) {
    checkReceipt(receipt,receipt.id);
    requireMatch(["writing","published","unverified"].includes(receipt.phase));
  }
  return page;
}
export async function createKey(sessionId:string,label:string) {
  const k=await invoke<FixtureKey>("private_fixture_key",{sessionId,label});
  requireMatch(keyValid(k) && k.label===label);
  return k;
}
export async function chooseDestination(sessionId:string) {
  const f=await invoke<FixtureDestination|null>("private_fixture_choose",{sessionId});
  requireMatch(f===null || fileValid(f));
  return f;
}
export async function readPreview(sessionId:string,key:FixtureKey,destination:FixtureDestination,preset:FixturePreset) {
  const p=await invoke<FixturePreview>("private_fixture_preview",{sessionId,keyId:key.id,destinationId:destination.id,preset});
  requireMatch(text(p.id,100) && p.key.id===key.id && p.key.label===key.label && p.destination.id===destination.id &&
    p.destination.name===destination.name && p.destination.folder===destination.folder && p.preset===preset);
  const {customers,orders,moreCustomers,moreOrders}=p.rows;
  const [pMax,cMax]=limits[preset];
  const token=(s:string)=>typeof s==="string" && /^[0-9a-f]{64}$/.test(s);
  requireMatch(Array.isArray(customers) && customers.length<=pMax && Array.isArray(orders) && orders.length<=cMax &&
    typeof moreCustomers==="boolean" && typeof moreOrders==="boolean");
  const parents=new Set(customers.map(c=>c.reference));
  requireMatch(parents.size===customers.length && customers.every(c=>token(c.reference) &&
    c.displayName==="Customer "+c.reference.slice(0,8) && c.email===c.reference+"@example.invalid"));
  requireMatch(new Set(orders.map(o=>o.reference)).size===orders.length && orders.every(o=>
    token(o.reference) && parents.has(o.customerReference) && /^2024-\d\d-\d\d$/.test(o.orderDate) &&
    count(o.totalCents,250000) && o.totalCents>=100));
  return p;
}
type ExpectedReceipt = Pick<FixtureReceipt,"keyLabel"|"destinationName"|"destinationFolder"|"customers"|"orders">;
export function expectedReceipt(p:FixturePreview):ExpectedReceipt {
  return {keyLabel:p.key.label,destinationName:p.destination.name,destinationFolder:p.destination.folder,
    customers:p.rows.customers.length,orders:p.rows.orders.length};
}
function checkReceipt(r:FixtureReceipt,id:string,expected?:ExpectedReceipt) {
  requireMatch(text(id,100) && r.id===id && ["writing","published","unverified","verified","cancelled","occupied","failed"].includes(r.phase) &&
    text(r.destinationName) && text(r.destinationFolder,32768) && text(r.keyLabel,192) && count(r.customers,6) && count(r.orders,12));
  if (expected) requireMatch(r.keyLabel===expected.keyLabel && r.destinationName===expected.destinationName &&
    r.destinationFolder===expected.destinationFolder && r.customers===expected.customers && r.orders===expected.orders);
  return r;
}
export async function readReceipt(action:"create"|"status"|"cancel"|"verify",sessionId:string,id:string,expected:ExpectedReceipt) {
  const address=action==="create"?{previewId:id}:{runId:id};
  const r=await invoke<FixtureReceipt>("private_fixture_"+action,{sessionId,...address});
  return checkReceipt(r,id,expected);
}
export const release = (sessionId:string,destinationId:string) => invoke<void>("private_fixture_release",{sessionId,destinationId});
export const discard = (sessionId:string,previewId:string) => invoke<void>("private_fixture_discard",{sessionId,previewId});
export function issue(e:unknown) {
  return typeof e==="string" && e.length<=1500 ? e : e instanceof Error && e.message.startsWith("The native reply")
    ? e.message : "The native fixture operation could not be confirmed.";
}
