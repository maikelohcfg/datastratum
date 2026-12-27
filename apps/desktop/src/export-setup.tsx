import { Fragment, useEffect, useRef, useState } from "react";
import type { ExportCapability, ExportDestination, ExportFormat } from "../../../packages/contracts/src/index";
import { formatGuides, filterLabels, type ExportSource } from "./export-formats";
import { exportNative, releaseDestination } from "./export-native";
import { Icon } from "./icons";
import { nativeMessage } from "./sql-native";
import { TableDialog } from "./table-forms";

const formatOrder: ExportFormat[] = ["spreadsheet_csv", "csv", "json", "parquet"];
const basename = (path: string) => path.split(/[\\/]/).at(-1) ?? "";
function suggestedName(table: string, filtered: boolean, format: ExportFormat, previous: string | null) {
  const stem = previous || table + (filtered ? "-filtered" : "");
  // Only a suggested basename crosses the boundary. Native owns the actual path and grant.
  const safe = stem
    .replace(/[\\/:*?"<>|\u0000-\u001f]/g, "_")
    .replace(/^\.+|[ .]+$/g, "")
    .slice(0, 110);
  return (safe || "export") + formatGuides[format].extension;
}

export function ExportSetup({
  source,
  close,
  start,
}: {
  source: ExportSource;
  close: () => void;
  start: (source: ExportSource, format: ExportFormat, destination: ExportDestination, filtered: boolean) => void;
}) {
  const { target, table, query } = source;
  const [caps, setCaps] = useState<ExportCapability[] | null>(null),
    [attempt, setAttempt] = useState(0);
  const [format, setFormat] = useState<ExportFormat>("spreadsheet_csv"),
    [filtered, setFiltered] = useState(!!query.filters.length);
  const [file, setFile] = useState<ExportDestination | null>(null),
    [picking, setPicking] = useState(false);
  const [previousStem, setPreviousStem] = useState<string | null>(null),
    [issue, setIssue] = useState("");
  const held = useRef<{ format: ExportFormat; file: ExportDestination } | null>(null);
  const alive = useRef(false),
    picker = useRef(0),
    inPicker = useRef(false),
    submitted = useRef(false);
  const guide = formatGuides[format],
    filters = filterLabels(source);
  const supported = (key: ExportFormat) => !!caps?.some(cap => cap.format === key && cap.reason === null);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
      picker.current++;
      inPicker.current = false;
      if (held.current) releaseDestination(held.current.file.token);
      held.current = null;
    };
  }, []);
  useEffect(() => {
    let live = true;
    setCaps(null);
    setIssue("");
    void exportNative
      .formats(target.sessionId, table.tabId)
      .then(result => {
        if (!live) return;
        if (!Array.isArray(result)) throw new Error();
        setCaps(result);
        const first = formatOrder.find(key => result.some(cap => cap.format === key && cap.reason === null));
        if (first) setFormat(first);
      })
      .catch(error => {
        if (live) setIssue(nativeMessage(error, "Couldn’t check the export formats available for this table."));
      });
    return () => {
      live = false;
    };
  }, [attempt, target.sessionId, table.tabId]);

  function change(next: ExportFormat) {
    if (next === format || !supported(next)) return;
    if (held.current) {
      const old = held.current;
      const name = basename(old.file.displayPath),
        suffix = formatGuides[old.format].extension;
      setPreviousStem(name.toLowerCase().endsWith(suffix) ? name.slice(0, -suffix.length) : name);
      releaseDestination(old.file.token);
    }
    held.current = null;
    picker.current++;
    inPicker.current = false;
    setFormat(next);
    setFile(null);
    setPicking(false);
    setIssue("");
  }
  async function choose() {
    if (!supported(format) || inPicker.current) return;
    const seq = ++picker.current;
    inPicker.current = true;
    setPicking(true);
    setIssue("");
    try {
      const result = await exportNative.destination(
        target.sessionId,
        table.tabId,
        format,
        suggestedName(table.name, filtered, format, previousStem)
      );
      if (!result) return;
      if (!alive.current || seq !== picker.current) {
        if (result.token) releaseDestination(result.token);
        return;
      }
      if (!result.token || !result.displayPath) {
        if (result.token) releaseDestination(result.token);
        throw new Error("Invalid destination grant");
      }
      if (held.current && held.current.file.token !== result.token) releaseDestination(held.current.file.token);
      held.current = { format, file: result };
      setFile(result);
      setPreviousStem(null);
    } catch (error) {
      if (alive.current && seq === picker.current)
        setIssue(nativeMessage(error, "Couldn’t confirm a destination for this format."));
    } finally {
      if (alive.current && seq === picker.current) {
        inPicker.current = false;
        setPicking(false);
      }
    }
  }
  function submit() {
    const confirmed = held.current;
    if (submitted.current || inPicker.current || !supported(format) || !confirmed || confirmed.format !== format)
      return;
    submitted.current = true;
    held.current = null;
    start(source, format, confirmed.file, filtered);
    close();
  }
  const unavailable = caps ? caps.filter(cap => cap.reason !== null && formatOrder.includes(cap.format)) : [];
  return (
    <TableDialog
      guide="exportTable" title="Export table"
      subtitle={target.environment + " · " + target.database + "." + table.schema + "." + table.name}
      className="export-dialog"
      close={close}
      footer={
        <>
          <button onClick={close}>Cancel</button>
          <button className="td-primary" disabled={!file || picking || !supported(format)} onClick={submit}>
            <Icon name="export" />
            Start export
          </button>
        </>
      }
    >
      <fieldset className="ex-formats">
        <legend>File format</legend>
        <div className="ex-options">
          {formatOrder.map(key => {
            const f = formatGuides[key];
            const disabled = !supported(key);
            return (
              <label className="ex-tile" key={key}>
                <input
                  type="radio"
                  name="export-format"
                  aria-label={f.name}
                  checked={format === key && !disabled}
                  disabled={disabled}
                  onChange={() => change(key)}
                />
                <Icon name={f.icon} />
                <span>
                  <strong>{f.name}</strong>
                  <small>{f.subtitle}</small>
                </span>
                <span className="ex-radio" aria-hidden="true" />
              </label>
            );
          })}
        </div>
        {supported(format) && (
          <div className="ex-mapping" aria-label={guide.name + " type mapping"}>
            <strong>{guide.heading}</strong>
            <dl>
              {guide.fields.map(([term, description]) => (
                <Fragment key={term}>
                  <dt>{term}</dt>
                  <dd>{description}</dd>
                </Fragment>
              ))}
            </dl>
          </div>
        )}
        {!caps && !issue && (
          <p role="status" className="ex-hint">
            Checking available formats…
          </p>
        )}
        {caps && !formatOrder.some(supported) && (
          <p className="ex-hint">No supported export writer is available for these columns.</p>
        )}
        {unavailable.map(cap => (
          <p key={cap.format} className="ex-hint">
            {formatGuides[cap.format].name} · {cap.reason}
          </p>
        ))}
      </fieldset>
      <fieldset className="ex-scope">
        <legend>Rows to export</legend>
        <div className="ex-scope-options">
          <label>
            <input
              type="radio"
              name="export-scope"
              checked={filtered}
              disabled={!filters.length}
              onChange={() => setFiltered(true)}
            />
            <span>
              <strong>Rows matching current filters</strong>
              <small>
                {filters[0] ?? "No filter is active."}
                {filters.length > 1 ? " · +" + (filters.length - 1) + " more" : ""}
              </small>
            </span>
          </label>
          <label>
            <input type="radio" name="export-scope" checked={!filtered} onChange={() => setFiltered(false)} />
            <span>
              <strong>Entire table</strong>
              <small>All rows visible to this role.</small>
            </span>
          </label>
        </div>
        {filtered && filters.length > 1 && (
          <details>
            <summary>Show all {filters.length} filters</summary>
            <ul className="ex-filter-list">
              {filters.map((s, i) => (
                <li key={i}>{s}</li>
              ))}
            </ul>
          </details>
        )}
      </fieldset>
      <h3 className="ex-label">Destination</h3>
      <div className="ex-destination">
        <Icon name="folder" />
        <span>
          {file?.displayPath ??
            (supported(format) ? "Choose a local " + guide.extension + " file" : "Choose an available format")}
        </span>
        <button disabled={picking || !supported(format)} onClick={() => void choose()}>
          {picking ? "Choosing…" : file ? "Change…" : "Choose destination…"}
        </button>
      </div>
      {previousStem && !file && (
        <p className="ex-hint" role="status">
          Format changed. Confirm a new destination before starting.
        </p>
      )}
      <p className="ex-snapshot">
        <Icon name="lock" />
        Separate read-only session · Exports committed rows.
      </p>
      {issue && (
        <p className="ex-error" role="alert">
          {issue} {!caps && <button onClick={() => setAttempt(n => n + 1)}>Check formats again</button>}
        </p>
      )}
    </TableDialog>
  );
}
