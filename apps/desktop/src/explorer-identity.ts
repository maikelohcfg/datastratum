import type { DiagramEngine } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { keyFamily, type SessionContext, type Target } from "./native";

export type ExplorerObject = {
  engine: DiagramEngine;
  sessionId: string;
  database: string;
  schema: string;
  name: string;
  kind: "relation" | "collection" | "keys" | "key" | "file";
  label?: string;
};

export type ScopedExplorerObject = { workspace: string; object: ExplorerObject };
export type ExplorerReveal = ScopedExplorerObject & { serial: number; openRows?: boolean };

export const explorerObjectKey = ({ engine, sessionId, database, schema, name, kind }: ExplorerObject) =>
  JSON.stringify([engine, sessionId, database, schema, name, kind]);

export function networkObject(target: Target, schema: string, name: string, kind: ExplorerObject["kind"] = "relation", label?: string): ExplorerObject {
  const reported = target.engine.toLowerCase();
  const keyEngine = keyFamily(target.engine)?.toLowerCase() as "redis" | "valkey" | undefined;
  const engine = target.mysqlIdentity?.family ?? keyEngine ?? (reported.startsWith("mariadb") ? "mariadb" : reported.startsWith("mysql") ? "mysql"
      : reported.startsWith("mongodb") ? "mongodb" : reported.startsWith("sql server") ? "sqlserver" : "postgres");
  return { engine, sessionId: target.sessionId, database: target.database, schema, name, kind, label };
}

export function localObject(engine: "sqlite" | "duckdb", sessionId: string, database: string, schema: string, name: string, kind: "relation" | "file" = "relation"): ExplorerObject {
  return { engine, sessionId, database, schema, name, kind };
}

export function ownsExplorerObject(context: SessionContext | undefined, object: ExplorerObject) {
  if (context?.state === "connected") {
    const owner = networkObject(context.target, "", "");
    return owner.sessionId === object.sessionId && owner.database === object.database && owner.engine === object.engine;
  }
  if (context?.state === "sqlite" || context?.state === "duckdb") {
    return context.state === object.engine && context.receipt.sessionId === object.sessionId;
  }
  return false;
}

export function explorerObjectName(object: ExplorerObject) {
  return object.label ?? [object.schema, object.name].filter(Boolean).map(name => catalogText(name).text).join(".");
}

export function qualifiedExplorerName(object: ExplorerObject) {
  const quote = object.engine === "mysql" || object.engine === "mariadb" ? "`" : '"';
  const names = object.engine === "sqlserver" ? [object.database, object.schema, object.name]
    : object.kind === "collection" ? [object.database, object.name] : [object.schema, object.name];
  return names.filter(Boolean).map(name => object.engine === "sqlserver" && object.kind === "relation"
    ? "[" + name.replaceAll("]", "]]") + "]" : object.kind === "relation"
      ? quote + name.replaceAll(quote, quote + quote) + quote : name).join(".");
}
