import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { AdminError, AdminObservation } from "../../../packages/contracts/src/index";
import { navigateTabs } from "./layout";
import type { Target } from "./native";
import { adminError, observe, sameSource, sourceOf } from "./pg-admin-native";
import { Failure, instant, Privileges, safe, Server, Sessions } from "./pg-admin-sections";
import "./schema-snapshot.css";
import "./pg-admin.css";

const sections = ["Server","Sessions","Privileges"] as const;

function Changed({back}: {back:()=>void}) {
  return <div role="status" className="snap-notice snap-warn"><strong>Connection changed</strong>
    <p>Open the current database connection to read its administration metadata.</p>
    <button className="snap-button" onClick={back}>Return to database</button></div>;
}
function Context({target,observation,error}: {target:Target; observation?:AdminObservation|null; error?:AdminError|null}) {
  const data = observation?.data;
  return <div className="adm-context"><span><strong>{safe(target.database)}</strong> {data ? "PostgreSQL " + safe(data.server.version) : safe(target.engine)}</span>
    <span>Revision {target.connectionRevision}</span>{data && <span>Effective role <code>{safe(data.server.role)}</code></span>}
    <span>{data ? <>{error ? "Last successful read" : "Observed"} · <time dateTime={data.observedAt}>{instant(data.observedAt)}</time></> : "No current observation"}</span></div>;
}
function Live({target,back}: {target:Target;back:()=>void}) {
  const source = useMemo(()=>sourceOf(target),[target]);
  const [observation,setObservation] = useState<AdminObservation|null>(null);
  const [error,setError] = useState<AdminError|null>(null);
  const [pending,setPending] = useState(false);
  const [section,setSection] = useState<typeof sections[number]>("Server");
  const latest = useRef<AdminObservation|null>(null);
  const epoch = useRef(0);
  const read = useCallback(async () => {
    const generation = ++epoch.current;
    const previous = latest.current;
    setPending(true); setError(null);
    try {
      const next = await observe(source,previous?.observationId ?? null);
      if (epoch.current !== generation) return;
      latest.current = next; setObservation(next);
    } catch (cause) {
      if (epoch.current !== generation) return;
      const problem = adminError(cause);
      if (!previous || !["unavailable","timeout","busy"].includes(problem.kind) || problem.retainForObservation !== previous.observationId) {
        latest.current = null; setObservation(null);
      }
      setError(problem);
    } finally {
      if (epoch.current === generation) setPending(false);
    }
  }, [source]);
  useEffect(() => {void read(); return () => {epoch.current++;};}, [read]);
  const detail = observation?.data;
  return <><header className="snap-title"><h1>Database administration</h1>
    {error?.kind !== "stale" && <button className="snap-button" disabled={pending} onClick={()=>void read()}>Refresh</button>}</header>
    <Context target={target} observation={observation} error={error}/>
    {error?.kind === "stale" ? <Changed back={back}/> : <>
      {error && (detail ? <div className="snap-notice snap-warn" role="status"><strong>Refresh unavailable</strong>
        <p>Showing the last successful read from this connection and role. {safe(error.message)}{error.sqlstate && <> · SQLSTATE <code>{safe(error.sqlstate)}</code></>}</p></div> :
        <Failure error={error} title={error.kind === "denied" ? "Administration metadata denied" : "Administration unavailable"}/>)}
      {pending && <p className="adm-reading" role="status">{detail ? "Refreshing observation…" : "Reading administration metadata…"}</p>}
      {detail && observation && <section className="adm-board">
        <div role="tablist" aria-label="Administration sections" className="adm-tabs" onKeyDown={navigateTabs}>
          {sections.map(name=><button key={name} id={"adm-tab-"+name} role="tab" aria-selected={name === section} aria-controls={"adm-panel-"+name}
            tabIndex={name === section ? 0 : -1} onClick={()=>setSection(name)}>{name}</button>)}</div>
        <div key={JSON.stringify([detail.server.login,detail.server.role])}>
          <div id="adm-panel-Server" role="tabpanel" aria-labelledby="adm-tab-Server" hidden={section !== "Server"}><Server data={detail}/></div>
          <div id="adm-panel-Sessions" role="tabpanel" aria-labelledby="adm-tab-Sessions" hidden={section !== "Sessions"}><Sessions data={detail} id={observation.observationId}/></div>
          <div id="adm-panel-Privileges" role="tabpanel" aria-labelledby="adm-tab-Privileges" hidden={section !== "Privileges"}><Privileges data={detail}/></div>
        </div></section>}</>}
  </>;
}
export default function AdministrationWorkspace({target,current,returnToDatabase}: {target:Target; current:Target|null; returnToDatabase:()=>void}) {
  return <section className="snap-workspace" aria-label="PostgreSQL administration"><div className="snap-scroll"><div className="snap-surface adm-surface">
    <div className="snap-crumb">{safe(target.connectionName)}<span>/</span>{safe(target.database)}</div>
    {current && sameSource(target,current) ? <Live target={target} back={returnToDatabase}/> :
      <><header className="snap-title"><h1>Database administration</h1></header><Context target={target}/><Changed back={returnToDatabase}/></>}
  </div></div></section>;
}
