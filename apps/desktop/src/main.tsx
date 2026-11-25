import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { signalReady, useWorkbenchContext } from "./native";
import { Workbench } from "./workbench";
import { useProfileList } from "./profiles";
import { ConnectionSheet } from "./connection-sheet";
import "./workbench.css";

function Desktop() {
  const { context, refresh, checkCurrent, accept } = useWorkbenchContext();
  const profiles = useProfileList();
  const [sheet, setSheet] = useState<{ id: string | null } | null>(null);
  useEffect(() => { signalReady(); }, []);
  useEffect(() => {
    if (context.state === "profile_closed") void profiles.reload();
  }, [context.state, profiles.reload]);
  const key = context.state === "connected" ? JSON.stringify([
    context.target.connectionId, context.target.connectionRevision, context.target.sessionId, context.target.schema,
  ]) : context.state;
  return <>
    <Workbench key={key} context={context} refresh={refresh} checkCurrent={checkCurrent}
      profiles={{ ...profiles, open: id => setSheet({ id }) }} />
    {sheet && <ConnectionSheet profileId={sheet.id} context={context} close={() => setSheet(null)} accept={accept}
      reload={async () => { await Promise.all([profiles.reload(), checkCurrent()]); }} />}
  </>;
}

const container = document.getElementById("root");
if (!container) throw new Error("Missing desktop root element");
createRoot(container).render(<Desktop />);
