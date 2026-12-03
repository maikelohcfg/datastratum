import { useEffect, useRef, useState } from "react";
import type { AiContextEntry, AiTableList, AiTurn } from "../../../packages/contracts/src/index";
import { followUp, issue, listTables, openContext, releaseContext, reviewContext, streamed, takeAction, watchReplyStream, type Choice, type ReplyStream } from "./ai-context-native";

export function useAiContext(sessionId: string, schema: string, table: string) {
  const [entry, setEntry] = useState<AiContextEntry | null>(null);
  const [turn, setTurn] = useState<AiTurn | null>(null);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [busy, setBusy] = useState("");
  const [unknown, setUnknown] = useState(false);
  const epoch = useRef(0);
  const pending = useRef("");
  const owned = useRef<string | null>(null);
  // Reply text of the request in flight. The settled turn replaces it.
  const [stream, setStream] = useState<ReplyStream | null>(null);
  const waiting = useRef<string | null>(null);
  // The tables a multi-step turn can approve. Not read until the operator picks that task.
  const [tables, setTables] = useState<AiTableList | null>(null);
  const [unlisted, setUnlisted] = useState(false);
  useEffect(() => watchReplyStream(event => setStream(shown => streamed(shown, event, waiting.current))), []);
  useEffect(() => {
    let current = true;
    let contextId: string | undefined;
    setBusy("Opening context"); pending.current = "Opening context";
    setError(""); setEntry(null); setTurn(null); setUnknown(false); setStream(null); waiting.current = null; setTables(null); setUnlisted(false);
    void openContext(sessionId, schema, table).then(next => {
      contextId = next.id;
      if (current) { owned.current = next.id; setEntry(next); }
      else void releaseContext(sessionId, next.id).catch(() => {});
    }).catch(e => {
      if (current) setError(issue(e, "The metadata context could not be opened."));
    }).finally(() => { if (current) finish(); });
    return () => {
      current = false;
      epoch.current++;
      if (contextId && owned.current === contextId) {
        owned.current = null;
        void releaseContext(sessionId, contextId).catch(() => {});
      }
    };
  }, [sessionId, schema, table, attempt]);

  function finish() { pending.current = ""; setBusy(""); }
  function begin(label: string) {
    pending.current = label; setBusy(label); setError("");
    return ++epoch.current;
  }
  async function review(choice: Choice, localOnly: boolean, prompt: string) {
    if (!entry || pending.current || turn) return;
    const request = begin("Preparing disclosure");
    try {
      const next = await reviewContext(sessionId, entry, choice, localOnly, prompt, tables?.tables);
      if (request === epoch.current) setTurn(next);
    } catch (e) {
      if (request === epoch.current) {
        setUnknown(true);
        setError(issue(e, "The first request could not be prepared. Start a new turn to dismiss the review."));
      }
    } finally { if (request === epoch.current) finish(); }
  }
  async function action(op: "send" | "allow" | "stop" | "status") {
    if (!entry || !turn || (pending.current && !(op === "stop" && pending.current === "Waiting for the provider"))) return;
    const request = begin({send:"Waiting for the provider", allow:turn.task === "explore" ? "Reading metadata" : "Reading column metadata", stop:"Stopping turn", status:"Checking turn status"}[op]);
    // Only a request sent from here can show reply text, and only until that request settles.
    if (op !== "status") { waiting.current = op === "send" ? turn.id : null; setStream(null); }
    try {
      const next = await takeAction(op, sessionId, entry, turn);
      if (request === epoch.current) { setTurn(next); setUnknown(false); if (op !== "status") { waiting.current = null; setStream(null); } }
    } catch (e) {
      if (request !== epoch.current) return;
      waiting.current = null; setStream(null);
      setUnknown(true);
      setError(issue(e, "The desktop could not confirm this operation."));
      if (op !== "status") {
        try {
          const observed = await takeAction("status", sessionId, entry, turn);
          if (request === epoch.current) { setTurn(observed); setError(""); setUnknown(false); }
        } catch { /* The receipt can still be requested explicitly. */ }
      }
    } finally { if (request === epoch.current) finish(); }
  }
  async function list() {
    if (!entry || pending.current || turn) return;
    const request = begin("Listing tables");
    setUnlisted(false);
    try {
      const next = await listTables(sessionId, entry);
      if (request === epoch.current) setTables(next);
    } catch (e) {
      if (request === epoch.current) { setTables(null); setUnlisted(true); setError(issue(e, "This schema's tables could not be listed.")); }
    } finally { if (request === epoch.current) finish(); }
  }
  // The one follow-up question of an answered multi-step turn. It is only prepared for review here.
  async function ask(prompt: string) {
    if (!entry || !turn || pending.current) return;
    const request = begin("Preparing follow-up");
    try {
      const next = await followUp(sessionId, entry, turn, prompt);
      if (request === epoch.current) setTurn(next);
    } catch (e) {
      if (request === epoch.current) setError(issue(e, "The follow-up question could not be prepared."));
    } finally { if (request === epoch.current) finish(); }
  }
  // A context owns a single native session. Retire it before displaying fresh
  // consent, including when a previous invocation lost its acknowledgement.
  async function restart() {
    if (pending.current) return;
    if (entry) {
      const request = begin("Closing previous context");
      try { await releaseContext(sessionId, entry.id); }
      catch (e) {
        if (request === epoch.current) { setError(issue(e, "Closing the previous context could not be confirmed.")); finish(); }
        return;
      }
      if (request !== epoch.current) return;
      owned.current = null;
    }
    setAttempt(x => x + 1);
  }
  return {entry, turn, error, busy, unknown, stream: stream && stream.turnId === turn?.id ? stream.text : "", tables, unlisted, list, review, action, ask, restart};
}
