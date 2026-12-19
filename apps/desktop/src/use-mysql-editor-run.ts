import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { EditorStartError, MysqlEditorSnapshot } from "../../../packages/contracts/src/index";
import { checkedMysqlEditor, mysqlEditor, type MysqlSqlInput } from "./mysql-sql-native";
import { nativeMessage } from "./sql-native";

export function useMysqlEditorRun(initial:MysqlEditorSnapshot, sourceActive:boolean, timeLimit?:()=>number) {
  const owner = useMemo(() => ({source:initial.source,editorId:initial.editorId}),[initial]);
  const [snapshot,setSnapshot] = useState(initial);
  const [working,setWorking] = useState(false), [uncertain,setUncertain] = useState(false);
  const [notice,setNotice] = useState(""), [cancelPending,setCancelPending] = useState(false);
  const [statusNote,setStatusNote] = useState("");
  const [exportStarting,setExportStarting] = useState(false);
  const current = useRef(initial), mounted = useRef(true), active = useRef(sourceActive);
  const operation = useRef(false), delivery = useRef(0);
  const pending = useRef<{previous:string | null; sql:string} | null>(null);
  const accepted = useRef<{id:string;sql:string} | null>(null);
  const exporting = useRef<{id:string;sql:string} | null>(null);
  active.current = sourceActive;
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; delivery.current++; };
  }, []);
  const live = (seq:number) => mounted.current && active.current && delivery.current === seq;
  const receive = useCallback((value:MysqlEditorSnapshot, seq:number) => {
    checkedMysqlEditor(value,owner.source,owner.editorId);
    if (!live(seq)) return;
    if (pending.current && value.batch && value.batch.id !== pending.current.previous) {
      accepted.current = {id:value.batch.id,sql:pending.current.sql}; pending.current = null;
    }
    if (exporting.current && value.batch?.id === exporting.current.id) {
      accepted.current = exporting.current; exporting.current = null; setExportStarting(false);
    }
    current.current = value; setSnapshot(value); setUncertain(!!pending.current); setStatusNote("");
    if (!value.batch?.active) setCancelPending(false);
  },[owner]);
  const refresh = useCallback(async () => {
    if (!mounted.current || !active.current) return;
    const seq = ++delivery.current;
    try { receive(await mysqlEditor.status(owner),seq); }
    catch (reason) {
      if (live(seq)) {
        setUncertain(true);
        setStatusNote(nativeMessage(reason,"The query session status is unavailable."));
      }
    }
  },[receive,owner]);
  useEffect(() => {
    if (!sourceActive || working || (!snapshot.batch?.active && !uncertain && !exportStarting)) return;
    let stop = false, timer = 0;
    function schedule() {
      timer = window.setTimeout(async () => {
        if (!operation.current) await refresh();
        if (!stop) schedule();
      },uncertain ? 1300 : 240);
    }
    schedule();
    return () => { stop = true; clearTimeout(timer); };
  },[refresh,sourceActive,working,uncertain,snapshot.batch?.active,exportStarting]);
  const acceptExport=useCallback((id:string,sql:string) => {
    if (!mounted.current || !active.current) return;
    exporting.current={id,sql}; setExportStarting(true);
    void refresh();
  },[refresh]);
  const settleExport=useCallback(async (id:string) => {
    await refresh();
    if (mounted.current && exporting.current?.id===id) {
      exporting.current=null; setExportStarting(false);
    }
  },[refresh]);
  async function start(input:MysqlSqlInput, stillSelected:()=>boolean) {
    const pinned = current.current;
    if (!active.current || operation.current || uncertain || pending.current || exporting.current || !pinned.available || pinned.sqlMode === null
      || pinned.transaction === "unknown" || pinned.batch?.active || !stillSelected()) return;
    operation.current = true; setWorking(true); setNotice("");
    let sent = false;
    try {
      const ranges = await mysqlEditor.preview(owner,input);
      if (!ranges.length || !mounted.current || !active.current || !stillSelected()) return;
      const previous = pinned.batch?.id ?? null;
      pending.current = {previous,sql:input.sql}; sent = true;
      const seq = ++delivery.current;
      receive(await mysqlEditor.run(owner,input,previous,timeLimit?.()),seq);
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
    try { receive(await mysqlEditor.cancel(owner,batch.id),seq); }
    catch (reason) {
      if (live(seq)) {
        setNotice(nativeMessage(reason,"The cancellation reply was lost. Check the statement’s terminal status."));
        await refresh();
      }
    } finally { operation.current = false; if (mounted.current) setWorking(false); }
  }
  return {owner,snapshot,working,uncertain,notice:statusNote || notice,refresh,start,cancel,cancelPending,exportStarting,acceptExport,settleExport,
    submitted:accepted.current?.id === snapshot.batch?.id ? accepted.current?.sql : undefined};
}
