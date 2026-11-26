import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { signalReady, useWorkbenchContext, type Target } from "./native";
import { CloseReview, Workbench } from "./workbench";
import { profileApi, useProfileList } from "./profiles";
import { ConnectionSheet } from "./connection-sheet";
import { nativeMessage } from "./sql-native";
import { useExportJobs } from "./use-export-jobs";
import { ExportDetails } from "./export-jobs";
import "./workbench.css";

function Desktop() {
  const { context, refresh, checkCurrent, accept } = useWorkbenchContext();
  const profiles = useProfileList();
  const jobs = useExportJobs();
  const [sheet, setSheet] = useState<{ id: string | null } | null>(null);
  const [sessionNotice, setSessionNotice] = useState("");
  const [disconnectReview, setDisconnectReview] = useState<{ resolve: (allow: boolean) => void } | null>(null);
  const editorRisk = useRef(false);
  const flushDrafts = useRef<(() => Promise<void>) | null>(null);
  const disconnecting = useRef(false);
  const currentTarget = useRef<Target | null>(null);
  currentTarget.current = context.state === "connected" ? context.target : null;
  async function disconnect(target: Target) {
    if (disconnecting.current) return false;
    disconnecting.current = true;
    try {
      await flushDrafts.current?.();
      if (editorRisk.current && !await new Promise<boolean>(resolve => setDisconnectReview({ resolve }))) return false;
      if (currentTarget.current?.sessionId !== target.sessionId) return false;
      try { await profileApi.disconnect(target.connectionId, target.sessionId); }
      catch (reason) {
        const message = nativeMessage(reason, "Native shutdown could not be confirmed. Verify outstanding work before retrying.");
        setSessionNotice(`${target.connectionName} · ${target.sessionId} · ${message}`);
        throw message;
      } finally { await Promise.all([checkCurrent(), profiles.reload()]); }
      return true;
    } finally { disconnecting.current = false; }
  }
  function finishDisconnect(allow: boolean) { disconnectReview?.resolve(allow); setDisconnectReview(null); }
  useEffect(() => { signalReady(); }, []);
  useEffect(() => {
    if (context.state === "profile_closed") void profiles.reload();
  }, [context.state, profiles.reload]);
  const lastConfirmedKey = useRef<string | null>(null);
  const currentKey = context.state === "connected" ? JSON.stringify([
    context.target.connectionId, context.target.connectionRevision, context.target.sessionId, context.target.schema,
  ]) : null;
  if (currentKey || context.state === "profile_closed" || context.state === "disconnected") lastConfirmedKey.current = currentKey;
  // Keep the in-memory query documents during a status transport failure.
  // A confirmed generation change unmounts the old workbench and its sessions.
  const key = currentKey ?? lastConfirmedKey.current ?? context.state;
  return <>
    <Workbench key={key} context={context} refresh={refresh} checkCurrent={checkCurrent} jobs={jobs}
      profiles={{ ...profiles, open: id => setSheet({ id }) }} disconnect={disconnect} editorRisk={editorRisk} flushDrafts={flushDrafts}
      sessionNotice={sessionNotice} setSessionNotice={setSessionNotice} />
    {jobs.detailsId && <ExportDetails store={jobs}/>}
    {sheet && <ConnectionSheet profileId={sheet.id} context={context} close={() => setSheet(null)} accept={accept} disconnect={disconnect}
      reload={async () => { await Promise.all([profiles.reload(), checkCurrent()]); }} />}
    {disconnectReview && <CloseReview title="Disconnect this session?" action="Disconnect"
      body="Disconnecting closes this target’s tabs and discards temporary text, unconfirmed edits, staged changes and results. Confirmed private drafts stay on this device. PostgreSQL rolls back open transactions when those sessions end."
      dismiss={() => finishDisconnect(false)} apply={() => finishDisconnect(true)} />}
  </>;
}

const container = document.getElementById("root");
if (!container) throw new Error("Missing desktop root element");
createRoot(container).render(<Desktop />);
