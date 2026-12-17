import { useId } from "react";
import type { RestrictedReadCaps } from "../../../packages/contracts/src/index";
import { SqlDatabaseBoundary } from "./ai-access-review";
import { SQL_LIMITS, kib } from "./mcp-sql-native";

export const starterCaps: RestrictedReadCaps = { maxRows: 50, maxBytes: 16 * 1024, timeoutSeconds: 10 };

export function SqlAccessOptions({ caps, setCaps, automatic, setAutomatic, engine, disabled }: {
  caps: RestrictedReadCaps;
  setCaps: (caps: RestrictedReadCaps) => void;
  automatic: boolean;
  setAutomatic: (value: boolean) => void;
  engine: string;
  disabled: boolean;
}) {
  const id = useId();
  return <fieldset className="mcp-section ai-access-options" disabled={disabled}><legend>SQL limits per statement</legend>
    <div className="ai-access-fields">
      <label>Maximum rows<input type="number" min={1} max={SQL_LIMITS.maxRows} value={caps.maxRows}
        onChange={event => setCaps({ ...caps, maxRows: Number(event.currentTarget.value) })} /></label>
      <label>Maximum result size<select value={caps.maxBytes} onChange={event => setCaps({ ...caps, maxBytes: Number(event.currentTarget.value) })}>
        {[1, 8, 16, 64, 128, 256].map(size => <option value={size * 1024} key={size}>{kib(size * 1024)}</option>)}
      </select></label>
      <label>Time limit (seconds)<input type="number" min={1} max={SQL_LIMITS.maxSeconds} value={caps.timeoutSeconds}
        onChange={event => setCaps({ ...caps, timeoutSeconds: Number(event.currentTarget.value) })} /></label>
    </div>
    <div className="ai-access-choice"><h3>SQL result release</h3>
      <p>After an allowed SQL statement runs, choose how its results reach the assistant.</p>
      <label className="mcp-check"><input type="radio" name={`${id}-release`} checked={!automatic} onChange={() => setAutomatic(false)} />Review each result before release</label>
      <label className="mcp-check"><input type="radio" name={`${id}-release`} checked={automatic} onChange={() => setAutomatic(true)} />Release within the selected limits automatically</label>
    </div>
    {engine !== "sqlite" && <p>The login determines which data SQL can read. Choose a narrower login if the assistant should see fewer objects.</p>}
    <SqlDatabaseBoundary engine={engine}/>
  </fieldset>;
}
