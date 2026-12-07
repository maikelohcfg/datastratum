import { invoke } from "./native";
import { useLayoutEffect, useRef, useState } from "react";
import type { KeyBrowserError, KeyGridQuery, KeyHashPage, KeyHashRead, KeyHashSource } from "../../../packages/contracts/src/index";
import { boundedBytes, sameBytes } from "./key-bytes";
import { keyFault, sameKeySource, type KeyRead } from "./key-read";
import type { Target } from "./native";

type Entry = {target:Target; key:number[]};
type Detail = {index:number; reading:boolean; receipt?:KeyHashRead; error?:KeyBrowserError};
type Phase = "opening" | "ready" | "scan" | "page" | "error";
export type HashView = {entry:Entry; source?:KeyHashSource; phase:Phase; generation:number; batch:number; ended:boolean;
  page?:KeyHashPage; detail?:Detail; error?:KeyBrowserError; earlier?:boolean; reopening?:boolean; reopenError?:string; query?:KeyGridQuery};
const sameSession = (a:Target,b:Target) => a.sessionId === b.sessionId && sameKeySource(a,b);
const malformed = (message:string):KeyBrowserError => ({kind:"read",code:null,message});
function validSource(source:KeyHashSource, target:Target, key:number[]) {
  return typeof source?.hashId === "string" && !!source.hashId && !!source.target && sameSession(source.target,target)
    && source.target.engine === target.engine && source.target.environment === target.environment && source.target.connectionName === target.connectionName
    && boundedBytes(source.key) && sameBytes(source.key,key) && typeof source.verifiedTls === "boolean" && typeof source.dedicatedReads === "boolean";
}
function validPage(p:KeyHashPage, source:KeyHashSource, generation:number, batch:number, previous?:KeyHashPage) {
  if (!p || p.sessionId !== source.target.sessionId || p.hashId !== source.hashId || p.generation !== generation || p.batch !== batch
    || typeof p.pageId !== "string" || !p.pageId || p.pageId === previous?.pageId || !Array.isArray(p.fields) || p.fields.length > 256
    || typeof p.sessionEnded !== "boolean" || !["more","complete","entry_limit","byte_limit","key_limit"].includes(p.end)) return false;
  let total=0;
  return p.fields.every(f => boundedBytes(f) && (total += f.length) <= 131072);
}
function validValue(r:KeyHashRead, p:KeyHashPage, index:number) {
  if (!r || r.sessionId !== p.sessionId || r.hashId !== p.hashId || r.pageId !== p.pageId || r.index !== index || typeof r.sessionEnded !== "boolean") return false;
  const v=r.value;
  return v?.kind === "nil" || v?.kind === "bytes" && boundedBytes(v.bytes) || v?.kind === "oversize"
    && typeof v.length === "string" && /^[1-9]\d{0,19}$/.test(v.length) && BigInt(v.length) > 4096n;
}
export function useHashRead(target:Target, keys:KeyRead) {
  const [state,setState]=useState<HashView | null>(null);
  const latest=useRef(state), live=useRef(target), attached=useRef(true);
  const scanTicket=useRef<object | null>(null), readTicket=useRef<object | null>(null);
  live.current=target;
  function publish(next:HashView) { latest.current=next; if (attached.current) setState(next); }
  useLayoutEffect(() => {
    attached.current=true;
    return () => { attached.current=false; scanTicket.current=null; readTicket.current=null; };
  }, []);
  useLayoutEffect(() => {
    const s=latest.current;
    if (!s || s.ended || s.reopening || !keys.ended && sameSession(s.entry.target,target)) return;
    scanTicket.current=null; readTicket.current=null;
    publish({...s,ended:true,detail:s.detail && {...s.detail,reading:false}});
  }, [keys.ended,target]);
  const active = (s:HashView, ticket:object, reading=false) => attached.current && (reading ? readTicket : scanTicket).current === ticket
    && sameSession(s.entry.target,live.current);
  function stopIfEnded(ended:boolean,code:string | null=null) {
    if (ended) keys.endSession(code);
  }
  async function scan(next:boolean, explicit?:HashView, query?:KeyGridQuery) {
    const s=explicit ?? latest.current, source=s?.source;
    if (!s || !source || s.ended || s.reopening || scanTicket.current || !sameSession(source.target,live.current) || next && s.page?.end !== "more") return;
    const previous=next ? s.page : undefined, generation=next ? s.generation : s.generation+1, batch=previous ? previous.batch+1 : 1;
    if (generation > 0xffffffff) { publish({...s,phase:"error",page:undefined,detail:undefined,error:malformed("Reopen this hash from a fresh key inspection.")}); return; }
    const ticket={}; scanTicket.current=ticket; readTicket.current=null;
    const pending:HashView={...s,phase:"scan",page:undefined,detail:undefined,error:undefined,earlier:false,generation,batch,query:query ?? s.query};
    publish(pending);
    try {
      const args={sessionId:source.target.sessionId,hashId:source.hashId,generation};
      const configured = pending.query?.pattern != null || pending.query?.exact != null;
      const p=previous ? await invoke<KeyHashPage>("key_hash_next",{...args,pageId:previous.pageId})
        : await invoke<KeyHashPage>("key_hash_start", configured ? {...args,query:pending.query} : args);
      if (!active(pending,ticket)) return;
      if (!validPage(p,source,generation,batch,previous)) throw malformed("The field batch does not match this hash and session.");
      publish({...pending,phase:"page",page:p,ended:p.sessionEnded}); stopIfEnded(p.sessionEnded);
    } catch (reason) {
      if (active(pending,ticket)) {
        const error=keyFault(reason), ended=error.kind === "session_ended";
        publish({...pending,phase:"error",error,ended}); stopIfEnded(ended,error.code);
      }
    } finally { if (scanTicket.current === ticket) scanTicket.current=null; }
  }
  async function open(captureId:string,key:number[]) {
    if (keys.ended || !captureId || !sameSession(keys.owner,live.current)) return;
    const previous=latest.current;
    if (previous?.source && !previous.ended && sameSession(previous.source.target,target) && sameBytes(previous.source.key,key)) return;
    const entry={target,key}, s:HashView={entry,phase:"opening",generation:0,batch:0,ended:false};
    const ticket={}; scanTicket.current=ticket; readTicket.current=null; publish(s);
    try {
      const source=await invoke<KeyHashSource>("key_hash_open",{sessionId:target.sessionId,captureId});
      if (!active(s,ticket)) return;
      if (!validSource(source,target,key)) throw malformed("The native hash source does not match the selected key.");
      scanTicket.current=null;
      await scan(false,{...s,source});
    } catch (reason) {
      if (active(s,ticket)) {
        const error=keyFault(reason), ended=error.kind === "session_ended";
        publish({...s,phase:"error",error,ended}); stopIfEnded(ended,error.code);
      }
    } finally { if (scanTicket.current === ticket) scanTicket.current=null; }
  }
  async function inspect(index:number) {
    const s=latest.current, p=s?.page, source=s?.source;
    if (!s || !p || !source || s.ended || s.reopening || scanTicket.current || !sameSession(source.target,live.current)
      || !Number.isInteger(index) || index < 0 || index >= p.fields.length) return;
    const ticket={}; readTicket.current=ticket;
    publish({...s,detail:{index,reading:true}});
    try {
      const r=await invoke<KeyHashRead>("key_hash_read",{sessionId:p.sessionId,hashId:p.hashId,pageId:p.pageId,index});
      if (!active(s,ticket,true)) return;
      if (!validValue(r,p,index)) throw malformed("The value does not match this field occurrence and hash source.");
      publish({...s,detail:{index,reading:false,receipt:r},ended:r.sessionEnded}); stopIfEnded(r.sessionEnded);
    } catch (reason) {
      if (active(s,ticket,true)) {
        const error=keyFault(reason), ended=error.kind === "session_ended";
        publish({...s,earlier:s.earlier || error.code === "WRONGTYPE",ended,detail:{index,reading:false,error}});
        stopIfEnded(ended,error.code);
      }
    } finally { if (readTicket.current === ticket) readTicket.current=null; }
  }
  async function reopen() {
    const s=latest.current, old=s?.source;
    if (!s?.ended || s.reopening || !old || !sameKeySource(old.target,target)) return;
    const ticket={}; scanTicket.current=ticket; readTicket.current=null; publish({...s,reopening:true,reopenError:undefined});
    try {
      const route=keys.ended ? await keys.reopen() : target;
      if (!route || route.sessionId === old.target.sessionId || !sameKeySource(route,old.target)) throw malformed("A new session for the pinned hash is required.");
      if (!attached.current || scanTicket.current !== ticket) return;
      const source=await invoke<KeyHashSource>("key_hash_resume",{sessionId:route.sessionId,hashId:old.hashId});
      if (!attached.current || scanTicket.current !== ticket) return;
      if (!validSource(source,route,old.key) || source.hashId === old.hashId || !sameKeySource(route,live.current)
        || live.current.sessionId !== old.target.sessionId && live.current.sessionId !== route.sessionId) throw malformed("The new session could not confirm the pinned hash.");
      publish({entry:{target:source.target,key:source.key},source,phase:"ready",generation:0,batch:0,ended:false});
      return true;
    } catch (reason) {
      if (attached.current && scanTicket.current === ticket) publish({...s,reopening:false,reopenError:keyFault(reason).message});
    } finally { if (scanTicket.current === ticket) scanTicket.current=null; }
  }
  function mutationEnded(code: string | null) {
    const s = latest.current;
    if (s && !s.ended) publish({ ...s, ended: true });
    stopIfEnded(true, code);
  }
  return {state,open,scan,inspect,reopen,mutationEnded};
}
export type HashRead = ReturnType<typeof useHashRead>;
