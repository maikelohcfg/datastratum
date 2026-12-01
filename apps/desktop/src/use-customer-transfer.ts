import { useCallback, useEffect, useRef, useState } from "react";
import type { TableDataInfo, TransferEndpoint, TransferEntry, TransferStatus } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { actOnTransfer, getTables, isMoving, openTransfer, prepareTransfer, readTransfer, releaseTransfer, transferError, type TransferAction } from "./transfer-native";

export function useCustomerTransfer(target: Target, table: TableDataInfo, active: boolean, available: boolean) {
  const [entry, setEntry] = useState<TransferEntry | null>(null);
  const [profileId, setProfileId] = useState("");
  const [tableName, setTableName] = useState("");
  const [tables, setTables] = useState<string[]>([]);
  const [after, setAfter] = useState<string | null>(null);
  const [preparedId,setPreparedId] = useState<string | null>(null);
  const [status, setStatus] = useState<TransferStatus | null>(null);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [unconfirmed, setUnconfirmed] = useState(false);
  const owner = {sessionId: target.sessionId, tabId: table.tabId};
  const held = useRef<TransferStatus | null>(null);
  const request = useRef(0);
  const live = useRef(false);
  const lock = useRef(false);
  const visible = useRef(active);
  visible.current = active;
  const destination = entry?.destinations.find(d => d.profileId === profileId);
  const drop = useCallback(() => {
    const previous = held.current;
    held.current = null;
    if (previous) void releaseTransfer(previous.id).catch(() => {});
  }, []);
  useEffect(() => {
    live.current = true;
    return () => { live.current = false; request.current++; drop(); };
  }, [drop]);
  const cancelRead = () => { request.current++; lock.current = false; setBusy(""); setError(""); };
  function publish(next: TransferStatus) { held.current = next; setStatus(next); }
  function acceptReceipt(next: TransferStatus | null) {
    setUnconfirmed(false);
    if (next) { publish(next); return; }
    held.current = null;
    setStatus(null);
    setPreparedId(null);
    setError("The desktop confirmed this review did not start a transfer. Check the mappings to prepare a fresh review.");
  }
  async function task<T>(title: string, load: () => Promise<T>, accept: (v: T) => void, discard?: (v: T) => void) {
    if (!live.current || lock.current) return;
    const token = ++request.current;
    lock.current = true; setBusy(title); setError("");
    try {
      const v = await load();
      if (live.current && request.current === token) accept(v);
      else discard?.(v);
    } catch (err) {
      if (live.current && request.current === token) setError(transferError(err));
    } finally {
      if (live.current && request.current === token) { lock.current = false; setBusy(""); }
    }
  }
  function refresh() {
    return task("Reading transfer options", () => openTransfer(owner, target, table), setEntry);
  }
  useEffect(() => {
    if (available && !entry && active) void refresh();
    if (!available) { cancelRead(); drop(); setEntry(null); setStatus(null); setProfileId(""); setTableName(""); setTables([]); setAfter(null); }
    // Re-entering Table Data after a disconnect creates a new source tab.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [available, active]);
  function reset() {
    cancelRead(); drop(); setStatus(null); setUnconfirmed(false); setTableName(""); setProfileId(""); setTables([]); setAfter(null);
    if (available) void refresh();
  }
  function loadTables(dest: TransferEndpoint, cursor: string | null) {
    return task("Reading MySQL tables", () => getTables(owner, dest, cursor), page => {
      setTables(previous => cursor === null ? page.tables : [...new Set([...previous, ...page.tables])]);
      setAfter(page.nextAfter);
    });
  }
  function chooseProfile(id: string) {
    if (!visible.current || !available) return;
    cancelRead(); drop(); setStatus(null); setUnconfirmed(false); setTables([]); setAfter(null); setTableName(""); setProfileId(id);
    const dest = entry?.destinations.find(d => d.profileId === id);
    if (dest) void loadTables(dest, null);
  }
  function chooseTable(name: string) {
    cancelRead(); drop(); setStatus(null); setTableName(name); setUnconfirmed(false);
  }
  function prepare(storeUtc: boolean) {
    if (!entry || !visible.current || !available || !destination || !tables.includes(tableName) || lock.current) return;
    drop(); setStatus(null); setPreparedId(null);
    return task("Checking mappings", () => prepareTransfer(owner, entry.source, destination, tableName, storeUtc), next => {
      publish(next); setPreparedId(next.id); setUnconfirmed(false);
    }, abandoned => { void releaseTransfer(abandoned.id).catch(() => {}); });
  }
  function reopen(id: string) {
    if (!entry || !available || !visible.current || !entry.receipts.some(r => r.id === id)) return;
    return task("Reading saved receipt", () => readTransfer(entry.source, id), next => {
      drop(); setPreparedId(null); acceptReceipt(next);
    });
  }
  function action(kind: TransferAction, expected = status) {
    if (!expected || held.current !== expected || !visible.current || !available || lock.current) return;
    if (unconfirmed && kind !== "status") return;
    // Once a write decision might have reached Rust, read its receipt before making a new decision.
    if (kind === "start" || kind === "resume" || kind === "stop") setUnconfirmed(true);
    return task(kind === "verify" ? "Checking fresh connections" : kind === "status" ? "Reading transfer receipt" : "Sending decision",
      () => actOnTransfer(expected, kind), acceptReceipt);
  }
  useEffect(() => {
    if (!active || !available || !status || !isMoving(status) || busy || error) return;
    const timer = window.setTimeout(() => { void action("status", status); }, 650);
    return () => window.clearTimeout(timer);
  }, [status, active, available, busy, error]);
  return { entry, preparedId, destination, profileId, tableName, tables, after, status, busy, error, unconfirmed, refresh, reset,
    chooseProfile, chooseTable, loadTables, prepare, reopen, action };
}
