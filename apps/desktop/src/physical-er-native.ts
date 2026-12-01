import { invoke } from "@tauri-apps/api/core";
import type { ErDetail, ErKey, ErPage, SnapshotDefinitionsPage, SnapshotReceipt } from "../../../packages/contracts/src/index";

const mismatch = { kind: "invalid", message: "The diagram response does not belong to the selected snapshot or relationship." };
export const keyId = (key: ErKey) => JSON.stringify([key.source, key.name]);
export const mapped = (key: ErKey) => key.state === "captured" || key.state === "external";

function validKey(key: ErKey, focus: string | null, schema: string) {
  if (!key || !key.name || !key.source || !focus) return false;
  const visible = mapped(key);
  if (visible ? !key.targetSchema || !key.target :
    !["hidden", "definition_only"].includes(key.state) || key.targetSchema !== null || key.target !== null) return false;
  return key.source === focus || (key.state === "captured" && key.targetSchema === schema && key.target === focus);
}
export async function physicalPage(r: SnapshotReceipt, focus: string | null, filter: string, offset: number) {
  if (new TextEncoder().encode(filter).length > 256) throw { kind: "limit", message: "Shorten the filter to 256 UTF-8 bytes or fewer." };
  const page = await invoke<ErPage>("snapshot_er_page", { snapshotId: r.id, fingerprint: r.fingerprint, focus, filter, offset });
  if (page.snapshotId !== r.id || page.fingerprint !== r.fingerprint || (focus !== null && page.focus !== focus) ||
    page.offset !== offset || page.tables.length !== r.tableCount || new Set(page.tables).size !== page.tables.length ||
    (page.focus === null ? page.tables.length > 0 : !page.tables.includes(page.focus)) ||
    page.graph.length > 6 || page.items.length > 4 || page.mapped < page.graph.length || page.total < page.mapped ||
    page.filtered > page.total || page.filtered < offset + page.items.length ||
    (page.nextOffset !== null && (!page.items.length || page.nextOffset !== offset + page.items.length)) ||
    page.nodes.some(n => !page.tables.includes(n.name)) ||
    [...page.graph, ...page.items].some(k => !validKey(k, page.focus, r.schema))) throw mismatch;
  return page;
}
export async function physicalDetail(r: SnapshotReceipt, focus: string, key: ErKey) {
  const detail = await invoke<ErDetail>("snapshot_er_detail", { snapshotId: r.id, fingerprint: r.fingerprint, focus, source: key.source, name: key.name });
  if (detail.snapshotId !== r.id || detail.fingerprint !== r.fingerprint || !validKey(detail.key, focus, r.schema) ||
    keyId(detail.key) !== keyId(key) || detail.key.state !== key.state || detail.key.targetSchema !== key.targetSchema || detail.key.target !== key.target ||
    (key.state === "hidden" ? detail.definition !== null : typeof detail.definition !== "string") ||
    (mapped(key) ? !detail.pairs.length : detail.pairs.length !== 0)) throw mismatch;
  return detail;
}
export async function physicalColumns(r: SnapshotReceipt, table: string, offset: number) {
  const page = await invoke<SnapshotDefinitionsPage>("snapshot_er_columns", { snapshotId: r.id, fingerprint: r.fingerprint, table, offset });
  if (page.snapshotId !== r.id || page.table !== table || page.section !== "columns" || page.offset !== offset ||
    (page.nextOffset !== null && (!page.columns.length || page.nextOffset !== offset + page.columns.length))) throw mismatch;
  return page;
}
