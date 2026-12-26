import { invoke } from "./native";
import type { SqliteCatalogColumns, SqliteCatalogDirection, SqliteCatalogError, SqliteCatalogObject, SqliteCatalogObjects } from "../../../packages/contracts/src/index";

// The catalog and Explorer have independent native page IDs. Share only
// schema invalidation, never the other inventory's object grants.
const schemas = new EventTarget();
export function reportSqliteSchema(sessionId: string, version: number | null) {
  schemas.dispatchEvent(new CustomEvent(sessionId, { detail: version }));
}
export function watchSqliteSchema(sessionId: string, changed: (version: number | null) => void) {
  const receive = (event: Event) => changed((event as CustomEvent<number | null>).detail);
  schemas.addEventListener(sessionId, receive);
  return () => schemas.removeEventListener(sessionId, receive);
}

const invalid = {kind:"stale", message:"The metadata reply belongs to a different page. Reload the objects.", code:null, symbol:null} satisfies SqliteCatalogError;
const changed = {kind:"changed", message:"The file’s schema version changed. Reload its current objects.", code:null, symbol:null} satisfies SqliteCatalogError;
const titles: Record<SqliteCatalogError["kind"], string> = {
  closed:"File session ended", changed:"Schema changed", stale:"Catalog page expired", busy:"Database is busy",
  limit:"Metadata exceeds the limit", unavailable:"Catalog unavailable",
};
export function catalogIssue(reason: unknown) {
  const error = reason && typeof reason === "object" && "kind" in reason && typeof reason.kind === "string"
    && Object.hasOwn(titles,reason.kind) && "message" in reason && typeof reason.message === "string" ? reason as SqliteCatalogError :
    {kind:"unavailable", message:"The native catalog read could not be confirmed.", code:null, symbol:null} as const;
  return {...error, title:titles[error.kind], diagnostic:[error.symbol,error.code].filter(value=>value != null).join(" · ")};
}
export const objectKinds = {table:"Table", view:"View", virtual:"Virtual table"} as const;
export const columnKinds = {ordinary:"Ordinary", hidden:"Hidden", generated_virtual:"Generated · virtual", generated_stored:"Generated · stored"} as const;
function validOffset(offset: number, prior: number | undefined, direction: SqliteCatalogDirection) {
  return Number.isSafeInteger(offset) && offset >= 0 && (direction === "first" ? offset === 0 :
    prior !== undefined && (direction === "next" ? offset > prior : offset < prior));
}
export async function catalogObjects(sessionId: string, prior: SqliteCatalogObjects | null, direction: "first" | "next", scope?: { workspace: string | null; explorer: boolean }) {
  const result = await invoke<SqliteCatalogObjects>("sqlite_catalog_objects", {sessionId, pageId:prior?.pageId ?? null, direction, inventory:true, ...(scope?.explorer && { explorer: true }) }, scope);
  if (result.sessionId !== sessionId || !result.pageId || !Number.isInteger(result.schemaVersion)
      || !validOffset(result.offset,prior?.offset,direction) || result.objects.length > 25
      || result.offset + result.objects.length > 2048
      || (prior && (result.offset !== prior.offset + 25 || result.pageId === prior.pageId || !result.objects.length))
      || (result.hasNext && result.objects.length !== 25)
      || new Set(result.objects.map(o=>o.objectId)).size !== result.objects.length
      || result.objects.some(o=>!o.objectId || !Object.hasOwn(objectKinds,o.kind))) throw invalid;
  if (prior && prior.schemaVersion !== result.schemaVersion) throw changed;
  return result;
}
export async function validateCatalog(page: SqliteCatalogObjects) {
  const version = await invoke<number>("sqlite_catalog_validate", {sessionId:page.sessionId,pageId:page.pageId});
  if (!Number.isInteger(version)) throw invalid;
  if (version !== page.schemaVersion) throw changed;
}
export async function catalogColumns(page: SqliteCatalogObjects, object: SqliteCatalogObject, prior: SqliteCatalogColumns | null, direction: SqliteCatalogDirection) {
  const result = await invoke<SqliteCatalogColumns>("sqlite_catalog_columns", {sessionId:page.sessionId, pageId:page.pageId,
    objectId:object.objectId, columnsPageId:prior?.columnsPageId ?? null, direction});
  if (result.sessionId !== page.sessionId || result.pageId !== page.pageId || result.objectId !== object.objectId || !result.columnsPageId
      || !validOffset(result.offset,prior?.offset,direction) || result.columns.length > 50
      || result.columns.some(c=>!Object.hasOwn(columnKinds,c.kind))) throw invalid;
  if (result.schemaVersion !== page.schemaVersion) throw changed;
  return result;
}
