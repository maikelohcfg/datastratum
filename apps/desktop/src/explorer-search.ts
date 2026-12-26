import { createContext, useContext, useLayoutEffect, useSyncExternalStore } from "react";
import { catalogText } from "./catalog-identifier";
import type { Command } from "./command-search";
import type { ObjectRow } from "./explorer";
import { explorerObjectKey, type ExplorerObject } from "./explorer-identity";

type Branch = { workspace: string; rows: ObjectRow[] };
type Search = {
  index: ReturnType<typeof createExplorerIndex>;
  description: (workspace: string, object: ExplorerObject) => { text: string; production: boolean } | null;
  unavailable: () => void;
  open: () => void;
};

// Reuse mounted catalog pages, including virtualized rows outside the viewport.
// Neither text entry nor opening the chooser performs catalog or data reads.
export function createExplorerIndex() {
  const branches = new Set<Branch>();
  const listeners = new Set<() => void>();
  let version = 0;
  function notify() { ++version; listeners.forEach(listener => listener()); }
  return {
    branches,
    mount(branch: Branch) {
      branches.add(branch);
      notify();
      return () => { branches.delete(branch); notify(); };
    },
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    version: () => version,
  };
}

export const ExplorerSearch = createContext<Search | null>(null);

export function useExplorerBranch(workspace: string | undefined, rows: ObjectRow[]) {
  const index = useContext(ExplorerSearch)?.index;
  useLayoutEffect(() => {
    if (index && workspace && rows.length) return index.mount({ workspace, rows });
  }, [index, workspace, rows]);
}

const empty = () => () => {};
const zero = () => 0;
const limit = 50;

export function useExplorerMatches(input: string, mode: "data" | "commands" | null) {
  const search = useContext(ExplorerSearch);
  const query = input.trim().toLowerCase();
  const active = search && (mode === "data" || (mode === "commands" && query)) ? search : null;
  useSyncExternalStore(active?.index.subscribe ?? empty, active?.index.version ?? zero);
  const matches: Command[] = [];
  if (!active) return { matches, more: false };
  const seen = new Set<string>();
  const terms = query.split(/\s+/);
  for (const branch of active.index.branches) {
    const { workspace, rows } = branch;
    let owner: ReturnType<typeof active.description> = null;
    let previous: ExplorerObject | undefined;
    for (const row of rows) {
      const { object } = row;
      if (!object || row.disabled || object.kind === "key") continue;
      if (!previous || previous.sessionId !== object.sessionId || previous.engine !== object.engine || previous.database !== object.database) {
        owner = active.description(workspace, object);
        previous = object;
      }
      if (!owner) continue;
      const scope = owner.text;
      const label = row.label ?? catalogText(row.name).text;
      const detail = [scope, object.schema && object.schema !== object.database && catalogText(object.schema).text, row.catalogOnly ? "Catalog" : ""].filter(Boolean).join(" · ");
      const combined = (label + " " + detail).toLowerCase();
      if (!terms.every(term => combined.includes(term))) continue;
      const identity = JSON.stringify([workspace, explorerObjectKey(object)]);
      if (seen.has(identity)) continue;
      if (matches.length === limit) return { matches, more: true };
      seen.add(identity);
      matches.push({
        identity, label, detail, production: owner.production,
        run: () => {
          // An asynchronous page replacement can remove this row while the
          // chooser is open. Never resolve a replacement by display name.
          if (!active.index.branches.has(branch) || active.description(workspace, object)?.text !== scope) {
            active.unavailable();
            return;
          }
          row.run();
        },
      });
    }
  }
  return { matches, more: false };
}
