import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type { EditorBinding, EditorSnapshot, EditorStartError } from "../../../packages/contracts/src/index";
import type {DeferredEditor} from "./deferred-editor";
import type { Target } from "./native";
import { checkEditor, editorApi, nativeMessage, type SourceRange } from "./sql-native";
import { editorTimeLimit } from "./editor-time-limit";

type SubmittedRun={source:string; bindings:EditorBinding[][]};

export function useEditorRun(target: Target, initial: EditorSnapshot,deferred?:DeferredEditor,exporting=false) {
  const [snapshot, setSnapshot] = useState(initial);
  const current = useRef(initial);
  const issued = useRef(0);
  const mounted = useRef(true);
  const action = useRef(false);
  const pending = useRef<(SubmittedRun & {id:string}) | null>(null);
  const [working, setWorking] = useState(false);
  const [uncertain, setUncertain] = useState(false);
  const [notice, setNotice] = useState("");
  const sources = useRef(new Map<string, SubmittedRun>());
  const editorId = initial.editorId;
  const sessionId = target.sessionId;
  const nativeKey=useCallback(()=>({sessionId,editorId:deferred?.opened?.editorId ?? editorId}),[sessionId,editorId,deferred]);
  const owner = JSON.stringify([sessionId, editorId, target.connectionId, target.connectionRevision,
    target.engine, target.database, target.schema, target.host, target.port]);
  const ownerNow = useRef(owner);
  ownerNow.current = owner;
  const isLive = useCallback(() => mounted.current && ownerNow.current === owner, [owner]);

  useLayoutEffect(() => {
    mounted.current = true;
    current.current = initial;
    setSnapshot(initial); setWorking(false); setUncertain(false); setNotice("");
    return () => {
      mounted.current = false; issued.current++; action.current = false;
      pending.current = null; sources.current.clear();
    };
  }, [owner]);
  const accept = useCallback((reply: EditorSnapshot, number: number) => {
    checkEditor(reply, target, nativeKey().editorId);
    if (!isLive() || number !== issued.current) return;
    current.current = reply;
    const wanted = pending.current;
    if (wanted && reply.batch?.id === wanted.id) {
      sources.current.clear();
      sources.current.set(wanted.id, wanted);
      pending.current = null;
    }
    if (!pending.current) setUncertain(false);
    setSnapshot(reply);
  }, [target, nativeKey, isLive]);

  const refresh = useCallback(async () => {
    if (!isLive()) return;
    const number = ++issued.current;
    try {
      const reply = await editorApi.peek(nativeKey());
      accept(reply, number);
      if (isLive() && number === issued.current) {
        if (pending.current) setNotice("Start was not confirmed. Check status or open a verification editor.");
        else setNotice("");
      }
    } catch (error) {
      if (isLive() && number === issued.current) {
        setUncertain(true);
        setNotice(nativeMessage(error, "Editor status unavailable. Check status or open a verification editor."));
      }
    }
  }, [nativeKey, accept, isLive]);

  useEffect(() => {
    if ((!snapshot.batch?.active && !uncertain && !exporting) || working) return;
    let stopped = false;
    let timer = 0;
    const schedule = () => {
      timer = window.setTimeout(async () => {
        if (!action.current) await refresh();
        if (!stopped) schedule();
      }, uncertain ? 1600 : 230);
    };
    schedule();
    return () => { stopped = true; clearTimeout(timer); };
  }, [snapshot.batch?.active, uncertain, working, refresh, exporting]);

  async function start(request: SourceRange, stillCurrent: () => boolean, values?: EditorBinding[]) {
    const pinned = current.current;
    if (!isLive() || !stillCurrent() || action.current || pending.current || uncertain ||
      pinned.batch?.active || pinned.transaction === "unknown") return;
    const input = { ...request };
    const bindings = values?.map(({ key, value }) => ({ key, value }));
    action.current = true; setWorking(true); setNotice("");
    let sent = false;
    try {
      checkEditor(pinned, target);
      // Resolve once more on the exact document snapshot immediately before dispatch.
      const statements = await editorApi.describeParameters(input);
      if (!isLive() || !stillCurrent() || !statements.length) return;
      const required = new Set(statements.flatMap(statement => statement.keys));
      const supplied = new Set(bindings?.map(binding => binding.key));
      if (required.size !== supplied.size || supplied.size !== (bindings?.length ?? 0) ||
          [...required].some(key => !supplied.has(key))) {
        setNotice("Review the parameters for this SQL before running."); return;
      }
      if(deferred){await deferred.ensure();if(!isLive() || !stillCurrent())return;}
      const id = crypto.randomUUID();
      const previous = pinned.batch?.id ?? null;
      pending.current = { id, source: input.source,
        bindings:statements.map(statement=>bindings?.filter(binding=>statement.keys.includes(binding.key))??[]) };
      const number = ++issued.current;
      sent = true;
      const reply = await editorApi.start(nativeKey(), id, previous, input, bindings,
        editorTimeLimit(target.connectionId, target.environment === "Production"));
      accept(reply, number);
      if (isLive() && pending.current) {
        setUncertain(true); setNotice("Start was not confirmed. Check status or open a verification editor.");
      }
    } catch (error) {
      if (!isLive() || (!sent && !stillCurrent())) return;
      const rejected = error as Partial<EditorStartError> | null;
      if (sent && rejected?.kind === "rejected" && typeof rejected.message === "string") {
        pending.current = null;
        setUncertain(false);
        await refresh();
        if (isLive()) setNotice(nativeMessage(rejected.message, "The editor rejected the run."));
      } else if (sent) {
        setUncertain(true);
        setNotice("Start was not confirmed. Checking the pinned editor session.");
        await refresh();
      } else setNotice(nativeMessage(error, "This SQL range cannot be run."));
    } finally {
      if (isLive()) { action.current = false; setWorking(false); }
    }
  }

  async function cancel() {
    const batch = current.current.batch;
    if (!isLive() || !batch?.active || batch.cancelRequested || action.current) return;
    action.current = true; setWorking(true);
    const number = ++issued.current;
    try {
      const reply = await editorApi.cancel(nativeKey(), batch.id);
      accept(reply, number);
    } catch {
      if (isLive()) { setUncertain(true); setNotice("Cancellation was not confirmed. Checking status."); await refresh(); }
    } finally {
      if (isLive()) { action.current = false; setWorking(false); }
    }
  }
  const accepted = sources.current.get(snapshot.batch?.id ?? "");
  function trackExport(id: string, source: string, bindings: EditorBinding[]) {
    if (!isLive()) return;
    for (const previous of sources.current.keys()) {
      if (previous !== current.current.batch?.id) sources.current.delete(previous);
    }
    sources.current.set(id, {source, bindings:[bindings.map(({key,value})=>({key,value}))]});
  }
  return { snapshot, working, uncertain, notice, refresh, start, cancel, trackExport, runSource: accepted?.source,
    runBindings:accepted?.bindings, parameterizedRun: accepted?.bindings.some(bindings=>bindings.length>0) ?? false };
}
