import { invoke } from "./native";
import { listen } from "@tauri-apps/api/event";
import { AI_STREAM_EVENT, MAX_AI_REPLY_BYTES, MAX_AI_SQL_DRAFT_BYTES } from "../../../packages/contracts/src/index";
import type { AiContextEntry, AiIndexQuery, AiPhase, AiRecipient, AiStreamEvent, AiTask, AiTurn } from "../../../packages/contracts/src/index";

import { validIndexPlan } from "./index-proposal-native";

const encoder = new TextEncoder();
const phases: AiPhase[] = ["firstReview", "toolRequested", "metadataReview", "firstSending", "metadataSending",
  "completed", "declined", "kept", "denied", "stale", "unavailable", "uncertain", "withheld", "stopped"];

function ensure(condition: unknown): asserts condition {
  if (!condition) throw new Error("The native reply does not match this assistant turn.");
}

function sameRecipient(a: AiRecipient, b: AiRecipient) {
  return a.id === b.id && a.endpoint === b.endpoint && a.label === b.label && a.model === b.model && a.local === b.local &&
    a.kind === b.kind && a.experimental === b.experimental;
}

export function releaseContext(sessionId: string, contextId: string) {
  return invoke<void>("ai_context_release", { sessionId, contextId });
}

export async function openContext(sessionId: string, schema: string, table: string) {
  const entry = await invoke<AiContextEntry>("ai_context_open", { sessionId, schema, table });
  ensure(entry.id && entry.role && Array.isArray(entry.columns) && Array.isArray(entry.recipients));
  ensure(entry.columns.every(c => c.name && c.nativeType && typeof c.nullable === "boolean"));
  ensure(new Set(entry.columns.map(c => c.name)).size === entry.columns.length);
  ensure(entry.recipients.every(r => r.id && r.label && r.model && r.endpoint && typeof r.local === "boolean" &&
    ["ollama", "openAiCompatible", "anthropic", "codex"].includes(r.kind) && typeof r.experimental === "boolean" && (!r.experimental || !r.local)));
  ensure(new Set(entry.recipients.map(r => r.id)).size === entry.recipients.length);
  return entry;
}

export type Choice = { recipient: AiRecipient; columns: string[]; indexQuery?: AiIndexQuery | null; task: AiTask };
function checked(t: AiTurn, entry: AiContextEntry, choice: Choice, id?: string) {
  ensure(t.id && t.contextId === entry.id && (!id || t.id === id) && phases.includes(t.phase));
  ensure(sameRecipient(t.recipient, choice.recipient) && Array.isArray(t.columns));
  const redacted = t.columns.length === 0 && !t.disclosure && t.metadata?.length === 0 &&
    !["firstReview", "toolRequested", "metadataReview", "firstSending", "metadataSending"].includes(t.phase);
  ensure(redacted || (t.columns.length === choice.columns.length && t.columns.every((c, i) => c === choice.columns[i])));
  ensure(Array.isArray(t.events) && t.events.every(e => typeof e === "string") && typeof t.message === "string");
  ensure(Array.isArray(t.metadata) && t.metadata.length <= t.columns.length &&
    new Set(t.metadata.map(c => c.name)).size === t.metadata.length &&
    t.metadata.every(c => t.columns.includes(c.name) && c.nativeType && typeof c.nullable === "boolean"));
  if (!redacted && choice.indexQuery) {
    const q = t.indexQuery;
    ensure(q && q.projection === choice.indexQuery.projection && q.equality === choice.indexQuery.equality &&
      q.ordering === choice.indexQuery.ordering && q.value === choice.indexQuery.value);
  } else if (!choice.indexQuery) ensure(!t.indexQuery && !t.proposalId);
  ensure(!t.proposalId || (t.phase === "completed" && typeof t.proposalId === "string"));
  // The task is fixed at review. Only a completed draft turn can carry a statement for an editor.
  ensure(t.task === choice.task);
  ensure(t.sqlDraft == null || (t.task === "draft" && t.phase === "completed" && typeof t.sqlDraft === "string" &&
    t.sqlDraft.trim() === t.sqlDraft && t.sqlDraft.length > 0 && encoder.encode(t.sqlDraft).byteLength <= MAX_AI_SQL_DRAFT_BYTES));
  ensure(!t.plan || validIndexPlan(t.plan));
  // Telemetry is numbers, a bounded reset time and a fixed error code. Nothing else is shown.
  const amount = (v: unknown) => v == null || (Number.isSafeInteger(v) && (v as number) >= 0);
  ensure(t.usage == null || (Number.isSafeInteger(t.usage.requests) && t.usage.requests >= 1 && amount(t.usage.inputTokens) && amount(t.usage.outputTokens)));
  const rate = t.rateLimit;
  ensure(rate == null || (amount(rate.requestsRemaining) && amount(rate.tokensRemaining) && amount(rate.retryAfterSeconds) && amount(rate.usedPercent) &&
    (rate.reset == null || /^[0-9A-Za-z.:+-]{1,64}$/.test(rate.reset))));
  const failure = t.failure;
  ensure(failure == null || (/^[a-z_]{1,64}$/.test(failure.code) && amount(failure.retryAfterSeconds) &&
    (failure.status == null || (Number.isSafeInteger(failure.status) && failure.status >= 100 && failure.status <= 599))));
  if (t.phase === "metadataReview") {
    ensure(t.metadata.length === t.columns.length);
    if (t.indexQuery) ensure(t.plan.length > 0);
  }
  if (t.phase === "firstReview" || t.phase === "metadataReview") {
    const disclosure = t.disclosure;
    ensure(disclosure && disclosure.id && disclosure.body && Number.isSafeInteger(disclosure.bytes) &&
      encoder.encode(disclosure.body).byteLength === disclosure.bytes);
  }
  return t;
}

export async function reviewContext(sessionId: string, entry: AiContextEntry, choice: Choice, localOnly: boolean, prompt: string) {
  ensure((!localOnly || choice.recipient.local) && entry.recipients.some(r => sameRecipient(r, choice.recipient)));
  ensure(choice.columns.length >= 1 && choice.columns.length <= 3 && choice.columns.every(c => entry.columns.some(v => v.name === c)));
  ensure((choice.task === "index") === !!choice.indexQuery);
  const turn = await invoke<AiTurn>("ai_context_review", { sessionId, contextId: entry.id, recipientId: choice.recipient.id,
    columns: choice.columns, localOnly, prompt, indexQuery: choice.indexQuery ?? null, task: choice.task });
  return checked(turn, entry, choice);
}

export async function takeAction(action: "send" | "allow" | "stop" | "status", sessionId: string, entry: AiContextEntry, turn: AiTurn) {
  const args = { sessionId, turnId: turn.id };
  if (action === "send") ensure((turn.phase === "firstReview" || turn.phase === "metadataReview") && turn.disclosure?.id);
  const next = await invoke<AiTurn>("ai_context_" + action, action === "send" ? { ...args, consentId: turn.disclosure!.id } : args);
  return checked(next, entry, turn, turn.id);
}

export type ReplyStream = { turnId: string; request: number; text: string };

/** Add one native stream event to the reply shown for `turnId`. Anything out of order is ignored. */
export function streamed(shown: ReplyStream | null, event: AiStreamEvent, turnId: string | null): ReplyStream | null {
  if (!turnId || event.turnId !== turnId || (shown?.turnId === turnId && shown.request > event.request)) return shown;
  const text = shown?.turnId === turnId && shown.request === event.request ? shown.text : "";
  if (event.offset !== text.length || encoder.encode(text + event.text).byteLength > MAX_AI_REPLY_BYTES) return shown;
  return { turnId, request: event.request, text: text + event.text };
}

/** Receive reply text for requests this window sent. Returns the function that stops listening. */
export function watchReplyStream(receive: (event: AiStreamEvent) => void) {
  const registration = listen<AiStreamEvent>(AI_STREAM_EVENT, ({ payload: e }) => {
    if (e && typeof e.turnId === "string" && typeof e.text === "string" && e.text.length > 0 && e.text.length <= MAX_AI_REPLY_BYTES &&
      Number.isSafeInteger(e.request) && e.request >= 1 && Number.isSafeInteger(e.offset) && e.offset >= 0) receive(e);
  }).catch(() => null);
  return () => { void registration.then(remove => remove?.()).catch(() => {}); };
}

export function issue(error: unknown, fallback: string) {
  return typeof error === "string" ? error.slice(0, 1024)
    : error instanceof Error && error.message.startsWith("The native reply") ? error.message : fallback;
}
