import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { EditorStartError, SqliteEditorSnapshot } from "../../../packages/contracts/src/index";
import { checkSqliteEditor, sqliteEditor, type SqliteInput } from "./sqlite-editor-native";
import { nativeMessage } from "./sql-native";

export function useSqliteEditorRun(initial:SqliteEditorSnapshot, sourceActive:boolean) {
  const owner = useMemo(() => ({sessionId:initial.sessionId,editorId:initial.editorId}),[initial]);
  const [snapshot,setSnapshot] = useState(initial);
  const [working,setWorking] = useState(false), [uncertain,setUncertain] = useState(false);
  const [notice,setNotice] = useState(""), [cancelPending,setCancelPending] = useState(false);
  const [statusNote,setStatusNote] = useState("");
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
  const receive = useCallback((value:SqliteEditorSnapshot, seq:number) => {
    checkSqliteEditor(value,initial.sessionId,initial.requestId,initial.access,owner.editorId);
    if (!live(seq)) return;
    if (!pending.current && value.batch?.id !== current.current.batch?.id) {
      throw new Error("SQLite returned a different execution for this editor.");
    }
    if (pending.current && value.batch?.id !== pending.current.id) {
      setUncertain(true); setStatusNote("SQLite has not confirmed this run. Verify the expected outcome from a fresh query."); return;
    }
    if (pending.current && value.batch) {
      accepted.current = {id:value.batch.id,sql:pending.current.sql}; pending.current = null;
    }
    current.current = value; setSnapshot(value); setUncertain(!!pending.current); setStatusNote("");
    if (!value.batch?.active) setCancelPending(false);
  },[owner,initial]);
  const refresh = useCallback(async () => {
    if (!mounted.current || !active.current) return;
    const seq = ++delivery.current;
    try { receive(await sqliteEditor.status(owner),seq); }
    catch (reason) {
      if (live(seq)) {
        setUncertain(true);
        setStatusNote(nativeMessage(reason,"The query session status is unavailable."));
      }
    }
  },[receive,owner]);
  useEffect(() => {
    if (!sourceActive || working || (!snapshot.batch?.active && !uncertain)) return;
    let stop = false, timer = 0;
    function schedule() {
      timer = window.setTimeout(async () => {
        if (!operation.current) await refresh();
        if (!stop) schedule();
      },uncertain ? 1300 : 240);
    }
    schedule();
    return () => { stop = true; clearTimeout(timer); };
  },[refresh,sourceActive,working,uncertain,snapshot.batch?.active]);
  async function start(input:SqliteInput, stillSelected:()=>boolean) {
    const pinned = current.current;
    if (!active.current || operation.current || uncertain || pending.current || !pinned.available
      || pinned.transaction === "unknown" || pinned.batch?.active || !stillSelected()) return;
    operation.current = true; setWorking(true); setNotice("");
    let sent = false;
    try {
      const ranges = await sqliteEditor.preview(owner,input);
      if (!ranges.length || !mounted.current || !active.current || !stillSelected()) return;
      const previous = pinned.batch?.id ?? null;
      const requestId = crypto.randomUUID();
      pending.current = {id:requestId,sql:input.sql}; sent = true;
      const seq = ++delivery.current;
      receive(await sqliteEditor.run(owner,input,requestId,previous),seq);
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
    try { receive(await sqliteEditor.cancel(owner,batch.id),seq); }
    catch (reason) {
      if (live(seq)) {
        setNotice(nativeMessage(reason,"The cancellation reply was lost. Check the statement’s terminal status."));
        await refresh();
      }
    } finally { operation.current = false; if (mounted.current) setWorking(false); }
  }
  return {owner,snapshot,working,uncertain,notice:statusNote || notice,refresh,start,cancel,cancelPending,
    submitted:accepted.current?.id === snapshot.batch?.id ? accepted.current?.sql : undefined};
}
