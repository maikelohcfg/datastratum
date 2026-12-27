import { useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import type {
  EditorPlanNode,
  EditorPlanSnapshot,
  EditorTransaction,
} from "../../../packages/contracts/src/index";
import { Icon, type IconName } from "./icons";
import type { Target } from "./native";
import { rangeLabel } from "./sql-native";
import "./sql-plan.css";

export type SqlPlanProps = {
  snapshot: EditorPlanSnapshot | null;
  originalSql: string | null;
  name: string;
  target: Target;
  editorId: string;
  staleReason: string;
  notice: string;
  uncertain: boolean;
  working: boolean;
  cancelling?: boolean;
  transaction: EditorTransaction;
  canEstimate: boolean;
  canCancel?: boolean;
  issue?: "scope" | "rejected" | null;
  reviewingParameters?: boolean;
  onEstimate: () => void;
  onCancel: () => void;
  onCheck: () => void;
  onEdit: () => void;
};

function viewState(props: SqlPlanProps) {
  const { snapshot, target, editorId, issue, uncertain, working, transaction, notice } = props;
  if (
    snapshot &&
    (snapshot.editorId !== editorId ||
      snapshot.connectionId !== target.connectionId ||
      snapshot.connectionRevision !== target.connectionRevision)
  )
    return "session";
  if (uncertain) return "unconfirmed";
  if (issue) return issue;
  if (props.cancelling && (!snapshot || snapshot.state === "planning" || snapshot.state === "cancelling"))
    return "cancelling";
  if (snapshot) return snapshot.state === "completed" && !snapshot.root ? "unavailable" : snapshot.state;
  if (working) return "submitting";
  if (transaction === "failed" || transaction === "unknown") return "recovery";
  return notice ? "rejected" : "empty";
}

const statusNames = {
  session: "Session changed",
  unconfirmed: "Status unconfirmed",
  scope: "Scope unavailable",
  rejected: "Estimate rejected",
  completed: "Estimated",
  unavailable: "Estimate unavailable",
  planning: "Planning…",
  submitting: "Requesting estimate…",
  cancelling: "Cancelling…",
  cancelled: "Cancelled",
  failed: "Failed",
  recovery: "Session recovery required",
  empty: "Not estimated",
};

export function planStatus(props: SqlPlanProps): string {
  const state = viewState(props);
  return state === "completed" && props.staleReason ? "Earlier estimate" : statusNames[state];
}

type PlanRow = {
  node: EditorPlanNode;
  parent: number | null;
  level: number;
  position: number;
  siblings: number;
  afterSubtree: number;
};

// Preorder ordinals stay stable when a branch collapses. PostgreSQL's structural
// projection is bounded by the native planner before it reaches the WebView.
function indexTree(root: EditorPlanNode): PlanRow[] {
  const rows: PlanRow[] = [];
  function visit(
    node: EditorPlanNode,
    parent: number | null,
    level: number,
    position: number,
    siblings: number,
  ) {
    const id = rows.length;
    const row = { node, parent, level, position, siblings, afterSubtree: id + 1 };
    rows.push(row);
    node.children.forEach((child, i) => visit(child, id, level + 1, i + 1, node.children.length));
    row.afterSubtree = rows.length;
  }
  visit(root, null, 1, 1, 1);
  return rows;
}

function nodeIcon(node: EditorPlanNode): IconName {
  if (node.index) return "search";
  if (node.relation) return "table";
  if (node.children.length > 1) return "plan";
  return node.nodeType === "Limit" ? "format" : "columns";
}

function PlanTree({ root }: { root: EditorPlanNode }) {
  const rows = useMemo(() => indexTree(root), [root]);
  const [collapsed, setCollapsed] = useState<ReadonlySet<number>>(() => new Set());
  const [selected, setSelected] = useState(0);
  const [detailsOpen, setDetailsOpen] = useState(false);
  const task = useRef<"details" | "tree" | null>(null);
  const selectedRow = useRef<Map<number, HTMLDivElement>>(new Map());
  const heading = useRef<HTMLHeadingElement>(null);
  const instructionsId = useId();
  const node = rows[selected].node;
  const visible = useMemo(() => {
    const result: number[] = [];
    for (let i = 0; i < rows.length; i = collapsed.has(i) ? rows[i].afterSubtree : i + 1) result.push(i);
    return result;
  }, [rows, collapsed]);
  const branches = useMemo(() => rows.flatMap(({ node }, i) => (node.children.length ? [i] : [])), [rows]);
  const allCollapsed = branches.length > 0 && collapsed.size === branches.length;

  useLayoutEffect(() => {
    if (task.current === "details") heading.current?.focus();
    if (task.current === "tree") selectedRow.current.get(selected)?.focus();
    task.current = null;
  }, [detailsOpen, selected]);

  function focusRow(id: number) {
    setSelected(id);
    selectedRow.current.get(id)?.focus();
  }
  function toggleBranch(id: number) {
    setCollapsed(previous => {
      const next = new Set(previous);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }
  function toggleAll() {
    setCollapsed(new Set(allCollapsed ? [] : branches));
    if (!allCollapsed) setSelected(0);
  }
  function viewDetails() {
    if (detailsOpen) heading.current?.focus();
    else {
      task.current = "details";
      setDetailsOpen(true);
    }
  }
  function returnToTree() {
    if (!detailsOpen) selectedRow.current.get(selected)?.focus();
    else {
      task.current = "tree";
      setDetailsOpen(false);
    }
  }
  function navigate(event: KeyboardEvent<HTMLDivElement>, id: number, position: number) {
    if (event.altKey || event.ctrlKey || event.metaKey || event.nativeEvent.isComposing) return;
    const row = rows[id],
      branch = row.node.children.length > 0;
    switch (event.key) {
      case "ArrowDown":
        focusRow(visible[Math.min(position + 1, visible.length - 1)]);
        break;
      case "ArrowUp":
        focusRow(visible[Math.max(position - 1, 0)]);
        break;
      case "Home":
        focusRow(visible[0]);
        break;
      case "End":
        focusRow(visible[visible.length - 1]);
        break;
      case "ArrowRight":
        if (branch && collapsed.has(id)) toggleBranch(id);
        else if (branch) focusRow(id + 1);
        break;
      case "ArrowLeft":
        if (branch && !collapsed.has(id)) toggleBranch(id);
        else if (row.parent !== null) focusRow(row.parent);
        break;
      case " ":
        if (branch) toggleBranch(id);
        break;
      case "Enter":
        viewDetails();
        break;
      default:
        return;
    }
    event.preventDefault();
    event.stopPropagation();
  }

  const fields: [string, string | null][] = [
    ["Operation", node.operation],
    ["Relation", node.relation],
    ["Index", node.index],
    ["Startup cost", node.startupCost],
    ["Total cost", node.totalCost],
    ["Est. rows", node.rows],
    ["Est. width", node.width + " B"],
  ];

  return (
    <>
      <div data-guide-panel="estimate" className="sql-plan-body" data-details={detailsOpen}>
        <section className="sql-plan-tree-side" aria-label="Plan nodes">
          <div className="sql-plan-tree-actions">
            <span>
              <Icon name="plan" />
              <strong>Plan tree</strong>
              <small>
                {rows.length} {rows.length === 1 ? "node" : "nodes"}
              </small>
            </span>
            <button type="button" className="sql-plan-quiet" disabled={!branches.length} onClick={toggleAll}>
              {allCollapsed ? "Expand all" : "Collapse all"}
            </button>
          </div>
          <div className="sql-plan-tree-scroll">
            <div className="sql-plan-grid-head" aria-hidden="true">
              <span>Plan node</span>
              <span>Total cost</span>
              <span>Est. rows</span>
              <span className="sql-plan-width">Width</span>
            </div>
            <div role="tree" aria-label="Estimated plan nodes" aria-describedby={instructionsId}>
              {visible.map((id, position) => {
                const row = rows[id],
                  n = row.node,
                  branch = n.children.length > 0;
                const accessibleName = [
                  n.nodeType,
                  n.relation,
                  n.index,
                  `total cost ${n.totalCost}`,
                  `${n.rows} estimated rows`,
                  `${n.width} bytes per row`,
                ]
                  .filter(Boolean)
                  .join(", ");
                return (
                  <div
                    key={id}
                    className="sql-plan-row"
                    role="treeitem"
                    ref={element => {
                      if (element) selectedRow.current.set(id, element);
                      else selectedRow.current.delete(id);
                    }}
                    tabIndex={id === selected ? 0 : -1}
                    aria-label={accessibleName}
                    aria-level={row.level}
                    aria-setsize={row.siblings}
                    aria-posinset={row.position}
                    aria-expanded={branch ? !collapsed.has(id) : undefined}
                    aria-selected={id === selected}
                    onFocus={event => {
                      if (event.target === event.currentTarget) setSelected(id);
                    }}
                    onClick={event => {
                      focusRow(id);
                      if (
                        branch &&
                        event.target instanceof Element &&
                        event.target.closest("[data-plan-toggle]")
                      )
                        toggleBranch(id);
                    }}
                    onKeyDown={event => navigate(event, id, position)}
                  >
                    <div className="sql-plan-node-title">
                      <span
                        className="sql-plan-indent"
                        aria-hidden="true"
                        style={{ width: `min(${row.level - 1} * var(--plan-indent), 32%)` }}
                      />
                      <span
                        className="sql-plan-twist"
                        data-plan-toggle={branch ? "" : undefined}
                        aria-hidden="true"
                        title={branch ? (collapsed.has(id) ? "Expand node" : "Collapse node") : undefined}
                      >
                        {branch && <Icon name="chevron" />}
                      </span>
                      <span className="sql-plan-op-icon">
                        <Icon name={nodeIcon(n)} />
                      </span>
                      <span className="sql-plan-op-name">
                        <strong title={n.nodeType}>{n.nodeType}</strong>
                        {n.relation && <small title={n.relation}>{n.relation}</small>}
                      </span>
                    </div>
                    <span className="sql-plan-metric" title={n.totalCost}>
                      {n.totalCost}
                    </span>
                    <span className="sql-plan-metric" title={n.rows}>
                      {n.rows}
                    </span>
                    <span className="sql-plan-metric sql-plan-width" title={n.width + " B"}>
                      {n.width} B
                    </span>
                  </div>
                );
              })}
            </div>
          </div>
          <button type="button" className="sql-plan-mobile-details" onClick={viewDetails}>
            View node details
            <Icon name="chevron" />
          </button>
        </section>
        <section
          className="sql-plan-details"
          aria-label="Node details"
          onKeyDown={event => {
            if (event.key === "Escape") {
              event.preventDefault();
              event.stopPropagation();
              returnToTree();
            }
          }}
        >
          <div className="sql-plan-details-top">
            <span>Node details</span>
            <button type="button" className="sql-plan-quiet sql-plan-back" onClick={returnToTree}>
              Back to tree
            </button>
          </div>
          <h3 ref={heading} tabIndex={-1}>
            {node.nodeType}
          </h3>
          <p className="sql-plan-position">
            Node {selected + 1} of {rows.length}
          </p>
          <dl>
            {fields.map(
              ([label, value]) =>
                value !== null && (
                  <div key={label}>
                    <dt>{label}</dt>
                    <dd>{value}</dd>
                  </div>
                ),
            )}
          </dl>
        </section>
      </div>
      <p className="sql-plan-foot">
        <Icon name="info" />
        Costs are unitless planner estimates. Width is the estimated bytes per row.
      </p>
      <span className="sql-plan-sr-only" id={instructionsId}>
        Up and Down move between nodes. Right expands or enters a node. Left collapses or returns to its parent.
        Enter opens node details.
      </span>
    </>
  );
}

function StatementDialog({
  sql,
  context,
  earlier,
  close,
}: {
  sql: string;
  context: string;
  earlier: string;
  close: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const modal = dialog.current!,
      previous = document.activeElement;
    modal.showModal();
    return () => {
      modal.close();
      if (previous instanceof HTMLElement && previous.isConnected && previous.getClientRects().length)
        previous.focus({ preventScroll: true });
    };
  }, []);
  return (
    <dialog
      ref={dialog}
      className="sql-dialog sql-plan-dialog"
      aria-label="Estimated statement"
      onCancel={event => {
        event.preventDefault();
        close();
      }}
    >
      <header>
        <strong>Estimated statement</strong>
        <button type="button" className="icon-button" onClick={close} aria-label="Close estimated statement">
          <Icon name="close" />
        </button>
      </header>
      <p className="sql-plan-dialog-context">{context}</p>
      {earlier && <p className="sql-plan-earlier-source">Earlier estimate · {earlier}</p>}
      <pre aria-label="Original estimated SQL" tabIndex={0}>
        {sql}
      </pre>
      <footer>
        <button type="button" className="sql-button" onClick={close}>
          Close
        </button>
      </footer>
    </dialog>
  );
}

type Action = { label: string; invoke: () => void; disabled?: boolean };
function StateMessage({
  title,
  detail,
  sqlstate,
  action,
}: {
  title: string;
  detail: string;
  sqlstate?: string | null;
  action?: Action;
}) {
  return (
    <div className="sql-plan-empty">
      <span className="sql-plan-empty-icon">
        <Icon name="plan" />
      </span>
      <h3>{title}</h3>
      {detail && <p>{detail}</p>}
      {sqlstate && (
        <p className="sql-plan-state-code">
          SQLSTATE <code>{sqlstate}</code>
        </p>
      )}
      {action && (
        <button type="button" className="sql-button" onClick={action.invoke} disabled={action.disabled}>
          {action.label}
        </button>
      )}
    </div>
  );
}

function stateContent(props: SqlPlanProps, state: ReturnType<typeof viewState>) {
  const {
    snapshot,
    notice,
    editorId,
    transaction,
    canEstimate,
    canCancel,
    reviewingParameters,
    working,
    onEstimate,
    onCheck,
    onCancel,
    onEdit,
  } = props;
  const estimate = (label: string) =>
    reviewingParameters ? undefined : { label, invoke: onEstimate, disabled: !canEstimate };
  const recover =
    transaction === "failed"
      ? "Roll back or recover to a savepoint before estimating again."
      : "Verify the transaction outcome on a fresh editor session before continuing.";
  const edit = { label: "Edit SQL", invoke: onEdit };
  switch (state) {
    case "empty":
      return (
        <StateMessage
          title="No estimate yet"
          detail="Plan the current or one complete selected statement on this editor session without running it."
          action={estimate("Estimate statement")}
        />
      );
    case "scope":
      return (
        <StateMessage
          title="Choose one supported statement"
          detail={notice || "Choose SELECT, VALUES, a plannable CTE, INSERT, UPDATE, DELETE or MERGE."}
          action={edit}
        />
      );
    case "rejected":
      return (
        <StateMessage
          title="Estimate request rejected"
          detail={notice || "The editor could not accept this estimate."}
          action={edit}
        />
      );
    case "session":
      return (
        <StateMessage
          title="Editor session changed"
          detail="The earlier estimate belonged to a different session."
          action={estimate("Estimate statement")}
        />
      );
    case "recovery":
      return <StateMessage title="Recover this editor session" detail={recover} />;
    case "unconfirmed":
      return (
        <StateMessage
          title="Estimate status unconfirmed"
          detail={
            notice || "Check the estimate on its original editor session before starting another request."
          }
          action={{ label: "Check status", invoke: onCheck, disabled: working }}
        />
      );
    case "submitting":
      return (
        <StateMessage
          title="Requesting estimate…"
          detail="Waiting for the editor to accept the planning request."
        />
      );
    case "planning":
      return (
        <StateMessage
          title="Planning statement…"
          detail={`Waiting for PostgreSQL to return the estimate on editor ${editorId}.`}
          action={{ label: "Cancel estimate", invoke: onCancel, disabled: canCancel === false || working }}
        />
      );
    case "cancelling":
      return (
        <StateMessage title="Cancellation requested" detail="Waiting for PostgreSQL to confirm the outcome." />
      );
    case "cancelled":
      return (
        <StateMessage
          title="Estimate cancelled"
          detail={snapshot?.message || "This request returned no plan."}
          sqlstate={snapshot?.sqlstate}
          action={estimate("Estimate again")}
        />
      );
    case "failed":
      return (
        <StateMessage
          title="PostgreSQL could not plan this statement"
          detail={snapshot?.message || "The editor received a planning error."}
          sqlstate={snapshot?.sqlstate}
          action={edit}
        />
      );
    case "unavailable":
      return (
        <StateMessage
          title="Estimate unavailable"
          detail={
            snapshot?.message ||
            (transaction === "unknown" ? recover : "The editor could not retrieve a complete plan.")
          }
          sqlstate={snapshot?.sqlstate}
          action={canEstimate ? estimate("Estimate again") : undefined}
        />
      );
    case "completed":
      return null;
  }
}

export function SqlPlan(props: SqlPlanProps) {
  const { snapshot, originalSql, target, name, editorId, staleReason, notice } = props;
  const [sourceFor, setSourceFor] = useState<string | null>(null);
  const state = viewState(props);
  const hasCapture = snapshot && !["session", "scope", "rejected", "unconfirmed"].includes(state);
  const sourceAvailable = hasCapture && originalSql !== null;
  const scope = snapshot?.scope === "selection" ? "Selected statement" : "Current statement";
  const scopeAndLines = hasCapture
    ? `${scope} · ${rangeLabel(snapshot.range.startLine, snapshot.range.endLine)}`
    : "";
  const owner = `Editor session ${editorId}`;
  const targetName =
    target.connectionName === target.environment
      ? target.environment
      : `${target.environment} · ${target.connectionName}`;
  const connection = `${targetName} / ${target.database}`;
  const context = [name, scopeAndLines, owner, connection].filter(Boolean).join(" · ");
  const ready = state === "completed" && snapshot?.root;
  return (
    <section className="sql-plan" aria-label="Estimated plan">
      <header className="sql-plan-head">
        <div>
          <h2>Estimated plan</h2>
          <p title={context}>
            {scopeAndLines || connection} · {owner}
          </p>
        </div>
        {sourceAvailable && (
          <button
            type="button"
            className="sql-button sql-plan-source"
            aria-haspopup="dialog"
            onClick={() => setSourceFor(snapshot.id)}
          >
            <Icon name="code" />
            Estimated statement
          </button>
        )}
      </header>
      {ready ? (
        <>
          {staleReason && (
            <div className="sql-plan-notice" role="status">
              <strong>Earlier estimate. </strong>
              {staleReason}{" "}
              {!props.reviewingParameters && (
                <button type="button" disabled={!props.canEstimate} onClick={props.onEstimate}>
                  Estimate again
                </button>
              )}
            </div>
          )}
          {(notice || snapshot.message) && (
            <div className="sql-plan-notice" role="status">
              {notice || snapshot.message}
            </div>
          )}
          <PlanTree key={snapshot.id} root={ready} />
        </>
      ) : (
        stateContent(props, state)
      )}
      {sourceAvailable && sourceFor === snapshot.id && (
        <StatementDialog
          sql={originalSql}
          context={context}
          earlier={staleReason}
          close={() => setSourceFor(null)}
        />
      )}
    </section>
  );
}
