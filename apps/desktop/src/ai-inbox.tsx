import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { McpAssistantRequest, McpInbox, McpRequestReview } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { ExactDisclosureBody } from "./exact-disclosure-body";
import { Icon } from "./icons";
import { invoke } from "./native";
import { nativeMessage } from "./sql-native";
import "./ai-inbox.css";

const operations = {
  open_table: "Open table or collection",
  open_diagram: "Open database diagram",
  open_in_editor: "Open SQL draft",
  propose_index: "Open proposed index draft",
  propose_migration: "Open proposed migration draft",
  propose_data_changes: "Open proposed data change draft",
} as const;
const reads = {
  list_objects: "List database objects",
  describe_object: "Read column definitions",
  search_schema: "Search the schema",
  get_indexes: "Read index definitions",
  get_relationships: "Read relationships",
  get_table_statistics: "Read table statistics",
  get_object_ddl: "Read the object definition",
  compare_schemas: "Compare schemas",
  get_table_health: "Check table health",
  get_index_usage: "Read index usage",
  get_active_queries: "Inspect database activity",
  get_lock_waits: "Inspect lock waits",
  execute_read_query: "Run read-only SQL",
  explain_query: "Estimate the query plan",
} as const;
const wrongWindow = "Review this request in the DataStratum window that owns its database.";

export type AiInboxPresentation = {
  inbox?: McpInbox;
  refreshInbox: () => void;
  showInbox?: number;
  reviewRequest: (request: McpAssistantRequest) => void;
};

// One inbox reader per window, shared by every part that shows the inbox, so
// the notice bar, the shell and AI integrations do not each poll the host.
// Poll quickly while a part is in focused use, a request waits, or this
// window has focus with an assistant paired; otherwise every 5 seconds.
// Hidden windows stop polling.
type InboxListener = { focused: boolean; set: (inbox: McpInbox | undefined) => void };
const inboxReader = {
  listeners: new Set<InboxListener>(),
  inbox: undefined as McpInbox | undefined,
  key: "", paired: false, waiting: false,
  reading: false, queued: false,
  timer: undefined as ReturnType<typeof setTimeout> | undefined,
};
function publishInbox(inbox: McpInbox | undefined) {
  inboxReader.inbox = inbox;
  for (const listener of inboxReader.listeners) listener.set(inbox);
}
function pollInbox() {
  const r = inboxReader;
  if (!r.listeners.size || document.visibilityState === "hidden") return;
  if (r.reading) { r.queued = true; return; }
  clearTimeout(r.timer);
  r.reading = true;
  void invoke<McpInbox>("mcp_inbox").then(snapshot => {
    if (!r.listeners.size) return;
    if (!snapshot || !Number.isSafeInteger(snapshot.paired) || snapshot.paired < 0 || !Number.isSafeInteger(snapshot.pending)
      || snapshot.pending < 0 || !Array.isArray(snapshot.clients)) throw Error("Invalid assistant inbox state.");
    const key = JSON.stringify(snapshot);
    if (r.key !== key) { r.key = key; publishInbox(snapshot); }
    r.paired = snapshot.paired > 0;
    r.waiting = snapshot.pending > 0 || (Array.isArray(snapshot.pairing) && snapshot.pairing.length > 0);
  }).catch(() => {
    if (r.listeners.size && r.key) { r.key = ""; r.paired = r.waiting = false; publishInbox(undefined); }
  }).finally(() => {
    r.reading = false;
    if (!r.listeners.size) return;
    if (r.queued) { r.queued = false; pollInbox(); return; }
    const quick = r.waiting || [...r.listeners].some(l => l.focused) || r.paired && document.hasFocus();
    r.timer = setTimeout(pollInbox, quick ? 1200 : 5000);
  });
}
function subscribeInbox(listener: InboxListener) {
  const first = !inboxReader.listeners.size;
  inboxReader.listeners.add(listener);
  if (first) {
    window.addEventListener("focus", pollInbox);
    document.addEventListener("visibilitychange", pollInbox);
    pollInbox();
  } else listener.set(inboxReader.key ? inboxReader.inbox : undefined);
  return () => {
    inboxReader.listeners.delete(listener);
    if (inboxReader.listeners.size) return;
    clearTimeout(inboxReader.timer);
    inboxReader.queued = false;
    inboxReader.key = "";
    inboxReader.inbox = undefined;
    window.removeEventListener("focus", pollInbox);
    document.removeEventListener("visibilitychange", pollInbox);
  };
}

export function useAiInbox(enabled: boolean, focused: boolean) {
  const [inbox, setInbox] = useState<McpInbox | undefined>(() => inboxReader.key ? inboxReader.inbox : undefined);
  const listener = useRef<InboxListener>({ focused, set: setInbox }).current;
  listener.focused = focused;
  const refresh = useCallback(() => pollInbox(), []);
  useEffect(() => {
    if (!enabled || !isTauri()) return;
    return subscribeInbox(listener);
  }, [enabled, listener]);
  useEffect(() => { if (enabled && focused) refresh(); }, [enabled, focused, refresh]);
  return { inbox: enabled ? inbox : undefined, refresh };
}

export function AiInboxStatus({ inbox, open }: { inbox?: McpInbox; open: () => void }) {
  const clients = inbox?.clients ?? [];
  const active = clients.filter(c => !c.paused && (c.access.length || c.sql.length || c.sets?.length));
  const paused = clients.filter(c => c.paused).length;
  const count = clients.reduce((total, c) => total + (c.queryCount ?? 0), 0);
  const connections = new Set(active.flatMap(c => [...c.access.map(g => g.scope.connectionId),
    ...c.sql.map(g => g.connectionId), ...(c.sets ?? []).map(s => s.server.connectionId)])).size;
  const summary = inbox ? `${inbox.paired} paired ${inbox.paired === 1 ? "assistant" : "assistants"}, ${inbox.pending} awaiting review` : "Assistant status unavailable";
  const activity = connections || paused ? ` · ${connections} active connections · ${count} queries · ${paused} paused` : "";
  return <>
    <button type="button" className="rail-button ai-inbox-chip" title={"AI integrations" + activity}
      aria-label="AI integrations" aria-description={summary + activity} onClick={open}>
      <Icon name="message"/><span>AI{activity && <span className="ai-live-light" data-paused={!connections} aria-hidden="true"/>}</span>
      {!!inbox?.pending && <span className="window-job-count" aria-hidden="true">{inbox.pending > 99 ? "99+" : inbox.pending}</span>}
    </button>
    <span className="ai-inbox-announcement" role="status">{summary}</span>
  </>;
}

function requestMatch(request: McpAssistantRequest, received: McpAssistantRequest) {
  return received.id === request.id && received.clientId === request.clientId && received.grantId === request.grantId
    && received.operation === request.operation && received.connectionName === request.connectionName && received.database === request.database
    && received.expiresAt === request.expiresAt && received.automatic === request.automatic && received.preflight === request.preflight;
}

function validReview(request: McpAssistantRequest, review: McpRequestReview) {
  if (!review?.request || !review.scope || !requestMatch(request, review.request)
    || !Object.hasOwn(request.preflight ? reads : operations, request.operation)
    || !review.scope.workspaceId || !review.scope.sessionId || !review.scope.connectionId || review.scope.clientId !== request.clientId
    || review.scope.connectionName !== request.connectionName || review.scope.database !== request.database || !Number.isInteger(review.scope.connectionRevision)
    || typeof review.scope.engine !== "string" || typeof review.scope.environment !== "string" || typeof review.scope.role !== "string"
    || typeof review.reason !== "string" || new TextEncoder().encode(review.reason).length > (request.preflight ? 32 * 1024 : 1024)
    || typeof review.digest !== "string" || !review.digest || !Number.isFinite(Date.parse(request.expiresAt))) return false;
  if (review.object && (typeof review.object.name !== "string" || typeof review.object.kind !== "string" || typeof review.object.namespace !== "string")) return false;
  if (request.preflight && request.operation !== "execute_read_query" && request.operation !== "explain_query") return review.sql === null;
  if (request.operation === "open_table") return !!review.object && review.sql === null;
  if (request.operation === "open_diagram") return review.sql === null;
  return typeof review.sql === "string" && !!review.sql.length && new TextEncoder().encode(review.sql).length <= 16 * 1024;
}

// Only fetch a queued handoff that Rust authorized for this window. Run one
// per inbox update so a second dispatch cannot replace an unopened tab.
export function useAutomaticHandoffs(inbox: McpInbox | undefined, handoff: (r: McpRequestReview) => Promise<void>,
  refresh: () => void, notice: (message: string) => void) {
  const current = useRef(handoff);
  current.current = handoff;
  const active = useRef(false);
  const [completed, setCompleted] = useState(0);
  const attempted = useRef(new Set<string>());
  useEffect(() => {
    if (!inbox || active.current) return;
    const pending = inbox.clients.flatMap(client => client.paused ? [] : client.requests)
      .filter(r => r.automatic && !r.preflight && Object.hasOwn(operations, r.operation));
    const ids = new Set(pending.map(r => r.id));
    for (const id of attempted.current) if (!ids.has(id)) attempted.current.delete(id);
    const request = pending.find(r => !attempted.current.has(r.id));
    if (!request) return;
    active.current = true;
    attempted.current.add(request.id);
    void invoke<McpRequestReview>("mcp_request_auto", { requestId: request.id }).then(async review => {
      if (!validReview(request, review)) throw Error();
      await current.current(review);
    }).catch(() => notice("The assistant request could not open. Check the connection and permissions in AI integrations."))
      .finally(() => { active.current = false; refresh(); setCompleted(n => n + 1); });
  }, [inbox, refresh, notice, completed]);
}

function sameDecision(expected: McpRequestReview, approved: McpRequestReview) {
  const left = expected.scope, right = approved.scope;
  return validReview(expected.request, approved) && expected.digest === approved.digest && left.workspaceId === right.workspaceId
    && left.sessionId === right.sessionId && left.connectionId === right.connectionId && left.connectionRevision === right.connectionRevision
    && left.engine === right.engine && left.environment === right.environment && left.role === right.role && expected.sql === approved.sql
    && expected.reason === approved.reason && expected.object?.name === approved.object?.name
    && expected.object?.namespace === approved.object?.namespace && expected.object?.kind === approved.object?.kind;
}

export function AssistantRequestReview({ request, label, inbox, available, close, handoff, refresh }: {
  request: McpAssistantRequest;
  label?: string;
  inbox?: McpInbox;
  available: (review: McpRequestReview) => boolean;
  close: () => void;
  handoff: (review: McpRequestReview) => void;
  refresh: () => void;
}) {
  const title = useId();
  const dialog = useRef<HTMLDialogElement>(null);
  const initial = useRef<HTMLButtonElement>(null);
  const live = useRef(false);
  const deciding = useRef(false);
  const [review, setReview] = useState<McpRequestReview>();
  const [problem, setProblem] = useState("");
  const [busy, setBusy] = useState(false);
  const [expired, setExpired] = useState(() => Date.parse(request.expiresAt) <= Date.now());
  const [ended, setEnded] = useState(false);
  const listed = inbox?.clients.some(client => client.clientId === request.clientId && client.requests.some(item => requestMatch(request, item)));
  const retracted = ended || (!busy && listed === false);
  const text = (value: string) => catalogText(value).text;
  const used = review && !available(review);
  const operation = request.preflight ? reads[request.operation as keyof typeof reads] : operations[request.operation as keyof typeof operations];
  const client = inbox?.clients.find(c => c.clientId === request.clientId);
  const assistant = client?.clientLabel ?? label;
  const share = client?.access.find(g => g.id === request.grantId);

  useLayoutEffect(() => {
    const node = dialog.current!;
    const opener = document.activeElement;
    node.showModal();
    initial.current?.focus();
    live.current = true;
    return () => {
      live.current = false;
      node.close();
      if (opener instanceof HTMLElement && opener.isConnected && !opener.closest("[hidden], [inert]")) opener.focus();
    };
  }, []);

  useEffect(() => {
    const timer = setTimeout(() => setExpired(true), Math.max(0, Date.parse(request.expiresAt) - Date.now()));
    void invoke<McpRequestReview>("mcp_request_review", { requestId: request.id }).then(result => {
      if (live.current) {
        if (!validReview(request, result)) throw Error("The desktop returned a different request.");
        setReview(result);
      }
    }).catch(reason => {
      if (live.current) setProblem(text(nativeMessage(reason instanceof Error ? reason.message : reason, "The desktop could not open this request for review.")));
    });
    return () => clearTimeout(timer);
  }, [request]);

  useEffect(() => {
    if (!retracted) return;
    setEnded(true);
    initial.current?.focus();
  }, [retracted]);

  async function decide(accept: boolean, forSession = false) {
    if (!review || retracted || deciding.current || Date.parse(request.expiresAt) <= Date.now() || !available(review)) return;
    deciding.current = true;
    setBusy(true);
    setProblem("");
    try {
      const result = await invoke<McpRequestReview | null>("mcp_request_decide", {
        requestId: request.id, digest: review.digest, accept, ...(forSession && { forSession }),
      });
      const opens = accept && !request.preflight;
      if (opens ? !result || !sameDecision(review, result) : result !== null) throw Error("The desktop returned a different decision receipt.");
      if (!live.current) return;
      close();
      if (result) handoff(result);
    } catch (reason) {
      if (live.current) {
        setReview(undefined);
        setProblem(text(nativeMessage(reason instanceof Error ? reason.message : reason, "The decision could not be confirmed. Check the inbox before trying again.")));
      }
    } finally {
      deciding.current = false;
      if (live.current) { setBusy(false); refresh(); }
    }
  }

  return <dialog className="mcp-modal ai-inbox-review" aria-labelledby={title} ref={dialog} onCancel={event => { event.preventDefault(); if (!busy) close(); }}>
    <h2 id={title}>Review assistant request</h2><p>{operation ?? "Assistant request"}{assistant ? <> · <bdi>{text(assistant)}</bdi></> : null}</p>
    {review && !retracted && <>
      <dl className="ai-inbox-facts"><div><dt>Connection</dt><dd><bdi>{text(review.scope.connectionName)}</bdi></dd></div>
        <div><dt>Database</dt><dd><bdi>{text(review.scope.database)}</bdi></dd></div>
        <div><dt>Assistant registration</dt><dd><code>{text(request.clientId.slice(0, 8))}</code></dd></div>
        <div><dt>Engine</dt><dd>{text(review.scope.engine)}</dd></div><div><dt>Environment</dt><dd>{text(review.scope.environment)}</dd></div>
        <div><dt>Role</dt><dd><code>{text(review.scope.role)}</code></dd></div><div><dt>Connection revision</dt><dd>{review.scope.connectionRevision}</dd></div>
        {review.object && <div><dt>Object</dt><dd><bdi>{text(review.object.namespace)}</bdi> / <bdi>{text(review.object.name)}</bdi> · {text(review.object.kind)}</dd></div>}
        <div><dt>Expires</dt><dd><time dateTime={request.expiresAt}>{new Date(request.expiresAt).toLocaleTimeString()}</time></dd></div></dl>
      <h3>{request.preflight ? "Requested action" : "Request reason"}</h3><ExactDisclosureBody body={review.reason} multiline/>
      {review.sql !== null && <><h3>{request.preflight ? "Submitted SQL" : "Exact SQL draft"}</h3>
        {request.preflight ? <p>{share?.options.automaticRelease ? "Results within the limits will go directly to the assistant." :
          "DataStratum will hold the result until you decide whether to share it."}</p> : <p>Review this assistant-supplied text before running it. Opening the draft leaves it unsent in a new editor.</p>}
        <ExactDisclosureBody body={review.sql} multiline/></>}
      <p className="ai-decision-help"><strong>Allow for session</strong> covers {request.preflight ? "pending and future" : "future"} requests
        to <code>{request.operation}</code> on {request.operation === "compare_schemas" ? "this pair of databases" : "this database"},
        even with different {request.preflight && review.sql !== null ? "SQL" : "arguments"}. Pausing, expiry or disconnecting ends this permission.</p>
    </>}
    {expired && <p role="status">This request expired.</p>}
    {retracted && <p role="status">This request is no longer pending.</p>}
    {used && !retracted && <p role="status">The reviewed database session is unavailable in this window.</p>}
    {problem && <div className="mcp-notice" role="alert"><p>{problem}</p>
      {problem === wrongWindow && <p>Switch to the open window for <bdi>{text(request.connectionName)}</bdi> / <bdi>{text(request.database)}</bdi>, then select AI integrations to find the request.</p>}
    </div>}
    {!review && !problem && !expired && !retracted && <p role="status">Reading the exact request…</p>}
    <div className="mcp-actions"><button type="button" ref={initial} disabled={busy} onClick={close}>Close review</button>
      {review && !retracted && <><button type="button" disabled={busy || expired || used} onClick={() => void decide(false)}>{request.preflight ? "Deny" : "Decline request"}</button>
        <button type="button" disabled={busy || expired || used} onClick={() => void decide(true, true)}>Allow for session</button>
        <button type="button" className="mcp-primary" disabled={busy || expired || used} onClick={() => void decide(true)}>
          {request.preflight ? "Allow once" : request.operation === "open_table" ? "Open table" : request.operation === "open_diagram" ? "Open diagram" : "Open draft"}</button></>}
    </div>
  </dialog>;
}
