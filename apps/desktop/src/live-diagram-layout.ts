import { useMemo, useRef, useState } from "react";
import type { LiveDiagram } from "../../../packages/contracts/src/index";

export type DiagramPoint = { x: number; y: number };
export type DiagramLayoutSource = { profileId: string } | { filePath: string };

const maxPositions = 4096;
const maxCoordinate = 100_000;

export function diagramPoint({ x, y }: DiagramPoint): DiagramPoint {
  const bound = (value: number) => Math.max(12, Math.min(maxCoordinate, Math.round(value)));
  return { x: bound(x), y: bound(y) };
}

function read(key: string | null): Map<string, DiagramPoint> | null {
  if (!key) return null;
  try {
    const raw: unknown = JSON.parse(localStorage.getItem(key) ?? "[]");
    const positions = new Map<string, DiagramPoint>();
    if (Array.isArray(raw)) {
      for (const entry of raw.slice(-maxPositions)) {
        if (!Array.isArray(entry) || typeof entry[0] !== "string" || entry[0].length > 8192) continue;
        const point = entry[1];
        if (typeof point?.x === "number" && typeof point?.y === "number" && Number.isFinite(point.x) && Number.isFinite(point.y)) {
          positions.set(entry[0], diagramPoint(point));
        }
      }
    }
    return positions;
  } catch {
    return null;
  }
}

export function useDiagramLayout(source: DiagramLayoutSource | undefined, diagram: LiveDiagram | null) {
  const key = source && diagram ? `datastratum.live-diagram.v1.${JSON.stringify([
    diagram.engine, diagram.database, "profileId" in source ? ["profile", source.profileId] : ["file", source.filePath],
  ])}` : null;
  const saved = useMemo(() => read(key) ?? new Map<string, DiagramPoint>(), [key]);
  const [local, setLocal] = useState<{ key: string | null; positions: Map<string, DiagramPoint> }>();
  const [unavailable, setUnavailable] = useState(false);
  const positions = local?.key === key ? local.positions : saved;
  const current = useRef(positions);
  current.current = positions;

  function commit(id?: string, point?: DiagramPoint) {
    const next = new Map(id && point ? read(key) ?? current.current : undefined);
    if (id && point) {
      next.delete(id);
      next.set(id, diagramPoint(point));
      if (next.size > maxPositions) next.delete(next.keys().next().value!);
    }
    current.current = next;
    setLocal({ key, positions: next });
    if (!key) return;
    try {
      if (next.size) localStorage.setItem(key, JSON.stringify([...next]));
      else localStorage.removeItem(key);
      setUnavailable(false);
    } catch {
      setUnavailable(true);
    }
  }

  return { positions, move: (id: string, point: DiagramPoint) => commit(id, point), reset: () => commit(), unavailable };
}
