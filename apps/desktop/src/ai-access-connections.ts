import { createContext, useContext, useEffect, useRef, useState } from "react";
import type { MovementEndpoint } from "../../../packages/contracts/src/index";
import { movement } from "./data-movement-native";
import type { MovementConnections } from "./movement-endpoint-picker";
import { endpointKey } from "./use-movement-catalog";

export const AiAccessConnections = createContext<MovementConnections | undefined>(undefined);

export function useAiAccessConnections(active: boolean) {
  const connections = useContext(AiAccessConnections);
  const [refresh, setRefresh] = useState(0);
  const [error, setError] = useState("");
  const [loaded, setLoaded] = useState<{ key: string; endpoints: MovementEndpoint[] }>();
  const listKey = JSON.stringify([connections?.sessions, refresh]);
  const disconnecting = !!connections?.disconnecting;
  const current = active && !disconnecting && loaded?.key === listKey;
  const managed = useRef(new Set<string>());
  const live = new Set(connections?.live?.map(({ workspace, target }) => JSON.stringify([workspace, target.sessionId])));
  const published = loaded?.endpoints ?? [];
  const endpoints = published.filter(endpoint => endpoint.database && (live.has(endpointKey(endpoint)) || !managed.current.has(endpointKey(endpoint))));
  managed.current = new Set([...live, ...published.map(endpointKey).filter(key => managed.current.has(key))]);

  useEffect(() => {
    if (!active || disconnecting) return;
    let observing = true;
    setError("");
    void movement.endpoints().then(list => {
      if (observing) setLoaded({ key: listKey, endpoints: Array.isArray(list) ? list : [] });
    }, () => { if (observing) setError("The desktop could not check the open databases."); });
    return () => { observing = false; };
  }, [active, disconnecting, listKey]);

  useEffect(() => {
    if (!active) return;
    function checkVisible() {
      if (document.visibilityState === "visible") setRefresh(previous => previous + 1);
    }
    window.addEventListener("focus", checkVisible);
    document.addEventListener("visibilitychange", checkVisible);
    return () => {
      window.removeEventListener("focus", checkVisible);
      document.removeEventListener("visibilitychange", checkVisible);
    };
  }, [active]);

  function remember(endpoint: MovementEndpoint) {
    setLoaded(previous => previous && ({ ...previous, endpoints: [
      ...previous.endpoints.filter(candidate => endpointKey(candidate) !== endpointKey(endpoint)), endpoint,
    ] }));
  }

  return { connections, current, endpoints, error, remember, refresh: () => setRefresh(previous => previous + 1) };
}
