import { useCallback, useLayoutEffect, useRef, useState } from "react";
import type {
  BuilderEditor,
  PrivateDraftDocument,
  PrivateDraftSummary,
} from "../../../packages/contracts/src/index";
import { createEditorCleanup, expiredEditorTicket, handoffReply } from "./editor-handoff";
import type { Target } from "./native";
import { privateDraftApi } from "./private-draft-native";

const cleanup = createEditorCleanup(privateDraftApi.release);

type Transfer = {
  sessionId: string;
  document: PrivateDraftDocument;
  requestId?: string;
  adopting: boolean;
  result?: BuilderEditor;
};

export function sameDocument(left: PrivateDraftDocument, right: PrivateDraftDocument) {
  return (
    left.summary.id === right.summary.id &&
    left.summary.connectionRevision === right.summary.connectionRevision &&
    left.summary.version === right.summary.version &&
    left.source === right.source
  );
}

type Options = {
  target: Target;
  document: PrivateDraftDocument | null;
  onDraft: (summary: PrivateDraftSummary, result: BuilderEditor) => boolean;
  onChanged: (message: string) => void;
};

export function usePrivateDraftHandoff(options: Options) {
  const latest = useRef(options);
  latest.current = options;
  const mounted = useRef(false);
  const pending = useRef<Transfer | null>(null);
  const busy = useRef(false);
  const [working, setWorking] = useState(false);
  const [retry, setRetry] = useState(false);
  const [message, setMessage] = useState("");

  const abandon = useCallback(() => {
    const old = pending.current;
    pending.current = null;
    busy.current = false;
    if (old?.requestId) {
      cleanup.reclaim(old.sessionId, old.requestId, old.adopting ? old.result?.editor.editorId : undefined);
    }
    if (mounted.current) {
      setWorking(false);
      setRetry(false);
      setMessage("");
    }
  }, []);

  function current(transfer: Transfer) {
    const { document, target } = latest.current;
    return (
      mounted.current &&
      pending.current === transfer &&
      target.sessionId === transfer.sessionId &&
      !!document &&
      sameDocument(transfer.document, document)
    );
  }

  useLayoutEffect(() => {
    mounted.current = true;
    cleanup.wake();
    return () => {
      mounted.current = false;
      abandon();
    };
  }, [abandon]);

  useLayoutEffect(() => {
    if (pending.current && !current(pending.current)) abandon();
  });

  async function open() {
    const { document, target } = latest.current;
    if (!document || document.summary.connectionRevision !== target.connectionRevision || busy.current) return;
    if (!pending.current && !cleanup.available()) {
      cleanup.wake();
      setMessage("An earlier editor is still closing. Try opening this draft again.");
      return;
    }
    const transfer: Transfer = pending.current ?? {
      sessionId: target.sessionId,
      document,
      adopting: false,
    };
    pending.current = transfer;
    busy.current = true;
    setWorking(true);
    setRetry(false);
    setMessage("");
    const { id, connectionRevision, version } = document.summary;
    try {
      // The exact displayed version must still exist when the user asks to open
      // it. Even an empty SQL string is a valid saved document.
      const stored = await handoffReply(privateDraftApi.read(target.sessionId, connectionRevision, id));
      if (!current(transfer)) return;
      if (!sameDocument(document, stored)) {
        abandon();
        latest.current.onChanged("The device copy changed. Review its current SQL before opening it.");
        return;
      }
      if (!transfer.requestId) {
        const ticket = await handoffReply(privateDraftApi.ticket(target.sessionId));
        if (!current(transfer)) {
          cleanup.reclaim(target.sessionId, ticket);
          return;
        }
        transfer.requestId = ticket;
      }
      if (!transfer.result) {
        const result = await handoffReply(
          privateDraftApi.open(target.sessionId, id, version, transfer.requestId),
        );
        if (!current(transfer)) return;
        if (
          !result?.editor?.editorId ||
          result.editor.connectionId !== target.connectionId ||
          result.editor.connectionRevision !== connectionRevision ||
          result.editor.transaction !== "idle" ||
          result.editor.batch !== null ||
          result.sql !== document.source
        ) {
          abandon();
          latest.current.onChanged(
            "The new editor did not match this saved draft. Review the current device copy.",
          );
          return;
        }
        transfer.result = result;
      }
      const result = transfer.result;
      transfer.adopting = true;
      await handoffReply(privateDraftApi.adopt(target.sessionId, transfer.requestId, result.editor.editorId));
      if (!current(transfer)) return;
      if (latest.current.onDraft(stored.summary, result)) {
        pending.current = null;
        busy.current = false;
        setWorking(false);
      } else {
        abandon();
        setMessage("The editor could not open in this workspace. The device copy is still available.");
      }
    } catch (error) {
      if (!current(transfer)) return;
      if (expiredEditorTicket(error)) {
        abandon();
        setMessage("The editor request expired. Open this draft again to start a new request.");
        return;
      }
      if (
        typeof error === "object" &&
        error !== null &&
        "kind" in error &&
        (error.kind === "missing" || error.kind === "conflict")
      ) {
        abandon();
        latest.current.onChanged("The saved draft changed or was removed. Review the current list.");
        return;
      }
      busy.current = false;
      setWorking(false);
      setRetry(true);
      setMessage("Opening this draft was not confirmed. Retry the same request or cancel it.");
    }
  }

  return { working, retry, message, open, abandon };
}
