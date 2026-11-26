import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import type {
  EditorParameterStatement,
  HistoryDetail,
  HistoryEntry,
  HistoryPolicy,
} from "../../../packages/contracts/src/index";
import { editorApi } from "./sql-native";
import { historyApi } from "./query-history-native";

export type HistoryChange =
  | { kind: "policy"; policy: HistoryPolicy }
  | { kind: "delete"; id: string }
  | { kind: "clear" };
type Template = { detail: HistoryDetail; parameters: EditorParameterStatement[] | null };

export function useQueryHistory(sessionId: string, readDetail: boolean) {
  const [policy, setPolicy] = useState<HistoryPolicy | null>(null);
  const [rows, setRows] = useState<HistoryEntry[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [template, setTemplate] = useState<Template | null>(null);
  const [loading, setLoading] = useState(true);
  const [more, setMore] = useState(false);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const [detailError, setDetailError] = useState("");
  const [message, setMessage] = useState("");
  const [detailVersion, updateDetail] = useState(0);
  const live = useRef(false),
    generation = useRef(0),
    detailGeneration = useRef(0);
  const busy = useRef(false),
    pageLock = useRef(false),
    cursor = useRef<string | null>(null);
  const chosen = useRef<string | null>(null);
  const session = useRef(sessionId);
  session.current = sessionId;

  function choose(id: string | null) {
    if (chosen.current !== id) {
      chosen.current = id;
      detailGeneration.current++;
      setSelected(id);
      setTemplate(null);
      setDetailError("");
    }
  }
  function select(id: string) {
    if (!busy.current && !loading) choose(id);
  }

  const refresh = useCallback(
    async (preferred?: string | null) => {
      const token = ++generation.current;
      detailGeneration.current++;
      cursor.current = null;
      pageLock.current = false;
      setNext(null);
      setMore(false);
      setLoading(true);
      setPolicy(null);
      setRows([]);
      setTemplate(null);
      setDetailError("");
      setError("");
      const current = () => live.current && session.current === sessionId && generation.current === token;
      try {
        const p = await historyApi.policy(sessionId);
        if (!current()) return;
        const page = p.enabled ? await historyApi.page(sessionId, null) : { entries: [], next: null };
        if (!current()) return;
        const id = preferred === undefined ? chosen.current : preferred;
        setPolicy(p);
        setRows(page.entries);
        cursor.current = page.next;
        setNext(page.next);
        choose(page.entries.some(e => e.id === id) ? id : (page.entries[0]?.id ?? null));
        updateDetail(v => v + 1);
      } catch {
        if (current()) setError("Couldn’t read query history for this connection revision.");
      } finally {
        if (current()) setLoading(false);
      }
    },
    [sessionId],
  );

  useLayoutEffect(() => {
    live.current = true;
    void refresh();
    return () => {
      live.current = false;
      generation.current++;
      detailGeneration.current++;
    };
  }, [refresh]);

  useEffect(() => {
    if (!selected || loading || !policy?.enabled || !readDetail) return;
    const token = ++detailGeneration.current;
    const current = () =>
      live.current &&
      session.current === sessionId &&
      chosen.current === selected &&
      detailGeneration.current === token;
    setDetailError("");
    setTemplate(null);
    void (async () => {
      try {
        const detail = await historyApi.detail(sessionId, selected);
        if (!current()) return;
        if (!detail) {
          setDetailError("This entry expired or was deleted. Refresh history to update the list.");
          return;
        }
        if (detail.entry.id !== selected) throw new Error("Entry changed");
        // The scoped native receipt is authoritative, including a newer running/terminal state.
        setRows(previous => previous.map(r => (r.id === selected ? detail.entry : r)));
        setTemplate({ detail, parameters: null });
        if (detail.template) {
          const source = detail.template;
          try {
            const parameters = await editorApi.describeParameters({
              source,
              start: 0,
              end: source.length,
              scope: "all",
            });
            if (current()) setTemplate({ detail, parameters });
          } catch {
            /* A safe SQL draft can still be opened. Its editor will review current parameters. */
          }
        }
      } catch {
        if (current()) setDetailError("Couldn’t read this history entry. Refresh history to check again.");
      }
    })();
    return () => {
      detailGeneration.current++;
    };
  }, [selected, policy?.enabled, loading, detailVersion, readDetail, sessionId]);

  async function loadMore() {
    const before = cursor.current;
    if (!before || pageLock.current || busy.current || loading) return;
    const token = generation.current;
    const current = () => live.current && session.current === sessionId && generation.current === token;
    pageLock.current = true;
    setMore(true);
    setError("");
    try {
      const result = await historyApi.page(sessionId, before);
      if (!current()) return;
      setRows(old => {
        const seen = new Set(old.map(r => r.id));
        return [...old, ...result.entries.filter(r => !seen.has(r.id))];
      });
      cursor.current = result.next;
      setNext(result.next);
      setMessage("Older statements loaded.");
    } catch {
      if (current()) setError("Couldn’t load older statements. Refresh history to read a current page.");
    } finally {
      if (current()) {
        pageLock.current = false;
        setMore(false);
      }
    }
  }
  async function change(action: HistoryChange) {
    if (busy.current || loading || !policy) return;
    busy.current = true;
    setPending(true);
    setMessage("");
    ++generation.current;
    ++detailGeneration.current;
    let notice = "";
    try {
      if (action.kind === "policy") {
        await historyApi.settings(sessionId, action.policy);
        notice = action.policy.enabled
          ? "History settings saved."
          : "Recording off. History for this revision was cleared.";
      } else if (action.kind === "clear") {
        await historyApi.clear(sessionId);
        notice = "History cleared. Recording is on.";
      } else {
        const removed = await historyApi.delete(sessionId, action.id);
        notice = removed ? "History entry deleted." : "This entry was already absent.";
      }
    } catch {
      notice = "The history change could not be confirmed. Check the current history before trying again.";
    } finally {
      if (live.current && session.current === sessionId) {
        await refresh();
        if (live.current && session.current === sessionId) {
          setMessage(notice);
          busy.current = false;
          setPending(false);
        }
      }
    }
  }
  return {
    policy,
    rows,
    next,
    selected,
    template: template?.detail.entry.id === selected ? template : null,
    loading,
    more,
    pending,
    error,
    detailError,
    message,
    select,
    loadMore,
    change,
    refresh: () => {
      if (!busy.current) void refresh();
    },
  };
}
