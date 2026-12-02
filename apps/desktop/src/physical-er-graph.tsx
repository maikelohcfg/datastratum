import { useLayoutEffect, useRef, useState } from "react";
import type { KeyboardEvent } from "react";
import type { ErKey, ErPage, ErTable } from "../../../packages/contracts/src/index";
import { catalogText, displayPgIdentifier as ident } from "./catalog-identifier";
import { keyId } from "./physical-er-native";

type Card = { schema: string; name: string; x: number; y: number; table?: ErTable; external?: ErKey };
type Line = { edge: ErKey; from: Card; to: Card };
const safe = (s: string) => catalogText(s).text;
const qual = (schema: string, table: string) => ident(schema) + "." + ident(table);

function layout(page: ErPage, schema: string) {
  const cards = new Map<string, Card>();
  const lines: Line[] = [];
  function card(ns: string, name: string, x: number, external?: ErKey) {
    const id = JSON.stringify([ns, name]);
    let node = cards.get(id);
    if (!node) {
      node = { schema: ns, name, x, y: 0, external, table: external ? undefined : page.nodes.find(n => n.name === name) };
      cards.set(id, node);
    }
    return node;
  }
  const center = card(schema, page.focus!, 275);
  for (const edge of page.graph) {
    if (edge.source === center.name) {
      lines.push({ edge, from: center, to: card(edge.targetSchema!, edge.target!, 537, edge.state === "external" ? edge : undefined) });
    } else {
      lines.push({ edge, from: card(schema, edge.source, 13), to: center });
    }
  }
  const nodes = [...cards.values()];
  const left = nodes.filter(n => n.x < center.x), right = nodes.filter(n => n.x > center.x);
  const height = Math.max(290, 82 + Math.max(left.length, right.length) * 125);
  center.y = (height - 96) / 2 + 7;
  for (const side of [left, right]) side.forEach((c, i) => { c.y = center.y + (i - (side.length - 1) / 2) * 124; });
  return { nodes, lines, height, center };
}
function path(line: Line, lines: Line[]) {
  const { from, to } = line;
  const peers = lines.filter(l => (l.from === from && l.to === to) || (l.to === from && l.from === to));
  const index = peers.indexOf(line), bias = (index - (peers.length - 1) / 2) * 9;
  if (from === to) {
    const x = from.x + 95, y = from.y, reach = 38 + index * 10;
    return `M ${x - 39 + bias} ${y} C ${x - 52} ${y - reach}, ${x + 52} ${y - reach}, ${x + 38 + bias} ${y - 3}`;
  }
  const forward = from.x < to.x;
  const x1 = from.x + (forward ? 183 : 0), x2 = to.x + (forward ? -3 : 185), middle = (x1 + x2) / 2;
  const y1 = from.y + 49 + bias, y2 = to.y + 49 + bias;
  return `M ${x1} ${y1} C ${middle} ${y1}, ${middle} ${y2}, ${x2} ${y2}`;
}
function keyboardAction(e: KeyboardEvent<SVGGElement>, action: () => void) {
  if (e.key === "Enter" || e.key === " ") { e.preventDefault(); action(); }
}
export function PhysicalGraph({ page, schema, selected, inspectKey, inspectTable, showList }: {
  page: ErPage; schema: string; selected: ErKey | null; inspectKey: (edge: ErKey, keyboard: boolean) => void;
  inspectTable: (name: string, keyboard: boolean) => void; showList: () => void;
}) {
  const model = layout(page, schema);
  const viewport = useRef<HTMLDivElement>(null);
  const [zoom, setZoom] = useState(1);
  const [fit, setFit] = useState(1);
  useLayoutEffect(() => {
    const el = viewport.current!;
    const measure = () => { if (el.clientWidth && el.clientHeight) setFit(Math.min((el.clientWidth - 10) / 735, (el.clientHeight - 12) / model.height, 1.24)); };
    measure();
    const listener = new ResizeObserver(measure); listener.observe(el);
    return () => listener.disconnect();
  }, [model.height]);
  const graphCount = model.lines.length;
  return <section className="er-canvas" aria-label="Physical relationship diagram">
    <div className="er-map-title"><div><h2>Table neighborhood</h2><small>{model.nodes.length} visible {model.nodes.length === 1 ? "node" : "nodes"} · {graphCount} drawn {graphCount === 1 ? "relationship" : "relationships"}</small></div>
      <div className="er-zoom" role="group" aria-label="Diagram zoom">
        <button disabled={zoom <= .75} aria-label="Zoom out" onClick={() => setZoom(v => Math.max(.75, v - .25))}>−</button>
        <button onClick={() => { setZoom(1); viewport.current?.scrollTo(0, 0); }}>Fit</button>
        <button disabled={zoom >= 2.5} aria-label="Zoom in" onClick={() => setZoom(v => Math.min(2.5, v + .25))}>+</button></div></div>
    {(page.total > graphCount || !page.total) && <div className="er-limit">
      {!page.total && "No captured foreign keys touch this table."}
      {page.mapped > graphCount && `${graphCount} of ${page.mapped} drawable relationships shown. `}
      {page.total > page.mapped && `${page.total - page.mapped} foreign ${page.total - page.mapped === 1 ? "key has" : "keys have"} no drawable mapping. `}
      {page.total > 0 && <button className="text-action" onClick={showList}>View relationships</button>}</div>}
    <div ref={viewport} className="er-viewport" tabIndex={0} role="region" aria-label="Diagram viewport. Use arrow keys to pan when zoomed in."
      onKeyDown={e => {
        if (e.target !== e.currentTarget || !["ArrowLeft","ArrowRight","ArrowUp","ArrowDown"].includes(e.key)) return;
        e.preventDefault(); e.currentTarget.scrollBy(e.key === "ArrowLeft" ? -64 : e.key === "ArrowRight" ? 64 : 0, e.key === "ArrowUp" ? -64 : e.key === "ArrowDown" ? 64 : 0);
      }}>
      <svg role="group" aria-label="Directed graph of visible foreign keys" viewBox={`0 0 735 ${model.height}`} width={735 * fit * zoom} height={model.height * fit * zoom}>
        <defs>{["var(--er-edge)","var(--action)"].map((c,i) => <marker key={c} id={"er-arrow-"+i} viewBox="0 0 10 10" markerWidth="6" markerHeight="6" refX="9" refY="5" orient="auto"><path d="M0 0 L10 5 L0 10 Z" fill={c}/></marker>)}</defs>
        {["Referencing","Focused table","Referenced"].map((s,i) => <text key={s} x={[14,275,538][i]} y={24} className="er-g-title">{s}</text>)}
        {model.lines.map(l => {
          const edge = l.edge, d = path(l, model.lines), chosen = selected && keyId(selected) === keyId(edge);
          return <g key={keyId(edge)} role="button" tabIndex={0} aria-label={`Inspect foreign key ${safe(edge.name)} on ${safe(edge.source)}`} aria-pressed={!!chosen}
            onClick={e => inspectKey(edge, e.detail === 0)} onKeyDown={e => keyboardAction(e, () => inspectKey(edge, true))}>
            <title>{ident(edge.source)} · {ident(edge.name)}</title><path className={`er-route${edge.state === "external" ? " external" : ""}${chosen ? " selected" : ""}`} d={d} markerEnd={`url(#er-arrow-${chosen ? 1 : 0})`}/>
            <path className="er-hit" d={d}/></g>;
        })}
        {model.nodes.map(n => {
          const anchor = n === model.center;
          const inspect = (keyboard: boolean) => n.external ? inspectKey(n.external, keyboard) : inspectTable(n.name, keyboard);
          const note = n.external ? "Foreign key target" : n.table?.primaryKey.length ? "PK  " + n.table.primaryKey.map(ident).join(" · ") : "No mapped primary key";
          const meta = n.external ? n.schema === schema ? "Outside captured tables" : "Outside captured schema" : `${n.table?.columnCount ?? 0} captured column${n.table?.columnCount === 1 ? "" : "s"}`;
          return <g key={JSON.stringify([n.schema,n.name])} transform={`translate(${n.x},${n.y})`} className={anchor ? "er-anchor" : n.external ? "er-external" : ""}
            role="button" tabIndex={0} aria-label={`Inspect ${n.external ? "external reference" : "table"} ${qual(n.schema,n.name)}`}
            onClick={e => inspect(e.detail === 0)} onKeyDown={e => keyboardAction(e, () => inspect(true))}><title>{qual(n.schema, n.name)} · {note}</title>
            <rect className="er-box" width={182} height={96} rx={6}/><path className="er-card-head" d="M6 1 H176 Q181 1 181 6 V43 H1 V6 Q1 1 6 1Z"/>
            <svg x={10} y={0} width={164} height={95} aria-hidden="true">
              <text y={17} className="er-g-scope">{safe(n.schema)}{anchor && " · Focused table"}</text><text y={34} className="er-g-name">{safe(n.name)}</text>
              <text y={63} className="er-g-key">{note}</text><text y={83} className="er-g-meta">{meta}</text></svg>
          </g>;
        })}
      </svg></div>
    <div className="er-legend"><span>Foreign key → target</span><span>External reference</span>{Math.round(zoom * 100)}%</div>
  </section>;
}
