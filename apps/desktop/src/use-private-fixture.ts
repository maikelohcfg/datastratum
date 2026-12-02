import {useCallback,useEffect,useLayoutEffect,useRef,useState} from "react";
import type {FixtureDestination,FixtureEntry,FixtureHistoryPage,FixtureKeyPage,FixtureKey,FixturePreset,FixturePreview,FixtureReceipt} from "../../../packages/contracts/src/index";
import type {Target} from "./native";
import {chooseDestination,createKey,discard,expectedReceipt,issue,openFixture,readHistoryPage,readKeyPage,readPreview,readReceipt,release} from "./private-fixture-native";

export function usePrivateFixture(target:Target,active:boolean) {
  const session=target.sessionId;
  const [entry,setEntry]=useState<FixtureEntry|null>(null);
  const [keyId,setKeyId]=useState("");
  const [keyPage,setKeyPage]=useState<FixtureKeyPage|null>(null);
  const [historyPage,setHistoryPage]=useState<FixtureHistoryPage|null>(null);
  const [preset,setPreset]=useState<FixturePreset>("standard");
  const [file,setFile]=useState<FixtureDestination|null>(null);
  const [preview,setPreview]=useState<FixturePreview|null>(null);
  const [receipt,setReceipt]=useState<FixtureReceipt|null>(null);
  const [unknown,setUnknown]=useState(false);
  const [busy,setBusy]=useState("");
  const [error,setError]=useState("");
  const ticket=useRef(0), locked=useRef(false), alive=useRef(false), visible=useRef(active);
  const heldFile=useRef<FixtureDestination|null>(null);
  const currentTarget=useRef(target); currentTarget.current=target;
  useLayoutEffect(()=>{visible.current=active;},[active]);
  useLayoutEffect(()=>{
    alive.current=true;
    return ()=>{
      alive.current=false;ticket.current++;locked.current=false;
      const f=heldFile.current; heldFile.current=null;
      if (f) void release(session,f.id).catch(()=>{});
    };
  },[session]);
  const run=useCallback(async <T,>(label:string,send:()=>Promise<T>,accept:(v:T)=>void,abandoned?:(v:T)=>void)=>{
    if (!alive.current || locked.current) return false;
    const n=++ticket.current; locked.current=true;setBusy(label);setError("");
    try {
      const value=await send();
      if (!alive.current || n!==ticket.current) { abandoned?.(value); return false; }
      accept(value);return true;
    } catch (e) {
      if (alive.current && n===ticket.current) setError(issue(e));
      return false;
    } finally {
      if (alive.current && n===ticket.current) { locked.current=false;setBusy(""); }
    }
  },[]);
  const load=useCallback(()=>run("Reading fixture settings",()=>openFixture(currentTarget.current),e=>{
    setEntry(e);setReceipt(e.recovery);setUnknown(false);setKeyPage(null);setHistoryPage(null);
    setKeyId(selected=>e.keys.some(k=>k.id===selected)?selected:"");
  }),[run]);
  useEffect(()=>{void load();},[load]);
  function retain(f:FixtureDestination|null) {
    const old=heldFile.current;heldFile.current=f;setFile(f);
    if (old && old.id!==f?.id) void release(session,old.id).catch(()=>{});
  }
  const shownKeys=keyPage?.keys ?? entry?.keys ?? [];
  const key=shownKeys.find(k=>k.id===keyId) ?? null;
  const changeKeyPage=(before:string|null)=>run("Reading saved keys",()=>readKeyPage(session,before),page=>{
    setKeyPage(page);setKeyId(id=>page.keys.some(k=>k.id===id)?id:"");
  });
  const changeHistoryPage=(before:string|null)=>run("Reading earlier receipts",()=>readHistoryPage(session,before),setHistoryPage);
  const addKey=(label:string)=>run("Creating device key",()=>createKey(session,label),k=>{
    setKeyPage(null);
    setEntry(e=>{
      if (!e) return e;
      const all=[k,...e.keys.filter(existing=>existing.id!==k.id)];
      const keys=all.slice(0,64);
      return {...e,keys,keysNext:all.length>64?keys[63].id:e.keysNext};
    });
    setKeyId(k.id);
  });
  const choose=()=>run("Choosing destination",()=>chooseDestination(session),f=>{
    if (f) retain(f);
  },f=>{if (f) void release(session,f.id).catch(()=>{});});
  const prepare=()=>key && file && run("Reading transformed rows",()=>readPreview(session,key,file,preset),v=>setPreview(v),
    v=>{void discard(session,v.id).catch(()=>{});});
  const edit=()=>preview && run("Releasing preview",()=>discard(session,preview.id),()=>setPreview(null));
  const remember=(r:FixtureReceipt)=>{
    setReceipt(r);setUnknown(false);setPreview(null);
    setEntry(e=>e && {...e,recovery:r,previous:[...(e.recovery && e.recovery.id!==r.id?[e.recovery]:[]),...e.previous]
      .filter((v,i,all)=>v.id!==r.id && ["writing","published","unverified"].includes(v.phase) && all.findIndex(x=>x.id===v.id)===i)});
  };
  function recover(r:FixtureReceipt) {
    if (locked.current || preview || unknown) return;
    retain(null);setError("");
    void run("Reading publication receipt",()=>readReceipt("status",session,r.id,r),remember);
  }
  const create=()=>{
    if (locked.current || !preview || receipt || unknown || !visible.current) return;
    const p=preview;
    void run("Creating SQLite fixture",async ()=>{
      const expected=expectedReceipt(p);
      try {return await readReceipt("create",session,p.id,expected);}
      catch (original) {
        try {return await readReceipt("status",session,p.id,expected);}
        catch {throw original;}
      }
    },remember).then(ok=>{if (!ok && alive.current) setUnknown(true);});
  };
  const refreshReceipt=useCallback((action:"status"|"cancel"|"verify")=>{
    const id=receipt?.id ?? preview?.id;
    const expected=receipt ?? (preview && expectedReceipt(preview));
    if (!id || !expected) return;
    return run(action==="verify"?"Verifying selected file":action==="cancel"?"Requesting cancellation":"Reading publication receipt",
      ()=>readReceipt(action,session,id,expected),remember);
  },[preview,receipt,run,session]);
  useEffect(()=>{
    if (!active || receipt?.phase!=="writing" || busy || error) return;
    const timer=setTimeout(()=>void refreshReceipt("status"),300);
    return ()=>clearTimeout(timer);
  },[active,receipt,busy,error,refreshReceipt]);
  function restart() {
    if (locked.current) return;
    retain(null);setPreview(null);setReceipt(null);setError("");setUnknown(false);
  }
  return {entry,keyPage,shownKeys,changeKeyPage,historyPage,changeHistoryPage,key,keyId,preset,file,preview,receipt,unknown,busy,error,load,create,edit,addKey,choose,prepare,refreshReceipt,restart,recover,
    selectKey:(k:FixtureKey|null)=>{setKeyId(k?.id ?? "");setError("");},
    selectPreset:(p:FixturePreset)=>{setPreset(p);setError("");}};
}
