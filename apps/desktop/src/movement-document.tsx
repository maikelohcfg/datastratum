import { lazy, Suspense, useCallback, useRef, useState } from "react";
import type { MovementMode } from "../../../packages/contracts/src/index";
import type { MovementConnections, MovementWorkspaceStatus } from "./data-movement-workspace";
import { CloseReview } from "./workbench";

const DataMovementWorkspace = lazy(() => import("./data-movement-workspace"));
type Handoff = {
  mode: MovementMode;
  initialSource?: { workspaceId?: string; sessionId: string; schema?: string; object?: string };
};

function sameEntry(open: Handoff, next: Handoff, status: MovementWorkspaceStatus | null) {
  if (open.mode !== next.mode) return false;
  const wanted = next.initialSource;
  if (!wanted) return true;
  const source = status?.source ?? open.initialSource;
  if (source?.sessionId !== wanted.sessionId || wanted.workspaceId && source.workspaceId !== wanted.workspaceId) return false;
  if (!wanted.object) return true;
  return status?.source ? status.objects.some(object => object.schema === wanted.schema && object.name === wanted.object)
    : open.initialSource?.schema === wanted.schema && open.initialSource?.object === wanted.object;
}

export function useMovementDocument(checkSource: (source: NonNullable<Handoff["initialSource"]>) => boolean, notice: (message: string) => void) {
  const [document, setDocument] = useState<(Handoff & { serial: number }) | null>(null);
  const [active, setActive] = useState(false);
  const [switchTarget, setSwitchTarget] = useState<Handoff | null>(null);
  const [closing, setClosing] = useState<"draft" | "running" | null>(null);
  const serial = useRef(0);
  const status = useRef<MovementWorkspaceStatus | null>(null);
  const report = useCallback((next: MovementWorkspaceStatus) => { status.current = next; }, []);

  function replace(next: Handoff) {
    if (next.initialSource && !checkSource(next.initialSource)) {
      notice("The selected data movement session is unavailable.");
      return;
    }
    status.current = null;
    setDocument({ ...next, serial: ++serial.current });
    setActive(true);
    notice("");
  }

  function open(next: Handoff) {
    if (document && sameEntry(document, next, status.current)) {
      setActive(true);
      notice("");
      return;
    }
    if (document && status.current?.configured) {
      setActive(true);
      setSwitchTarget(next);
      return;
    }
    replace(next);
  }

  function close() {
    if (status.current?.executing) setClosing("running");
    else if (status.current?.unfinished) setClosing("draft");
    else finishClose();
  }

  function finishClose() {
    setClosing(null);
    status.current = null;
    setDocument(null);
    setActive(false);
  }

  const label = document?.mode === "migrate" ? "Migrate schema and data" : "Transfer data";
  const content = (connections: MovementConnections) => document && <Suspense fallback={<p role="status">Opening data movement…</p>}>
    <DataMovementWorkspace key={document.serial} mode={document.mode} initialSource={document.initialSource}
      close={close} report={report} connections={connections}/>
  </Suspense>;
  const review = closing ? <CloseReview title={document?.mode === "migrate" ? "Close migration tab?" : "Close transfer tab?"}
    keep="Keep tab open" action={closing === "running" ? "Close tab" : "Discard and close"}
    body={closing === "running"
      ? "A write may still be running. Closing this tab hides progress without stopping the write. Check Recent receipts before retrying."
      : "Closing this tab discards your current selections, mappings and review. Saved setups and recorded operations stay available."}
    dismiss={() => setClosing(null)} apply={finishClose}/>
    : switchTarget && <CloseReview title="Switch data movement?" keep="Keep current work"
    action={switchTarget.mode === "migrate" ? "Open new migration" : "Open new transfer"}
    body={status.current?.executing
      ? "This switches the tab while the current write may still be running. Use Recent receipts to check recorded writes."
      : "This replaces the setup and review in this tab. Recorded operations remain in Recent receipts."}
    dismiss={() => setSwitchTarget(null)} apply={() => {
      setSwitchTarget(null);
      replace(switchTarget);
    }}/>;
  return { label, content, isOpen: !!document, documentId: document?.serial, review, active, activate: () => setActive(true), deactivate: () => setActive(false), open, close };
}
