import {useEffect,useState} from "react";

/** Seconds; 0 means no limit. The Production default matches the native default. */
export const productionTimeLimit = 120;
const choices:[number,string][] = [[0,"No limit"],[30,"30 seconds"],[120,"2 minutes"],[600,"10 minutes"],[3600,"1 hour"]];
const prefix = "datastratum.editorTimeLimit.";
const listeners = new Set<()=>void>();

/** A choice is stored per saved connection and per classification, so a choice
 * made before a connection became Production does not apply to it afterwards. */
function storageKey(connection:string, production:boolean) {
  return prefix + connection + (production ? ".production" : "");
}

/** The operator's own choice for one connection, if any. Send this to the
 * native side, which applies the Production default when there is none. */
export function chosenTimeLimit(connection:string, production:boolean):number|undefined {
  try {
    const stored = localStorage.getItem(storageKey(connection, production));
    if (stored !== null && /^(0|[1-9]\d{0,6})$/.test(stored)) return Number(stored);
  } catch { /* the default applies */ }
  return undefined;
}

/** The operator's statement time limit for one connection, or its default:
 * 2 minutes for a connection classified Production, no limit otherwise. */
export function editorTimeLimit(connection:string, production:boolean):number {
  return chosenTimeLimit(connection, production) ?? (production ? productionTimeLimit : 0);
}

function chooseTimeLimit(connection:string, production:boolean, seconds:number) {
  try { localStorage.setItem(storageKey(connection, production), String(seconds)); } catch { /* applies to this window only */ }
  for (const listener of listeners) listener();
}

export function formatTimeLimit(seconds:number) {
  return choices.find(([value])=>value===seconds)?.[1] ?? (seconds ? `${seconds} seconds` : "No limit");
}

/** A compact selector for the statement time limit of this connection. */
export function TimeLimitControl({connection, production, disabled}:{connection:string; production:boolean; disabled?:boolean}) {
  const [seconds,setSeconds] = useState(()=>editorTimeLimit(connection,production));
  useEffect(()=>{
    const update=()=>setSeconds(editorTimeLimit(connection,production));
    update(); listeners.add(update);
    return ()=>{listeners.delete(update);};
  },[connection,production]);
  const options = choices.some(([value])=>value===seconds) ? choices : [...choices,[seconds,formatTimeLimit(seconds)] as [number,string]];
  return <label className="sql-time-limit" title={"Statement time limit for this connection" + (production ? ". Production connections default to 2 minutes." : ". The default is no limit.")}>
    <span>Time limit</span>
    <select aria-label="Statement time limit" value={seconds} disabled={disabled}
      onChange={event=>chooseTimeLimit(connection,production,Number(event.target.value))}>
      {options.map(([value,label])=><option key={value} value={value}>{label}</option>)}
    </select>
  </label>;
}

function clock(ms:number) {
  const total = Math.max(0,Math.floor(ms/1000)), h = Math.floor(total/3600), m = Math.floor(total%3600/60), s = total%60;
  return (h ? h + ":" + String(m).padStart(2,"0") : String(m)) + ":" + String(s).padStart(2,"0");
}

/** Elapsed time of the current run, shown while it is active. `run` restarts the clock. */
export function RunElapsed({active, run, limit}:{active:boolean; run:string|undefined; limit?:number}) {
  const [started,setStarted] = useState<{run:string;at:number}|null>(null), [, tick] = useState(0);
  useEffect(()=>{
    if (!active || !run) { setStarted(null); return; }
    setStarted(previous=>previous?.run===run ? previous : {run,at:Date.now()});
    const timer = window.setInterval(()=>tick(n=>n+1),1000);
    return ()=>window.clearInterval(timer);
  },[active,run]);
  if (!active || !started) return null;
  return <span className="sql-elapsed" role="timer" aria-live="off" aria-label="Elapsed time">
    {clock(Date.now()-started.at)}{limit ? " of " + clock(limit*1000) : ""}
  </span>;
}
