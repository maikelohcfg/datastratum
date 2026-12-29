import { invoke } from "./native";
import type { SqliteFileChoice, SqliteFileError, SqliteFileReceipt, WorkbenchContext } from "../../../packages/contracts/src/index";

export type FileSelection = SqliteFileChoice;
export type FileReceipt = SqliteFileReceipt;
export type FileIntent = FileSelection["intent"];
export type FileAccess = FileReceipt["access"];
const titles: Record<SqliteFileError["kind"], string> = {
  missing: "File moved or missing", replaced: "File changed at this location", protected: "Private DataStratum file",
  invalid: "File format unavailable", permission: "File access denied", occupied: "A file already exists here",
  uncertain: "Creation outcome unconfirmed", unavailable: "File operation unavailable", stale: "File selection expired", busy: "Session already open",
};

export function nativeProblem(error: unknown): error is SqliteFileError {
  return !!error && typeof error === "object" && "kind" in error && typeof error.kind === "string"
    && Object.hasOwn(titles, error.kind) && "message" in error && typeof error.message === "string";
}
export function fileProblem(error: unknown, creating: boolean) {
  const detail = nativeProblem(error) ? error : undefined;
  const uncertain = creating && (!detail || detail.kind === "uncertain");
  const code = [detail?.symbol, detail?.code].filter(value => value != null).join(" · ");
  return {
    title: uncertain ? titles.uncertain : titles[detail?.kind ?? "unavailable"],
    message: uncertain ? "Use Open existing to inspect the destination before creating another database."
      : detail?.message ?? "The native operation could not be confirmed. Choose the file again.",
    code, uncertain, allowReadOnly: detail?.kind === "permission" && !creating,
  };
}

function admitted(context: WorkbenchContext, selected: FileSelection, access: FileAccess, requestId: string) {
  if (context.state !== "sqlite" || !context.receipt) return null;
  const receipt = context.receipt;
  return receipt.selectionId === selected.selectionId && receipt.requestId === requestId
    && receipt.access === access && receipt.name === selected.name && receipt.path === selected.path
    && receipt.created === (selected.intent === "create") && !!receipt.sessionId && !!receipt.sqliteVersion
    && /^\d+$/.test(receipt.sizeBytes) ? receipt : null;
}
/** Read one workspace's status. A pane names its own workspace, never the one on screen. */
const read = (workspace?: string | null) => invoke<WorkbenchContext>("workbench_context", { retry: false }, { workspace });
export const sqliteApi = {
  async sample(workspace: string) {
    const requestId = crypto.randomUUID();
    const matches = (result: WorkbenchContext | null) => result?.state === "sqlite" && result.receipt?.sample
      && result.receipt.requestId === requestId && !!result.receipt.sessionId && result.receipt.access === "read_write"
      ? result : null;
    try {
      const result = matches(await invoke<WorkbenchContext>("sqlite_sample_open", { requestId }, { workspace }));
      if (result) return result;
    } catch (error) {
      if (nativeProblem(error) && error.kind !== "uncertain") throw error;
    }
    // A lost acknowledgement must never create another sample or adopt an unrelated file.
    const existing = matches(await read(workspace).catch(() => null));
    if (existing) return existing;
    throw { kind: "uncertain", message: "The sample could not be confirmed. Check Explorer before trying again.",
      code: null, symbol: null } satisfies SqliteFileError;
  },
  async pick(intent: FileIntent, workspace?: string | null) {
    const selected = await invoke<FileSelection | null>("sqlite_file_pick", { intent }, { workspace });
    if (!selected) return null;
    if (selected.intent !== intent || !selected.selectionId || !selected.name || !selected.path) {
      if (selected.selectionId) await sqliteApi.discard(selected.selectionId, workspace);
      throw new Error("File selection unavailable");
    }
    return selected;
  },
  discard: (selectionId: string, workspace?: string | null) => invoke<void>("sqlite_file_forget", { selectionId }, { workspace }),
  async open(selected: FileSelection, access: FileAccess, workspace?: string | null) {
    const requestId = crypto.randomUUID();
    try {
      const result = await invoke<WorkbenchContext>("sqlite_file_admit", { selectionId: selected.selectionId, access, requestId }, { workspace });
      const receipt = admitted(result, selected, access, requestId);
      if (receipt) return receipt;
      throw new Error("File admission unconfirmed");
    } catch (error) {
      if (!nativeProblem(error) || error.kind === "uncertain") {
        const current = await read(workspace).catch(() => null);
        const receipt = current && admitted(current, selected, access, requestId);
        if (receipt) return receipt;
      }
      throw error;
    }
  },
  disconnect: (sessionId: string) => invoke<WorkbenchContext>("sqlite_file_disconnect", { sessionId }),
  read,
};
