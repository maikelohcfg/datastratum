import { useEffect, useRef, useState } from "react";
import { useWindowWork } from "./window-work";
import type { DiagramChange, DiagramColumnType, DiagramEngine, DiagramObject, DiagramObjectRef, DiagramReferentialAction, DiagramRelationship, DiagramSchemaOutcome, DiagramSchemaPair, DiagramSchemaReview, LiveDiagramTarget } from "../../../packages/contracts/src/index";
import { createPortal } from "react-dom";
import { Icon } from "./icons";
import { objectId, qualified, safe } from "./live-diagram-graph";
import { diagramSchema } from "./live-diagram-native";

type Edit = { kind: "rename_table" | "add_column"; table: DiagramObject }
  | { kind: "rename_column"; table: DiagramObject; column: string }
  | { kind: "add_foreign_key"; table: DiagramObject; target?: DiagramObject; pair?: DiagramSchemaPair }
  | { kind: "replace_foreign_key" | "drop_foreign_key"; table: DiagramObject; existing: DiagramRelationship };
type Stage = { id: number; change: DiagramChange; expected: DiagramObject[] };

const id = ({ schema, name }: DiagramObjectRef): DiagramObjectRef => ({ schema, name });
const titles = { rename_table: "Rename table", rename_column: "Rename column", add_column: "Add column", add_foreign_key: "Add foreign key", replace_foreign_key: "Edit foreign key", drop_foreign_key: "Drop foreign key" } as const;
const referentialLabels: Record<DiagramReferentialAction, string> = { no_action: "No action", restrict: "Restrict", cascade: "Cascade", set_null: "Set null", set_default: "Set default" };
const types: Record<DiagramColumnType["kind"], string> = { integer: "Integer", big_integer: "Big integer", text: "Text", boolean: "Boolean", varchar: "Variable-length text", decimal: "Decimal", date: "Date", timestamp: "Timestamp" };

export function relationshipEditing(engine: DiagramEngine | undefined, relationship: DiagramRelationship) {
  if (engine === "sqlite") return { drop: false, edit: false, reason: "SQLite can add a foreign key here through a table rebuild. Its catalog does not identify the original declaration for editing." };
  if (engine === "duckdb") return { drop: false, edit: false, reason: "DuckDB defines foreign keys when creating a table." };
  if (engine !== "postgres" && engine !== "sqlserver" && engine !== "mysql" && engine !== "mariadb") {
    return { drop: false, edit: false, reason: "Schema editing is unavailable in this session." };
  }
  if (engine === "mysql") return { drop: true, edit: false, reason: "MySQL requires separate reviewed changes to drop and add a validated foreign key." };
  if (relationship.enforcement !== "enforced" || relationship.advanced) {
    return { drop: true, edit: false, reason: "This key has native properties outside the foreign key editor." };
  }
  if (!relationship.target || relationship.pairs.some(pair => pair.source === null || pair.target === null)) {
    return { drop: true, edit: false, reason: "Editing requires access to the referenced table and all column pairs." };
  }
  if (relationship.pairs.length > 16) {
    return { drop: true, edit: false, reason: "Editing supports up to 16 ordered column pairs." };
  }
  return { drop: true, edit: true };
}

function referentialAction(native: string | null): DiagramReferentialAction {
  const action = native?.toLowerCase().replaceAll(" ", "_") as DiagramReferentialAction;
  return Object.hasOwn(referentialLabels, action) ? action : "no_action";
}

function keyName(change: DiagramChange) {
  if (change.kind === "replace_foreign_key" || change.kind === "drop_foreign_key") return safe(change.existing.name);
  if (change.kind === "add_foreign_key") return safe(change.name);
  return "";
}

function message(reason: unknown) {
  if (typeof reason === "string") return reason.slice(0, 600);
  if (reason instanceof Error) return reason.message.slice(0, 600);
  return "The native database session could not confirm this schema request.";
}

function displaySql(sql: string) {
  return sql.replace(/[\p{Cf}\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f]/gu,
    character => `\\u{${character.codePointAt(0)!.toString(16).toUpperCase()}}`);
}

function Modal({ title, children, close, blocked = false }: { title: string; children: React.ReactNode; close: () => void; blocked?: boolean }) {
  const node = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = node.current!;
    const oldFocus = document.activeElement;
    dialog.showModal();
    return () => { dialog.close(); if (oldFocus instanceof HTMLElement && oldFocus.isConnected) oldFocus.focus(); };
  }, []);
  return createPortal(<dialog className="live-diagram-modal" ref={node} aria-label={title} onCancel={event => { event.preventDefault(); if (!blocked) close(); }}>
    <h2>{title}</h2>{children}
  </dialog>, document.body);
}

function ChangeForm({ edit, source, objects, close, stage }: {
  edit: Edit; source: LiveDiagramTarget; objects: DiagramObject[]; close: () => void;
  stage: (change: DiagramChange, expected: DiagramObject[]) => void;
}) {
  const existing = edit.kind === "replace_foreign_key" || edit.kind === "drop_foreign_key" ? edit.existing : undefined;
  const editingKey = edit.kind === "add_foreign_key" || edit.kind === "replace_foreign_key";
  const dropping = edit.kind === "drop_foreign_key";
  const needsNewName = edit.kind === "replace_foreign_key" && source.engine === "mariadb";
  const [name, setName] = useState(edit.kind === "rename_table" ? edit.table.name : edit.kind === "rename_column" ? edit.column : needsNewName ? "" : existing?.name ?? "");
  const [columnType, setColumnType] = useState<DiagramColumnType["kind"]>("integer");
  const [length, setLength] = useState(255);
  const [precision, setPrecision] = useState(18);
  const [scale, setScale] = useState(2);
  const [nullable, setNullable] = useState(true);
  const all = objects.filter(object => object.kind === "table");
  const initialTarget = edit.kind === "add_foreign_key" ? edit.target : existing?.target;
  const [targetId, setTargetId] = useState(initialTarget ? objectId(initialTarget) : "");
  const [pairs, setPairs] = useState<DiagramSchemaPair[]>(existing?.pairs.map(pair => ({
    source: pair.source ?? "", target: pair.target ?? "",
  })) ?? [edit.kind === "add_foreign_key" && edit.pair ? edit.pair : { source: "", target: "" }]);
  const [onUpdate, setOnUpdate] = useState<DiagramReferentialAction>(referentialAction(existing?.onUpdate ?? null));
  const [onDelete, setOnDelete] = useState<DiagramReferentialAction>(referentialAction(existing?.onDelete ?? null));
  const target = all.find(object => objectId(object) === targetId);
  const actions = (Object.keys(referentialLabels) as DiagramReferentialAction[]).filter(action =>
    !(action === "restrict" && source.engine === "sqlserver") && !(action === "set_default" && (source.engine === "mysql" || source.engine === "mariadb")));
  const changedKey = !existing || name !== existing.name || targetId !== (existing.target ? objectId(existing.target) : "")
    || onUpdate !== referentialAction(existing.onUpdate) || onDelete !== referentialAction(existing.onDelete)
    || pairs.length !== existing.pairs.length
    || pairs.some((pair, index) => pair.source !== existing.pairs[index].source || pair.target !== existing.pairs[index].target);
  const valid = dropping || !!name && (edit.kind === "rename_table" ? name !== edit.table.name : edit.kind === "rename_column" ? name !== edit.column
    : editingKey ? !!target && changedKey && (!needsNewName || name.toLowerCase() !== existing?.name.toLowerCase())
      && pairs.every(pair => pair.source && pair.target)
      && new Set(pairs.map(pair => pair.source)).size === pairs.length
      && new Set(pairs.map(pair => pair.target)).size === pairs.length : true);
  return <Modal title={titles[edit.kind]} close={close}>
    <p className="live-diagram-context">{qualified(edit.table)}</p>
    <form onSubmit={event => {
      event.preventDefault();
      if (!valid) return;
      const table = id(edit.table);
      if (edit.kind === "rename_table") stage({ kind: "rename_table", table, name }, [edit.table]);
      if (edit.kind === "rename_column") stage({ kind: "rename_column", table, column: edit.column, name }, [edit.table]);
      if (edit.kind === "add_column") {
        const nativeType: DiagramColumnType = columnType === "varchar" ? { kind: columnType, length }
          : columnType === "decimal" ? { kind: columnType, precision, scale } : { kind: columnType };
        stage({ kind: "add_column", table, column: name, nativeType, nullable }, [edit.table]);
      }
      if (edit.kind === "drop_foreign_key") stage({ kind: "drop_foreign_key", table, existing: edit.existing }, [edit.table]);
      if (editingKey && target) {
        const definition = { name, target: id(target), pairs, onUpdate, onDelete };
        const expected = objectId(target) === objectId(edit.table) ? [edit.table] : [edit.table, target];
        if (edit.kind === "add_foreign_key") stage({ kind: "add_foreign_key", table, ...definition }, expected);
        else stage({ kind: "replace_foreign_key", table, existing: edit.existing, replacement: definition }, expected);
      }
    }}>
      {dropping ? <p>Remove the constraint <strong>{safe(edit.existing.name)}</strong>{edit.existing.target && <> referencing <code>{qualified(edit.existing.target)}</code></>}.</p>
        : <label>{editingKey ? "Constraint name" : edit.kind === "add_column" ? "Column name" : "New name"}
          <input value={name} maxLength={128} autoFocus required onChange={event => setName(event.target.value)}/></label>}
      {needsNewName && <p>MariaDB requires a new constraint name when replacing <strong>{safe(edit.existing.name)}</strong>.</p>}
      {edit.kind === "add_column" && <>
        <label>Column type<select value={columnType} onChange={event => setColumnType(event.target.value as DiagramColumnType["kind"])}>
          {Object.entries(types).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
        </select></label>
        {columnType === "varchar" && <label>Length<input type="number" min={1} max={4000} required value={length} onChange={event => setLength(event.target.valueAsNumber)}/></label>}
        {columnType === "decimal" && <div className="live-diagram-form-row"><label>Precision<input type="number" min={1} max={38} required value={precision} onChange={event => setPrecision(event.target.valueAsNumber)}/></label>
          <label>Scale<input type="number" min={0} max={precision} required value={scale} onChange={event => setScale(event.target.valueAsNumber)}/></label></div>}
        <label className="live-diagram-toggle"><input type="checkbox" checked={nullable} onChange={event => setNullable(event.target.checked)}/>Allow NULL</label>
      </>}
      {editingKey && <>
        <label>Referenced table<select value={targetId} required onChange={event => { setTargetId(event.target.value); setPairs(old => old.map(pair => ({ ...pair, target: "" }))); }}>
          <option value="">Choose a table</option>{all.map(object => <option key={objectId(object)} value={objectId(object)}>{qualified(object)}</option>)}
        </select></label>
        <fieldset><legend>Ordered column pairs</legend>
          {pairs.map((pair, index) => <div className="live-diagram-form-row" key={index}>
            <label>Source column {index + 1}<select value={pair.source} required onChange={event => setPairs(old => old.map((value, i) => i === index ? { ...value, source: event.target.value } : value))}>
              <option value="">Choose a column</option>{edit.table.columns.map(field => <option key={field.name} value={field.name}>{safe(field.name)}</option>)}
            </select></label>
            <label>Target column {index + 1}<select value={pair.target} required disabled={!target} onChange={event => setPairs(old => old.map((value, i) => i === index ? { ...value, target: event.target.value } : value))}>
              <option value="">Choose a column</option>{target?.columns.map(field => <option key={field.name} value={field.name}>{safe(field.name)}</option>)}
            </select></label>
            {index > 0 && <button type="button" className="icon-button" aria-label={`Remove pair ${index + 1}`} onClick={() => setPairs(old => old.filter((_, i) => i !== index))}><Icon name="close"/></button>}
          </div>)}
          <button type="button" className="live-diagram-button" disabled={pairs.length >= 16} onClick={() => setPairs(old => [...old, { source: "", target: "" }])}>Add column pair</button>
        </fieldset>
        <div className="live-diagram-form-row"><label>On update<select value={onUpdate} onChange={event => setOnUpdate(event.target.value as DiagramReferentialAction)}>
          {actions.map(action => <option key={action} value={action}>{referentialLabels[action]}</option>)}
        </select></label><label>On delete<select value={onDelete} onChange={event => setOnDelete(event.target.value as DiagramReferentialAction)}>
          {actions.map(action => <option key={action} value={action}>{referentialLabels[action]}</option>)}
        </select></label></div>
      </>}
      <footer><button type="button" className="live-diagram-button" onClick={close}>Cancel</button><button className="live-diagram-button primary" disabled={!valid}>Stage change</button></footer>
    </form>
  </Modal>;
}

export function useDiagramSchema(source: LiveDiagramTarget | undefined, available: boolean, objects: DiagramObject[], refresh: () => void) {
  const [edit, setEdit] = useState<Edit | null>(null);
  const [stages, setStages] = useState<Stage[]>([]);
  const [review, setReview] = useState<{ stage: Stage; proof: DiagramSchemaReview; outcome?: DiagramSchemaOutcome } | null>(null);
  const [reviewOpen, setReviewOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [issue, setIssue] = useState("");
  const sequence = useRef(0);
  const submitting = useRef(false);
  const canEdit = !!source && available && !busy;
  const foreignKeys = canEdit && source.engine !== "duckdb";
  const waitingForVerification = review?.outcome?.state === "outcome_unknown";
  useWindowWork(!!edit || stages.length > 0 || busy || waitingForVerification);
  const session = source?.sessionId;
  const engine = source?.engine;
  useEffect(() => {
    if (!session || !engine || !available) return;
    let active = true;
    void diagramSchema.pending({ engine, sessionId: session }).then(pending => {
      if (!active || !pending || submitting.current) return;
      setReview(current => {
        if (current) return current;
        return { stage: { id: -1, change: pending.change, expected: [] }, proof: pending.review, outcome: pending.outcome };
      });
    }).catch(() => {});
    return () => { active = false; };
  }, [session, engine, available]);
  function stage(change: DiagramChange, expected: DiagramObject[]) {
    if (stages.length >= 32) { setIssue("Review or discard a staged change before adding another."); return; }
    setStages(old => [...old, { id: ++sequence.current, change, expected }]);
    setEdit(null); setIssue("");
  }
  async function prepare(staged: Stage) {
    if (!source || !canEdit || submitting.current) return;
    if (waitingForVerification) { setReviewOpen(true); return; }
    submitting.current = true; setBusy(true); setIssue("");
    try { setReview({ stage: staged, proof: await diagramSchema.review(source, staged.change, staged.expected) }); setReviewOpen(true); }
    catch (reason) { setIssue(message(reason)); }
    finally { submitting.current = false; setBusy(false); }
  }
  async function apply(verify = false) {
    if (!source || !review || !available || submitting.current || (!verify && review.outcome)) return;
    submitting.current = true; setBusy(true); setIssue("");
    try {
      const outcome = await (verify ? diagramSchema.verify(source, review.proof.id) : diagramSchema.apply(source, review.proof.id));
      setReview({ ...review, outcome });
      if (outcome.state === "applied" || outcome.state === "observed_change") { setStages(old => old.filter(stage => stage.id !== review.stage.id)); refresh(); }
      if (outcome.state === "observed_baseline") refresh();
    } catch (reason) {
      setIssue(message(reason));
      if (!verify) setReview({ ...review, outcome: { state: "outcome_unknown", message: "The application did not receive a result. Verify the table before retrying." } });
    } finally { submitting.current = false; setBusy(false); }
  }
  const open = (draft: Edit) => { if (canEdit) setEdit(draft); };
  function closeReview() {
    setReviewOpen(false);
    if (!waitingForVerification) setReview(null);
  }
  return {
    open: canEdit ? open : undefined, foreignKeys,
    list: source && (stages.length > 0 || issue || waitingForVerification) ? <section className="live-diagram-changes" aria-label="Staged schema changes">
      <h2>Staged schema changes</h2>
      {issue && !reviewOpen && <p role="alert">{issue}</p>}
      {waitingForVerification && <div className="live-diagram-review-pending" role="status"><span>Verify the previous schema change before applying another.</span>
        <button className="live-diagram-button" onClick={() => setReviewOpen(true)}>Open outcome verification</button></div>}
      <ul>{stages.map(item => <li key={item.id}><span>{titles[item.change.kind]} · <code>{qualified(item.change.table)}{keyName(item.change) && <> / {keyName(item.change)}</>}</code></span>
        <button className="live-diagram-button" disabled={!canEdit || waitingForVerification} onClick={() => void prepare(item)}>Review SQL</button>
        <button className="icon-button" aria-label={`Discard ${titles[item.change.kind].toLowerCase()} for ${qualified(item.change.table)}`} disabled={busy || waitingForVerification && review?.stage.id === item.id} onClick={() => setStages(old => old.filter(stage => stage.id !== item.id))}><Icon name="close"/></button></li>)}</ul>
    </section> : null,
    dialogs: <>
      {source && edit && <ChangeForm edit={edit} source={source} objects={objects} close={() => setEdit(null)} stage={stage}/>}
      {source && review && reviewOpen && <Modal title="Review schema SQL" close={closeReview} blocked={busy}>
        <p>{safe(review.proof.database)} / {qualified(review.stage.change.table)}{keyName(review.stage.change) && <> / {keyName(review.stage.change)}</>}</p>
        {review.stage.change.kind === "drop_foreign_key" && <p>After this change, the database will no longer check this reference or run its referential actions.</p>}
        {review.stage.change.kind === "replace_foreign_key" && <p>The database will replace the constraint and validate the new definition against existing rows.</p>}
        {source.engine === "sqlite" && review.stage.change.kind === "add_foreign_key" && <p>SQLite rebuilds the table and checks its rows before committing.</p>}
        <pre className="live-diagram-sql">{displaySql(review.proof.sql.join("\n"))}</pre>
        {review.proof.sql.some(statement => statement !== displaySql(statement)) && <p>Invisible characters are shown as Unicode code points.</p>}
        {review.proof.implicitCommit && <p>This engine commits schema changes immediately. The reviewed statement runs once.</p>}
        {review.outcome && <p role="status">{review.outcome.message}</p>}
        {issue && <p role="alert">{issue}</p>}
        <footer><button type="button" className="live-diagram-button" disabled={busy} onClick={closeReview}>{review.outcome ? "Done" : "Cancel"}</button>
          {!review.outcome && <button className="live-diagram-button primary" disabled={busy || !available} onClick={() => void apply()}>{busy ? "Applying…" : "Apply change"}</button>}
          {review.outcome?.state === "outcome_unknown" && <button className="live-diagram-button" disabled={busy || !available} onClick={() => void apply(true)}>Verify outcome</button>}
        </footer>
      </Modal>}
    </>,
  };
}
