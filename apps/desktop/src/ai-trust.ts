import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { McpAssistantApproveResult, McpAssistantEndpoint, McpAssistantEnded, McpAssistantLogin, McpAssistantTrust, McpAssistantTrustView, McpAssistantsState } from "../../../packages/contracts/src/index";
import { invoke } from "./native";

// Assistants that sign in through the local endpoint (ADR 0027). The renderer
// never receives a sign-in code, a token or a session header value: it sends
// only the digits the operator typed. Every name here is text the app chose
// for itself.

function check(test: unknown): asserts test {
  if (!test) throw new Error("Invalid assistant sign-in state");
}
const trustLevels = ["sessionOnly", "day", "untilRevoked"];
const seconds = (n: unknown) => Number.isSafeInteger(n) && (n as number) >= 0;
const optionalText = (s: unknown) => s === null || typeof s === "string";

function checkedEndpoint(e: McpAssistantEndpoint) {
  check(e && ["off", "on", "unavailable", "portInUse", "failed"].includes(e.status));
  check((e.port === null || seconds(e.port)) && optionalText(e.url) && optionalText(e.message) && optionalText(e.warning));
  check(e.url === null || e.url === `http://127.0.0.1:${e.port}/mcp`);
  return e;
}
function checkedState(s: McpAssistantsState) {
  check(s && Array.isArray(s.logins) && Array.isArray(s.trusts) && Array.isArray(s.ended) && optionalText(s.storeError));
  checkedEndpoint(s.endpoint);
  check(s.logins.every(l => l.id && typeof l.id === "string" && typeof l.clientName === "string" && seconds(l.redirectPort)
    && seconds(l.remainingSeconds) && seconds(l.attemptsLeft)));
  check(new Set(s.logins.map(l => l.id)).size === s.logins.length && new Set(s.trusts.map(t => t.id)).size === s.trusts.length);
  check(s.trusts.every(t => t.id && typeof t.id === "string" && typeof t.clientName === "string" && trustLevels.includes(t.trust)
    && seconds(t.createdAt) && (t.expiresAt === null || seconds(t.expiresAt)) && typeof t.disabled === "boolean"
    && typeof t.removalPending === "boolean" && typeof t.restartRestores === "boolean"
    && Array.isArray(t.sessions) && t.sessions.every(x => x.id && typeof x.id === "string" && seconds(x.openedAt) && typeof x.busy === "boolean")));
  check(s.ended.every(e => typeof e.trustId === "string" && optionalText(e.sessionId) && typeof e.clientName === "string"
    && typeof e.reason === "string" && seconds(e.at)));
  return s;
}

export const trustNative = {
  state: async () => checkedState(await invoke<McpAssistantsState>("mcp_assistants_state")),
  endpoint: async (enabled: boolean) => checkedEndpoint(await invoke<McpAssistantEndpoint>("mcp_assistants_endpoint_set", { enabled })),
  async approve(id: string, typedCode: string, trust: McpAssistantTrust) {
    const result = await invoke<McpAssistantApproveResult>("mcp_assistants_login_approve", { id, typedCode, trust });
    check(result && (result.kind === "approved" || result.kind === "ended" || result.kind === "wrongCode" && seconds(result.attemptsLeft)));
    return result;
  },
  deny: (id: string) => invoke<void>("mcp_assistants_login_deny", { id }),
  revoke: (id: string) => invoke<void>("mcp_assistants_revoke_trust", { id }),
  async endSession(id: string) {
    const ended = await invoke<boolean>("mcp_assistants_end_session", { id });
    check(typeof ended === "boolean");
    return ended;
  },
};

// One reader per window, like the assistant inbox. It reads quickly while a
// sign-in waits or a part that shows trust is in front, every 5 seconds while
// sign-in is on, and slowly while it is off, only to notice that another
// window turned it on. Hidden windows stop.
// After a failed read, `state` is the last confirmed one.
export type TrustReading = { state?: McpAssistantsState; failed: boolean };
type Listener = { focused: boolean; set: (reading: TrustReading) => void };
const reader = {
  listeners: new Set<Listener>(),
  reading: { failed: false } as TrustReading,
  key: "", busy: false, queued: false,
  timer: undefined as ReturnType<typeof setTimeout> | undefined,
};
function publish(reading: TrustReading) {
  reader.reading = reading;
  for (const listener of reader.listeners) listener.set(reading);
}
function poll() {
  const r = reader;
  if (!r.listeners.size || document.visibilityState === "hidden") return;
  if (r.busy) { r.queued = true; return; }
  clearTimeout(r.timer);
  r.busy = true;
  void trustNative.state().then(state => {
    const key = JSON.stringify(state);
    if (r.key !== key || r.reading.failed) { r.key = key; publish({ state, failed: false }); }
  }).catch(() => { if (!r.reading.failed) publish({ ...r.reading, failed: true }); }).finally(() => {
    r.busy = false;
    if (!r.listeners.size) return;
    if (r.queued) { r.queued = false; poll(); return; }
    const { state } = r.reading;
    const quick = !!state?.logins.length || [...r.listeners].some(l => l.focused);
    r.timer = setTimeout(poll, quick ? 1200 : state?.endpoint.status === "on" ? 5000 : 15000);
  });
}
export function useAssistantTrust(focused: boolean) {
  const [reading, setReading] = useState<TrustReading>(() => reader.reading);
  const listener = useRef<Listener>({ focused, set: setReading }).current;
  listener.focused = focused;
  const refresh = useCallback(() => poll(), []);
  useEffect(() => {
    if (!isTauri()) return;
    const first = !reader.listeners.size;
    reader.listeners.add(listener);
    if (first) {
      window.addEventListener("focus", poll);
      document.addEventListener("visibilitychange", poll);
      poll();
    } else listener.set(reader.reading);
    return () => {
      reader.listeners.delete(listener);
      if (reader.listeners.size) return;
      clearTimeout(reader.timer);
      reader.queued = false;
      window.removeEventListener("focus", poll);
      document.removeEventListener("visibilitychange", poll);
    };
  }, [listener]);
  useEffect(() => { if (focused) poll(); }, [focused]);
  return { ...reading, refresh };
}

// The sign-in review is shared by the window notice and AI integrations, so a
// request has one review whichever part opened it. Hiding a notice hides it in
// this window only; the request ends by itself within five minutes.
type Store = { reviewing: string | null; hidden: ReadonlySet<string>; message: { text: string; serial: number } | null };
let store: Store = { reviewing: null, hidden: new Set(), message: null };
const subscribers = new Set<() => void>();
function update(next: Partial<Store>) {
  store = { ...store, ...next };
  for (const subscriber of subscribers) subscriber();
}
const subscribe = (subscriber: () => void) => { subscribers.add(subscriber); return () => { subscribers.delete(subscriber); }; };
export const useSignInStore = () => useSyncExternalStore(subscribe, () => store);
export const openSignInReview = (id: string) => update({ reviewing: id });
export function closeSignInReview(message?: string) {
  update({ reviewing: null, ...(message && { message: { text: message, serial: (store.message?.serial ?? 0) + 1 } }) });
}
export const dismissSignInNotice = (ids: string[]) => update({ hidden: new Set([...store.hidden, ...ids]) });
export function clearSignInMessage(serial: number) {
  if (store.message?.serial === serial) update({ message: null });
}

export const trustName: Record<McpAssistantTrust, string> = {
  sessionOnly: "This session only", day: "For 24 hours", untilRevoked: "Until revoked",
};
// Newest first, only for what the operator did not just do here.
export const endReason: Record<McpAssistantEnded["reason"], string> = {
  client: "The assistant closed this session",
  operator: "Ended in DataStratum",
  expired: "24 hours passed",
  idle: "Unused for 30 minutes",
  disconnected: "Its database access ended. The assistant can open a new session without access",
  sessionEnded: "Its one session ended",
  tokenReuse: "A sign-in token was used twice, which can mean it was copied. Sign in again from the assistant",
  endpointOff: "Assistant sign-in was turned off",
};
export type { McpAssistantLogin, McpAssistantTrust, McpAssistantTrustView, McpAssistantsState };
