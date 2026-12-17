import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { McpInbox, McpPending } from "../../../packages/contracts/src/index";

// A pairing request exists only after an assistant asks for data. It starts
// `waiting`; a code exists only after the operator opens its review. The
// renderer never receives the code itself.
export type PairingRequest = McpPending;
export type PairingOutcomeKind = "confirmed" | "rejected" | "expired" | "attempts" | "disconnected" | "ended";

export function validRequest(value: unknown): value is PairingRequest {
  const r = value as PairingRequest;
  return !!r && typeof r.id === "string" && !!r.id && typeof r.label === "string" && typeof r.keyFingerprint === "string"
    && Number.isInteger(r.remainingSeconds) && r.remainingSeconds >= 0 && Number.isInteger(r.attemptsLeft) && r.attemptsLeft >= 0
    && (r.clientKeyFingerprint === null || typeof r.clientKeyFingerprint === "string")
    && (r.phase === "waiting" || r.phase === "codeShown")
    && (r.codeRemainingSeconds === null || (Number.isInteger(r.codeRemainingSeconds) && r.codeRemainingSeconds >= 0))
    && typeof r.group === "string" && Number.isInteger(r.sequence) && typeof r.dismissed === "boolean";
}
export const groupKey = (r: PairingRequest) => r.group || r.label;

// The host reports how each recent request ended. Anything it does not name
// is only "ended": the renderer does not guess.
const hostOutcomes: Record<string, PairingOutcomeKind> = {
  confirmed: "confirmed", rejected: "rejected", expired: "expired", attemptsExhausted: "attempts", disconnected: "disconnected",
};
function outcomesFrom(list: unknown): [string, PairingOutcomeKind][] {
  if (!Array.isArray(list)) return [];
  return list.flatMap((o: { requestId?: unknown; outcome?: unknown }) => typeof o?.requestId === "string" && typeof o.outcome === "string"
    ? [[o.requestId, Object.hasOwn(hostOutcomes, o.outcome) ? hostOutcomes[o.outcome] : "ended"] as [string, PairingOutcomeKind]] : []);
}
const ordered = (list: unknown) => Array.isArray(list) ? list.filter(validRequest).sort((a, b) => a.sequence - b.sequence) : [];

// Shared between the window notice and AI integrations so that a request has
// one review, whichever surface opened it.
type Store = { reviewing: string | null; hidden: ReadonlySet<string>; message: { text: string; serial: number } | null };
let store: Store = { reviewing: null, hidden: new Set(), message: null };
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
// Dismiss hides the notice only. The host records it for every window; hide
// it here at once so the notice does not wait for the next inbox read.
export async function dismissPairingNotice(ids: string[]) {
  update({ hidden: new Set([...store.hidden, ...ids]) });
  const { mcpNative } = await import("./mcp-clients-native");
  await Promise.allSettled(ids.map(id => mcpNative.dismiss(id)));
}
export function clearPairingMessage(serial: number) {
  if (store.message?.serial === serial) update({ message: null });
}
function pruneHidden(live: Set<string>) {
  if ([...store.hidden].some(id => !live.has(id))) update({ hidden: new Set([...store.hidden].filter(id => live.has(id))) });
}

export function outcomeMessage(kind: PairingOutcomeKind, label: string) {
  switch (kind) {
    case "confirmed": return `${label} is paired. It has no database access until you grant it in AI integrations.`;
    case "rejected": return `Request from ${label} rejected. The assistant can ask again later.`;
    case "expired": return `The request from ${label} expired. The assistant can ask again.`;
    case "attempts": return `The request from ${label} ended after too many incorrect codes, or a new code was asked for too often.`;
    case "disconnected": return `${label} disconnected before pairing finished.`;
    default: return `The request from ${label} ended. The assistant can ask again.`;
  }
}

// Every window reads its inbox, which lists pending pairing requests and how
// recent ones ended. While a review is open, the client state is read too,
// so the review follows its request without waiting for the next poll.
// Outcomes are kept for the life of the window, so a review that sees a
// request leave before the inbox reports it can still name the outcome.
export function usePairingRequests(inbox: McpInbox | undefined, reviewing: boolean) {
  const [requests, setRequests] = useState<PairingRequest[]>([]);
  const [outcomes, setOutcomes] = useState<ReadonlyMap<string, PairingOutcomeKind>>(new Map());
  const inflight = useRef<Promise<PairingRequest[] | null> | null>(null), again = useRef(false), active = useRef(true);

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
          latest = ordered(state.pending);
          setRequests(latest);
        } catch { /* Keep the last confirmed list; the next inbox poll retries. */ }
      } while (again.current && active.current);
      return latest;
    };
    inflight.current = run().finally(() => { inflight.current = null; });
    return inflight.current;
  }, []);

  useEffect(() => { active.current = true; return () => { active.current = false; }; }, []);
  useEffect(() => {
    if (!inbox) return;
    const next = ordered(inbox.pairing);
    setRequests(next);
    const reported = outcomesFrom(inbox.pairingEnded);
    setOutcomes(known => reported.every(([id, kind]) => known.get(id) === kind) ? known : new Map([...known, ...reported]));
    pruneHidden(new Set(next.map(r => r.id)));
    if (reviewing) void read();
  }, [inbox, reviewing, read]);
  return { requests, outcomes, read };
}

// Minutes and seconds, as the review shows its limits.
export function clock(seconds: number) {
  const s = Math.max(0, Math.floor(seconds));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}
