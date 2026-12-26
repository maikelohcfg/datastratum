import { useId, useLayoutEffect, useRef, useState } from "react";
import { Icon } from "./icons";
import { clamp, Splitter } from "./layout";
import "./browser-panes.css";

// Measure the space left by Explorer and any other panels, including after a tab switch.
export function useBrowserPanes(open: boolean | "wide", label: string) {
  const ref = useRef<HTMLDivElement>(null);
  const id = useId();
  const [width, setWidth] = useState(0);
  const [preferred, setPreferred] = useState<number>();
  useLayoutEffect(() => {
    const node = ref.current!;
    const measure = () => { if (node.clientWidth) setWidth(node.clientWidth); };
    const observer = new ResizeObserver(measure);
    measure();
    observer.observe(node);
    return () => observer.disconnect();
  }, []);
  const min = 390, max = width - 390;
  const layout = !open || (open === "wide" && width < 840) ? "list" : width < 840 ? "detail" : "split";
  const value = clamp(width - (preferred ?? Math.min(520, width * 0.36)), min, max);
  return {
    id, width, layout,
    container: { ref, "data-browser": layout, style: {
      gridTemplateColumns: layout === "split" ? "min(" + value + "px, 100% - 390px) minmax(0, 1fr)" : "minmax(0, 1fr)",
    } },
    splitter: layout === "split" && <Splitter side label={label} controls={id}
      min={min} max={max} value={value} onResize={next => setPreferred(width - next)}/>,
  };
}

// Moving within a loaded page is explicit. Never advance a native cursor here.
export function InspectorNavigation({ unit, position, count, disabled, back, move }: {
  unit: "key" | "field" | "document"; position: number; count: number; disabled: boolean;
  back: () => void; move: (position: number) => void;
}) {
  const scope = unit === "document" ? "on this page" : "in this batch";
  return <div className="browser-inspector-nav">
    <button type="button" id={unit === "document" ? "back" : undefined} className="browser-return" onClick={back}>
      <Icon name="arrowLeft"/>Back to {unit}s</button>
    {position >= 0 && count > 1 && <div role="group" aria-label={unit + " navigation " + scope}>
      <button type="button" aria-label={"Previous " + unit} title={"Previous " + unit + " " + scope}
        disabled={disabled || position === 0} onClick={() => move(position - 1)}><Icon name="chevron"/></button>
      <span aria-live="polite">{position + 1} / {count}</span>
      <button type="button" aria-label={"Next " + unit} title={"Next " + unit + " " + scope}
        disabled={disabled || position + 1 >= count} onClick={() => move(position + 1)}><Icon name="chevron"/></button>
    </div>}
  </div>;
}
