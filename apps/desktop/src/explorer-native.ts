import { invoke, type Target } from "./native";
import type { ConnectionDiscoveryPage, DatabaseWorkspace } from "../../../packages/contracts/src/index";

export async function discoverNames(kind: "databases" | "schemas" | "collections", workspace: string, target: Target, after: string | null) {
  const page = await invoke<ConnectionDiscoveryPage>("connection_" + kind, { sessionId: target.sessionId, after }, { workspace });
  if (!Array.isArray(page?.names) || page.names.length > 100
    || page.names.some(name => typeof name !== "string" || !name)
    || new Set(page.names).size !== page.names.length
    || (page.next !== null && (typeof page.next !== "string" || !page.next || page.next === after))
    || typeof page.limited !== "boolean" || (page.message !== null && typeof page.message !== "string")) {
    throw new Error("The server returned an invalid discovery page.");
  }
  return page;
}

export async function openDatabase(workspace: string, server: Target, database: string) {
  const result = await invoke<DatabaseWorkspace>(
    "workspace_open_database", { sessionId: server.sessionId, database }, { workspace },
  ).catch(reason => {
    if (reason && typeof reason === "object" && typeof reason.message === "string") {
      const code = typeof reason.serverCode === "number" ? ` (server code ${reason.serverCode})` : "";
      throw reason.message + code;
    }
    throw reason;
  });
  const target = result?.context?.state === "connected" ? result.context.target : null;
  if (!result?.workspaceKey || !target || target.database !== database
    || target.connectionId !== server.connectionId || target.connectionRevision !== server.connectionRevision) {
    throw new Error("The database session could not be matched to this server.");
  }
  return { workspace: result.workspaceKey, context: result.context, target };
}
