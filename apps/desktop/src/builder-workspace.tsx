import { memo, useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import type {
  BuilderEditor,
  BuilderMetadata,
  BuilderPreview,
  BuilderRelationInfo,
  TableDataInfo,
} from "../../../packages/contracts/src/index";
import { FilterForm, JoinForm, OptionsForm, OutputForm } from "./builder-forms";
import { fieldInfo, outputLabel } from "./builder-model";
import type { BuilderDraft } from "./builder-model";
import { comparisonNames, expressionText, fieldKey, fieldSymbol, fieldText, isNullTest } from "./builder-view";
import { Icon } from "./icons";
import type { IconName } from "./icons";
import type { Target } from "./native";
import { textLabel } from "./table-values";
import { useBuilder } from "./use-builder";
import "./table-workspace.css";
import "./builder-workspace.css";

type WorkspaceProps = {
  target: Target;
  table: TableDataInfo;
  active: boolean;
  available: boolean;
  onBack: () => void;
  onEditor: (result: BuilderEditor) => boolean;
  onDirty: (dirty: boolean) => void;
};
type Dialog = { kind: "output" | "filter" | "join" | "options"; id?: string; catalog: string };

function Section({
  title,
  count,
  action,
  children,
}: {
  title: string;
  count?: number;
  action: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="qb-section">
      <header>
        <h3>
          {title}
          {count !== undefined && <small>{count}</small>}
        </h3>
        {action}
      </header>
      {children}
    </section>
  );
}
function RelationCard({
  relation,
  alias,
  keys,
  keyLabel,
}: {
  relation: BuilderRelationInfo;
  alias: string;
  keys: string[];
  keyLabel: string;
}) {
  return (
    <article className="qb-relation">
      <header>
        <Icon name="table" />
        <div>
          <small>{relation.schema}</small>
          <strong>{relation.name}</strong>
        </div>
        <code>{alias}</code>
      </header>
      {keys.length ? (
        keys.map((name, i) => (
          <div className="qb-relation-key" key={i}>
            <code>{name}</code>
            <small>{keyLabel}</small>
          </div>
        ))
      ) : (
        <div className="qb-relation-key">
          {relation.columns.length} visible {relation.columns.length === 1 ? "column" : "columns"}
        </div>
      )}
    </article>
  );
}
function RelationMap({ metadata, draft }: { metadata: BuilderMetadata; draft: BuilderDraft }) {
  const link = metadata.relationships.find(r => r.id === draft.join?.foreignKey);
  const joined =
    link && metadata.target && draft.join ? { link, target: metadata.target, kind: draft.join.kind } : null;
  return (
    <div className="qb-map" aria-label="Query relations">
      <RelationCard
        relation={metadata.source}
        alias="s"
        keys={joined ? joined.link.columns.map(c => c.sourceName) : []}
        keyLabel="FK"
      />
      {joined ? (
        <>
          <div className="qb-edge">
            <span>{joined.kind.toUpperCase()} JOIN</span>
          </div>
          <RelationCard
            relation={joined.target}
            alias="r"
            keys={joined.link.columns.map(c => c.targetName)}
            keyLabel="Key"
          />
        </>
      ) : (
        <span className="qb-map-empty">
          {metadata.relationships.length ? "Source table only" : "No eligible outgoing foreign key"}
        </span>
      )}
    </div>
  );
}
function Action({
  children,
  icon,
  disabled,
  onClick,
}: {
  children: ReactNode;
  icon?: IconName;
  disabled?: boolean;
  onClick: () => void;
}) {
  return (
    <button type="button" className="qb-action" disabled={disabled} onClick={onClick}>
      {icon && <Icon name={icon} />} {children}
    </button>
  );
}
function RowButton({
  label,
  glyph,
  disabled,
  onClick,
  editId,
}: {
  label: string;
  glyph: "up" | "down" | "more";
  disabled?: boolean;
  onClick: () => void;
  editId?: string;
}) {
  return (
    <button
      type="button"
      className={"qb-mini qb-" + glyph}
      title={label}
      aria-label={label}
      disabled={disabled}
      onClick={onClick}
      data-edit-output={editId}
    >
      {glyph === "more" ? <span aria-hidden="true">···</span> : <Icon name="chevron" />}
    </button>
  );
}

function previewLines(sql: string): ReactNode[][] {
  if (sql.length > 32768) return sql.split("\n").map(line => [line]);
  const lines: ReactNode[][] = [[]];
  const append = (text: string, style = "") => {
    text.split("\n").forEach((part, i) => {
      if (i) lines.push([]);
      if (!part) return;
      const row = lines[lines.length - 1];
      row.push(
        style ? (
          <span className={"qb-" + style} key={row.length}>
            {part}
          </span>
        ) : (
          part
        ),
      );
    });
  };
  const pattern =
    /E'(?:\\[\s\S]|''|[^'\\])*'|"(?:[^"]|"")*"|\b(?:SELECT|AS|FROM|INNER|LEFT|JOIN|ON|OPERATOR|WHERE|AND|IS|NOT|NULL|GROUP|BY|ORDER|ASC|DESC|NULLS|FIRST|LAST|LIMIT|count|sum|avg|min|max|\d+)\b/g;
  let offset = 0;
  for (const token of sql.matchAll(pattern)) {
    const at = token.index,
      value = token[0];
    if (at > offset) append(sql.slice(offset, at));
    const style = value.startsWith("E'")
      ? "literal"
      : value.startsWith('"')
        ? ""
        : /^\d+$/.test(value)
          ? "number"
          : /^[a-z]/.test(value)
            ? "function"
            : "keyword";
    append(value, style);
    offset = at + value.length;
  }
  if (offset < sql.length) append(sql.slice(offset));
  return lines;
}
const SqlPreview = memo(function SqlPreview({ result }: { result: BuilderPreview }) {
  return (
    <>
      <div className="qb-code" tabIndex={0} role="region" aria-label="Generated PostgreSQL statement">
        <ol>
          {previewLines(result.sql).map((line, i) => (
            <li key={i}>
              <code>{line}</code>
            </li>
          ))}
        </ol>
      </div>
      <p className="qb-caption">
        <Icon name="code" />
        Preview only · Run from an SQL editor.
      </p>
      <section className="qb-types" aria-label="Output types">
        <h4>Output types</h4>
        <dl>
          {result.columns.map((c, i) => (
            <div key={i}>
              <dt>{c.name}</dt>
              <dd>{c.nativeType}</dd>
            </div>
          ))}
        </dl>
      </section>
    </>
  );
});

export function BuilderWorkspace({
  target,
  table,
  active,
  available,
  onBack,
  onEditor,
  onDirty,
}: WorkspaceProps) {
  const builder = useBuilder({ target, table, active, available, onEditor, onDirty });
  const {
    metadata,
    draft,
    phase,
    message,
    preview,
    filterErrors,
    opening,
    retryHandoff,
    updateDraft,
    changeJoin,
    reload,
    openEditor,
  } = builder;
  const [dialog, setDialog] = useState<Dialog | null>(null),
    [pane, setPane] = useState<"design" | "preview">("design");
  const [notice, setNotice] = useState("");
  const root = useRef<HTMLElement>(null);
  const pinned = useRef({ target, table }).current;
  const hasFields = !!metadata?.source.columns.length;
  const editing =
    active &&
    available &&
    !!metadata &&
    hasFields &&
    !opening &&
    ["ready", "invalid", "validating"].includes(phase);
  const showDialog = !!(dialog && metadata && editing && dialog.catalog === metadata.catalogId);
  useEffect(() => {
    if (dialog && !showDialog) setDialog(null);
  }, [showDialog, dialog]);
  const open = (kind: Dialog["kind"], id?: string) => {
    if (metadata && editing) setDialog({ kind, id, catalog: metadata.catalogId });
  };
  function move(id: string, direction: number) {
    const from = draft.projections.findIndex(p => p.id === id),
      to = from + direction;
    if (!editing || from < 0 || to < 0 || to >= draft.projections.length || !metadata) return;
    const reordered = [...draft.projections];
    const [item] = reordered.splice(from, 1);
    reordered.splice(to, 0, item);
    updateDraft({ ...draft, projections: reordered });
    setNotice("Moved " + outputLabel(metadata, item) + " to position " + (to + 1) + ".");
    requestAnimationFrame(() =>
      root.current?.querySelector<HTMLButtonElement>('[data-edit-output="' + CSS.escape(id) + '"]')?.focus(),
    );
  }
  function closeDialog() {
    setDialog(null);
  }
  const canOpen =
    active && available && !opening && (!!retryHandoff || (phase === "ready" && !!preview && hasFields));
  const offline = !available || phase === "disconnected",
    stale = phase === "changed",
    failed = phase === "unavailable" && (!metadata || hasFields);
  const problem = offline
    ? "Connection unavailable"
    : stale
      ? "Table metadata changed"
      : failed
        ? "Table metadata unavailable"
        : "";
  const blocked = !!problem || phase === "loading";
  const filteredGroups =
    metadata && draft.grouped
      ? [
          ...new Map(
            draft.projections.flatMap(p =>
              p.aggregate === "field" && p.field
                ? [[fieldKey(p.field), fieldText(metadata, p.field)] as const]
                : [],
            ),
          ).values(),
        ]
      : [];
  const common = metadata
    ? { metadata, draft, change: (next: BuilderDraft) => updateDraft(next), close: closeDialog }
    : null;
  return (
    <section ref={root} className="qb-workspace" aria-label="Query builder workspace" hidden={!active}>
      <div className="td-target qb-target" aria-label="Builder target">
        <span className="td-env">{pinned.target.environment}</span>
        <Icon name="database" />
        <strong>{pinned.target.database}</strong>
        <span>/</span>
        <span>{pinned.table.schema}</span>
        <span className="td-role">
          <Icon name="session" />
          {metadata?.role ?? pinned.table.role}
        </span>
      </div>
      <header className="qb-heading">
        <div className="qb-doc-icon">
          <Icon name="schema" />
        </div>
        <div>
          <h2>Query builder</h2>
          <button
            className="qb-back"
            onClick={onBack}
            aria-label="Back to Table Data"
            title="Back to Table Data"
          >
            {pinned.table.schema}.{pinned.table.name}
          </button>
        </div>
        <button type="button" className="qb-primary" disabled={!canOpen} onClick={() => void openEditor()}>
          <Icon name="external" />
          {opening ? "Opening SQL editor…" : retryHandoff ? "Retry opening SQL editor" : "Open in SQL editor"}
        </button>
      </header>
      {problem && (
        <div className="qb-alert" role="status">
          <strong>{problem}</strong>
          <span>
            {message ||
              (offline
                ? "This draft belongs to its original connection."
                : "Reload the available fields to check the original table and role.")}
          </span>
          {!offline && (
            <button type="button" onClick={reload} disabled={opening}>
              Reload available fields
            </button>
          )}
        </div>
      )}
      {phase === "loading" && !metadata ? (
        <div className="qb-state" role="status">
          <h3>Loading table metadata…</h3>
          <p>Reading visible columns and outgoing foreign keys.</p>
        </div>
      ) : !metadata ? null : !hasFields ? (
        <div className="qb-state" role="status">
          <h3>No visible columns</h3>
          <p>
            The current role has no readable columns on {pinned.table.schema}.{pinned.table.name}.
          </p>
          <button type="button" onClick={reload} disabled={offline || opening}>
            Reload available fields
          </button>
        </div>
      ) : (
        <>
          {phase === "invalid" && (
            <div className="qb-alert" role="status">
              {message ||
                (draft.projections.length
                  ? "Check the selected fields and filter values."
                  : "Add an output column to generate SQL.")}
            </div>
          )}
          {!problem && phase !== "invalid" && message && (
            <p className="qb-message" role="status">
              {message}
            </p>
          )}
          <nav className="qb-pane-buttons" aria-label="Builder panes">
            <button type="button" aria-pressed={pane === "design"} onClick={() => setPane("design")}>
              <Icon name="schema" />
              Query design
            </button>
            <button type="button" aria-pressed={pane === "preview"} onClick={() => setPane("preview")}>
              <Icon name="code" />
              SQL preview
            </button>
          </nav>
          <div className="qb-layout" data-pane={pane}>
            <section className="qb-design" aria-label="Query design">
              <Section
                title="Relations"
                action={
                  <Action
                    icon={draft.join ? "route" : "plus"}
                    disabled={!editing || !metadata.relationships.length}
                    onClick={() => open("join")}
                  >
                    {draft.join ? "Edit join" : "Add join"}
                  </Action>
                }
              >
                <RelationMap metadata={metadata} draft={draft} />
              </Section>
              <Section
                title="Output columns"
                count={draft.projections.length}
                action={
                  <Action
                    icon="plus"
                    disabled={!editing || draft.projections.length >= 64}
                    onClick={() => open("output")}
                  >
                    Add column
                  </Action>
                }
              >
                {draft.projections.length ? (
                  <div className="qb-output-frame">
                    <table className="qb-outputs" aria-label="Projected output columns">
                      <colgroup>
                        <col className="qb-num-col" />
                        <col />
                        <col />
                        <col className="qb-actions-col" />
                      </colgroup>
                      <thead>
                        <tr>
                          <th scope="col">#</th>
                          <th scope="col">Expression</th>
                          <th scope="col">Output name</th>
                          <th scope="col">
                            <span className="qb-sr">Actions</span>
                          </th>
                        </tr>
                      </thead>
                      <tbody>
                        {draft.projections.map((p, i) => {
                          const label = outputLabel(metadata, p),
                            expression = expressionText(metadata, p);
                          return (
                            <tr key={p.id}>
                              <td className="qb-row-num">{i + 1}</td>
                              <td title={expression}>
                                <div className="qb-expression">
                                  <span
                                    aria-hidden="true"
                                    className={p.aggregate === "field" ? "qb-symbol" : "qb-symbol aggregate"}
                                  >
                                    {p.aggregate !== "field"
                                      ? "Σ"
                                      : fieldSymbol(p.field ? fieldInfo(metadata, p.field) : undefined)}
                                  </span>
                                  <code>{expression}</code>
                                </div>
                              </td>
                              <td title={label}>
                                <code>{label}</code>
                              </td>
                              <td>
                                <div className="qb-row-actions">
                                  <RowButton
                                    label={"Move " + label + " up"}
                                    glyph="up"
                                    disabled={!editing || i === 0}
                                    onClick={() => move(p.id, -1)}
                                  />
                                  <RowButton
                                    label={"Move " + label + " down"}
                                    glyph="down"
                                    disabled={!editing || i === draft.projections.length - 1}
                                    onClick={() => move(p.id, 1)}
                                  />
                                  <RowButton
                                    label={"Edit " + label}
                                    editId={p.id}
                                    glyph="more"
                                    disabled={!editing}
                                    onClick={() => open("output", p.id)}
                                  />
                                </div>
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                ) : (
                  <p className="qb-muted">Choose the first field or aggregate to include in the result.</p>
                )}
              </Section>
              <Section
                title="Filters"
                count={draft.filters.length > 1 ? draft.filters.length : undefined}
                action={
                  <Action
                    icon="plus"
                    disabled={!editing || draft.filters.length >= 16}
                    onClick={() => open("filter")}
                  >
                    Add filter
                  </Action>
                }
              >
                {draft.filters.length ? (
                  draft.filters.map((f, i) => (
                    <div key={f.id} className="qb-condition-wrap">
                      <div className="qb-condition">
                        {i ? <small>AND</small> : <Icon name="sliders" />}
                        <code>{fieldText(metadata, f.field)}</code>
                        <code>{comparisonNames[f.operator]}</code>
                        {!isNullTest(f.operator) && (
                          <>
                            <code className="qb-literal">{textLabel(f.value)}</code>
                            <small>{fieldInfo(metadata, f.field)?.nativeType}</small>
                          </>
                        )}
                        <RowButton
                          label={"Edit filter " + (i + 1)}
                          glyph="more"
                          disabled={!editing}
                          onClick={() => open("filter", f.id)}
                        />
                      </div>
                      {filterErrors[f.id] && <p className="qb-invalid">{filterErrors[f.id]}</p>}
                    </div>
                  ))
                ) : (
                  <p className="qb-muted">All rows visible to this role.</p>
                )}
              </Section>
              <Section
                title="Grouping and order"
                action={
                  <Action disabled={!editing} onClick={() => open("options")}>
                    Edit options
                  </Action>
                }
              >
                <dl className="qb-summary">
                  <div>
                    <dt>Group by</dt>
                    <dd>{draft.grouped ? filteredGroups.join(", ") || "One aggregate group" : "Off"}</dd>
                  </div>
                  <div>
                    <dt>Order by</dt>
                    <dd>
                      {draft.order
                        .map(s => {
                          const p = draft.projections.find(p => p.id === s.projectionId);
                          return (
                            (p ? outputLabel(metadata, p) : "Unavailable output") +
                            " " +
                            (s.descending ? "↓" : "↑")
                          );
                        })
                        .join(", ") || "Unspecified"}
                    </dd>
                  </div>
                  <div>
                    <dt>Row limit</dt>
                    <dd>{draft.limit}</dd>
                  </div>
                </dl>
              </Section>
            </section>
            <section className="qb-preview" aria-label="PostgreSQL SQL preview">
              <header>
                <h3>
                  <Icon name="code" />
                  SQL preview
                </h3>
                <span>Read-only</span>
              </header>
              {!blocked && preview && phase === "ready" ? (
                <SqlPreview result={preview} />
              ) : (
                <p className="qb-preview-note" role="status">
                  {blocked
                    ? "SQL generation is paused until the original metadata is available."
                    : phase === "validating"
                      ? "Generating SQL preview…"
                      : "Complete the query design to preview its SQL."}
                </p>
              )}
            </section>
          </div>
        </>
      )}
      {showDialog && dialog && common && metadata && (
        <>
          {dialog.kind === "join" ? (
            <JoinForm {...common} changeJoin={changeJoin} />
          ) : dialog.kind === "options" ? (
            <OptionsForm {...common} />
          ) : dialog.kind === "output" ? (
            <OutputForm {...common} existing={draft.projections.find(p => p.id === dialog.id)} />
          ) : (
            <FilterForm {...common} existing={draft.filters.find(f => f.id === dialog.id)} />
          )}
        </>
      )}
      <span className="qb-sr" role="status" aria-live="polite">
        {notice}
      </span>
    </section>
  );
}
