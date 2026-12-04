import { invoke } from "./native";
import { useLayoutEffect, useRef, useState } from "react";
import type { MysqlCatalogColumns, MysqlCatalogError, MysqlCatalogObject, MysqlCatalogObjects, MysqlCatalogSource } from "../../../packages/contracts/src/index";
import type { Target } from "./native";

export type SourceStatus = "active" | "revised" | "closed" | "unconfirmed";
type Cursor<T> = { after: T | null; page: number; previous: (T | null)[] };
const first = <T,>(): Cursor<T> => ({ after:null, page:1, previous:[] });
// Keep cursor keys only. Column definitions and object pages have a single visible owner.
const historyLimit = 4096;
function adjacent<T>(cursor: Cursor<T>, next: T | null, forward: boolean): Cursor<T> | undefined {
  if (forward) {
    if (next === null) return;
    return { after:next, page:cursor.page + 1, previous:[...cursor.previous.slice(1 - historyLimit), cursor.after] };
  }
  if (cursor.previous.length) return { after:cursor.previous.at(-1) ?? null, page:cursor.page - 1, previous:cursor.previous.slice(0,-1) };
}
type CatalogState = {
  listing: MysqlCatalogObjects | null; objectsCursor: Cursor<string>; listError: MysqlCatalogError | null;
  selected: MysqlCatalogObject | null; detail: MysqlCatalogColumns | null; columnsCursor: Cursor<number>; detailError: MysqlCatalogError | null;
  pending: "objects" | "columns" | null; finished: "objects" | "columns" | null;
};
function emptyCatalog(): CatalogState {
  return { listing:null, objectsCursor:first(), listError:null, selected:null, detail:null, columnsCursor:first(),
    detailError:null, pending:null, finished:null };
}
export function catalogOwner(target: Target): MysqlCatalogSource {
  return { connectionId:target.connectionId, connectionRevision:target.connectionRevision, sessionId:target.sessionId, database:target.database };
}
function sameSource(expected: MysqlCatalogSource, actual: MysqlCatalogSource | undefined) {
  return actual?.connectionId === expected.connectionId && actual.connectionRevision === expected.connectionRevision
    && actual.sessionId === expected.sessionId && actual.database === expected.database;
}
function sameObject(a: MysqlCatalogObject, b: MysqlCatalogObject | undefined) {
  return b?.name === a.name && b.objectType === a.objectType && b.engine === a.engine;
}
const invalid = (message: string): MysqlCatalogError => ({kind:"read", message, code:null, sqlstate:null});
function diagnostic(error: unknown): MysqlCatalogError {
  if (error && typeof error === "object" && "kind" in error && typeof error.kind === "string"
    && ["denied","read","limit","gone","stale_page","revised","closed"].includes(error.kind)
    && "message" in error && typeof error.message === "string") return error as MysqlCatalogError;
  return invalid("The desktop could not confirm this metadata read.");
}
function validObjects(page: MysqlCatalogObjects, source: MysqlCatalogSource, after: string | null) {
  return sameSource(source, page?.source) && !!page.pageId && page.after === after && Array.isArray(page.objects) && page.objects.length <= 25
    && page.objects.every(obj => obj && typeof obj.name === "string" && obj.name.length && ["BASE TABLE","VIEW"].includes(obj.objectType)
      && (obj.engine === null || typeof obj.engine === "string"))
    && new Set(page.objects.map(object => object.name)).size === page.objects.length
    && (page.nextAfter === null || page.nextAfter !== after && page.nextAfter === page.objects.at(-1)?.name);
}
export async function mysqlObjects(source: MysqlCatalogSource, after: string | null, workspace?: string, search = "", purpose?:"discover"|"open") {
  const page = await invoke<MysqlCatalogObjects>("mysql_catalog_objects", { source, after, ...(search && {search}), ...(purpose && {purpose}) }, { workspace });
  if (!validObjects(page, source, after)) throw invalid("The returned object page did not match this catalog request.");
  return page;
}

function validColumns(page: MysqlCatalogColumns, source: MysqlCatalogSource, pageId: string, object: MysqlCatalogObject, after: number | null) {
  return sameSource(source, page?.source) && page.pageId === pageId && page.after === after && sameObject(object, page.object)
    && Array.isArray(page.columns) && page.columns.length <= 50 && page.columns.every((col, index, cols) =>
      col && Number.isSafeInteger(col.ordinal) && col.ordinal > (index ? cols[index - 1].ordinal : after ?? 0)
      && typeof col.name === "string" && col.name.length && typeof col.nativeType === "string" && col.nativeType.length
      && typeof col.nullable === "boolean" && (col.primaryKeyOrdinal === null || Number.isSafeInteger(col.primaryKeyOrdinal) && col.primaryKeyOrdinal > 0))
    && (page.nextAfter === null || page.nextAfter === page.columns.at(-1)?.ordinal);
}

export function useMysqlCatalog(target: Target, availability: SourceStatus, checkCurrent: () => void) {
  const [data, setData] = useState(emptyCatalog);
  const [ended, setEnded] = useState<"closed" | "revised" | null>(null);
  const [retiredDiagnostic, setRetiredDiagnostic] = useState<MysqlCatalogError | null>(null);
  const ticket = useRef(0), listingInFlight = useRef(false);
  const source = catalogOwner(target);
  const status = availability === "revised" ? availability : ended ?? availability;
  const active = useRef(false);
  active.current = status === "active";
  useLayoutEffect(() => {
    if (availability === "closed" || availability === "revised") setEnded(prior => prior === "revised" ? prior : availability);
    if (status !== "active") setData(emptyCatalog());
    return () => { ticket.current++; listingInFlight.current = false; };
  }, [status, availability, source.connectionId, source.connectionRevision, source.sessionId, source.database]);
  const current = (issued: number) => active.current && issued === ticket.current;
  function failure(cause: unknown, area: "objects" | "columns", issued: number) {
    if (!current(issued)) return;
    const error = diagnostic(cause);
    if (error.kind === "revised" || error.kind === "closed") {
      active.current = false; setEnded(error.kind); setRetiredDiagnostic(error); setData(emptyCatalog()); checkCurrent();
    } else {
      setData(value => ({ ...value, pending:null, finished:area, ...(area === "objects" ? {listError:error} : {detailError:error}) }));
    }
  }
  async function readObjects(cursor: Cursor<string>) {
    if (!active.current || listingInFlight.current) return;
    const issued = ++ticket.current; listingInFlight.current = true;
    setData({...emptyCatalog(), objectsCursor:cursor, pending:"objects"});
    try {
      const page = await mysqlObjects(source, cursor.after);
      if (!current(issued)) return;
      setData(value => ({...value, listing:page, pending:null, finished:"objects"}));
    } catch (error) { failure(error, "objects", issued); }
    finally { if (ticket.current === issued) listingInFlight.current = false; }
  }
  async function readColumns(object: MysqlCatalogObject, cursor: Cursor<number>) {
    const listing = data.listing;
    if (!active.current || listingInFlight.current || !listing?.objects.some(row => sameObject(object,row))) return;
    const issued = ++ticket.current;
    setData(value => ({...value, selected:object, columnsCursor:cursor, detail:null, detailError:null, pending:"columns", finished:null}));
    try {
      const page = await invoke<MysqlCatalogColumns>("mysql_catalog_columns", {source, pageId:listing.pageId, objectName:object.name, after:cursor.after});
      if (!current(issued)) return;
      if (!validColumns(page,source,listing.pageId,object,cursor.after)) throw invalid("The returned columns did not match this object and page.");
      setData(value => ({...value, detail:page, pending:null, finished:"columns"}));
    } catch (error) { failure(error,"columns",issued); }
  }
  function objectsPage(forward: boolean) {
    if (!data.listing || data.pending) return;
    const cursor = adjacent(data.objectsCursor,data.listing.nextAfter,forward);
    if (cursor) void readObjects(cursor);
  }
  function columnsPage(forward: boolean) {
    if (!data.detail || data.pending || !data.selected) return;
    const cursor = adjacent(data.columnsCursor,data.detail.nextAfter,forward);
    if (cursor) void readColumns(data.selected,cursor);
  }
  return { data, status, retiredDiagnostic: retiredDiagnostic?.kind === status ? retiredDiagnostic : null,
    refresh:() => { void readObjects(first()); }, select:(object: MysqlCatalogObject) => { void readColumns(object,first()); },
    objectsPage, columnsPage };
}
