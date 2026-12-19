// Renders TableDataPager alone so its controls can be checked without an engine fixture.
// The browser test sets plain props through window.pagerFixture and reads window.pagerCalls.
import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { TableDataPager } from "../src/table-data-controls";
import "../src/workbench.css";

type Config = {
  page?: number; rowCount?: number; pageSize?: number; canPrevious?: boolean; canNext?: boolean;
  rowStart?: number | null; total?: string | null; counting?: boolean; disabled?: boolean;
  fromEnd?: boolean; positionUnknown?: boolean; estimate?: string | null; keyLabel?: string; seekLimit?: number;
  slow?: { startedAt: number; label?: string; keepWaiting?: boolean } | null;
  callbacks?: string[];
};
declare global {
  interface Window {
    pagerFixture: (config: Config) => Promise<void>; pagerCalls: { name: string; args: unknown[] }[];
  }
}
window.pagerCalls = [];
// Click handlers receive React events; keep only the values the pager passes on purpose.
const record = (name: string) => (...args: unknown[]) => {
  window.pagerCalls.push({ name, args: args.filter(arg => typeof arg !== "object") });
};

function Fixture() {
  const [state, setState] = useState<{ config: Config | null; done?: () => void }>({ config: null });
  window.pagerFixture = next => new Promise(done => setState({ config: next, done }));
  useEffect(() => state.done?.(), [state]);
  const config = state.config;
  if (!config) return <p>Waiting for props</p>;
  const has = (name: string) => config.callbacks?.includes(name) ? record(name) : undefined;
  const slow = config.slow ? { startedAt: config.slow.startedAt, label: config.slow.label,
    keepWaiting: config.slow.keepWaiting ? record("keepWaiting") : undefined, cancel: record("cancelSlow") } : config.slow;
  return <main style={{ display: "grid" }}>
    <TableDataPager page={config.page ?? 1} rowCount={config.rowCount ?? 100} pageSize={config.pageSize ?? 100}
      onPageSize={record("pageSize")} previous={record("previous")} next={record("next")}
      canPrevious={config.canPrevious ?? false} canNext={config.canNext ?? true}
      first={has("first")} seek={has("seek")} seekLimit={config.seekLimit} last={has("last")}
      rowStart={config.rowStart} total={config.total} count={has("count")} cancelCount={has("cancelCount")}
      counting={config.counting} fromEnd={config.fromEnd} positionUnknown={config.positionUnknown} estimate={config.estimate}
      goToKey={config.keyLabel ? { label: config.keyLabel, go: record("goToKey") } : undefined}
      slow={slow} disabled={config.disabled}/>
    <button type="button">Outside the pager</button>
  </main>;
}
createRoot(document.getElementById("root")!).render(<Fixture/>);
