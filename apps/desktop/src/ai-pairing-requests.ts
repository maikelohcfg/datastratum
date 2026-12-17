import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { McpClientsState, McpInbox, McpPending } from "../../../packages/contracts/src/index";

// A pairing request exists only after an assistant asks for data. The host
// may add when it was made and whether the companion is showing its code.
// The renderer never receives the code itself.
export type PairingRequest = McpPending & { codeShown?: boolean; requestedAt?: string };
export type PairingOutcomeKind = "confirmed" | "rejected" | "expired" | "disconnected";
export type PairingOutcome = { id: string; label: string; outcome: PairingOutcomeKind; at?: string };
type HostState = McpClientsState & { pairingOutcomes?: PairingOutcome[] };
type HostInbox = McpInbox & { pairing?: PairingRequest[] };

const outcomeKinds = new Set<string>(["confirmed", "rejected", "expired", "disconnected"]);

function validRequest(value: unknown): value is PairingRequest {
  const r = value as PairingRequest;
  return !!r && typeof r.id === "string" && !!r.id && typeof r.label === "string" && typeof r.keyFingerprint === "string"
    && Number.isInteger(r.remainingSeconds) && r.remainingSeconds >= 0 && Number.isInteger(r.attemptsLeft) && r.attemptsLeft >= 0
    && (r.clientKeyFingerprint === null || typeof r.clientKeyFingerprint === "string")
    && (r.codeShown === undefined || typeof r.codeShown === "boolean")
    && (r.requestedAt === undefined || (typeof r.requestedAt === "string" && Number.isFinite(Date.parse(r.requestedAt))));
}

export function pairingFromState(state: McpClientsState) {
  const outcomes = ((state as HostState).pairingOutcomes ?? []).filter(o => o && typeof o.id === "string"
    && typeof o.label === "string" && outcomeKinds.has(o.outcome));
  return { requests: state.pending.filter(validRequest), outcomes };
}

// Shared between the window notice and AI integrations so that a request has
// one review and one dismissal, whichever surface opened it.
type Store = { reviewing: string | null; dismissed: ReadonlySet<string>; message: { text: string; serial: number } | null };
let store: Store = { reviewing: null, dismissed: new Set(), message: null };
const listeners = new Set<() => void>();
function update(next: Partial<Store>) {
  store = { ...store, ...next };
  for (const listener of listeners) listener();
}
const subscribe = (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener); }; };
export function usePairingStore() {
  return useSyncExternalStore(subscribe, () => store);
}
export function openPairingReview(id: string) { update({ reviewing: id }); }
export function closePairingReview(message?: string) {
  update({ reviewing: null, ...(message && { message: { text: message, serial: (store.message?.serial ?? 0) + 1 } }) });
}
export function dismissPairingNotice(ids: string[]) {
  update({ dismissed: new Set([...store.dismissed, ...ids]) });
}
export function clearPairingMessage(serial: number) {
  if (store.message?.serial === serial) update({ message: null });
}
// Forget dismissals for requests that ended so the set stays bounded.
function pruneDismissed(live: Set<string>) {
  if ([...store.dismissed].some(id => !live.has(id))) update({ dismissed: new Set([...store.dismissed].filter(id => live.has(id))) });
}

export function outcomeMessage(kind: PairingOutcomeKind | "attempts", label: string) {
  switch (kind) {
    case "confirmed": return `${label} is paired. It has no database access until you grant it in AI integrations.`;
    case "rejected": return `Request from ${label} rejected. The assistant can ask again later.`;
    case "expired": return `The request from ${label} expired. The assistant can ask again.`;
    case "attempts": return `The request from ${label} ended after too many incorrect codes.`;
    default: return `${label} disconnected before pairing finished.`;
  }
}

// The inbox is read in every window. Pairing details come from the inbox when
// the host includes them, otherwise from the client state while any request
// is pending, under review or has just ended.
export function usePairingRequests(inbox: McpInbox | undefined, reviewing: boolean) {
  const [requests, setRequests] = useState<PairingRequest[]>([]);
  const [outcomes, setOutcomes] = useState<PairingOutcome[]>([]);
  const [clients, setClients] = useState<McpClientsState["clients"]>([]);
  const inflight = useRef<Promise<PairingRequest[] | null> | null>(null), again = useRef(false), active = useRef(true), watching = useRef(false);
  const fromInbox = (inbox as HostInbox | undefined)?.pairing;

  // Resolve with the latest confirmed list, or null when the host could not be read.
  const read = useCallback((): Promise<PairingRequest[] | null> => {
    if (inflight.current) { again.current = true; return inflight.current; }
    const run = async () => {
      let latest: PairingRequest[] | null = null;
      do {
        again.current = false;
        try {
          const { mcpNative } = await import("./mcp-clients-native");
          const state = await mcpNative.state();
          if (!active.current) return null;
          const next = pairingFromState(state);
          setRequests(next.requests);
          setOutcomes(next.outcomes);
          setClients(state.clients);
          watching.current = next.requests.length > 0;
          latest = next.requests;
        } catch { /* Keep the last confirmed list; the next inbox poll retries. */ }
      } while (again.current && active.current);
      return latest;
    };
    inflight.current = run().finally(() => { inflight.current = null; });
    return inflight.current;
  }, []);

  useEffect(() => { active.current = true; return () => { active.current = false; }; }, []);
  useEffect(() => {
    if (Array.isArray(fromInbox)) {
      setRequests(fromInbox.filter(validRequest));
      if (reviewing) void read();
      return;
    }
    if (!inbox) return;
    // Read once more after the last request leaves so the review sees its outcome.
    if (inbox.pending > 0 || reviewing || watching.current) void read();
  }, [inbox, fromInbox, reviewing, read]);
  useEffect(() => { if (inbox) pruneDismissed(new Set(requests.map(r => r.id))); }, [inbox, requests]);
  return { requests, outcomes, clients, read };
}
