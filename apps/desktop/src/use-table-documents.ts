import { useCallback, useEffect, useRef, useState } from "react";
import type { ObjectSummary, TableDataInfo, TableQuery } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { nativeMessage } from "./sql-native";
import { checkedTable, tableNative } from "./table-native";
import { useDocumentTabFocus } from "./workspace-documents";

export type TableDocument = ObjectSummary & {
  key: string;
  schema: string;
  target: Target;
  table?: TableDataInfo;
  query?: TableQuery;
  source?: string;
  error?: string;
  dirty: boolean;
  status: string;
  builderOpen?: boolean;
  transferOpen?: boolean;
  compareOpen?: boolean;
  aiOpen?: boolean;
  importOpen?: boolean;
  importStatus?: string;
  importRefresh?: string;
  builderDirty?: boolean;
  closing?: boolean;
};

export const aiContextKey = (key: string) => "ai-context-" + key;
export const customerCompareKey = (key: string) => "customer-compare-" + key;
export const transferKey = (key: string) => "transfer-" + key;
export const importKey = (key: string) => "import-" + key;
export const builderKey = (documentKey: string) => "builder-" + documentKey;

export function useTableDocuments(
  target: Target | null,
  selected: string | null,
  select: (key: string | null) => void
) {
  const focus = useDocumentTabFocus();
  const [documents, setDocuments] = useState<TableDocument[]>([]);
  const [confirm, setConfirm] = useState<string | null>(null);
  const [message, setMessage] = useState("");
  const current = useRef(documents);
  const mounted = useRef(true);
  const opening = useRef(new Set<string>());
  const following = useRef(new Map<string, { key: string; request: string }>());
  const closing = useRef(new Set<string>());
  const generation = useRef(target?.sessionId);
  generation.current = target?.sessionId;
  const active = useRef(selected);
  active.current = selected;
  const update = useCallback((f: (docs: TableDocument[]) => TableDocument[]) => {
    const next = f(current.current);
    current.current = next;
    setDocuments(next);
  }, []);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const present = (doc: TableDocument) =>
    mounted.current && generation.current === doc.target.sessionId && current.current.some(d => d.key === doc.key);

  async function load(doc: TableDocument) {
    if (opening.current.has(doc.key)) return;
    opening.current.add(doc.key);
    try {
      const info = checkedTable(
        await tableNative.open(doc.target.sessionId, doc.key, doc.schema, doc.name),
        doc.target
      );
      if (!present(doc) || info.schema !== doc.schema || info.name !== doc.name) {
        await tableNative.close(doc.target.sessionId, info.tabId);
        throw new Error("The requested table changed while opening.");
      }
      update(docs =>
        docs.map(d => (d.key === doc.key ? { ...d, table: info, error: undefined, status: "Idle" } : d))
      );
    } catch (err) {
      if (mounted.current)
        update(docs =>
          docs.map(d =>
            d.key === doc.key
              ? { ...d, status: "Unavailable", error: nativeMessage(err, "Couldn’t open the Data session.") }
              : d
          )
        );
    } finally {
      opening.current.delete(doc.key);
    }
  }

  function inspect(object: ObjectSummary, fresh = false, schema = target?.schema) {
    if (!target || !schema) return;
    const existing = current.current
      .slice()
      .reverse()
      .find(d => !d.source && d.name === object.name && d.schema === schema);
    if (!fresh && existing) {
      select(existing.key);
      focus(`object-tab-${existing.key}`);
      if (existing.error) void load(existing);
      return;
    }
    const doc: TableDocument = {
      name: object.name,
      kind: object.kind,
      schema,
      key: crypto.randomUUID(),
      target,
      dirty: false,
      status: "Opening",
    };
    update(docs => [...docs, doc]);
    select(doc.key);
    focus(`object-tab-${doc.key}`);
    void load(doc);
  }

  async function follow(doc: TableDocument, row: string, fk: number) {
    if (!doc.table || !present(doc)) return;
    const intent = JSON.stringify([doc.key, row, fk]);
    const request = following.current.get(intent)?.request ?? crypto.randomUUID();
    following.current.set(intent, { key: doc.key, request });
    const destination = await tableNative.follow(doc.target.sessionId, request, doc.table.tabId, row, fk);
    following.current.delete(intent);
    if (!destination) {
      if (present(doc)) setMessage("This row has no related value for that foreign key.");
      return;
    }
    const table = checkedTable(destination.table, doc.target);
    if (!present(doc)) {
      await tableNative.close(doc.target.sessionId, table.tabId);
      return;
    }
    const next: TableDocument = {
      key: table.tabId,
      name: table.name,
      schema: table.schema,
      kind: table.kind,
      target: doc.target,
      dirty: false,
      status: "Idle",
      source: doc.key,
      table,
      query: destination.query,
    };
    update(docs => [...docs, next]);
    if (active.current === doc.key) select(next.key);
  }

  async function close(key: string, approved = false) {
    const docs = current.current,
      doc = docs.find(d => d.key === key);
    if (!doc || closing.current.has(key)) return;
    if ((doc.dirty || doc.builderDirty) && !approved) {
      setConfirm(key);
      return;
    }
    setConfirm(null);
    closing.current.add(key);
    update(tabs => tabs.map(tab => tab.key === key ? { ...tab, closing: true } : tab));
    try {
      for (const [intent, pending] of following.current) {
        if (pending.key === doc.key) {
          await tableNative.release(doc.target.sessionId, pending.request);
          following.current.delete(intent);
        }
      }
      const notice = doc.table
        ? await tableNative.close(doc.target.sessionId, doc.table.tabId)
        : await tableNative.release(doc.target.sessionId, doc.key);
      if (!mounted.current) return;
      if (notice) setMessage(notice);
      const latest = current.current,
        index = latest.findIndex(d => d.key === key);
      const rest = latest.filter(d => d.key !== key);
      update(() => rest);
      if (active.current === key || active.current === builderKey(key) || active.current === importKey(key) || active.current === transferKey(key) || active.current === customerCompareKey(key) || active.current === aiContextKey(key)) {
        const next = rest.find(d => d.key === doc.source) ?? rest[Math.min(index, rest.length - 1)];
        select(next?.key ?? null);
        if (next) focus(`object-tab-${next.key}`);
        else focus("workspace-tab", "workspace-panel");
      }
    } catch (e) {
      if (mounted.current) {
        update(tabs => tabs.map(tab => tab.key === key ? { ...tab, closing: false } : tab));
        setMessage(nativeMessage(e, "Close was not confirmed. Close the same Data tab again to check its release."));
      }
    } finally {
      closing.current.delete(key);
    }
  }
  const report = useCallback(
    (key: string, field: "dirty" | "builderDirty" | "transferOpen" | "compareOpen" | "aiOpen" | "importOpen" | "importStatus" | "importRefresh" | "status", value: boolean | string) => {
      if (current.current.some(d => d.key === key && d[field] !== value))
        update(docs => docs.map(d => (d.key === key ? { ...d, [field]: value } : d)));
    },
    [update]
  );
  function setBuilder(key: string, open: boolean) {
    const doc = current.current.find(d => d.key === key);
    if (!doc?.table || doc.closing) return;
    if (doc.builderOpen !== open) {
      update(tabs => tabs.map(tab => tab.key === key ? { ...tab, builderOpen: open, builderDirty: false } : tab));
    }
  }
  function ownsBuilder(doc: TableDocument) {
    return mounted.current && generation.current === doc.target.sessionId && current.current.some(
      tab => tab.key === doc.key && tab.table?.tabId === doc.table?.tabId && tab.builderOpen && !tab.closing
    );
  }
  return { documents, inspect, follow, close, confirm, setConfirm, message, setMessage, report, load, setBuilder, ownsBuilder };
}
