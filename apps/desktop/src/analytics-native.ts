import { invoke } from "./native";
import type {
  AnalyticsConfig, AnalyticsDefinition, AnalyticsReview, AnalyticsSelection,
  AnalyticsSnapshot, DuckdbSourceKind, WorkbenchContext,
} from "../../../packages/contracts/src/index";

export type {AnalyticsConfig, AnalyticsDataset, AnalyticsDefinition, AnalyticsJob, AnalyticsOutput,
  AnalyticsReview, AnalyticsSelection, AnalyticsSnapshot, Column, DuckdbSourceKind, Value} from "../../../packages/contracts/src/index";

export function analyticsError(error: unknown) {
  const message = typeof error === "string" ? error : error && typeof error === "object" && "message" in error ? error.message : null;
  return typeof message === "string" && message.trim() ? message.slice(0, 800) : "The native analytics operation could not be confirmed.";
}

export const analytics = {
  /** Read one workspace's status. A pane names its own workspace, never the one on screen. */
  context: (workspace?: string | null) => invoke<WorkbenchContext>("workbench_context", {retry:false}, {workspace}),
  open: (requestId: string, definitionId: string|null, workspace?: string|null) =>
    invoke<AnalyticsSnapshot>("analytics_open", {requestId,definitionId}, {workspace}),
  status: (workspaceId: string) => invoke<AnalyticsSnapshot>("analytics_status", {workspaceId}),
  select: (workspaceId: string, kind: DuckdbSourceKind) =>
    invoke<AnalyticsSelection|null>("analytics_select", {workspaceId,kind}),
  review: (workspaceId: string, selectionId: string, tableId: string|null) =>
    invoke<AnalyticsReview>("analytics_review", {workspaceId,selectionId,tableId}),
  release: (workspaceId: string, selectionId: string) => invoke<void>("analytics_release", {workspaceId,selectionId}),
  copy: (workspaceId: string, requestId: string, reviewId: string, alias: string) =>
    invoke<AnalyticsSnapshot>("analytics_copy", {workspaceId,requestId,reviewId,alias}),
  join: (workspaceId: string, requestId: string, config: AnalyticsConfig) =>
    invoke<AnalyticsSnapshot>("analytics_join", {workspaceId,requestId,config}),
  cancel: (workspaceId: string, jobId: string) => invoke<AnalyticsSnapshot>("analytics_cancel", {workspaceId,jobId}),
  close: (workspaceId: string) => invoke<void>("analytics_close", {workspaceId}),
  list: () => invoke<AnalyticsDefinition[]>("analytics_definitions"),
  save: (workspaceId: string, requestId: string, name: string, jobId: string) =>
    invoke<AnalyticsDefinition>("analytics_save", {workspaceId,requestId,name,jobId}),
};
