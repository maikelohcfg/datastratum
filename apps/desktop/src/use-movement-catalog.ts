import { useEffect, useState } from "react";
import type { DiagramObjectRef, MovementEndpoint } from "../../../packages/contracts/src/index";
import { movement, movementError } from "./data-movement-native";

export const endpointKey = (value: MovementEndpoint) => JSON.stringify([value.id.workspaceId, value.id.sessionId]);
export const objectKey = (value: DiagramObjectRef) => JSON.stringify([value.schema, value.name]);
export const objectName = (value: DiagramObjectRef) => value.schema ? `${value.schema}.${value.name}` : value.name;

type Catalog = { objects: DiagramObjectRef[]; loading: boolean; error: string };
const empty: Catalog = { objects: [], loading: false, error: "" };

export function useMovementCatalog(endpoint: MovementEndpoint | undefined, revision: number) {
  const workspaceId = endpoint?.id.workspaceId;
  const sessionId = endpoint?.id.sessionId;
  const key = JSON.stringify([workspaceId, sessionId, revision]);
  const [state, setState] = useState<{ key: string; catalog: Catalog }>();

  useEffect(() => {
    if (!workspaceId || !sessionId) return;
    let current = true;
    const objects = new Map<string, DiagramObjectRef>();
    const cursors = new Set<string>();
    const publish = (loading: boolean, error = "") => {
      if (current) setState({ key, catalog: { objects: [...objects.values()], loading, error } });
    };
    async function read() {
      if (!workspaceId || !sessionId) return;
      let after: DiagramObjectRef | null = null;
      try {
        do {
          const page = await movement.objects({ workspaceId, sessionId }, after);
          if (!current) return;
          for (const object of page.objects) objects.set(objectKey(object), object);
          after = page.nextAfter;
          if (after) {
            const cursor = objectKey(after);
            if (cursors.has(cursor)) throw Error("The desktop repeated a table catalog page.");
            cursors.add(cursor);
          }
          publish(after !== null);
        } while (after !== null);
      } catch (reason) {
        publish(false, movementError(reason));
      }
    }
    void read();
    return () => { current = false; };
  }, [key, workspaceId, sessionId]);

  if (!endpoint) return empty;
  return state?.key === key ? state.catalog : { ...empty, loading: true };
}
