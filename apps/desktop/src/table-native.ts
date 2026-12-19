import { invoke } from "./native";
import type {
  TableApplyReceipt,
  TableChangeReview,
  TableDataInfo,
  TableDataPage,
  TableDraft,
  TableEditRequest,
  TableNavigation,
  TableQuery,
  TableVerification,
} from "../../../packages/contracts/src/index";
import type { Target } from "./native";

export const tableNative = {
  open: (sessionId: string, requestId: string, schema: string, name: string) =>
    invoke<TableDataInfo>("table_open", { sessionId, requestId, schema, name }),
  /** One position at most: the page after or before a cursor, an offset, the last rows, or a key value. */
  page: (sessionId: string, tabId: string, requestId: string, query: TableQuery,
    position: { after: string | null; before: string | null; seek: number | null; last: boolean; key: string | null },
    remaining: number) =>
    invoke<TableDataPage>("table_page", { sessionId, tabId, requestId, query, ...position, last: position.last || null, remaining }),
  count: (sessionId: string, tabId: string, requestId: string, query: TableQuery) =>
    invoke<TableDataPage>("table_page", { sessionId, tabId, requestId, query, count: true }),
  follow: (sessionId: string, requestId: string, tabId: string, rowId: string, foreignKey: number, limit = 100) =>
    invoke<TableNavigation | null>("table_follow", { sessionId, requestId, tabId, rowId, foreignKey, limit }),
  available: (sessionId: string, tabId: string) => invoke<boolean>("table_available", { sessionId, tabId }),
  audit: (sessionId: string, tabId: string, reviewId: string) =>
    invoke<TableApplyReceipt>("table_audit", { sessionId, tabId, reviewId }),
  draft: (sessionId: string, tabId: string) => invoke<TableDraft>("table_draft", { sessionId, tabId }),
  stage: (sessionId: string, tabId: string, version: number, edit: TableEditRequest) =>
    invoke<TableDraft>("table_stage", { sessionId, tabId, version, edit }),
  stageMany: (sessionId: string, tabId: string, version: number, edits: TableEditRequest[]) =>
    invoke<TableDraft>("table_stage_many", { sessionId, tabId, version, edits }),
  discard: (sessionId: string, tabId: string, version: number, changeId: string | null) =>
    invoke<TableDraft>("table_discard", { sessionId, tabId, version, changeId }),
  review: (sessionId: string, tabId: string, version: number) =>
    invoke<TableChangeReview>("table_review", { sessionId, tabId, version }),
  apply: (sessionId: string, tabId: string, reviewId: string) =>
    invoke<TableApplyReceipt>("table_apply", { sessionId, tabId, reviewId }),
  receipt: (sessionId: string, tabId: string, reviewId: string) =>
    invoke<TableApplyReceipt | null>("table_receipt", { sessionId, tabId, reviewId }),
  rebase: (sessionId: string, tabId: string, version: number, reviewId: string) =>
    invoke<TableDraft>("table_rebase", { sessionId, tabId, version, reviewId }),
  verify: (sessionId: string, tabId: string, reviewId: string) =>
    invoke<TableVerification>("table_verify", { sessionId, tabId, reviewId }),
  cancel: (sessionId: string, tabId: string, requestId: string) =>
    invoke<void>("table_cancel", { sessionId, tabId, requestId }),
  close: (sessionId: string, tabId: string) => invoke<string | null>("table_close", { sessionId, tabId }),
  release: (sessionId: string, requestId: string) =>
    invoke<string | null>("table_close_request", { sessionId, requestId }),
};

export function checkedTable(info: TableDataInfo, target: Target) {
  if (
    !info?.tabId ||
    info.connectionId !== target.connectionId ||
    info.connectionRevision !== target.connectionRevision
  ) {
    throw new Error("The Data tab belongs to another connection revision.");
  }
  return info;
}
