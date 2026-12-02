import { useCallback, useEffect, useLayoutEffect, useMemo, useReducer, useRef } from "react";
import type {
  EditorBinding, EditorParameterStatement, EditorPlanSnapshot, EditorRange, EditorStartError, EditorTransaction,
} from "../../../packages/contracts/src/index";
import type {DeferredEditor} from "./deferred-editor";
import type { Target } from "./native";
import type { Draft } from "./sql-editor";
import { checkEditor, editorApi, editorOwner, nativeMessage, type EditorKey, type SourceRange } from "./sql-native";

type Options = {
  target: Target;
  deferred?:DeferredEditor;
  editorId: string;
  draft: Draft;
  active: boolean;
  enabled: boolean;
  onTransaction: (transaction: EditorTransaction) => void;
};

type Capture = { scope: "statement" | "selection"; range: EditorRange; text: string };
type Request = {
  id: string;
  input: SourceRange;
  capture: Capture;
  sameBindings: () => boolean;
  cancelSent: boolean;
  reading: Promise<void> | null;
};
type Session = {
  key: EditorKey;
  target: Target;
  mounted: boolean;
  request: Request | null;
  previousId: string | null;
  snapshot: EditorPlanSnapshot | null;
  work: "describe" | "submit" | "cancel" | null;
  uncertain: boolean;
  issue: "scope" | "rejected" | null;
  notice: string;
  viewRequest: number;
};

function newSession(target: Target, editorId: string): Session {
  return {
    key: { editorId, sessionId: target.sessionId }, target, mounted: false,
    request: null, previousId: null, snapshot: null, work: null, uncertain: false,
    issue: null, notice: "", viewRequest: 0,
  };
}

function inProgress(snapshot: EditorPlanSnapshot | null) {
  return snapshot?.state === "planning" || snapshot?.state === "cancelling";
}

function occupied(session: Session) {
  return !!session.work || session.uncertain || inProgress(session.snapshot);
}

function sameRange(a: EditorRange, b: EditorRange) {
  return a.from === b.from && a.to === b.to && a.startLine === b.startLine && a.endLine === b.endLine;
}

function sameDescription(a: EditorParameterStatement, b: EditorParameterStatement) {
  return sameRange(a.range, b.range) &&
    a.keys.length === b.keys.length && a.keys.every((key, index) => key === b.keys[index]) &&
    a.occurrences.length === b.occurrences.length && a.occurrences.every((site, index) => {
      const other = b.occurrences[index];
      return site.keyIndex === other.keyIndex && site.from === other.from && site.to === other.to && site.cast === other.cast;
    });
}

function previousInputs(request: Request | null, draft: Draft) {
  if (!request) return "";
  const { input, capture } = request;
  const selected = draft.from !== draft.to;
  // The boundary after a statement belongs to its successor, except at EOF.
  const inStatement = draft.caret >= capture.range.from &&
    (draft.caret < capture.range.to || (draft.caret === capture.range.to && draft.caret === draft.source.length));
  const sameScope = selected
    ? input.scope === "selection" && draft.from === input.start && draft.to === input.end
    : input.scope === "statement" && (draft.caret === input.start || inStatement);
  if (draft.source !== input.source || !sameScope) return "The SQL or reviewed range has changed.";
  return request.sameBindings() ? "" : "The input parameters have changed.";
}

// Expiration releases a renderer wait. A status lookup can still recover the
// native operation under its original request ID; it never sends it again.
async function waitForReply<T>(reply: Promise<T>): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      reply,
      new Promise<never>((_, reject) => { timer = setTimeout(() => reject(new Error("No reply")), 4000); }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

export function useSqlEstimate(options: Options) {
  const { target, editorId, draft } = options;
  const owner = editorOwner(target, editorId);
  const session = useMemo(() => newSession(target, editorId), [owner]);
  const latest = useRef({ session, options });
  latest.current = { session, options };
  const [, redraw] = useReducer(count => count + 1, 0);
  const live = useCallback(() => latest.current.session === session && session.mounted, [session]);

  useLayoutEffect(() => {
    session.mounted = true;
    return () => {
      session.mounted = false;
      session.request = null;
      session.snapshot = null;
    };
  }, [session]);

  const accept = useCallback((request: Request, reply: EditorPlanSnapshot | null) => {
    if (!live() || request !== session.request || !reply) return false;
    checkEditor(reply, session.target, session.key.editorId);
    if (reply.id !== request.id || reply.scope !== request.input.scope || !sameRange(reply.range, request.capture.range) ||
        (reply.state === "completed" && !reply.root)) return false;

    // A late planning acknowledgment can arrive after a newer status read.
    const prior = session.snapshot;
    if (prior && (!inProgress(prior) || (prior.state === "cancelling" && reply.state === "planning"))) return true;
    session.previousId = reply.id;
    session.snapshot = reply;
    session.uncertain = false;
    session.notice = "";
    session.issue = null;
    if (session.work === "submit" || !inProgress(reply)) session.work = null;
    redraw();
    if (!inProgress(reply)) latest.current.options.onTransaction(reply.transaction);
    return true;
  }, [session, live]);

  const refresh = useCallback(async () => {
    const request = session.request;
    if (!live() || !request) return;
    if (request.reading) return request.reading;
    const read = (async () => {
      try {
        const reply = await waitForReply(editorApi.estimateStatus(session.key));
        if (accept(request, reply)) return;
      } catch {
        // A missing, older or foreign receipt cannot confirm this request.
      }
      if (!live() || session.request !== request || (session.snapshot && !inProgress(session.snapshot))) return;
      session.uncertain = true;
      session.notice = "The estimate outcome is unconfirmed. Check status on this editor session.";
      redraw();
    })();
    request.reading = read;
    try { await read; }
    finally { if (request.reading === read) request.reading = null; }
  }, [session, live, accept]);

  const polledRequest = inProgress(session.snapshot) && !session.uncertain ? session.request : null;
  useEffect(() => {
    if (!polledRequest) return;
    let stopped = false;
    let timer = 0;
    const stillPlanning = () => !stopped && live() && session.request === polledRequest &&
      inProgress(session.snapshot) && !session.uncertain;
    function schedule() {
      timer = window.setTimeout(async () => {
        if (!stillPlanning()) return;
        await refresh();
        if (stillPlanning()) schedule();
      }, 260);
    }
    schedule();
    return () => { stopped = true; clearTimeout(timer); };
  }, [polledRequest, refresh, session, live]);

  function rejectScope(message: string) {
    if (!live() || !latest.current.options.active || occupied(session)) return;
    session.request = null;
    session.snapshot = null;
    session.issue = "scope";
    session.notice = message;
    session.viewRequest++;
    redraw();
  }

  async function start(input: SourceRange, stillCurrent: () => boolean, values: EditorBinding[] | undefined,
    sameBindings: () => boolean, reviewed: EditorParameterStatement) {
    const eligible = () => live() && latest.current.options.active && latest.current.options.enabled && stillCurrent() && sameBindings();
    if (!eligible() || occupied(session) || input.scope === "all") return;
    session.work = "describe";
    redraw();
    const bindings = values?.map(({ key, value }) => ({ key, value }));
    let request: Request | null = null;
    try {
      const statement = await waitForReply(editorApi.describeEstimate(input));
      if (!eligible()) return;
      if (!sameDescription(reviewed, statement) || statement.keys.length !== (bindings?.length ?? 0) ||
          statement.keys.some((key, index) => key !== bindings?.[index].key))
        throw "Review the statement and its bindings again before estimating.";
      const { range } = statement;
      if (!Number.isInteger(range.from) || !Number.isInteger(range.to) ||
          range.from < 0 || range.to <= range.from || range.to > input.source.length)
        throw "The estimated statement range could not be verified.";
      if(options.deferred){session.key.editorId=(await options.deferred.ensure()).editorId;if(!eligible())return;}
      request = {
        id: crypto.randomUUID(), input: { ...input }, sameBindings, cancelSent: false, reading: null,
        capture: { scope: input.scope, range: { ...range }, text: input.source.slice(range.from, range.to) },
      };
      session.request = request;
      session.snapshot = null;
      session.work = "submit";
      session.issue = null;
      session.notice = "";
      session.viewRequest++;
      redraw();
      const reply = await waitForReply(editorApi.estimate(session.key, request.id, session.previousId, input, bindings));
      if (!accept(request, reply)) throw new Error("Estimate receipt mismatch");
    } catch (error) {
      if (!live()) return;
      if (!request) {
        if (eligible()) {
          session.work = null;
          rejectScope(nativeMessage(error, "The statement could not be reviewed for an estimate."));
        }
        return;
      }
      if (session.request !== request || session.snapshot) return;
      const rejected = error as Partial<EditorStartError> | null;
      if (rejected?.kind === "rejected" && typeof rejected.message === "string") {
        session.request = null;
        session.work = null;
        session.issue = "rejected";
        session.notice = nativeMessage(rejected.message, "The editor rejected this estimate.");
        redraw();
      } else {
        session.uncertain = true;
        session.notice = "The estimate request was not confirmed. Checking this editor session.";
        redraw();
        await refresh();
      }
    } finally {
      if (live() && ((!request && session.work === "describe") ||
          (request === session.request && session.work === "submit"))) {
        session.work = null;
        redraw();
      }
    }
  }

  async function cancel() {
    const request = session.request;
    if (!live() || !request || session.snapshot?.state !== "planning" ||
        request.cancelSent || session.uncertain || session.work) return;
    request.cancelSent = true;
    session.work = "cancel";
    redraw();
    try {
      const reply = await waitForReply(editorApi.cancelEstimate(session.key, request.id));
      if (!accept(request, reply)) throw new Error("Cancellation receipt mismatch");
    } catch {
      if (!live() || session.request !== request || !inProgress(session.snapshot)) return;
      session.uncertain = true;
      session.notice = "Cancellation has not been confirmed. Checking this editor session.";
      redraw();
      await refresh();
    } finally {
      if (live() && session.request === request && session.work === "cancel") {
        session.work = null;
        redraw();
      }
    }
  }

  return {
    snapshot: session.snapshot,
    capture: session.request?.capture ?? null,
    earlierReason: session.snapshot?.state === "completed" ? previousInputs(session.request, draft) : "",
    issue: session.issue,
    notice: session.notice,
    working: !!session.work,
    busy: occupied(session),
    uncertain: session.uncertain,
    cancelling: session.snapshot?.state === "cancelling" || (!!session.request?.cancelSent && inProgress(session.snapshot)),
    canCancel: session.snapshot?.state === "planning" && !session.request?.cancelSent && !session.work && !session.uncertain,
    viewRequest: session.viewRequest,
    start, rejectScope, cancel, refresh,
  };
}

export type SqlEstimateController = ReturnType<typeof useSqlEstimate>;
