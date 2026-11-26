import { invoke } from "@tauri-apps/api/core";
import { MAX_PRIVATE_DRAFT_BYTES, type BuilderEditor, type PrivateDraftDocument, type PrivateDraftError,
  type PrivateDraftSummary } from "../../../packages/contracts/src/index";

export function draftErrorKind(error: unknown) {
  return error && typeof error === "object" && "kind" in error ? error.kind : null;
}

export function draftErrorMessage(error: unknown, fallback: string) {
  const message = typeof error === "string" ? error
    : error && typeof error === "object" && "message" in error ? error.message : null;
  return typeof message === "string" && message.trim() ? message.slice(0, 512) : fallback;
}

function checkText(source: string) {
  if (source.length > MAX_PRIVATE_DRAFT_BYTES || new TextEncoder().encode(source).byteLength > MAX_PRIVATE_DRAFT_BYTES) {
    throw { kind: "limit", message: "A private draft can contain up to 512 KiB of SQL." } satisfies PrivateDraftError;
  }
  if (/[\uD800-\uDFFF]/u.test(source)) {
    throw { kind: "invalid", message: "The draft contains an incomplete Unicode character." } satisfies PrivateDraftError;
  }
}

export const privateDraftApi = {
  list: (sessionId: string, earlier: boolean) => invoke<PrivateDraftSummary[]>("private_draft_list", { sessionId, earlier }),
  read: (sessionId: string, revision: number, draftId: string) =>
    invoke<PrivateDraftDocument>("private_draft_read", { sessionId, revision, draftId }),
  prepare: (sessionId: string, editorId: string) =>
    invoke<string>("private_draft_prepare", { sessionId, editorId }),
  receipt: (sessionId: string, editorId: string, requestId: string) =>
    invoke<PrivateDraftDocument | null>("private_draft_receipt", { sessionId, editorId, requestId }),
  create: async (sessionId: string, editorId: string, requestId: string, generation: string, title: string, source: string) => {
    checkText(source);
    return invoke<PrivateDraftSummary>("private_draft_create", { sessionId, editorId, requestId, generation, title, source });
  },
  update: async (sessionId: string, editorId: string, draftId: string, expectedVersion: number, source: string) => {
    checkText(source);
    return invoke<PrivateDraftSummary>("private_draft_update", { sessionId, editorId, draftId, expectedVersion, source });
  },
  remove: (sessionId: string, revision: number, draftId: string, expectedVersion: number) =>
    invoke<void>("private_draft_remove", { sessionId, revision, draftId, expectedVersion }),
  ticket: (sessionId: string) => invoke<string>("editor_draft_ticket", { sessionId, kind: "private" }),
  open: (sessionId: string, draftId: string, expectedVersion: number, requestId: string) =>
    invoke<BuilderEditor>("private_draft_open", { sessionId, draftId, expectedVersion, requestId }),
  adopt: (sessionId: string, requestId: string, editorId: string) =>
    invoke<void>("private_draft_adopt", { sessionId, requestId, editorId }),
  release: (sessionId: string, requestId: string) =>
    invoke<string | null>("private_draft_release", { sessionId, requestId }),
};
