import { invoke } from "@tauri-apps/api/core";
import type {
  ExportCapability,
  ExportDestination,
  ExportFormat,
  ExportJob,
  TableQuery,
} from "../../../packages/contracts/src/index";

export type ExportStart = {
  sessionId: string;
  tabId: string;
  jobId: string;
  destinationToken: string;
  format: ExportFormat;
  query: TableQuery;
  filtered: boolean;
};

export const exportNative = {
  formats: (sessionId: string, tabId: string) =>
    invoke<ExportCapability[]>("export_formats", { sessionId, tabId }),
  destination: (sessionId: string, tabId: string, format: ExportFormat, suggestedName: string) =>
    invoke<ExportDestination | null>("export_pick_destination", { sessionId, tabId, format, suggestedName }),
  release: (token: string) => invoke<void>("export_release_destination", { token }),
  start: (request: ExportStart) => invoke<ExportJob>("export_start", request),
  list: () => invoke<ExportJob[]>("export_list"),
  job: (jobId: string) => invoke<ExportJob | null>("export_job", { jobId }),
  cancel: (jobId: string) => invoke<ExportJob>("export_cancel", { jobId }),
  check: (jobId: string) => invoke<ExportJob>("export_check", { jobId }),
  cleanup: (jobId: string) => invoke<ExportJob>("export_cleanup", { jobId }),
};

export function releaseDestination(token: string) {
  // Native grants are also scoped and bounded. A missed release cannot authorize another path.
  void exportNative.release(token).catch(() => {});
}
