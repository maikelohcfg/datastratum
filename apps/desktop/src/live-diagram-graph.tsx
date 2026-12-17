import { useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import type { DiagramObject, DiagramObjectRef, DiagramRelationship } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { Icon } from "./icons";
import { diagramPoint, type DiagramPoint as Point } from "./live-diagram-layout";

export const objectId = ({ schema, name }: DiagramObjectRef) => JSON.stringify([schema, name]);
export const edgeId = (key: DiagramRelationship) => JSON.stringify([key.source.schema, key.source.name, key.name]);
export const safe = (text: string) => catalogText(text).text;
export const qualified = ({ schema, name }: DiagramObjectRef) => [schema, name].filter(Boolean).map(safe).join(".");
export const enforcementLabels = {
  enforced: "Enforced", unvalidated: "Existing rows unvalidated", disabled: "Enforcement disabled",
  connection_dependent: "Enforcement depends on connection",
} as const;
export const kindLabels = { table: "Table", collection: "Collection", key_group: "Key group", file: "Parquet file" } as const;

const CARD_WIDTH = 246;
const CARD_HEAD = 48;
const COLUMN_HEIGHT = 23;
const COLUMN_CAP = 10;
const GAP = 66;

type Card = Point & { object: DiagramObject; height: number };
type Layout = { cards: Map<string, Card>; width: number; height: number };
type Center = { id: string; request: number };
type Move = { id: string; pointerId: number; origin: Point; pointer: Point; scroll: Point; scale: number; preview?: Point };

const offsets: Record<string, Point | undefined> = {
  ArrowLeft: { x: -1, y: 0 }, ArrowRight: { x: 1, y: 0 }, ArrowUp: { x: 0, y: -1 }, ArrowDown: { x: 0, y: 1 },
};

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
  // For stacked cards, turn through the gutter. A curve from right to left
  // would put the arrowhead underneath the destination card.
  if (Math.abs(to.x - from.x) < CARD_WIDTH + 20) {
    const x1 = from.x + CARD_WIDTH, x2 = to.x + CARD_WIDTH;
    const gutter = Math.max(x1, x2) + 26 + lane;
    const bend = Math.sign(y2 - y1) * Math.min(10, Math.abs(y2 - y1) / 3);
    return `M ${x1} ${y1} H ${gutter - 10} Q ${gutter} ${y1} ${gutter} ${y1 + bend} V ${y2 - bend} Q ${gutter} ${y2} ${gutter - 10} ${y2} H ${x2}`;
  }
  const forward = from.x < to.x;
  const x1 = from.x + (forward ? CARD_WIDTH : 0), x2 = to.x + (forward ? 0 : CARD_WIDTH);
  const mid = (x1 + x2) / 2;
  return `M ${x1} ${y1} C ${mid} ${y1}, ${mid} ${y2}, ${x2} ${y2}`;
}

export function LiveDiagramGraph({ objects, relationships, selected, selectedEdge, fitRequest, center, positions, move, reset, inspect, inspectEdge, editTable, editColumn, connect }: {
  objects: DiagramObject[]; relationships: DiagramRelationship[]; selected: string | null; selectedEdge: string | null; fitRequest: number;
  center: Center | null; positions: Map<string, Point>; move: (id: string, point: Point) => void; reset: () => void;
  inspect: (object: DiagramObject) => void; inspectEdge: (edge: DiagramRelationship) => void;
  editTable?: (object: DiagramObject) => void;
  editColumn?: (object: DiagramObject, column: string) => void;
  connect?: (from: DiagramObject, source: string, to: DiagramObject, target: string) => void;
}) {
  const [preview, setPreview] = useState<{ id: string; point: Point } | null>(null);
  const base = useMemo(() => layout(objects, relationships), [objects, relationships]);
  const model = useMemo(() => {
    const placed = { ...base, cards: new Map(base.cards) };
    for (const [id, card] of base.cards) {
      const position = preview?.id === id ? preview.point : positions.get(id);
      if (!position) continue;
      placed.cards.set(id, { ...card, ...position });
      placed.width = Math.max(placed.width, position.x + CARD_WIDTH + GAP);
      placed.height = Math.max(placed.height, position.y + card.height + GAP);
    }
    return placed;
  }, [base, positions, preview]);
  const viewport = useRef<HTMLDivElement>(null);
  const dragged = useRef<{ object: DiagramObject; column: string } | null>(null);
  const moving = useRef<Move | null>(null);
  const suppress = useRef<string | null>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [scale, setScale] = useState(1);
  const [localFit, fit] = useState(0);
  const settled = useRef({ fitRequest: -1, localFit: -1, width: 0, height: 0, center: -1 });
  const marker = useId();
  const fitScale = size.width && size.height ? Math.min(1, size.width / model.width, size.height / model.height) : 1;
  useLayoutEffect(() => {
    const node = viewport.current!;
    const measure = () => {
      const width = node.clientWidth, height = node.clientHeight;
      if (width && height) setSize(previous => previous.width === width && previous.height === height ? previous : { width, height });
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, []);
  useLayoutEffect(() => {
    const node = viewport.current;
    if (!node || !size.width || !size.height || moving.current) return;
    const previous = settled.current;
    const card = center && center.request !== previous.center ? model.cards.get(center.id) : undefined;
    if (card && center) {
      if (scale < 0.75) { setScale(0.75); return; }
      node.scrollTo((card.x + CARD_WIDTH / 2) * scale, (card.y + card.height / 2) * scale);
      node.querySelector<HTMLButtonElement>(".live-diagram-card[data-selected='true'] .live-diagram-card-name")?.focus({ preventScroll: true });
      settled.current = { fitRequest, localFit, ...size, center: center.request };
    } else if (previous.fitRequest !== fitRequest || previous.localFit !== localFit || previous.width !== size.width || previous.height !== size.height) {
      if (scale !== fitScale) { setScale(fitScale); return; }
      node.scrollTo(model.width * scale / 2, model.height * scale / 2);
      settled.current = { fitRequest, localFit, ...size, center: previous.center };
    }
  }, [center, fitRequest, fitScale, localFit, model, scale, size]);
  const routes = new Map<string, number>();

  function pointerHandlers(id: string, origin: Point) {
    return {
      onPointerDown(event: PointerEvent<HTMLButtonElement>) {
        const node = viewport.current;
        if (!node || event.button !== 0 || !event.isPrimary || moving.current) return;
        suppress.current = null;
        moving.current = { id, origin, pointerId: event.pointerId, scale,
          pointer: { x: event.clientX, y: event.clientY }, scroll: { x: node.scrollLeft, y: node.scrollTop } };
        event.currentTarget.setPointerCapture(event.pointerId);
      },
      onPointerMove(event: PointerEvent<HTMLButtonElement>) {
        const drag = moving.current, node = viewport.current;
        if (!node || drag?.pointerId !== event.pointerId || drag.id !== id) return;
        const dx = event.clientX - drag.pointer.x, dy = event.clientY - drag.pointer.y;
        if (!drag.preview && Math.hypot(dx, dy) < 4) return;
        const point = diagramPoint({ x: drag.origin.x + (dx + node.scrollLeft - drag.scroll.x) / drag.scale,
          y: drag.origin.y + (dy + node.scrollTop - drag.scroll.y) / drag.scale });
        drag.preview = point;
        setPreview({ id, point });
      },
      onPointerUp(event: PointerEvent<HTMLButtonElement>) {
        const drag = moving.current;
        if (drag?.pointerId !== event.pointerId || drag.id !== id) return;
        moving.current = null;
        if (drag.preview) { suppress.current = id; move(id, drag.preview); }
        setPreview(null);
      },
      onLostPointerCapture(event: PointerEvent<HTMLButtonElement>) {
        if (moving.current?.pointerId !== event.pointerId) return;
        moving.current = null;
        setPreview(null);
      },
      onKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
        const offset = offsets[event.key];
        if (!offset) return;
        event.preventDefault();
        const step = event.shiftKey ? 72 : 24;
        move(id, { x: origin.x + offset.x * step, y: origin.y + offset.y * step });
      },
    };
  }
  return <div className="live-diagram-graph">
    <div className="live-diagram-zoom" role="group" aria-label="Diagram zoom">
      <button type="button" aria-label="Zoom out" disabled={scale <= fitScale} onClick={() => setScale(value => Math.max(fitScale, value / 1.25))}>−</button>
      <button type="button" aria-label={`Fit diagram, current zoom ${Math.round(scale * 100)}%`} title="Fit diagram"
        onClick={() => fit(value => value + 1)}>{Math.round(scale * 100)}%</button>
      <button type="button" aria-label="Zoom in" disabled={scale >= 3} onClick={() => setScale(value => Math.min(3, value * 1.25))}>+</button>
      {!!positions.size && <button type="button" onClick={() => { reset(); fit(value => value + 1); }}>Reset layout</button>}
    </div>
    <div className="live-diagram-viewport" ref={viewport} tabIndex={0} role="region" aria-label="Database diagram canvas"
      onKeyDown={event => {
        if (event.currentTarget !== event.target) return;
        const offset = offsets[event.key];
        if (offset) { event.preventDefault(); event.currentTarget.scrollBy(offset.x * 70, offset.y * 70); }
      }}>
      <div className="live-diagram-stage" style={{ width: model.width * scale + size.width, height: model.height * scale + size.height }}>
        <div className="live-diagram-chart" style={{ left: size.width / 2, top: size.height / 2, width: model.width, height: model.height, transform: `scale(${scale})` }}>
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
                <title>{qualified(edge.source)} → {edge.target ? qualified(edge.target) : "Target unavailable"} · {enforcementLabels[edge.enforcement]}</title>
                <path className="live-diagram-edge" data-external={!to} data-enforcement={edge.enforcement} d={d} markerEnd={`url(#${marker})`}/>
                <path className="live-diagram-edge-hit" d={d}/>
              </g>;
            })}
          </svg>
          {[...model.cards].map(([id, { object, x, y, height }]) => <article className="live-diagram-card" key={id}
            data-selected={selected === id} data-moving={preview?.id === id} style={{ left: x, top: y, width: CARD_WIDTH, height }}>
            <button className="live-diagram-card-name" {...pointerHandlers(id, { x, y })} title={qualified(object)}
              onClick={event => { if (!event.detail || suppress.current !== id) inspect(object); }}
              onDoubleClick={object.kind === "table" && editTable ? () => { if (suppress.current !== id) editTable(object); } : undefined}>
              <Icon name={object.kind === "table" ? "table" : object.kind === "collection" ? "collection" : object.kind === "file" ? "file" : "keys"}/>
              <span><small>{object.schema ? safe(object.schema) : kindLabels[object.kind]}</small><strong>{safe(object.name)}</strong></span>
            </button>
            <button className="live-diagram-card-move" aria-label={`Move ${qualified(object)} on the diagram`}
              title="Drag or use arrow keys to move" aria-keyshortcuts="ArrowLeft ArrowRight ArrowUp ArrowDown"
              {...pointerHandlers(id, { x, y })}><Icon name="fold"/></button>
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
