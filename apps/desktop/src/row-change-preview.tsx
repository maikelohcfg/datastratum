import type { TableStagedChange, Value } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { safeText, safeTextLabel, valueLabel } from "./table-values";

// Server drivers identify a column by its native number. Local file grids
// identify it by its position in the captured projection, before UI reordering.
export function RowChangePreview({ change, columns, display = valueLabel }: {
  change: TableStagedChange;
  columns: { name: string; number?: number }[];
  display?: (value: Value, full: boolean) => string;
}) {
  if (change.action === "delete") return <p>This will delete the selected row.</p>;
  if (!change.fields.length) return <p>The database will supply the default values.</p>;
  const update = change.action === "update";
  return <div className="td-scroll td-change-preview">
    <table aria-label="Values to save">
      <thead><tr><th>Column</th>{update && <th>Before</th>}<th>After</th></tr></thead>
      <tbody>{change.fields.map(field => {
        const index = columns.findIndex((column, i) => (column.number ?? i) === field.column);
        const before = change.original?.[index];
        return <tr key={field.column}>
          <th scope="row"><bdi>{index < 0 ? "Column unavailable" : catalogText(columns[index].name).text}</bdi></th>
          {update && <td className="td-exact">{before
            ? before.kind === "null" ? <em>SQL NULL</em>
              : "value" in before && before.value === "" ? <em>Empty text</em> : <bdi>{safeText(display(before, true))}</bdi>
            : <em>Unavailable</em>}</td>}
          <td className="td-exact">{field.value === null ? <em>SQL NULL</em>
            : field.value === "" ? <em>Empty text</em> : <bdi>{safeTextLabel(field.value, true)}</bdi>}</td>
        </tr>;
      })}</tbody>
    </table>
  </div>;
}
