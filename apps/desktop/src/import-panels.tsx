import { useId } from "react";
import { formatGuides } from "./export-formats";
import { Icon } from "./icons";
import { valueLabel } from "./table-values";
import {
  describeProblem,
  type ExportFormat,
  type ImportJob,
  type ImportPhase,
  type ImportReview,
  type ImportSelection,
  type Value,
} from "./import-native";

export function ImportSourcePanel({
  format,
  selectFormat,
  selection,
  choose,
  disabled,
}: {
  format: ExportFormat;
  selectFormat: (f: ExportFormat) => void;
  selection: ImportSelection | null;
  choose: () => void;
  disabled: boolean;
}) {
  return (
    <>
      <h2 data-import-step tabIndex={-1}>
        Source format
      </h2>
      <div className="pi-formats" role="group" aria-label="Source format">
        {(["csv", "json", "parquet"] as const).map((f) => (
          <button key={f} aria-pressed={f === format} disabled={disabled} onClick={() => selectFormat(f)}>
            {formatGuides[f].name}
          </button>
        ))}
      </div>
      <p className="pi-muted">{guidance[format]}</p>
      <div className="pi-block pi-file">
        <div>
          <small>Local file</small>
          <code>
            <bdi>{selection?.fileName ?? "No file selected"}</bdi>
          </code>
        </div>
        <button className="pi-button" disabled={disabled} onClick={choose}>
          {selection ? "Choose another file…" : "Choose file…"}
        </button>
      </div>
      <p className="pi-muted">Up to 100,000 rows and 32 MiB per file.</p>
    </>
  );
}

const guidance: Record<ExportFormat, string> = {
  spreadsheet_csv: "Spreadsheet CSV uses regular CSV fields. Added apostrophes are part of the imported text.",
  csv: "UTF-8 with a header and comma separators. An unquoted empty field is SQL NULL. A quoted empty field is empty text.",
  json: "An array of row objects. Bigint and exact numeric values use strings. JSON null and empty strings remain distinct.",
  parquet:
    "Typed row groups preserve integers and exact decimals. A null UTF8 value is SQL NULL. A present zero-length UTF8 value is empty text.",
};

function Cell({ value }: { value: Value }) {
  if (value.kind === "null")
    return (
      <td aria-label="SQL NULL">
        <em>SQL NULL</em>
      </td>
    );
  if ((value.kind === "text" || value.kind === "native_text") && value.value === "")
    return (
      <td aria-label="Empty text, zero characters">
        <em>Empty text</em>
      </td>
    );
  return (
    <td>
      <code>{valueLabel(value, true)}</code>
    </td>
  );
}

export function RowPreview({ review }: { review: ImportReview }) {
  return (
    <section className="pi-preview">
      <div className="pi-heading">
        <h2>Row preview</h2>
        <small>
          First {review.preview.length} of {review.rows} rows
        </small>
      </div>
      {review.columns.length > 0 && (
        <div className="pi-grid" role="region" aria-label="Typed row preview" tabIndex={0}>
          <table>
            <thead>
              <tr>
                {review.columns.map((c, i) => (
                  <th scope="col" key={i}>
                    {c.name}
                    <small>{c.nativeType}</small>
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {review.preview.map((row, i) => (
                <tr key={i}>
                  {row.map((v, j) => (
                    <Cell key={j} value={v} />
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}

export function MappingPanel({
  file,
  mapping,
  change,
  review,
  disabled,
  checking,
}: {
  file: ImportSelection;
  mapping: (number | null)[];
  change: (i: number, n: number | null) => void;
  review: ImportReview | null;
  disabled: boolean;
  checking: boolean;
}) {
  const primaryIds = file.targets.filter((t) => t.primary).map((t) => t.number),
    mapped = mapping.filter((n) => n !== null);
  const unmapped = file.targets.filter((t) => !mapped.includes(t.number));
  const missing = unmapped.filter((t) => t.canMap && !t.nullable && !t.hasDefault);
  return (
    <>
      <div className="pi-heading">
        <h2 data-import-step tabIndex={-1}>
          Column mapping
        </h2>
        <small>
          {mapped.length} of {file.fields.length} source fields mapped
        </small>
      </div>
      <div className="pi-grid pi-map" role="region" aria-label="Column mapping" tabIndex={0}>
        <table>
          <thead>
            <tr>
              <th scope="col">Source field</th>
              <th scope="col" className="pi-representation">
                {formatGuides[file.format].name} representation
              </th>
              <th scope="col">Target column</th>
              <th scope="col">PostgreSQL type</th>
            </tr>
          </thead>
          <tbody>
            {file.fields.map((f, i) => {
              const target = file.targets.find((t) => t.number === mapping[i]);
              return (
                <tr key={i}>
                  <th scope="row">
                    <code>{f.name}</code>
                    <small className="pi-compact-value">{f.nativeType}</small>
                  </th>
                  <td className="pi-representation">{f.nativeType}</td>
                  <td>
                    <select
                      aria-label={"Target for " + f.name}
                      value={mapping[i] ?? ""}
                      disabled={disabled}
                      onChange={(e) => change(i, e.target.value === "" ? null : Number(e.target.value))}
                    >
                      <option value="">Skip field</option>
                      {file.targets.map((t) => (
                        <option key={t.number} value={t.number} disabled={!t.canMap}>
                          {t.name}
                        </option>
                      ))}
                    </select>
                  </td>
                  <td>
                    <code>{target?.nativeType ?? "—"}</code>
                    {target && primaryIds.includes(target.number) && <small>Primary key</small>}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      <p className="pi-muted">
        {missing.length
          ? "Map a source field for " + missing.map((t) => t.name).join(", ") + "."
          : unmapped.length + " unmapped target columns use their database defaults."}
      </p>
      {checking && <p role="status">Validating the complete file…</p>}
      {review?.problem && (
        <p className="pi-notice warn" role="alert">
          {describeProblem(review.problem)}
        </p>
      )}
      {review && review.columns.length > 0 && <RowPreview review={review} />}
      <p className="pi-muted">{guidance[file.format]}</p>
    </>
  );
}

export function ReviewPanel({
  file,
  mapping,
  review,
  target,
}: {
  file: ImportSelection;
  mapping: (number | null)[];
  review: ImportReview;
  target: string;
}) {
  return (
    <>
      <h2 data-import-step tabIndex={-1}>
        Review import
      </h2>
      <section className="pi-block">
        <h3>
          Append {review.rows} {review.rows === 1 ? "row" : "rows"}
        </h3>
        <p>A duplicate primary key rolls back the entire import.</p>
        <dl>
          <dt>Write target</dt>
          <dd>
            <code>{target}</code>
          </dd>
          <dt>Source validation</dt>
          <dd>
            {review.rows} of {file.rows} rows checked · {mapping.filter((n) => n !== null).length} mapped fields
          </dd>
          <dt>Transaction</dt>
          <dd>One transaction for the file</dd>
          {review.keyPreview.length > 0 && (
            <>
              <dt>Primary keys{review.keyPreview.length < review.rows ? " (sample)" : ""}</dt>
              <dd>
                <code>{review.keyPreview.join(", ")}</code>
              </dd>
            </>
          )}
        </dl>
      </section>
      <RowPreview review={review} />
    </>
  );
}

const phaseTitle: Record<ImportPhase, string> = {
  queued: "Import queued",
  inserting: "Appending rows",
  cancelling: "Cancellation requested",
  committing: "Committing transaction",
  committed: "Import committed",
  cancelled: "Import cancelled",
  rolled_back: "Import rolled back",
  rejected: "Import rejected",
  commit_unknown: "Commit unconfirmed",
  verification_pending: "Verification incomplete",
  verified_match: "All rows match",
  verified_absent: "All keys are absent",
  verified_mixed: "Verification needs attention",
};
export const receiptTitle = (job: ImportJob) => phaseTitle[job.phase];

export function ReceiptPanel({ job, connection }: { job: ImportJob; connection: string }) {
  const title = useId();
  const lines: Record<ImportPhase, string> = {
    queued: "The job is waiting for its PostgreSQL connection.",
    inserting: job.sent + " of " + job.rows + " rows sent in one transaction.",
    cancelling: "Waiting for PostgreSQL to confirm rollback.",
    committing: "Waiting for PostgreSQL to acknowledge the commit.",
    committed: "PostgreSQL acknowledged the transaction.",
    // Only an import refused as DataStratum quit is cancelled with a problem: it never started.
    cancelled: job.problem
      ? "Nothing was sent to PostgreSQL. This job added zero rows."
      : "PostgreSQL confirmed rollback. This job added zero rows.",
    rolled_back: "PostgreSQL confirmed rollback. Earlier rows in this batch were rolled back.",
    rejected: "The reviewed append could not be applied.",
    commit_unknown:
      "Verify the supplied keys and mapped values in a fresh session before considering another import.",
    verification_pending:
      "The original outcome is still uncertain. Check the same job again when verification is available.",
    verified_match:
      "The supplied keys and values match in a fresh session. Their present contents do not identify which session wrote them.",
    verified_absent:
      "The original session ended, and every supplied key was absent in a fresh read. A new append requires a fresh review.",
    verified_mixed:
      "The observed contents differ from the reviewed rows. Inspect Table Data before deciding what to do.",
  };
  const verified = job.phase.startsWith("verified_");
  return (
    <>
      <div className="pi-heading">
        <h2 data-import-step tabIndex={-1}>
          Import receipt
        </h2>
        <small>Local job</small>
      </div>
      <section
        role="status"
        className={
          "pi-notice" +
          (["commit_unknown", "verification_pending", "verified_mixed", "rejected", "rolled_back"].includes(
            job.phase,
          )
            ? " warn"
            : "")
        }
      >
        <strong>{receiptTitle(job)}</strong>
        <p>{lines[job.phase]}</p>
        {job.problem && <p>{describeProblem(job.problem)}</p>}
      </section>
      <section className="pi-block" aria-labelledby={title}>
        <h3 id={title}>Job details</h3>
        <dl>
          <dt>File</dt>
          <dd>
            <code>{job.fileName}</code> · {formatGuides[job.format].name}
          </dd>
          <dt>Write target</dt>
          <dd>
            <code>
              {connection} / {job.schema}.{job.table}
            </code>
          </dd>
          <dt>Input</dt>
          <dd>{job.rows} rows</dd>
          <dt>Job</dt>
          <dd>
            <code>{job.id}</code>
          </dd>
        </dl>
      </section>
      {verified && (
        <section>
          <h2>Fresh-session verification</h2>
          <dl>
            <dt>All mapped values match</dt>
            <dd>{job.matched}</dd>
            <dt>Keys absent</dt>
            <dd>{job.absent}</dd>
            <dt>Mapped values differ</dt>
            <dd>{job.different}</dd>
          </dl>
          {job.observations.length > 0 && (
            <div className="pi-grid" tabIndex={0} role="region" aria-label="Observed primary keys">
              <table>
                <thead>
                  <tr>
                    <th scope="col">Supplied key</th>
                    <th scope="col">Fresh observation</th>
                  </tr>
                </thead>
                <tbody>
                  {job.observations.slice(0, 20).map(({ key, outcome }, i) => (
                    <tr key={i}>
                      <td>
                        <code>{key}</code>
                      </td>
                      <td>
                        {
                          {
                            matched: "All mapped values match",
                            absent: "Absent",
                            different: "Mapped values differ",
                          }[outcome]
                        }
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </section>
      )}
    </>
  );
}

export function ImportPath({
  format,
  name,
  schema,
  table,
}: {
  format: ExportFormat;
  name: string | null;
  schema: string;
  table: string;
}) {
  return (
    <div className="pi-path">
      <div>
        <Icon name="folder" />
        <span>
          <small>Local source · {formatGuides[format].name}</small>
          <bdi>{name ?? "Choose a file"}</bdi>
        </span>
      </div>
      <span className="pi-arrow" aria-hidden="true">
        →
      </span>
      <div>
        <Icon name="table" />
        <span>
          <small>Target · PostgreSQL</small>
          <bdi>
            {schema}.{table}
          </bdi>
        </span>
      </div>
    </div>
  );
}
