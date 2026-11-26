import { useCallback, useLayoutEffect, useRef, useState } from "react";
import type { BuilderEditor, HistoryDetail } from "../../../packages/contracts/src/index";
import { createEditorCleanup, expiredEditorTicket, handoffReply, issueEditorTicket } from "./editor-handoff";
import type { Target } from "./native";
import { historyApi } from "./query-history-native";
import { checkEditor } from "./sql-native";

const cleanup = createEditorCleanup(historyApi.releaseDraft);
type Ticket = {
  sessionId: string;
  id?: string;
  entryId: string;
  sql: string;
  adopting: boolean;
  result?: BuilderEditor;
};
type DraftOptions = {
  target: Target;
  active: boolean;
  entry: HistoryDetail | null;
  onDraft: (result: BuilderEditor) => boolean;
  refresh: () => void;
};

export function useHistoryDraft(options: DraftOptions) {
  const latest = useRef(options);
  latest.current = options;
  const ticket = useRef<Ticket | null>(null);
  const mounted = useRef(false);
  const executing = useRef(false);
  const [working, setWorking] = useState(false);
  const [retry, setRetry] = useState(false);
  const [notice, setNotice] = useState("");

  const abandon = useCallback(() => {
    const old = ticket.current;
    ticket.current = null;
    if (old?.id) {
      cleanup.reclaim(old.sessionId, old.id, old.adopting ? old.result?.editor.editorId : undefined);
    }
    executing.current = false;
    if (mounted.current) {
      setWorking(false);
      setRetry(false);
      setNotice("");
    }
  }, []);

  useLayoutEffect(() => {
    mounted.current = true;
    cleanup.wake();
    return () => {
      mounted.current = false;
      abandon();
    };
  }, [abandon]);

  function matches(item: Ticket) {
    const { active, target, entry } = latest.current;
    return (
      mounted.current &&
      active &&
      target.sessionId === item.sessionId &&
      ticket.current === item &&
      entry?.entry.id === item.entryId &&
      entry.template === item.sql
    );
  }
  useLayoutEffect(() => {
    if (ticket.current && !matches(ticket.current)) abandon();
  });

  async function open() {
    const { target, active, entry } = latest.current;
    if (!active || !entry?.template || executing.current) return;
    if (!ticket.current && !cleanup.available()) {
      cleanup.wake();
      setNotice("Waiting for an earlier SQL draft to close. Try opening this draft again.");
      return;
    }
    const item: Ticket = ticket.current ?? {
      sessionId: target.sessionId,
      entryId: entry.entry.id,
      sql: entry.template,
      adopting: false,
    };
    ticket.current = item;
    executing.current = true;
    setWorking(true);
    setRetry(false);
    setNotice("");
    try {
      // An entry may expire or be erased in another window before the user opens it.
      const now = await handoffReply(historyApi.detail(item.sessionId, item.entryId));
      if (!matches(item)) return;
      if (now?.entry.id !== item.entryId || now.template !== item.sql) {
        abandon();
        setNotice("The saved template changed or expired. Review a current entry.");
        latest.current.refresh();
        return;
      }
      const requestId = item.id ?? await issueEditorTicket(item.sessionId, "history");
      if (!matches(item)) {
        cleanup.reclaim(item.sessionId, requestId);
        return;
      }
      item.id = requestId;
      if (!item.result) {
        const result = await handoffReply(historyApi.openDraft(item.sessionId, item.entryId, requestId));
        if (!matches(item)) return;
        if (
          !result?.editor ||
          result.editor.connectionId !== target.connectionId ||
          result.editor.connectionRevision !== target.connectionRevision ||
          !result.editor.editorId ||
          result.editor.transaction !== "idle" ||
          result.editor.batch !== null ||
          result.sql !== item.sql
        ) {
          abandon();
          setNotice(
            "The new editor or template did not match this history entry. Refresh history before opening it.",
          );
          return;
        }
        item.result = result;
      }
      const result = item.result;
      checkEditor(result.editor, target);
      item.adopting = true;
      await handoffReply(historyApi.adoptDraft(item.sessionId, requestId, result.editor.editorId));
      if (!matches(item)) return;
      if (latest.current.onDraft(result)) {
        // The ordinary SQL workspace now owns this exact, newly adopted editor.
        ticket.current = null;
        executing.current = false;
        setWorking(false);
      } else {
        abandon();
        setNotice("The editor target changed before this SQL draft could open.");
      }
    } catch (error) {
      if (!matches(item)) return;
      if (expiredEditorTicket(error)) abandon();
      executing.current = false;
      setWorking(false);
      setRetry(true);
      setNotice("Opening this SQL draft was not confirmed. Retry the same request or cancel it.");
    }
  }
  return { working, retry, notice, open, abandon };
}
