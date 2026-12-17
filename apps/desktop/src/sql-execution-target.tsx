import { catalogText } from "./catalog-identifier";

export function SqlExecutionTarget({name, database, schema, environment, access, available, detail}: {
  name: string; database?: string; schema?: string; environment?: string; access?: string; available: boolean; detail?: string;
}) {
  const names = [name === environment ? "" : name, database, schema].filter((value): value is string => !!value)
    .map(value => catalogText(value).text);
  const target = names.join(" / "), badge = environment || access;
  const label = "Run on " + target + (badge ? " · " + badge : "");
  return <div className="sql-target-line" role="group" aria-label={label} title={detail ? label + " · " + detail : label}>
    <span className="sql-target-prefix">Run on</span>
    {badge && <span className={available ? "target-tag" : "target-tag inactive"} data-environment={environment?.toLowerCase()}>
      <span className="connection-dot"/>{badge}
    </span>}
    <span className="sql-target-names">{names.map((part,index) => <bdi key={index}>
      {index > 0 && <span className="sql-target-separator" aria-hidden="true"> / </span>}{part}
    </bdi>)}</span>
  </div>;
}
