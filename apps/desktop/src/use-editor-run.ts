import { useCallback, useEffect, useRef, useState } from "react";
import type { EditorSnapshot, EditorStartError } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { checkEditor, editorApi, nativeMessage, type SourceRange } from "./sql-native";

export function useEditorRun(target: Target, initial: EditorSnapshot) {
  const [snapshot, setSnapshot] = useState(initial);
  const current = useRef(initial);
  const issued = useRef(0);
  const mounted = useRef(true);
  const action = useRef(false);
  const pending = useRef<{ id: string; input: SourceRange; previous: string | null } | null>(null);
  const [working, setWorking] = useState(false);
  const [uncertain, setUncertain] = useState(false);
  const [notice, setNotice] = useState("");
  const sources = useRef(new Map<string, string>());
  const editorId = initial.editorId;
  const sessionId = target.sessionId;

  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; issued.current++; };
  }, []);
  const accept = useCallback((reply: EditorSnapshot, number: number) => {
    checkEditor(reply, target, editorId);
    if (!mounted.current || number !== issued.current) return;
    current.current = reply;
    setSnapshot(reply);
    const wanted = pending.current;
    if (wanted && reply.batch?.id === wanted.id) {
      sources.current.clear();
      sources.current.set(wanted.id, wanted.input.source);
      pending.current = null;
    }
    if (!pending.current) setUncertain(false);
  }, [target, editorId]);

  const refresh = useCallback(async () => {
    const number = ++issued.current;
    try {
      const reply = await editorApi.peek({ editorId, sessionId });
      accept(reply, number);
      if (mounted.current && number === issued.current) {
        if (pending.current) setNotice("Start was not confirmed. Check status or open a verification editor.");
        else setNotice("");
      }
    } catch (error) {
      if (mounted.current && number === issued.current) {
        setUncertain(true);
        setNotice(nativeMessage(error, "Editor status unavailable. Check status or open a verification editor."));
      }
    }
  }, [editorId, sessionId, accept]);

  useEffect(() => {
    if ((!snapshot.batch?.active && !uncertain) || working) return;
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
  }, [snapshot.batch?.active, uncertain, working, refresh]);

  async function start(input: SourceRange, stillCurrent: () => boolean) {
    const owner = current.current;
    if (action.current || pending.current || uncertain || owner.batch?.active || owner.transaction === "unknown") return;
    action.current = true; setWorking(true); setNotice("");
    let sent = false;
    try {
      // Resolve once more on the exact document snapshot immediately before dispatch.
      const ranges = await editorApi.preview(input);
      if (!mounted.current || !stillCurrent() || !ranges.length) return;
      const id = crypto.randomUUID();
      const previous = owner.batch?.id ?? null;
      pending.current = { id, input, previous };
      const number = ++issued.current;
      sent = true;
      const reply = await editorApi.start({ editorId, sessionId }, id, previous, input);
      accept(reply, number);
      if (mounted.current && pending.current) {
        setUncertain(true); setNotice("Start was not confirmed. Check status or open a verification editor.");
      }
    } catch (error) {
      if (!mounted.current) return;
      const rejected = error as Partial<EditorStartError> | null;
      if (sent && rejected?.kind === "rejected" && typeof rejected.message === "string") {
        pending.current = null;
        setUncertain(false);
        await refresh();
        if (mounted.current) setNotice(nativeMessage(rejected.message, "The editor rejected the run."));
      } else if (sent) {
        setUncertain(true);
        setNotice("Start was not confirmed. Checking the pinned editor session.");
        await refresh();
      } else setNotice(nativeMessage(error, "This SQL range cannot be run."));
    } finally {
      action.current = false;
      if (mounted.current) setWorking(false);
    }
  }

  async function cancel() {
    const batch = current.current.batch;
    if (!batch?.active || batch.cancelRequested || action.current) return;
    action.current = true; setWorking(true);
    const number = ++issued.current;
    try {
      const reply = await editorApi.cancel({ editorId, sessionId }, batch.id);
      accept(reply, number);
    } catch {
      if (mounted.current) { setUncertain(true); setNotice("Cancellation was not confirmed. Checking status."); await refresh(); }
    } finally {
      action.current = false;
      if (mounted.current) setWorking(false);
    }
  }
  return { snapshot, working, uncertain, notice, refresh, start, cancel, runSource: sources.current.get(snapshot.batch?.id ?? "") };
}
