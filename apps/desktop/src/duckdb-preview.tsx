import { useLayoutEffect, useRef, useState } from "react";
import type { DuckdbSourcePreview, DuckdbSourceReceipt } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { duckdbSource, sourceProblem } from "./duckdb-source-native";
import { sqlValueText } from "./sql-result-grid";

function PreviewRows({ preview }: { preview: DuckdbSourcePreview }) {
  const [selected, select] = useState(0);
  const row = Math.min(selected, preview.rows.length - 1);
  const columns = preview.columns.map(c => ({ name: catalogText(c.name), type: catalogText(c.nativeType).text }));
  function cell(index: number, field: number) {
    const value = preview.rows[index][field], column = columns[field];
    const display = sqlValueText(value, true, false);
    const special = value.kind === "null" || value.kind === "text" && value.value === "";
    return { label: column.name.label + ", row " + (index + 1) + ", " + column.type + " · " + display,
      content: <span className={special ? "duck-special" : undefined}>{display}</span> };
  }
  return <>
    <div className="duck-grid" tabIndex={0} role="region" aria-label="Preview table">
      <table aria-label="Preview rows"><thead><tr>{columns.map((c,i) =>
        <th key={i} scope="col">{c.name.text}<small>{c.type}</small></th>)}</tr></thead>
        <tbody>{preview.rows.map((values,r) => <tr key={r}>{values.map((_,c) => {
          const { label, content } = cell(r,c);
          return <td key={c} aria-label={label}>{content}</td>;
        })}</tr>)}</tbody></table>
    </div>
    {row >= 0 && <section className="duck-compact" aria-label="Selected preview row"><div className="duck-row-picks" role="group" aria-label="Sample rows">
      {preview.rows.map((_,r) => <button key={r} aria-pressed={r === row} onClick={() => select(r)}>Row {r+1}</button>)}
    </div><dl>{columns.map((c,i) => <div key={i}><dt>{c.name.text}<small>{c.type}</small></dt><dd>{cell(row,i).content}</dd></div>)}</dl></section>}
    {!preview.rows.length && <p className="duck-pending">{preview.limited ? "No complete rows were retained within the preview limits." : "The preview returned no rows."}</p>}
  </>;
}

export function DuckdbPreview({ receipt, check, checking, tableId, choose, newQuery, canOpen, browseData }: {
  receipt:DuckdbSourceReceipt; check:()=>void; checking:boolean; tableId:string|null; choose:(id:string)=>void; newQuery:()=>void; canOpen:boolean;
  browseData:()=>void;
}) {
  const [preview, setPreview] = useState<DuckdbSourcePreview | null>(null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<ReturnType<typeof sourceProblem> | null>(null);
  const generation = useRef(0);
  const active = useRef(false);
  useLayoutEffect(() => () => { generation.current++; }, []);
  const database = receipt.kind === "database";
  const captured = preview && preview.tableId === tableId ? preview : null;
  function changeTable(id: string) {
    generation.current++;
    active.current = false; setPending(false);
    choose(id); setError(null); setPreview(null);
  }
  async function sample() {
    if (active.current || checking || database && !tableId) return;
    const issued = ++generation.current;
    active.current = true; setPending(true); setError(null); setPreview(null);
    try {
      const response = await duckdbSource.preview(receipt.sessionId, tableId);
      if (issued === generation.current) setPreview(response);
    } catch (cause) {
      if (issued === generation.current) { setError(sourceProblem(cause, receipt.kind)); check(); }
    } finally {
      if (issued === generation.current) { active.current = false; setPending(false); }
    }
  }
  return <section className="duck-preview" aria-label="Data preview">
    <header><h2>Data preview</h2><div className="duck-preview-tools">
      {database && receipt.tables.length > 0 && <select aria-label="Table to preview" value={tableId ?? ""} onChange={event => changeTable(event.target.value)}>
        {receipt.tables.map(t => <option key={t.tableId} value={t.tableId}>main.{catalogText(t.name).text}</option>)}</select>}
      <button className={"duck-button" + (captured ? "" : " primary")} disabled={pending || checking || database && !tableId} onClick={sample}>
        {captured ? "Refresh preview" : "Preview rows"}</button>
      <button className="duck-button" disabled={!canOpen} onClick={newQuery}>New query</button>
      <button className="duck-button" disabled={checking || database && !tableId} onClick={browseData}>Browse data</button>
    </div></header>
    <p className="duck-meta" role="status">{checking ? "Checking source…" : pending ? "Reading preview…" : captured ?
      captured.rows.length + (captured.rows.length === 1 ? " row" : " rows") + " · " + captured.columns.length + (captured.columns.length === 1 ? " column" : " columns")
      + (captured.limited ? " · Preview limit reached" : "") : "Up to 25 rows · 128 KiB of captured values"}</p>
    {database && receipt.tablesLimited && <p className="duck-meta">The table list reached its metadata limit.</p>}
    {error && <div className="sqlite-issue" role="alert"><strong>{error.title}</strong><p>{error.message}</p>{error.nativeType && <code>{error.nativeType}</code>}</div>}
    {captured && !checking ? <PreviewRows preview={captured}/> : !checking && !pending && !error && <p className="duck-pending">{
      database ? receipt.tables.length ? "Choose a table, then preview its rows." : "No eligible base tables in main." : "Preview rows from the selected Parquet file."
    }</p>}
  </section>;
}
