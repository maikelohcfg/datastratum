import { useCallback, useEffect, useRef, useState } from "react";
import type { MigrationPlanPage, MigrationSection, SnapshotReceipt } from "../../../packages/contracts/src/index";
import { planPage } from "./migration-plan-native";
import { captureError } from "./schema-snapshot-native";

export function useMigrationPlan(reference: SnapshotReceipt, target: SnapshotReceipt, section: MigrationSection, offset: number) {
  const key = JSON.stringify([reference.id, target.id, section, offset]);
  const [reply, setReply] = useState<{ key: string; page?: MigrationPlanPage; error?: string }>();
  const request = useRef<() => void>(() => {});
  const refresh = useCallback(() => request.current(), []);
  useEffect(() => {
    let alive = true, reading = false, timer: ReturnType<typeof setTimeout>;
    async function read() {
      if (!alive || reading || document.hidden) return;
      clearTimeout(timer);
      reading = true;
      try {
        const page = await planPage(reference, target, section, offset);
        if (alive) {
          setReply({ key, page });
          timer = setTimeout(read, 3000);
        }
      } catch (cause) {
        if (alive) setReply({ key, error: captureError(cause)?.message || "Couldn’t verify this migration plan against its saved captures." });
      } finally { reading = false; }
    }
    request.current = read;
    void read();
    window.addEventListener("focus", read);
    document.addEventListener("visibilitychange", read);
    return () => {
      alive = false; clearTimeout(timer); request.current = () => {};
      window.removeEventListener("focus", read);
      document.removeEventListener("visibilitychange", read);
    };
  }, [key, reference, target]);
  return { page: reply?.key === key ? reply.page : undefined, error: reply?.key === key ? reply.error : undefined, refresh };
}
