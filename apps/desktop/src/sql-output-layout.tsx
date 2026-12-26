import { useMemo, useState, type RefObject } from "react";
import { clamp, usePaneSize } from "./layout";
import { shortcutText } from "./workbench-shortcuts";

export type OutputLayout = {
  visible: boolean;
  height: number;
  min: number;
  max: number;
  preferred?: number | null;
  resize: (value: number) => void;
};

// An untouched empty pane only needs room for its tabs and a hint. Keep the
// splitter’s keyboard range, drag origin and visual size in agreement.
export function sizeOutput(layout: OutputLayout, empty: boolean): OutputLayout {
  if (!empty) return layout;
  const min = Math.min(82, layout.min);
  return { ...layout, min, height: clamp(layout.preferred ?? min, min, layout.max) };
}

export function useOutputLayout(dock: RefObject<HTMLDivElement | null>, empty: boolean) {
  const [preferred, resize] = useState<number | null>(null);
  const { height } = usePaneSize(dock);
  return useMemo(() => {
    const max = Math.max(76, height - 99);
    const min = Math.min(138, max);
    return sizeOutput({
      visible: true, preferred, height: clamp(preferred ?? height * .51, min, max),
      min, max, resize,
    }, empty);
  }, [height, preferred, empty]);
}

export function EmptyOutput({ postgres, batch }: { postgres?: boolean; batch?: boolean }) {
  return <div className="sql-ready">
    <span>{postgres ? "No query results." : batch ? "Run SQL to see results." : "The SQL draft is unsent."}</span>
    <span><kbd>{shortcutText("Mod+Enter")}</kbd> Run {batch ? "batch" : "statement"} or selection</span>
  </div>;
}
