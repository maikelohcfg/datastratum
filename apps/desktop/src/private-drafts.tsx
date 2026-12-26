import { useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import type {
  BuilderEditor,
  PrivateDraftDocument,
  PrivateDraftSummary,
} from "../../../packages/contracts/src/index";
import { acknowledged } from "./editor-handoff";
import { LoadedSearch, matchesLoaded } from "./loaded-search";
import { Icon } from "./icons";
import type { Target } from "./native";
import { draftErrorKind, draftErrorMessage, privateDraftApi } from "./private-draft-native";
import { sameDocument, usePrivateDraftHandoff } from "./private-draft-library-handoff";
import { dayLabel, DraftDetails, DraftDialog, DraftRow } from "./private-draft-library-view";
import "./sql-workspace.css";
import "./query-history.css";
import "./private-drafts.css";

type Props = {
  target: Target;
  openIds: ReadonlySet<string>;
  onFocus: (id: string) => void;
  onDraft: (draft: PrivateDraftSummary, result: BuilderEditor) => boolean;
  onRemove: (id: string) => void;
  onNewEditor?: () => void;
};
const compactQuery = "(max-width: 740px)";
const sortDrafts = (a: PrivateDraftSummary, b: PrivateDraftSummary) =>
  b.updatedAtMs - a.updatedAtMs || a.id.localeCompare(b.id);
const labelKey = (row: PrivateDraftSummary) => JSON.stringify([row.title, Math.floor(row.updatedAtMs / 60000)]);
type Modal = { mode: "remove" | "copy"; document: PrivateDraftDocument };

function LibraryScope({
  target,
  openIds,
  onFocus,
  onDraft,
  onRemove,
  onNewEditor,
  earlier,
  switchScope,
  focusScope,
}: Props & {
  earlier: boolean;
  switchScope: () => void;
  focusScope: boolean;
}) {
  const [rows, setRows] = useState<PrivateDraftSummary[] | null>(null);
  const [selection, setSelection] = useState<string | null>(null);
  const [document, setDocument] = useState<PrivateDraftDocument | null>(null);
  const [listError, setListError] = useState("");
  const [readError, setReadError] = useState("");
  const [listGeneration, setListGeneration] = useState(0);
  const [readGeneration, setReadGeneration] = useState(0);
  const [notice, setNotice] = useState("");
  const [removing, setRemoving] = useState(false);
  const [modal, setModal] = useState<Modal | null>(null);
  const [compact, setCompact] = useState(() => matchMedia(compactQuery).matches);
  const [detailOpen, setDetailOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const mounted = useRef(false);
  const removePending = useRef(false);
  const options = useRef(new Map<string, HTMLButtonElement>());
  const details = useRef<HTMLElement>(null);
  const refreshButton = useRef<HTMLButtonElement>(null);
  const scopeButton = useRef<HTMLButtonElement>(null);
  const after = useRef<"list" | "detail" | "removed" | null>(null);
  const copyRequest = useRef(0);
  const selected = rows?.find(row => row.id === selection) ?? rows?.[0] ?? null;
  const selectedId = selected?.id;
  const [query, setQuery] = useState("");
  useEffect(() => setQuery(""), [target.sessionId, earlier]);
  const visible = (rows ?? []).filter(row => !query.trim() || matchesLoaded(row.title + " " + dayLabel(row.updatedAtMs), query));
  const selectedVisible = visible.some(row => row.id === selectedId);
  const selectedRevision = selected?.connectionRevision;
  const canRead = !target.environmentLaunched && !!selected && (!compact || detailOpen);
  const displayed =
    canRead &&
    document &&
    document.summary.id === selectedId &&
    document.summary.connectionRevision === selectedRevision &&
    document.summary.version === selected?.version
      ? document
      : null;
  const alreadyOpen = !!selectedId && openIds.has(selectedId);
  const currentDisplay = useRef(displayed);
  currentDisplay.current = displayed;

  const refresh = useCallback((message = "") => {
    ++copyRequest.current;
    setRows(null);
    setDocument(null);
    setListError("");
    setReadError("");
    setNotice(message);
    setListGeneration(number => number + 1);
  }, []);
  const handoff = usePrivateDraftHandoff({
    target,
    document: earlier || alreadyOpen || modal || removing ? null : displayed,
    onDraft,
    onChanged: refresh,
  });

  useLayoutEffect(() => {
    mounted.current = true;
    if (focusScope) scopeButton.current?.focus({ preventScroll: true });
    const media = matchMedia(compactQuery);
    const update = () => {
      setCompact(media.matches);
      setDetailOpen(false);
    };
    media.addEventListener("change", update);
    return () => {
      mounted.current = false;
      media.removeEventListener("change", update);
      ++copyRequest.current;
    };
  }, [focusScope]);

  useEffect(() => {
    if (target.environmentLaunched) return;
    let active = true;
    acknowledged(privateDraftApi.list(target.sessionId, earlier)).then(
      result => {
        if (!active) return;
        if (
          result.some(row =>
            earlier
              ? row.connectionRevision >= target.connectionRevision
              : row.connectionRevision !== target.connectionRevision,
          )
        ) {
          setListError("The draft list did not match this connection revision.");
          return;
        }
        setRows(result);
      },
      error => {
        if (active) setListError(draftErrorMessage(error, "The local draft list is unavailable."));
      },
    );
    return () => {
      active = false;
    };
  }, [target.sessionId, target.connectionRevision, target.environmentLaunched, earlier, listGeneration]);

  useEffect(() => {
    if (!canRead || selectedId === undefined || selectedRevision === undefined) return;
    let active = true;
    setReadError("");
    setCopied(false);
    acknowledged(privateDraftApi.read(target.sessionId, selectedRevision, selectedId)).then(
      result => {
        if (!active) return;
        if (result.summary.id !== selectedId || result.summary.connectionRevision !== selectedRevision) {
          setReadError("The returned SQL did not match this draft.");
          return;
        }
        setRows(
          previous =>
            previous?.map(row => (row.id === selectedId ? result.summary : row)).sort(sortDrafts) ?? null,
        );
        // Preserve the user's selection when a newer timestamp reorders the list.
        setSelection(selectedId);
        setDocument(result);
      },
      error => {
        if (active) setReadError(draftErrorMessage(error, "The saved SQL could not be read."));
      },
    );
    return () => {
      active = false;
    };
  }, [target.sessionId, selectedId, selectedRevision, canRead, readGeneration, listGeneration]);

  useLayoutEffect(() => {
    const next = after.current;
    if (!next) return;
    if (next === "removed" && ((!rows && !listError) || removing)) return;
    after.current = null;
    if (next === "detail") details.current?.focus({ preventScroll: true });
    else
      ((selectedId && options.current.get(selectedId)) || refreshButton.current)?.focus({
        preventScroll: true,
      });
  }, [detailOpen, selectedId, rows, listError, removing]);

  function select(row: PrivateDraftSummary, showDetails: boolean) {
    if (removePending.current) return;
    if (row.id !== selectedId) {
      handoff.abandon();
      setDocument(null);
      setReadError("");
      setNotice("");
      setCopied(false);
      ++copyRequest.current;
    }
    setSelection(row.id);
    if (showDetails && compact) {
      after.current = "detail";
      setDetailOpen(true);
    }
  }
  function back() {
    if (removePending.current) return;
    handoff.abandon();
    ++copyRequest.current;
    if (compact) {
      after.current = "list";
      setDetailOpen(false);
      setDocument(null);
    } else if (selectedId) options.current.get(selectedId)?.focus();
  }
  function rowKey(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    if (event.altKey || event.ctrlKey || event.metaKey || !visible.length || removePending.current) return;
    const positions: Record<string, number> = {
      Home: 0,
      End: visible.length - 1,
      ArrowUp: Math.max(0, index - 1),
      ArrowDown: Math.min(visible.length - 1, index + 1),
    };
    if (Object.hasOwn(positions, event.key)) {
      event.preventDefault();
      const row = visible[positions[event.key]];
      select(row, false);
      options.current.get(row.id)?.focus();
    } else if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      select(visible[index], true);
      if (!compact) details.current?.focus({ preventScroll: true });
    }
  }
  async function copy(item: PrivateDraftDocument) {
    if (!earlier) return;
    const id = ++copyRequest.current;
    const stillHere = () =>
      mounted.current &&
      copyRequest.current === id &&
      currentDisplay.current !== null &&
      sameDocument(item, currentDisplay.current);
    try {
      if (!navigator.clipboard?.writeText) throw new Error("Clipboard unavailable");
      await navigator.clipboard.writeText(item.source);
      if (stillHere()) setCopied(true);
    } catch {
      if (stillHere()) setModal({ mode: "copy", document: item });
    }
  }
  async function remove() {
    if (modal?.mode !== "remove" || removePending.current) return;
    const item = modal.document;
    const { id, connectionRevision, version } = item.summary;
    removePending.current = true;
    setModal(null);
    setRemoving(true);
    setNotice("Removing the device copy…");
    let absent = false;
    let message = "";
    try {
      await acknowledged(privateDraftApi.remove(target.sessionId, connectionRevision, id, version));
      absent = true;
    } catch (error) {
      if (draftErrorKind(error) === "missing") absent = true;
      else {
        // Read once to distinguish a lost reply from a surviving or newer copy.
        // Deletion is never retried without a new review and confirmation.
        try {
          const latest = await acknowledged(privateDraftApi.read(target.sessionId, connectionRevision, id));
          const changed = latest.summary.version !== version || !sameDocument(item, latest);
          message = changed
            ? "The device copy changed. Review its current SQL before removing it."
            : "The device copy still exists. Review it before trying removal again.";
        } catch (readFailure) {
          if (draftErrorKind(readFailure) === "missing") absent = true;
          else message = "Removal could not be confirmed. Refresh the local draft list to check.";
        }
      }
    }
    // Keep an open editor's attachment accurate if the library was closed
    // while an already-confirmed removal was in flight.
    if (absent) onRemove(id);
    removePending.current = false;
    if (!mounted.current) return;
    if (absent) {
      setSelection(null);
      setDetailOpen(false);
      after.current = "removed";
    }
    setRemoving(false);
    refresh(absent ? item.summary.title + " removed from this device." : message);
  }

  const launcher = target.environmentLaunched;
  const busy = removing || !!modal;
  const names = new Map<string, number>();
  for (const row of rows ?? []) {
    const key = labelKey(row);
    names.set(key, (names.get(key) ?? 0) + 1);
  }
  return (
    <section className="history-doc private-doc" aria-label="Private drafts for current connection">
      <header className="history-heading">
        <div>
          <h1>{earlier ? "Earlier revisions" : "Private drafts"}</h1>
          <p>
            {earlier
              ? "Read-only SQL saved under earlier settings for this profile."
              : "SQL kept on this device for this connection revision."}
          </p>
        </div>
        {!launcher && (
          <div className="private-tools">
            <button
              ref={scopeButton}
              className="text-action"
              type="button"
              disabled={busy}
              onClick={switchScope}
            >
              {earlier ? "Current revision" : "Earlier revisions"}
            </button>
            <button
              ref={refreshButton}
              type="button"
              className="sql-button"
              aria-label="Refresh drafts"
              disabled={busy || (!rows && !listError)}
              onClick={() => {
                handoff.abandon();
                refresh();
              }}
            >
              <Icon name="refresh" />
              <span>Refresh</span>
            </button>
          </div>
        )}
      </header>
      {(notice || handoff.message) && (
        <div className="history-notice" role="status">
          {handoff.message || notice}
        </div>
      )}
      {launcher || !rows?.length ? (
        <div className="history-empty" aria-live="polite">
          <span className="history-empty-icon">
            <Icon name={listError ? "warning" : launcher ? "laptop" : "file"} />
          </span>
          <h2>
            {launcher
              ? "Private drafts need a saved profile"
              : listError
                ? "Private drafts could not load"
                : rows === null
                  ? "Loading private drafts…"
                  : earlier
                    ? "No drafts from earlier revisions"
                    : "No private drafts yet"}
          </h2>
          <p>
            {launcher
              ? "This environment-launched connection can use temporary SQL editors. To keep or restore a draft, connect with a saved profile."
              : listError ||
                (rows === null
                  ? "Reading the local draft list for this saved profile."
                  : earlier
                    ? "Saved drafts for this profile revision are available in Current revision."
                    : "In an SQL editor, choose “Keep draft on this device…” to save its text for this connection revision.")}
          </p>
          {listError && (
            <button type="button" className="sql-button" onClick={() => refresh()}>
              Retry loading
            </button>
          )}
          {!earlier && onNewEditor && (launcher || (rows !== null && !listError)) && (
            <button type="button" className="sql-button" onClick={onNewEditor}>
              <Icon name="plus" />
              New SQL editor
            </button>
          )}
        </div>
      ) : (
        <div className="history-content" data-details={detailOpen}>
          <section className="history-master" aria-label="Saved draft list">
            <header className="history-master-head">
              <h2>Saved drafts</h2>
              <span>
                {rows.length} {rows.length === 1 ? "draft" : "drafts"}
              </span>
            </header>
            {(rows.length > 1 || query) && <LoadedSearch label="Find saved drafts" placeholder="Draft title or date"
              value={query} count={visible.length} total={rows.length} disabled={busy || handoff.working}
              change={value => { setQuery(value); setDetailOpen(false); }}
              choose={() => { select(visible[0], true); if (!compact) details.current?.focus(); }}/>}
            <div
              className="history-list"
              role="listbox"
              aria-label="Saved drafts"
              aria-describedby="private-draft-list-keys"
            >
              {visible.map((row, index) => {
                const day = dayLabel(row.updatedAtMs);
                return (
                  <DraftRow
                    key={row.id}
                    row={row}
                    selected={row.id === selectedId}
                    tabStop={selectedVisible ? row.id === selectedId : index === 0}
                    open={openIds.has(row.id)}
                    earlier={earlier}
                    group={!index || dayLabel(visible[index - 1].updatedAtMs) !== day ? day : null}
                    disambiguate={(names.get(labelKey(row)) ?? 0) > 1}
                    onClick={() => select(row, true)}
                    onKey={event => rowKey(event, index)}
                    refButton={element => {
                      if (element) options.current.set(row.id, element);
                      else options.current.delete(row.id);
                    }}
                  />
                );
              })}
            </div>
            <footer className="history-page private-page">
              <Icon name="history" />
              Last edited first
            </footer>
            <span className="history-sr" id="private-draft-list-keys">
              Use Up and Down to move between drafts. Home and End go to the first and last drafts. Enter opens
              details. Escape returns to the list.
            </span>
          </section>
          <section
            ref={details}
            className="history-details"
            tabIndex={-1}
            aria-label="Saved draft details"
            onKeyDown={event => {
              if (event.key === "Escape") {
                event.preventDefault();
                back();
              }
            }}
          >
            <button type="button" disabled={removing} className="text-action history-back" onClick={back}>
              <Icon name="chevron" />
              Back to drafts
            </button>
            <div className="history-detail-scroll">
              {!selectedVisible && query.trim() ? (
                <p className="history-choose">{visible.length ? "Choose a matching draft." : "Change the search to see your drafts."}</p>
              ) : displayed ? (
                <DraftDetails document={displayed} earlier={earlier} open={alreadyOpen} />
              ) : (
                canRead && (
                  <div className="private-read-state" role="status">
                    {readError || "Reading saved SQL…"}
                    {readError && (
                      <button
                        type="button"
                        className="sql-button"
                        onClick={() => {
                          setReadError("");
                          setReadGeneration(n => n + 1);
                        }}
                      >
                        Retry reading SQL
                      </button>
                    )}
                  </div>
                )
              )}
            </div>
            {selectedVisible && displayed && (
              <footer className="history-actions">
                <button
                  type="button"
                  className="sql-button sql-primary"
                  disabled={busy || handoff.working}
                  onClick={() => {
                    if (earlier) void copy(displayed);
                    else if (alreadyOpen) onFocus(displayed.summary.id);
                    else void handoff.open();
                  }}
                >
                  <Icon name={earlier && copied ? "check" : earlier ? "file" : "session"} />
                  {earlier
                    ? copied
                      ? "Copied SQL"
                      : "Copy SQL"
                    : alreadyOpen
                      ? "Focus open editor"
                      : handoff.working
                        ? "Opening editor…"
                        : handoff.retry
                          ? "Retry opening SQL editor"
                          : "Open in SQL editor"}
                </button>
                {(handoff.working || handoff.retry) && (
                  <button className="text-action" type="button" onClick={handoff.abandon}>
                    Cancel opening
                  </button>
                )}
                <button
                  className="text-action history-delete"
                  type="button"
                  disabled={busy || handoff.working}
                  aria-haspopup="dialog"
                  onClick={() => {
                    ++copyRequest.current;
                    handoff.abandon();
                    setModal({ mode: "remove", document: displayed });
                  }}
                >
                  <Icon name="trash" />
                  Remove…
                </button>
              </footer>
            )}
          </section>
        </div>
      )}
      {modal && (
        <DraftDialog
          mode={modal.mode}
          document={modal.document}
          target={target}
          onClose={() => setModal(null)}
          onRemove={() => void remove()}
        />
      )}
    </section>
  );
}

function TargetLibrary(props: Props) {
  const [earlier, setEarlier] = useState(false);
  const switched = useRef(false);
  return (
    <LibraryScope
      key={String(earlier)}
      {...props}
      earlier={earlier}
      focusScope={switched.current}
      switchScope={() => {
        switched.current = true;
        setEarlier(previous => !previous);
      }}
    />
  );
}

export default function PrivateDrafts(props: Props) {
  const { target } = props;
  return (
    <TargetLibrary
      key={JSON.stringify([
        target.connectionId,
        target.connectionRevision,
        target.sessionId,
        target.environmentLaunched,
      ])}
      {...props}
    />
  );
}
