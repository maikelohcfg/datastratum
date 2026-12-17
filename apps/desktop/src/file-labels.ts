import { createContext, useContext } from "react";
import type { SessionContext } from "./native";

type LocalFile = { sessionId: string; name: string; path: string };
type Label = { sessionId: string; text: string };
export const FileLabels = createContext<ReadonlyMap<string, Label>>(new Map());

// Keep file paths out of ordinary labels. When names collide, show just enough
// parent directories to distinguish them. No display text is used for routing.
export function fileLabels(keys: string[], context: (key: string) => SessionContext | undefined) {
  const groups = new Map<string, { key: string; file: LocalFile; parts: string[] }[]>();
  for (const key of keys) {
    const source = context(key);
    if (source?.state !== "duckdb" && source?.state !== "duckdb_closed"
      && source?.state !== "sqlite" && source?.state !== "sqlite_closed") continue;
    const file = source.receipt;
    const name = file.name.normalize().toLowerCase();
    const group = groups.get(name) ?? [];
    const parts = file.path ? file.path.split(/[\\/]/u) : [file.name];
    group.push({ key, file, parts });
    groups.set(name, group);
  }
  const labels = new Map<string, Label>();
  for (const group of groups.values()) {
    if (group.length < 2) continue;
    let depth = 1;
    const distinct = new Set(group.map(row => row.parts.join("/"))).size;
    const suffix = (parts: string[]) => parts.slice(-depth).join("/");
    while (new Set(group.map(row => suffix(row.parts))).size < distinct) depth++;
    for (const row of group) {
      const text = suffix(row.parts);
      const same = group.filter(other => suffix(other.parts) === text);
      labels.set(row.key, { sessionId: row.file.sessionId,
        text: same.length === 1 ? text : `#${same.indexOf(row) + 1} · ${text}` });
    }
  }
  return labels;
}

export function useFileLabel() {
  const labels = useContext(FileLabels);
  return (workspaceId: string, sessionId: string, fallback: string) => {
    const label = labels.get(workspaceId);
    return label?.sessionId === sessionId ? label.text : fallback;
  };
}
