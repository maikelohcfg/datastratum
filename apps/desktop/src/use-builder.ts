import { useLayoutEffect, useState, useSyncExternalStore } from "react";
import type {
  BuilderEditor,
  BuilderJoin,
  BuilderMetadata,
  BuilderPreview,
  BuilderQuery,
  TableDataInfo,
} from "../../../packages/contracts/src/index";
import {
  changeRelationship,
  emptyDraft,
  filterError,
  queryFor,
  reconcileDraft,
  sameRelationship,
  type BuilderDraft,
} from "./builder-model";
import {
  builderMessage,
  builderNative,
  canOpenBuilderEditor,
  checkedMetadata,
  handoffReply,
  inTableLane,
  reclaimEditor,
  wakeBuilderCleanup,
  type BuilderSource,
} from "./builder-native";
import type { Target } from "./native";
import { expiredEditorTicket, issueEditorTicket } from "./editor-handoff";
import { checkEditor } from "./sql-native";

export type BuilderProps = {
  target: Target;
  table: TableDataInfo;
  active: boolean;
  available: boolean;
  onEditor: (result: BuilderEditor) => boolean;
  onDirty: (dirty: boolean) => void;
};
export type BuilderPhase =
  | "loading"
  | "validating"
  | "ready"
  | "invalid"
  | "changed"
  | "unavailable"
  | "disconnected";
type View = {
  draft: BuilderDraft;
  metadata: BuilderMetadata | null;
  preview: BuilderPreview | null;
  phase: BuilderPhase;
  message: string;
  filterErrors: Record<string, string>;
  opening: boolean;
  retryHandoff: boolean;
};
type Handoff = {
  requestId?: string;
  catalogId: string;
  query: BuilderQuery;
  sql: string;
  result?: BuilderEditor;
  adopting: boolean;
  delivered: boolean;
};

const changed = (message: string) =>
  /changed|expired|reload|reopen|closed|privilege|permission|revoked|SQLSTATE (?:42501|42P01|42703|3F000)/i.test(
    message,
  );

function handoffCatalogChanged(message: string) {
  // Transport errors can themselves say "channel closed" or "connection
  // changed". Those leave the request unresolved and must retain its UUID.
  return /editor target changed|native editor (?:draft changed|response was incomplete)|query builder catalog has expired|relation or its effective privileges changed|this table session is closed|this sql draft request (?:was released|is closed)|(?:connection revision|saved profile) (?:has )?changed|SQLSTATE (?:42501|42P01|42703|3F000)/i.test(
    message,
  );
}

class BuilderSession {
  private props: BuilderProps;
  private readonly target: Target;
  private readonly table: TableDataInfo;
  private readonly source: BuilderSource;
  private mounted = false;
  private visible = false;
  private dirty = false;
  private initialized = false;
  private needsReload = false;
  private loading = false;
  private catalogEpoch = 0;
  private draftEpoch = 0;
  private timer?: ReturnType<typeof setTimeout>;
  private checkedQuery: BuilderQuery | null = null;
  private handoff: Handoff | null = null;
  private listeners = new Set<() => void>();
  private view: View = {
    draft: emptyDraft(),
    metadata: null,
    preview: null,
    phase: "loading",
    message: "",
    filterErrors: {},
    opening: false,
    retryHandoff: false,
  };

  constructor(props: BuilderProps) {
    this.props = props;
    this.target = { ...props.target };
    this.table = { ...props.table };
    this.source = { sessionId: props.target.sessionId, tabId: props.table.tabId };
  }

  snapshot = () => this.view;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  };
  private update(patch: Partial<View>) {
    this.view = { ...this.view, ...patch };
    this.listeners.forEach(listener => listener());
  }
  private matches(props: BuilderProps) {
    return (
      props.available &&
      props.target.sessionId === this.source.sessionId &&
      props.target.connectionId === this.target.connectionId &&
      props.target.connectionRevision === this.target.connectionRevision &&
      props.target.database === this.target.database &&
      props.table.tabId === this.source.tabId &&
      props.table.connectionId === this.target.connectionId &&
      props.table.connectionRevision === this.target.connectionRevision &&
      props.table.schema === this.table.schema &&
      props.table.name === this.table.name &&
      props.table.role === this.table.role
    );
  }
  mount = () => {
    this.mounted = true;
    wakeBuilderCleanup();
    return () => {
      this.mounted = false;
      this.visible = false;
      this.stopReads();
      this.abandon();
    };
  };
  sync(props: BuilderProps) {
    this.props = props;
    const available = this.matches(props);
    const visible = this.mounted && props.active && available;
    const previouslyVisible = this.visible;
    this.visible = visible;
    if (!available) {
      if (this.view.phase !== "disconnected") {
        this.stopReads();
        this.abandon();
        this.update({
          phase: "disconnected",
          preview: null,
          opening: false,
          retryHandoff: false,
          message: "The original table or connection is unavailable. Reopen that target to continue.",
        });
      }
    } else if (visible && !previouslyVisible) {
      void this.load(false);
    } else if (!visible && previouslyVisible) {
      this.stopReads();
      this.abandon();
      this.update({ opening: false, retryHandoff: false });
    }
  }
  private stopReads() {
    ++this.catalogEpoch;
    ++this.draftEpoch;
    clearTimeout(this.timer);
    this.loading = false;
    this.checkedQuery = null;
  }
  private abandon() {
    const pending = this.handoff;
    this.handoff = null;
    if (pending?.requestId && !pending.delivered) {
      void reclaimEditor(
        this.source.sessionId,
        pending.requestId,
        pending.adopting ? pending.result?.editor.editorId : undefined,
      );
    }
  }
  private markDirty() {
    if (!this.dirty) {
      this.dirty = true;
      this.props.onDirty(true);
    }
  }
  updateDraft = (update: BuilderDraft | ((draft: BuilderDraft) => BuilderDraft)) => {
    if (!this.visible) return;
    const previous = this.view.draft;
    const next = typeof update === "function" ? update(previous) : update;
    if (previous === next) return;
    if ((previous.join?.foreignKey ?? null) !== (next.join?.foreignKey ?? null)) {
      this.changeJoin(next.join);
      return;
    }
    this.markDirty();
    this.abandon();
    this.update({ draft: next, opening: false, retryHandoff: false, preview: null });
    this.schedulePreview();
  };
  changeJoin = (join: BuilderJoin | null) => {
    if (!this.visible) return;
    const previous = this.view.draft;
    if (join && !this.view.metadata?.relationships.some(r => r.id === join.foreignKey)) return;
    const different = (previous.join?.foreignKey ?? null) !== (join?.foreignKey ?? null);
    this.markDirty();
    this.abandon();
    this.update({
      draft: changeRelationship(previous, join),
      preview: null,
      opening: false,
      retryHandoff: false,
    });
    if (different) void this.load(false);
    else this.schedulePreview();
  };
  reload = () => {
    if (this.visible) void this.load(true);
  };

  private async load(refresh: boolean) {
    this.stopReads();
    this.abandon();
    this.loading = true;
    this.needsReload = false;
    const epoch = this.catalogEpoch;
    const current = () => this.mounted && this.visible && this.catalogEpoch === epoch;
    const previous = this.view.metadata;
    const requested = this.view.draft.join?.foreignKey ?? null;
    this.update({
      phase: "loading",
      message: "",
      preview: null,
      opening: false,
      retryHandoff: false,
      filterErrors: {},
    });
    const get = async (key: number | null) =>
      checkedMetadata(await builderNative.metadata(this.source, key, refresh), this.target, this.table, key);
    try {
      const metadata = await inTableLane(this.source, current, async () => {
        if (requested === null) return get(null);
        try {
          const joined = await get(requested);
          if (previous && !sameRelationship(previous, joined, requested) && current()) return get(null);
          return joined;
        } catch (failure) {
          if (!refresh || !current()) throw failure;
          // Only omit a relationship when a confirmed source catalog proves it
          // disappeared or changed. A failed read alone does not erase a draft.
          const base = await get(null);
          if (previous && sameRelationship(previous, base, requested)) throw failure;
          return base;
        }
      });
      if (!metadata || !current()) return;
      wakeBuilderCleanup();
      this.loading = false;
      let draft = reconcileDraft(this.view.draft, previous, metadata);
      if (!this.initialized && metadata.source.columns.length) {
        this.initialized = true;
        draft = {
          ...draft,
          projections: [
            {
              id: crypto.randomUUID(),
              aggregate: "field",
              alias: null,
              field: { side: "source", column: metadata.source.columns[0].number },
            },
          ],
        };
      }
      this.update({ metadata, draft });
      if (!metadata.source.columns.length) {
        this.update({ phase: "unavailable", message: "This database role has no visible source columns." });
      } else {
        this.schedulePreview();
      }
    } catch (error) {
      if (!current()) return;
      this.loading = false;
      this.needsReload = true;
      const message = builderMessage(error, "Could not load the native table catalog. Reload to try again.");
      this.update({ phase: changed(message) || previous ? "changed" : "unavailable", message, preview: null });
    }
  }

  private schedulePreview() {
    clearTimeout(this.timer);
    this.checkedQuery = null;
    const epoch = ++this.draftEpoch;
    if (this.needsReload || this.loading || !this.visible) return;
    const { metadata, draft } = this.view;
    if (!metadata) return;
    const filterErrors: Record<string, string> = {};
    for (const filter of draft.filters) {
      const error = filterError(metadata, filter);
      if (error) filterErrors[filter.id] = error;
    }
    let query: BuilderQuery;
    try {
      query = queryFor(metadata, draft);
    } catch (error) {
      this.update({
        phase: "invalid",
        preview: null,
        filterErrors,
        message: builderMessage(error, "Check the selected columns and filters."),
      });
      return;
    }
    this.update({ phase: "validating", message: "", preview: null, filterErrors });
    const current = () =>
      this.mounted && this.visible && this.draftEpoch === epoch && this.view.metadata === metadata;
    this.timer = setTimeout(() => {
      void inTableLane(this.source, current, () =>
        builderNative.preview(this.source, metadata.catalogId, query),
      )
        .then(result => {
          if (!current()) return;
          if (
            !result ||
            typeof result.sql !== "string" ||
            !result.sql.length ||
            !Array.isArray(result.columns) ||
            result.columns.length !== query.projections.length ||
            result.columns.some(c => !c || typeof c.name !== "string" || !c.nativeType)
          ) {
            throw new Error("The native SQL preview was incomplete. Reload the catalog.");
          }
          this.checkedQuery = query;
          wakeBuilderCleanup();
          this.update({ phase: "ready", message: "", preview: result });
        })
        .catch(error => {
          if (!current()) return;
          const message = builderMessage(error, "The native preview could not be confirmed. Reload to retry.");
          const validation =
            /choose |aggregate|grouping|output (?:name|position)|value does not match|invalid.*(?:input|value)|query exceeds|operation is unavailable for this table query/i.test(
              message,
            );
          const phase = changed(message) ? "changed" : validation ? "invalid" : "unavailable";
          this.needsReload = phase !== "invalid";
          if (draft.filters.length === 1 && /value does not match|invalid.*(?:input|value)/i.test(message)) {
            filterErrors[draft.filters[0].id] = message;
          }
          this.update({ phase, message, filterErrors: { ...filterErrors }, preview: null });
        });
    }, 160);
  }

  openEditor = async () => {
    if (!this.visible || this.view.opening) return;
    let pending = this.handoff;
    if (!pending) {
      const { metadata, preview, phase } = this.view;
      if (phase !== "ready" || !metadata || !preview || !this.checkedQuery) return;
      if (!canOpenBuilderEditor()) {
        wakeBuilderCleanup();
        this.update({ message: "Waiting for earlier SQL drafts to close. Try opening this draft again." });
        return;
      }
      pending = {
        catalogId: metadata.catalogId,
        query: structuredClone(this.checkedQuery),
        sql: preview.sql,
        adopting: false,
        delivered: false,
      };
      this.handoff = pending;
    }
    const ticket = pending;
    const current = () => this.mounted && this.visible && this.handoff === ticket;
    this.update({ opening: true, retryHandoff: false, message: "" });
    try {
      const requestId = ticket.requestId ?? await issueEditorTicket(this.source.sessionId, "builder");
      if (!current()) {
        reclaimEditor(this.source.sessionId, requestId);
        return;
      }
      ticket.requestId = requestId;
      if (!ticket.result) {
        const result = await inTableLane(this.source, current, () =>
          handoffReply(builderNative.open(this.source, requestId, ticket.catalogId, ticket.query)),
        );
        if (!current()) return;
        if (!result) throw new Error("The native host did not acknowledge opening the SQL draft.");
        if (!result.editor) throw new Error("The native editor response was incomplete. Reload the builder.");
        checkEditor(result.editor, this.target);
        if (result.sql !== ticket.sql || result.editor.transaction !== "idle" || result.editor.batch !== null) {
          throw new Error("The native editor draft changed. Reload the builder before opening it.");
        }
        ticket.result = result;
      }
      ticket.adopting = true;
      await handoffReply(
        builderNative.adopt(this.source.sessionId, requestId, ticket.result.editor.editorId),
      );
      if (!current()) return;
      // The parent takes ownership synchronously. An accepted SQL document can
      // outlive the originating Data tab and the structured builder document.
      ticket.delivered = true;
      let accepted = false;
      try {
        accepted = this.props.onEditor(ticket.result);
      } catch {
        accepted = false;
      } finally {
        if (!accepted) {
          ticket.delivered = false;
          void reclaimEditor(this.source.sessionId, requestId, ticket.result.editor.editorId);
        }
        this.handoff = null;
      }
      if (this.mounted)
        this.update({
          opening: false,
          retryHandoff: false,
          message: accepted ? "" : "The source changed before the SQL draft could be delivered.",
        });
    } catch (error) {
      if (!current()) return;
      const message = builderMessage(error, "The SQL editor did not acknowledge the request.");
      if (handoffCatalogChanged(message)) {
        this.abandon();
        this.needsReload = true;
        this.checkedQuery = null;
        this.update({ phase: "changed", preview: null, message, opening: false, retryHandoff: false });
      } else {
        // A lost open or adoption reply can follow a successful native action.
        // Keep its ID unless native confirmed the ticket expired.
        if (expiredEditorTicket(error)) this.abandon();
        this.update({
          opening: false,
          retryHandoff: true,
          message: message + " Retry opening this SQL draft.",
        });
      }
    }
  };
}

export function useBuilder(props: BuilderProps) {
  const [session] = useState(() => new BuilderSession(props));
  const state = useSyncExternalStore(session.subscribe, session.snapshot);
  useLayoutEffect(session.mount, [session]);
  useLayoutEffect(() => {
    session.sync(props);
  });
  return {
    ...state,
    updateDraft: session.updateDraft,
    changeJoin: session.changeJoin,
    reload: session.reload,
    openEditor: session.openEditor,
  };
}
