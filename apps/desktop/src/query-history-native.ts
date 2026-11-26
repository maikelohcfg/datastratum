import { invoke } from "@tauri-apps/api/core";
import type {
  BuilderEditor,
  HistoryPolicy,
  HistoryDetail,
  HistoryPage,
} from "../../../packages/contracts/src/index";
import { pageLimit } from "./native";

export const historyApi = {
  policy: (sessionId: string) => invoke<HistoryPolicy>("query_history_policy", { sessionId }),
  settings: (sessionId: string, policy: HistoryPolicy) =>
    invoke<HistoryPolicy>("query_history_set_policy", { sessionId, policy }),
  page: (sessionId: string, before: string | null) =>
    invoke<HistoryPage>("query_history_list", { sessionId, before, limit: pageLimit }),
  detail: (sessionId: string, entryId: string) =>
    invoke<HistoryDetail | null>("query_history_detail", { sessionId, entryId }),
  delete: (sessionId: string, entryId: string) =>
    invoke<boolean>("query_history_delete", { sessionId, entryId }),
  clear: (sessionId: string) => invoke<string>("query_history_clear", { sessionId }),
  openDraft: (sessionId: string, entryId: string, requestId: string) =>
    invoke<BuilderEditor>("query_history_open_draft", { sessionId, entryId, requestId }),
  adoptDraft: (sessionId: string, requestId: string, editorId: string) =>
    invoke<void>("query_history_adopt_draft", { sessionId, requestId, editorId }),
  releaseDraft: (sessionId: string, requestId: string) =>
    invoke<string | null>("query_history_release_draft", { sessionId, requestId }),
};
