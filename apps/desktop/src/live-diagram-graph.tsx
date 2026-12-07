import { useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { DiagramObject, DiagramObjectRef, DiagramRelationship } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { Icon } from "./icons";

export const objectId = ({ schema, name }: DiagramObjectRef) => JSON.stringify([schema, name]);
export const edgeId = (key: DiagramRelationship) => JSON.stringify([key.source.schema, key.source.name, key.name]);
export const safe = (text: string) => catalogText(text).text;
export const qualified = ({ schema, name }: DiagramObjectRef) => [schema, name].filter(Boolean).map(safe).join(".");
export const kindLabels = { table: "Table", collection: "Collection", key_group: "Key group", file: "Parquet file" } as const;

const CARD_WIDTH = 246;
const CARD_HEAD = 48;
const COLUMN_HEIGHT = 23;
const COLUMN_CAP = 10;
const GAP = 66;

type Point = { x: number; y: number };
type Card = Point & { object: DiagramObject; height: number };
type Layout = { cards: Map<string, Card>; width: number; height: number };

function layout(objects: DiagramObject[], edges: DiagramRelationship[]): Layout {
  const adjacency = new Map(objects.map(object => [objectId(object), new Set<string>()]));
  const index = new Map(objects.map(object => [objectId(object), object]));
  for (const edge of edges) {
    if (!edge.target) continue;
    const from = objectId(edge.source), to = objectId(edge.target);
    if (!index.has(from) || !index.has(to) || from === to) continue;
    adjacency.get(from)?.add(to);
    adjacency.get(to)?.add(from);
  }
  // Keep connected tables adjacent, with deterministic placement for isolated tables.
  const ordered: DiagramObject[] = [];
  const seen = new Set<string>();
  const seeds = [...index.keys()].sort((a, b) => adjacency.get(b)!.size - adjacency.get(a)!.size);
  for (const key of seeds) {
    if (seen.has(key)) continue;
    const group = [key];
    seen.add(key);
    for (const item of group) {
      ordered.push(index.get(item)!);
      for (const neighbor of adjacency.get(item)!) {
        if (seen.has(neighbor)) continue;
        seen.add(neighbor);
        group.push(neighbor);
      }
    }
  }
  const across = Math.max(1, Math.ceil(Math.sqrt(ordered.length * 0.8)));
  const cards = new Map<string, Card>();
  let y = 36;
  for (let start = 0; start < ordered.length; start += across) {
    let rowHeight = 0;
    ordered.slice(start, start + across).forEach((object, i) => {
      const lines = Math.min(COLUMN_CAP, object.columns.length || object.details.length) + 1;
      const height = CARD_HEAD + COLUMN_HEIGHT * lines;
      rowHeight = Math.max(rowHeight, height);
      cards.set(objectId(object), { object, x: GAP + i * (CARD_WIDTH + GAP), y, height });
    });
    y += rowHeight + GAP;
  }
  return { cards, width: across * (CARD_WIDTH + GAP) + GAP, height: y };
}

function anchor(card: Card, column: string | null | undefined) {
  const index = card.object.columns.findIndex(field => field.name === column);
  return card.y + (index >= 0 && index < COLUMN_CAP ? CARD_HEAD + (index + 0.5) * COLUMN_HEIGHT : 29);
}

function route(from: Card, to: Card | undefined, edge: DiagramRelationship, lane: number) {
  const y1 = anchor(from, edge.pairs[0]?.source) + lane;
  if (!to) return `M ${from.x + CARD_WIDTH} ${y1} H ${from.x + CARD_WIDTH + 30}`;
  const y2 = anchor(to, edge.pairs[0]?.target) + lane;
  if (from === to) {
    const x = from.x + CARD_WIDTH;
    return `M ${x} ${y1} C ${x + 55} ${y1 + 40}, ${x + 55} ${y2 - 30}, ${x} ${y2 - 3}`;
  }
  const forward = from.x <= to.x;
  const x1 = from.x + (forward ? CARD_WIDTH : 0), x2 = to.x + (forward ? 0 : CARD_WIDTH);
  const mid = from.x === to.x ? x1 + 40 : (x1 + x2) / 2;
  return `M ${x1} ${y1} C ${mid} ${y1}, ${mid} ${y2}, ${x2} ${y2}`;
}

export function LiveDiagramGraph({ objects, relationships, selected, selectedEdge, fitRequest, inspect, inspectEdge, editTable, editColumn, connect }: {
  objects: DiagramObject[]; relationships: DiagramRelationship[]; selected: string | null; selectedEdge: string | null; fitRequest: number;
  inspect: (object: DiagramObject) => void; inspectEdge: (edge: DiagramRelationship) => void;
  editTable?: (object: DiagramObject) => void;
  editColumn?: (object: DiagramObject, column: string) => void;
  connect?: (from: DiagramObject, source: string, to: DiagramObject, target: string) => void;
}) {
  const [positions, setPositions] = useState<Map<string, Point>>(() => new Map());
  const model = useMemo(() => {
    const placed = layout(objects, relationships);
    for (const [key, position] of positions) {
      const card = placed.cards.get(key);
      if (!card) continue;
      Object.assign(card, position);
      placed.width = Math.max(placed.width, position.x + CARD_WIDTH + GAP);
      placed.height = Math.max(placed.height, position.y + card.height + GAP);
    }
    return placed;
  }, [objects, positions, relationships]);
  const viewport = useRef<HTMLDivElement>(null);
  const dragged = useRef<{ object: DiagramObject; column: string } | null>(null);
  const moving = useRef<{ id: string; origin: Point; pointer: Point; scale: number } | null>(null);
  const [factor, setFactor] = useState(1);
  const [fit, setFit] = useState(1);
  const marker = useId();
  const scale = Math.min(3, fit * factor);
  useLayoutEffect(() => {
    const node = viewport.current!;
    const size = () => {
      if (node.clientWidth && node.clientHeight) setFit(Math.min(1, node.clientWidth / model.width, node.clientHeight / model.height));
    };
    size();
    const observer = new ResizeObserver(size);
    observer.observe(node);
    return () => observer.disconnect();
  }, [model.width, model.height]);
  useLayoutEffect(() => {
    setFactor(1);
    viewport.current?.scrollTo(0, 0);
  }, [fitRequest]);
  const routes = new Map<string, number>();
  function move(id: string, point: Point) {
    setPositions(current => new Map(current).set(id, { x: Math.max(12, point.x), y: Math.max(12, point.y) }));
  }
  return <div className="live-diagram-graph">
    <div className="live-diagram-zoom" role="group" aria-label="Diagram zoom">
      <button type="button" aria-label="Zoom out" disabled={factor <= 1} onClick={() => setFactor(f => Math.max(1, f / 1.25))}>−</button>
      <button type="button" aria-label="Fit diagram" onClick={() => { setFactor(1); viewport.current?.scrollTo(0, 0); }}>{Math.round(scale * 100)}%</button>
      <button type="button" aria-label="Zoom in" disabled={scale >= 3} onClick={() => setFactor(f => f * 1.25)}>+</button>
      {!!positions.size && <button type="button" onClick={() => setPositions(new Map())}>Reset layout</button>}
    </div>
    <div className="live-diagram-viewport" ref={viewport} tabIndex={0} role="region" aria-label="Database diagram canvas"
      onKeyDown={event => {
        if (event.currentTarget !== event.target) return;
        const d = { ArrowLeft: [-70, 0], ArrowRight: [70, 0], ArrowUp: [0, -70], ArrowDown: [0, 70] }[event.key];
        if (d) { event.preventDefault(); event.currentTarget.scrollBy(d[0], d[1]); }
      }}>
      <div className="live-diagram-stage" style={{ width: model.width * scale, height: model.height * scale }}>
        <div className="live-diagram-chart" style={{ width: model.width, height: model.height, transform: `scale(${scale})` }}>
          <svg className="live-diagram-edges" width={model.width} height={model.height} role="group" aria-label="Foreign key connectors">
            <defs><marker id={marker} viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto"><path d="M0 0 L10 5 L0 10 Z"/></marker></defs>
            {relationships.map(edge => {
              const from = model.cards.get(objectId(edge.source));
              const to = edge.target ? model.cards.get(objectId(edge.target)) : undefined;
              if (!from) return null;
              const group = JSON.stringify([edge.source, edge.target]);
              const lane = routes.get(group) ?? 0;
              routes.set(group, lane + 1);
              const d = route(from, to, edge, lane % 5 * 4);
              const id = edgeId(edge);
              return <g key={id} role="button" tabIndex={0} aria-pressed={selectedEdge === id}
                aria-label={`Inspect ${safe(edge.name)} on ${qualified(edge.source)}`}
                onClick={() => inspectEdge(edge)} onKeyDown={event => {
                  if (event.key === "Enter" || event.key === " ") { event.preventDefault(); inspectEdge(edge); }
                }}>
                <title>{qualified(edge.source)} → {edge.target ? qualified(edge.target) : "Target unavailable"}</title>
                <path className="live-diagram-edge" data-external={!to} d={d} markerEnd={`url(#${marker})`}/>
                <path className="live-diagram-edge-hit" d={d}/>
              </g>;
            })}
          </svg>
          {[...model.cards].map(([id, { object, x, y, height }]) => <article className="live-diagram-card" key={id}
            data-selected={selected === id} style={{ left: x, top: y, width: CARD_WIDTH, height }}>
            <button className="live-diagram-card-name" onClick={() => inspect(object)} title={qualified(object)}
              onDoubleClick={object.kind === "table" && editTable ? () => editTable(object) : undefined}>
              <Icon name={object.kind === "table" ? "table" : object.kind === "collection" ? "collection" : object.kind === "file" ? "file" : "keys"}/>
              <span><small>{object.schema ? safe(object.schema) : kindLabels[object.kind]}</small><strong>{safe(object.name)}</strong></span>
            </button>
            <button className="live-diagram-card-move" aria-label={`Move ${qualified(object)} on the diagram`}
              title="Drag or use arrow keys to move" onPointerDown={event => {
                if (event.button !== 0 || !event.isPrimary) return;
                moving.current = { id, origin: { x, y }, pointer: { x: event.clientX, y: event.clientY }, scale };
                event.currentTarget.setPointerCapture(event.pointerId);
              }} onPointerMove={event => {
                const cursor = moving.current;
                if (cursor?.id === id) move(id, { x: cursor.origin.x + (event.clientX - cursor.pointer.x) / cursor.scale, y: cursor.origin.y + (event.clientY - cursor.pointer.y) / cursor.scale });
              }} onLostPointerCapture={() => { moving.current = null; }}
              onKeyDown={event => {
                const offset = { ArrowLeft: [-24, 0], ArrowRight: [24, 0], ArrowUp: [0, -24], ArrowDown: [0, 24] }[event.key];
                if (!offset) return;
                event.preventDefault();
                move(id, { x: x + offset[0], y: y + offset[1] });
              }}><Icon name="fold"/></button>
            <div className="live-diagram-card-fields">
              {object.columns.slice(0, COLUMN_CAP).map(field => <div key={field.name} title={`${safe(field.name)} · ${field.nativeType}`}
                draggable={object.kind === "table" && !!connect} onDoubleClick={object.kind === "table" && editColumn ? () => editColumn(object, field.name) : undefined}
                onDragStart={event => { if (connect) { dragged.current = { object, column: field.name }; event.dataTransfer.setData("application/x-datastratum-column", "1"); event.dataTransfer.effectAllowed = "link"; } }}
                onDragOver={event => { if (connect && dragged.current) { event.preventDefault(); event.dataTransfer.dropEffect = "link"; } }}
                onDrop={event => {
                  const source = dragged.current;
                  if (!connect || !source) return;
                  event.preventDefault(); dragged.current = null;
                  if (objectId(source.object) !== objectId(object) || source.column !== field.name) connect(source.object, source.column, object, field.name);
                }} onDragEnd={() => { dragged.current = null; }}>
                {field.primaryKeyPosition !== null && <Icon name="key"/>}<b>{safe(field.name)}</b><code>{field.nativeType || "—"}</code>
              </div>)}
              {!object.columns.length && object.details.slice(0, COLUMN_CAP).map((fact, index) => <div key={index}><b>{fact.label}</b><code>{safe(fact.value)}</code></div>)}
            </div>
            {object.columns.length > COLUMN_CAP && <button className="live-diagram-card-more" onClick={() => inspect(object)}>View all {object.columns.length} columns</button>}
          </article>)}
        </div>
      </div>
    </div>
  </div>;
}
