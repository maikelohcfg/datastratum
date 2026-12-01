import type {
  ComparisonEvidence, ComparisonObject, ComparisonObservation, SnapshotReceipt,
} from "../../../packages/contracts/src/index";
import { displayPgIdentifier as identifier } from "./catalog-identifier";
import { Definitions, ReadError, useSnapshotPage } from "./schema-snapshot-inspector";
import { classLabels, comparisonApi, kindLabels, objectId } from "./schema-comparison-native";

export function objectLabel(o: ComparisonObject) {
  return o.kind === "table" ? identifier(o.table) : identifier(o.table) + "." + identifier(o.name);
}
function generated(expression: string | null) {
  return expression !== null && /^GENERATED (ALWAYS|BY DEFAULT) AS /.test(expression);
}
export function ComparisonSide({ data, receipt, uncertain, referenceId, targetId, showPosition }: { data: ComparisonEvidence | null; receipt: SnapshotReceipt; uncertain: boolean; referenceId: string; targetId: string; showPosition: boolean }) {
  if (!data) return <p>{uncertain ? "Visibility unavailable" : "Absent from captured scope"}</p>;
  if (data.kind === "table") {
    const t = data.table;
    const sections = [["columns", "Columns", t.columnCount], ["keys", "Keys", t.keyCount], ["indexes", "Indexes", t.indexCount]] as const;
    return <div className="cmp-table-native">{sections.map(([section, label, count]) =>
      <div key={section}><h5>{label}</h5>
        {count > 0 ? <Definitions id={receipt.id} table={t.name} section={section} comparison={{ comparisonReferenceId: referenceId, comparisonTargetId: targetId }} /> :
          <p>None in this capture.</p>}
      </div>)}</div>;
  }
  if (data.kind === "key") return data.key.definition === null ? <p>Definition unavailable for this login</p> : <pre>{data.key.definition}</pre>;
  if (data.kind === "index") return <pre>{data.index.definition}</pre>;
  const c = data.column;
  return <dl className="cmp-column-facts"><dt>Type</dt><dd><code>{c.nativeType}</code></dd>
    <dt>Nullable</dt><dd>{c.nullable ? "Yes" : "No"}</dd>
    <dt>{generated(c.defaultExpression) ? "Generation" : "Default"}</dt><dd><code>{c.defaultExpression ?? "None"}</code></dd>
    {showPosition && <><dt>Position</dt><dd>{data.position}</dd></>}
  </dl>;
}

export function DifferenceEvidence({ reference, target, item }: {
  reference: SnapshotReceipt; target: SnapshotReceipt; item: ComparisonObservation;
}) {
  const key = objectId(item.object);
  const read = useSnapshotPage(JSON.stringify([reference.id, target.id, key, item.classification]),
    () => comparisonApi.detail(reference.id, target.id, item.object, item.classification));
  const d = read.value;
  const columns = d?.reference?.kind === "column" && d.target?.kind === "column" ? [d.reference, d.target] : null;
  const properties = columns && [
    { label: columns.some(c => generated(c.column.defaultExpression)) ? "Column expression" : "Default", values: columns.map(c => c.column.defaultExpression) },
    { label: "Type", values: columns.map(c => c.column.nativeType) },
    { label: "Nullable", values: columns.map(c => c.column.nullable ? "Yes" : "No") },
    { label: "Position", values: columns.map(c => String(c.position)) },
  ];
  const changed = properties?.filter(p => p.values[0] !== p.values[1]) ?? [];
  const decisive = changed.length === 1 ? changed[0] : null;
  const heading = decisive ? (decisive.label === "Default" ? "Default expression" : decisive.label) :
    item.object.kind === "table" ? "Captured definitions" : "Native definition";
  return <article className="cmp-detail" aria-label="Difference evidence">
    <div className="cmp-kicker"><i aria-hidden="true" className={"cmp-dot " + item.classification} />{kindLabels[item.object.kind]} · {classLabels[item.classification]}</div>
    <h3><code>{objectLabel(item.object)}</code></h3>
    {read.error ? <ReadError text={read.error} retry={read.retry} /> : !d ? <p role="status">Reading saved definitions…</p> : <>
      {columns && !changed.length && item.classification === "changed" && <p>Relative order among the shared columns changed.</p>}
      <h4>{heading}</h4>
      <div className="cmp-evidence">{[reference, target].map((r, i) => <section key={r.id} aria-label={(i ? "Target" : "Reference") + " evidence"}>
        <h4>{i ? "Target" : "Reference"} · {r.connectionName}</h4>
        {decisive ? <pre className="cmp-scalar">{decisive.values[i] ?? "None"}</pre> :
          <ComparisonSide receipt={r} showPosition={!columns} referenceId={reference.id} targetId={target.id} data={i ? d.target : d.reference} uncertain={item.classification === "uncertain"} />}
      </section>)}</div>
      {properties && <><h4>Column properties</h4><div className="snap-grid">
        <table className="cmp-properties"><thead><tr><th scope="col">Property</th><th scope="col">Reference</th><th scope="col">Target</th></tr></thead>
          <tbody>{properties.filter(p => p !== decisive).map(p => <tr key={p.label}><th scope="row">{p.label}</th>
            {p.values.map((v, i) => <td key={i}><code>{v ?? "None"}</code></td>)}</tr>)}</tbody></table></div></>}
    </>}
  </article>;
}
