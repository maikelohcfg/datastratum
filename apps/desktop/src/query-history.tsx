import {
  Fragment,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import type {
  BuilderEditor,
  EditorParameterStatement,
  EditorState,
  HistoryDetail,
  HistoryEntry,
} from "../../../packages/contracts/src/index";
import { Icon, type IconName } from "./icons";
import type { Target } from "./native";
import { LoadedSearch, matchesLoaded } from "./loaded-search";
import { stateNames } from "./sql-native";
import { HistoryDialog, type HistoryDialogMode } from "./query-history-dialog";
import { useQueryHistory } from "./use-query-history";
import { useHistoryDraft } from "./use-history-draft";
import "./sql-workspace.css";
import "./query-history.css";

const scopeLabels = { statement: "Current statement", selection: "Selected statements", all: "Entire tab" };
const clock = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit", second: "2-digit" });
const date = new Intl.DateTimeFormat(undefined, {
  year: "numeric",
  month: "short",
  day: "numeric",
  weekday: "short",
});
const dayGroup = new Intl.DateTimeFormat(undefined, { month: "long", day: "numeric" });
const stateIcon: Record<EditorState, IconName> = {
  queued: "history",
  running: "activity",
  streaming: "activity",
  cancelling: "stop",
  completed: "check",
  failed: "close",
  cancelled: "stop",
  not_run: "skip",
  outcome_unknown: "warning",
};
const command = (row: HistoryEntry) => (row.kind === "other" ? "SQL statement" : row.kind.toUpperCase());
const compactQuery = "(max-width: 740px)";
function formatDay(ms: number) {
  const today = new Date(),
    yesterday = new Date();
  yesterday.setDate(today.getDate() - 1);
  const day = new Date(ms).toDateString();
  return day === today.toDateString()
    ? "Today · " + dayGroup.format(ms)
    : day === yesterday.toDateString()
      ? "Yesterday · " + dayGroup.format(ms)
      : date.format(ms);
}
function Status({ state }: { state: EditorState }) {
  return (
    <span className="history-pill" data-state={state}>
      <Icon name={stateIcon[state]} />
      {stateNames[state]}
    </span>
  );
}

const sqlWords =
  /"(?:[^"]|"")*"|\b(?:SELECT|FROM|WHERE|AND|OR|ORDER|BY|LIMIT|OFFSET|ASC|DESC|UPDATE|SET|INSERT|INTO|VALUES|DELETE|MERGE|USING|ON|WHEN|THEN|RETURNING|WITH|AS|JOIN|INNER|LEFT|RIGHT|FULL|GROUP|HAVING|DISTINCT|COUNT|IS|NOT|NULL)\b/gi;
function coloredText(text: string) {
  const pieces: ReactNode[] = [];
  let at = 0;
  for (const match of text.matchAll(sqlWords)) {
    pieces.push(text.slice(at, match.index));
    pieces.push(
      match[0][0] === '"' ? (
        match[0]
      ) : (
        <span key={match.index} className="history-sql-word">
          {match[0]}
        </span>
      ),
    );
    at = match.index + match[0].length;
  }
  pieces.push(text.slice(at));
  return pieces;
}
function TemplateView({
  source,
  parameters,
}: {
  source: string;
  parameters: EditorParameterStatement[] | null;
}) {
  const { lines, keys } = useMemo(() => {
    const occurrences = (parameters ?? [])
      .flatMap(s => s.occurrences.map(o => ({ ...o, key: s.keys[o.keyIndex] })))
      .filter(o => o.key && source.slice(o.from, o.to) === o.key);
    const keys = [...new Set((parameters ?? []).flatMap(s => s.keys))];
    let offset = 0,
      cursor = 0;
    const lines = source.split(/(\r\n|\n|\r)/).map((part, index) => {
      offset += part.length;
      if (index % 2) return part;
      const start = offset - part.length,
        end = offset,
        children: ReactNode[] = [];
      let pos = start;
      while (cursor < occurrences.length && occurrences[cursor].from < end) {
        const o = occurrences[cursor++];
        if (o.from < pos || o.to > end) continue;
        children.push(
          <Fragment key={"t" + pos}>{coloredText(source.slice(pos, o.from))}</Fragment>,
          <span className="history-sql-param" key={"p" + o.from}>
            {o.key}
          </span>,
        );
        pos = o.to;
      }
      children.push(<Fragment key={"t" + pos}>{coloredText(source.slice(pos, end))}</Fragment>);
      return (
        <span key={index} className="history-code-line" data-line={index / 2 + 1}>
          {children}
        </span>
      );
    });
    return { lines, keys };
  }, [source, parameters]);
  return (
    <>
      <pre className="history-sql" aria-label="Saved SQL template" tabIndex={0}>
        <code>{lines}</code>
      </pre>
      <p className="history-privacy">
        <Icon name="shield" />
        Literal values become new parameters. Comments are omitted.
      </p>
      <div className="history-params">
        <div className="history-section-title">
          <h3>Draft parameters</h3>
          <small>
            {parameters === null ? "Reviewed in the editor" : keys.length ? keys.length + " unset" : "None"}
          </small>
        </div>
        {keys.length > 0 && (
          <ul aria-label="Unset draft parameters">
            {keys.map(key => (
              <li key={key}>{key}</li>
            ))}
          </ul>
        )}
      </div>
    </>
  );
}
function outcomeNote(row: HistoryEntry) {
  switch (row.state) {
    case "outcome_unknown":
      return row.kind === "select" || row.kind === "values"
        ? "The server outcome could not be confirmed."
        : "The server outcome could not be confirmed. Verify the database state before considering another write.";
    case "not_run":
      return "The batch stopped before this statement was sent.";
    case "failed":
      return "PostgreSQL reported that this statement failed.";
    case "cancelled":
      return "Cancellation of this statement was confirmed.";
    default:
      return "";
  }
}

function ReceiptDetails({
  detail,
  parameters,
}: {
  detail: HistoryDetail;
  parameters: EditorParameterStatement[] | null;
}) {
  const row = detail.entry,
    note = outcomeNote(row);
  return (
    <>
      <div className="history-detail-top">
        <span className="history-file">
          <Icon name="file" />
        </span>
        <h2>{row.kind === "other" ? "SQL statement" : command(row) + " statement"}</h2>
        <Status state={row.state} />
      </div>
      <p className="history-time">
        {date.format(row.startedAtMs)} · {clock.format(row.startedAtMs)} local time
      </p>
      <dl className="history-facts">
        <div>
          <dt>Execution scope</dt>
          <dd>{scopeLabels[row.scope]}</dd>
        </div>
        <div>
          <dt>Statement</dt>
          <dd>
            {row.ordinal} of {row.statementCount}
          </dd>
        </div>
        <div>
          <dt>Original editor</dt>
          <dd className="history-session" title={row.sessionId}>
            {row.sessionId}
          </dd>
        </div>
        {row.affectedRows !== null && (
          <div>
            <dt>Affected rows</dt>
            <dd>{row.affectedRows}</dd>
          </div>
        )}
      </dl>
      {note && (
        <p className="history-alert">
          <Icon name={stateIcon[row.state]} />
          {note}
        </p>
      )}
      <div className="history-section-title">
        <h3>Saved SQL template</h3>
      </div>
      {detail.template ? (
        <TemplateView source={detail.template} parameters={parameters} />
      ) : (
        <div className="history-source-missing">
          <strong>Source unavailable</strong>
          <p>Only the outcome was retained. This command has no reusable template.</p>
        </div>
      )}
    </>
  );
}

export default function QueryHistory({
  target,
  onDraft,
}: {
  target: Target;
  onDraft: (result: BuilderEditor) => boolean;
}) {
  const [compact, setCompact] = useState(() => matchMedia(compactQuery).matches);
  const [detailOpen, setDetailOpen] = useState(false);
  const [modal, setModal] = useState<{ mode: HistoryDialogMode; entry: HistoryEntry | null } | null>(null);
  const detailPanel = useRef<HTMLElement>(null),
    optionRefs = useRef(new Map<string, HTMLButtonElement>());
  const focusIntent = useRef<"detail" | "list" | null>(null);
  const afterChange = useRef<"entry" | "settings" | null>(null);
  const viewingDetail = !compact || detailOpen;
  const history = useQueryHistory(target.sessionId, viewingDetail);
  const { policy, rows, selected, template, loading } = history;
  const [query, setQuery] = useState("");
  useEffect(() => setQuery(""), [target.sessionId]);
  const visible = useMemo(() => query.trim() ? rows.filter(row => matchesLoaded(
    [command(row), formatDay(row.startedAtMs), clock.format(row.startedAtMs), stateNames[row.state], scopeLabels[row.scope]].join(" "), query,
  )) : rows, [query, rows]);
  const selectedVisible = visible.some(row => row.id === selected);
  const draft = useHistoryDraft({
    target,
    active: viewingDetail && selectedVisible && !modal && !loading && !history.pending,
    entry: template?.detail ?? null,
    onDraft,
    refresh: history.refresh,
  });
  const pending = history.pending || draft.working;
  useEffect(() => {
    const media = matchMedia(compactQuery);
    const change = () => setCompact(media.matches);
    media.addEventListener("change", change);
    return () => media.removeEventListener("change", change);
  }, []);
  useLayoutEffect(() => {
    if (focusIntent.current === "detail") detailPanel.current?.focus({ preventScroll: true });
    else if (focusIntent.current === "list" && selected)
      optionRefs.current.get(selected)?.focus({ preventScroll: true });
    focusIntent.current = null;
  }, [detailOpen, selected]);
  useLayoutEffect(() => {
    const wanted = afterChange.current;
    if (!wanted || pending || loading) return;
    afterChange.current = null;
    const active = document.activeElement;
    if (active !== document.body && active instanceof HTMLElement && !active.closest(".history-doc")) return;
    const entry = wanted === "entry" && selected ? optionRefs.current.get(selected) : null;
    const destination = policy
      ? document.getElementById("history-settings")
      : document.getElementById("history-retry");
    (entry ?? destination)?.focus({ preventScroll: true });
  }, [pending, loading, selected, policy]);

  function viewRow(row: HistoryEntry) {
    if (pending) return;
    history.select(row.id);
    if (compact) {
      focusIntent.current = "detail";
      setDetailOpen(true);
    }
  }
  function back() {
    if (compact) draft.abandon();
    if (compact && detailOpen) {
      focusIntent.current = "list";
      setDetailOpen(false);
    } else if (selected) optionRefs.current.get(selected)?.focus({ preventScroll: true });
  }
  function navigate(e: KeyboardEvent<HTMLButtonElement>, i: number) {
    if (pending || e.altKey || e.ctrlKey || e.metaKey) return;
    const key = e.key;
    const next =
      key === "Home"
        ? 0
        : key === "End"
          ? visible.length - 1
          : key === "ArrowDown"
            ? Math.min(i + 1, visible.length - 1)
            : key === "ArrowUp"
              ? Math.max(i - 1, 0)
              : null;
    if (next !== null) {
      e.preventDefault();
      history.select(visible[next].id);
      optionRefs.current.get(visible[next].id)?.focus();
    } else if (key === "Enter" || key === " ") {
      e.preventDefault();
      viewRow(visible[i]);
      if (!compact) detailPanel.current?.focus({ preventScroll: true });
    }
  }
  function settings() {
    if (policy && !pending) setModal({ mode: "settings", entry: null });
  }
  return (
    <section className="history-doc" aria-label="Query history for current connection">
      <header className="history-heading">
        <div>
          <h1>Query history</h1>
          <p>SQL editor statements recorded on this device.</p>
        </div>
        <button
          type="button"
          className="sql-button history-settings"
          id="history-settings"
          aria-label="History settings"
          aria-haspopup="dialog"
          disabled={!policy || pending || loading}
          onClick={settings}
        >
          <Icon name="sliders" />
          {policy
            ? policy.enabled
              ? `Recording on · ${policy.retentionDays} ${policy.retentionDays === 1 ? "day" : "days"}`
              : "Recording off"
            : "History settings"}
          <Icon name="chevron" />
        </button>
      </header>
      {(history.message || history.error || draft.notice) && (
        <div role="status" className="history-notice">
          {history.error || draft.notice || history.message}
          {history.error && (
            <button
              type="button"
              id="history-retry"
              className="text-action"
              onClick={history.refresh}
              disabled={pending}
            >
              Refresh history
            </button>
          )}
        </div>
      )}
      {loading ? (
        <div className="history-empty" role="status">
          <Icon name="history" />
          Reading local query history…
        </div>
      ) : !policy ? null : !policy.enabled || !rows.length ? (
        <div className="history-empty">
          <span className="history-empty-icon">
            <Icon name={policy.enabled ? "history" : "shield"} />
          </span>
          <h2>{policy.enabled ? "No recorded statements" : "Query history is off"}</h2>
          <p>
            {policy.enabled
              ? "Future SQL editor statements on this connection revision will appear here."
              : "Turn on local recording to keep statement outcomes and reusable SQL templates for this connection revision."}
          </p>
          {policy.enabled ? (
            <button type="button" className="sql-button" disabled={pending} onClick={history.refresh}>
              Refresh history
            </button>
          ) : (
            <button type="button" className="sql-button sql-primary" disabled={pending} onClick={settings}>
              Set up recording…
            </button>
          )}
        </div>
      ) : (
        <div className="history-content" data-details={detailOpen}>
          <section className="history-master" aria-label="Recent statements">
            <div className="history-master-head">
              <h2>Recent statements</h2>
              <span>{rows.length} shown</span>
              {!history.error && (
                <button
                  aria-label="Refresh history"
                  title="Refresh history"
                  className="icon-button"
                  type="button"
                  disabled={pending || history.more}
                  onClick={history.refresh}
                >
                  <Icon name="refresh" />
                </button>
              )}
            </div>
            {(rows.length > 1 || query) && <LoadedSearch label="Find recent statements" placeholder="Command, status or date"
              value={query} count={visible.length} total={rows.length} disabled={pending}
              change={value => { setQuery(value); setDetailOpen(false); }}
              choose={() => { viewRow(visible[0]); if (!compact) detailPanel.current?.focus(); }}/>}
            <div
              className="history-list"
              role="listbox"
              aria-label="History entries"
              aria-describedby="history-keys"
            >
              {visible.map((row, i) => {
                const group = formatDay(row.startedAtMs),
                  scope =
                    scopeLabels[row.scope] +
                    (row.statementCount > 1 ? ` · ${row.ordinal} of ${row.statementCount}` : "");
                return (
                  <Fragment key={row.id}>
                    {(i === 0 || formatDay(visible[i - 1].startedAtMs) !== group) && (
                      <p role="presentation" className="history-day">
                        {group}
                      </p>
                    )}
                    <button
                      type="button"
                      role="option"
                      ref={el => {
                        if (el) optionRefs.current.set(row.id, el);
                        else optionRefs.current.delete(row.id);
                      }}
                      className="history-row"
                      aria-selected={selected === row.id}
                      aria-label={`${command(row)}, ${group}, ${clock.format(row.startedAtMs)}, ${stateNames[row.state]}, ${scope}`}
                      tabIndex={(selectedVisible ? selected === row.id : i === 0) ? 0 : -1}
                      disabled={pending}
                      onClick={() => viewRow(row)}
                      onKeyDown={e => navigate(e, i)}
                    >
                      <span className="history-summary">
                        <strong>{command(row)}</strong>
                        <time dateTime={new Date(row.startedAtMs).toISOString()}>
                          {clock.format(row.startedAtMs)}
                        </time>
                      </span>
                      <span className="history-meta">
                        <span>{scope}</span>
                        <Status state={row.state} />
                      </span>
                    </button>
                  </Fragment>
                );
              })}
            </div>
            <footer className="history-page">
              {history.next && (
                <button
                  type="button"
                  className="sql-button"
                  disabled={pending || history.more}
                  onClick={() => void history.loadMore()}
                >
                  Load more
                  <Icon name="chevron" />
                </button>
              )}
              <span>
                {history.more
                  ? "Loading older statements…"
                  : history.next
                    ? "Older statements"
                    : "End of history"}
              </span>
            </footer>
          </section>
          <section
            className="history-details"
            aria-label="Statement details"
            ref={detailPanel}
            tabIndex={-1}
            onKeyDown={e => {
              if (e.key === "Escape") {
                e.preventDefault();
                back();
              }
            }}
          >
            <button type="button" className="text-action history-back" onClick={back}>
              <Icon name="chevron" />
              Back to statements
            </button>
            <div className="history-detail-scroll">
              {!selectedVisible && query.trim() ? (
                <p className="history-choose">{visible.length ? "Choose a matching statement." : "Change the search or load older statements if available."}</p>
              ) : template ? (
                <ReceiptDetails detail={template.detail} parameters={template.parameters} />
              ) : history.detailError ? (
                <div className="history-source-missing" role="status">
                  {history.detailError}{" "}
                  <button type="button" className="text-action" onClick={history.refresh}>
                    Refresh history
                  </button>
                </div>
              ) : (
                <p className="history-time" role="status">
                  Reading statement details…
                </p>
              )}
            </div>
            {selectedVisible && template && (
              <footer className="history-actions">
                {template.detail.template && (
                  <button
                    type="button"
                    className="sql-button sql-primary"
                    disabled={pending}
                    onClick={() => void draft.open()}
                  >
                    <Icon name="edit" />
                    {draft.working
                      ? "Opening SQL draft…"
                      : draft.retry
                        ? "Retry opening SQL draft"
                        : "Open as SQL draft"}
                  </button>
                )}
                {(draft.working || draft.retry) && (
                  <button type="button" className="text-action" onClick={draft.abandon}>
                    Cancel opening
                  </button>
                )}
                <button
                  type="button"
                  className="text-action history-delete"
                  disabled={pending}
                  onClick={() => setModal({ mode: "delete", entry: template.detail.entry })}
                >
                  <Icon name="trash" />
                  Delete entry…
                </button>
              </footer>
            )}
          </section>
        </div>
      )}
      <span id="history-keys" className="history-sr">
        Up and Down move between receipts. Home and End reach the list endpoints. Enter opens details. Escape
        returns to the selected receipt.
      </span>
      {modal && policy && (
        <HistoryDialog
          mode={modal.mode}
          policy={policy}
          target={target}
          entry={modal.entry}
          hasEntries={!!rows.length}
          onMode={mode => setModal({ ...modal, mode })}
          onCancel={() => setModal(null)}
          onConfirm={action => {
            afterChange.current = action.kind === "delete" ? "entry" : "settings";
            setModal(null);
            setDetailOpen(false);
            void history.change(action);
          }}
        />
      )}
    </section>
  );
}
