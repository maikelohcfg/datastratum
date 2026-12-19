import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { EditorStartError, EditorRange } from "../../../packages/contracts/src/index";
import type {EditorKey} from "./sql-native";
import type {LocalSqlInput} from "./local-sql-native";
import { nativeMessage } from "./sql-native";

type RunSnapshot = {sessionId:string;editorId:string;available:boolean;batch:{id:string;active:boolean;cancelRequested:boolean}|null};
type RunAdapter<S> = {
  check:(value:S,initial:S)=>void;
  isAvailable:(value:S)=>boolean;
  status:(key:EditorKey)=>Promise<S>;
  preview:(key:EditorKey,input:LocalSqlInput)=>Promise<EditorRange[]>;
  run:(key:EditorKey,input:LocalSqlInput,id:string,previous:string|null,timeLimitSeconds?:number)=>Promise<S>;
  cancel:(key:EditorKey,id:string)=>Promise<S>;
  unconfirmed:string;
};
export function useLocalEditorRun<S extends RunSnapshot>(initial:S, sourceActive:boolean, adapter:RunAdapter<S>, timeLimit?:()=>number) {
  const owner = useMemo(() => ({sessionId:initial.sessionId,editorId:initial.editorId}),[initial]);
  const [snapshot,setSnapshot] = useState(initial);
  const [working,setWorking] = useState(false), [uncertain,setUncertain] = useState(false);
  const [notice,setNotice] = useState(""), [cancelPending,setCancelPending] = useState(false);
  const [statusNote,setStatusNote] = useState("");
  const [exporting,setExporting] = useState(false);
  const exportRun = useRef<{id:string;sql:string;terminal:boolean}|null>(null);
  const current = useRef(initial), mounted = useRef(true), active = useRef(sourceActive);
  const operation = useRef(false), delivery = useRef(0);
  const pending = useRef<{id:string; sql:string} | null>(null);
  const accepted = useRef<{id:string;sql:string} | null>(null);
  active.current = sourceActive;
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; delivery.current++; };
  }, []);
  useLayoutEffect(() => {
    delivery.current++;
    if (!sourceActive && pending.current) setUncertain(true);
  },[sourceActive]);
  const live = (seq:number) => mounted.current && active.current && delivery.current === seq;
  const receive = useCallback((value:S, seq:number) => {
    adapter.check(value,initial);
    if (!live(seq)) return;
    if (exportRun.current && value.batch?.id === exportRun.current.id) {
      accepted.current = exportRun.current;
    } else if (!pending.current && value.batch?.id !== current.current.batch?.id) {
      throw new Error("The native editor returned a different execution for this editor.");
    }
    if (pending.current && value.batch?.id !== pending.current.id) {
      setUncertain(true); setStatusNote(adapter.unconfirmed); return;
    }
    if (pending.current && value.batch) {
      accepted.current = {id:value.batch.id,sql:pending.current.sql}; pending.current = null;
    }
    current.current = value; setSnapshot(value); setUncertain(!!pending.current); setStatusNote("");
    if (exportRun.current?.terminal) {
      exportRun.current = null;
      setExporting(false);
    }
    if (!value.batch?.active) setCancelPending(false);
  },[adapter,initial]);
  const refresh = useCallback(async () => {
    if (!mounted.current || !active.current) return;
    const seq = ++delivery.current;
    try { receive(await adapter.status(owner),seq); }
    catch (reason) {
      if (live(seq)) {
        setUncertain(true);
        setStatusNote(nativeMessage(reason,"The query session status is unavailable."));
      }
    }
  },[adapter,receive,owner]);
  useEffect(() => {
    if (!sourceActive || working || (!snapshot.batch?.active && !uncertain && !exporting)) return;
    let stop = false, timer = 0;
    function schedule() {
      timer = window.setTimeout(async () => {
        if (!operation.current) await refresh();
        if (!stop) schedule();
      },uncertain ? 1300 : 240);
    }
    schedule();
    return () => { stop = true; clearTimeout(timer); };
  },[refresh,sourceActive,working,uncertain,exporting,snapshot.batch?.active]);
  async function start(input:LocalSqlInput, stillSelected:()=>boolean) {
    const pinned = current.current;
    if (!active.current || operation.current || exportRun.current || uncertain || pending.current || !pinned.available
      || !adapter.isAvailable(pinned) || pinned.batch?.active || !stillSelected()) return;
    operation.current = true; setWorking(true); setNotice("");
    let sent = false;
    try {
      const ranges = await adapter.preview(owner,input);
      if (!ranges.length || !mounted.current || !active.current || !stillSelected()) return;
      const previous = pinned.batch?.id ?? null;
      const requestId = crypto.randomUUID();
      pending.current = {id:requestId,sql:input.sql}; sent = true;
      const seq = ++delivery.current;
      receive(await adapter.run(owner,input,requestId,previous,timeLimit?.()),seq);
    } catch (reason) {
      if (!mounted.current || !active.current || (!sent && !stillSelected())) return;
      const failure = reason as Partial<EditorStartError> | null;
      if (sent && failure?.kind === "rejected") {
        pending.current = null; setUncertain(false);
        setNotice(nativeMessage(failure.message,"The native editor declined this run before dispatch."));
      } else if (sent) {
        setUncertain(true);
        await refresh();
      } else setNotice(nativeMessage(reason,"This SQL scope could not be confirmed."));
    } finally {
      operation.current = false;
      if (mounted.current) setWorking(false);
    }
  }
  async function cancel() {
    const batch = current.current.batch;
    if (!active.current || operation.current || cancelPending || !batch?.active || batch.cancelRequested) return;
    operation.current = true; setWorking(true); setCancelPending(true); setNotice("");
    const seq = ++delivery.current;
    try { receive(await adapter.cancel(owner,batch.id),seq); }
    catch (reason) {
      if (live(seq)) {
        setNotice(nativeMessage(reason,"The cancellation reply was lost. Check the statement’s terminal status."));
        await refresh();
      }
    } finally { operation.current = false; if (mounted.current) setWorking(false); }
  }
  function startExport(id:string,sql:string) {
    if (!mounted.current) return;
    exportRun.current = {id,sql,terminal:false};
    setExporting(true);
    void refresh();
  }
  async function settleExport(id:string) {
    if (exportRun.current?.id !== id) return;
    exportRun.current.terminal = true;
    await refresh();
  }
  return {owner,snapshot,working,uncertain,exporting,notice:statusNote || notice,refresh,start,cancel,cancelPending,startExport,settleExport,
    submitted:accepted.current?.id === snapshot.batch?.id ? accepted.current?.sql : undefined};
}
